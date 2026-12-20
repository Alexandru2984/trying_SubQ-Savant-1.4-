# Installation, upgrade and rollback

HardwareScope 1.0.0-rc.1 targets Linux x86_64. Ordinary operation never needs
root, setuid helpers or capabilities.

## Verify the archive

```bash
sha256sum -c hardwarescope-1.0.0-rc.1-linux-x86_64.tar.gz.sha256
tar -xzf hardwarescope-1.0.0-rc.1-linux-x86_64.tar.gz
cd hardwarescope-1.0.0-rc.1-linux-x86_64
./bin/hardwarescope --version
./bin/hardwarescope-agent --version
./bin/hardwarescope-collector --version
```

All three must report `1.0.0-rc.1`. A checksum match proves the archive was not
corrupted; it is not a signature or a proof of publisher identity.

## Desktop prerequisites

The desktop binary uses GPUI. A typical Debian/Ubuntu system needs the
X11/Wayland, Vulkan, fontconfig and xkbcommon runtime libraries, for example:

```bash
sudo apt-get install -y --no-install-recommends \
  libxkbcommon-x11-0 libwayland-client0 libvulkan1 libfontconfig1 \
  libxcb1 libssl3
```

Installing system packages is an owner action; HardwareScope itself never
changes system configuration. The headless agent and collector do not need the
GPU/desktop stack.

## Install

Copy the binaries where you want them; there is no installer and no service is
enabled automatically.

```bash
install -d ~/.local/bin
install -m 0755 bin/hardwarescope bin/hardwarescope-agent bin/hardwarescope-collector ~/.local/bin/
```

Optional fleet deployment examples live in `deploy/` (systemd units and example
JSON). They are examples, not installed units, and enabling them is an explicit
administrator action.

## Data locations

- Profile directory: the XDG configuration directory for
  `dev.HardwareScope.HardwareScope`, overridable with
  `HARDWARESCOPE_PROFILE_DIR` (portable runs and tests).
- Files: `settings.json`, `hardwarescope.sqlite3` (+ WAL/SHM),
  `hardwarescope.lock`.
- The desktop owns the profile lock. Exporters and inspectors open the database
  read-only and never migrate or repair it.

## First run and diagnostics

```bash
hardwarescope doctor            # support report: version, collectors, profile/db health
hardwarescope doctor --json     # machine-readable, bounded, no paths or identifiers
hardwarescope collectors       # which read-only kernel interfaces are available
hardwarescope inventory --json # sanitized hardware inventory
```

`doctor` never spawns tools, reads credentials or prints the profile path. An
unavailable interface is a platform limitation, not a crash. `smart`,
NVIDIA/Docker/systemd collectors and SMART remain optional and
permission-dependent.

## Upgrade

The SQLite schema migrates forward transactionally; existing recordings,
snapshots, incidents, firmware imports, campaigns and hypotheses are preserved.
A newer schema is refused by an older binary rather than being modified.

1. Stop the desktop application (and the agent/collector if installed).
2. Back up the profile before replacing binaries:

   ```bash
   hardwarescope backup create --profile ~/.config/hardwarescope \
     --destination ~/hardwarescope-backup-before-upgrade
   hardwarescope backup inspect ~/hardwarescope-backup-before-upgrade
   ```

3. Replace the binaries and start the new version.
4. Check `hardwarescope doctor` and `hardwarescope backup inspect ...`.

Fleet components speak telemetry protocol 1; keep agent and collector versions
compatible and upgrade them deliberately.

## Rollback

Schema migrations are forward-only. To roll back:

1. Stop the application.
2. Keep the current profile (never delete it) and restore the pre-upgrade
   backup into a **new** directory:

   ```bash
   hardwarescope backup restore \
     --backup ~/hardwarescope-backup-before-upgrade \
     --target ~/hardwarescope-rollback-profile
   ```

   `backup restore --dry-run` verifies the backup first. Restoring over the
   active profile is refused.
3. Put the older binary back and point it at the restored profile
   (`HARDWARESCOPE_PROFILE_DIR=~/hardwarescope-rollback-profile`).
4. Inspect the restored profile before switching to it.

No command silently overwrites existing user data.

## Uninstall

Remove the binaries. Recordings and settings stay in the profile directory.
Deleting the profile is a manual, explicit action; make a backup first and never
run a recursive delete against a path you have not inspected.

```bash
hardwarescope backup create --profile "$PROFILE" --destination "$HOME/hardwarescope-final-backup"
rm ~/.local/bin/hardwarescope ~/.local/bin/hardwarescope-agent ~/.local/bin/hardwarescope-collector
```

## Troubleshooting

| Symptom | Meaning |
| --- | --- |
| `doctor` shows `settings invalid` | The settings file is corrupt; the application falls back to defaults. Inspect it, then restore or rewrite it. |
| `doctor` shows `database unsupported` | The database is newer than this binary or not a HardwareScope database. Do not modify it; use the matching version. |
| Many collectors unavailable | Container/namespace or kernel configuration limitation. Check `hardwarescope collectors`; no permission is escalated. |
| SMART permission note | The device needs permissions HardwareScope does not request. Run it as your user; do not add capabilities. |
| GPU data missing | No supported driver/interface, or a suspended discrete GPU was deliberately not woken. |
