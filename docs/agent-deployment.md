# Agent and collector deployment

Linux headless deployment is the primary target. The desktop application is
not needed on monitored hosts.

## Build

```bash
cargo build --release --locked --no-default-features \
  --bin hardwarescope-agent --bin hardwarescope-collector
```

The headless build does not compile GPUI.

## Collector

1. Create a service user and data directory:

```bash
sudo useradd --system --home /var/lib/hardwarescope-collector --shell /usr/sbin/nologin hardwarescope
sudo install -d -o hardwarescope -g hardwarescope -m 0750 /var/lib/hardwarescope-collector
```

2. Initialize configuration and the master key:

```bash
sudo -u hardwarescope /usr/local/bin/hardwarescope-collector init \
  --data-dir /var/lib/hardwarescope-collector
```

3. Validate and run:

```bash
sudo -u hardwarescope /usr/local/bin/hardwarescope-collector config validate \
  --config /var/lib/hardwarescope-collector/collector.json
sudo -u hardwarescope /usr/local/bin/hardwarescope-collector run \
  --config /var/lib/hardwarescope-collector/collector.json
```

4. Install the example unit from [`deploy/systemd/hardwarescope-collector.service`](../deploy/systemd/hardwarescope-collector.service).

The default listen address is `127.0.0.1:8787`. To reach it from other machines,
choose an explicit private-network bind or a reverse proxy. Never disable
certificate verification. HardwareScope does not edit existing firewall,
NGINX, DNS or Cloudflare configuration.

5. Distribute `ca.pem` from the collector data directory to agents. Create one
   enrollment token per agent:

```bash
sudo -u hardwarescope /usr/local/bin/hardwarescope-collector enrollment create \
  --config /var/lib/hardwarescope-collector/collector.json --ttl-seconds 900
```

## Agent

1. Create a service user and directories:

```bash
sudo useradd --system --home /var/lib/hardwarescope-agent --shell /usr/sbin/nologin hardwarescope-agent
sudo install -d -o hardwarescope-agent -g hardwarescope-agent -m 0750 /var/lib/hardwarescope-agent
sudo install -d -m 0750 /etc/hardwarescope
sudo install -m 0644 <collector>/ca.pem /etc/hardwarescope/ca.pem
```

2. Copy `deploy/agent.example.json` to `/etc/hardwarescope/agent.json`, set the
   collector address, server name and CA path, then validate:

```bash
hardwarescope-agent config validate --config /etc/hardwarescope/agent.json
```

3. Enroll once. The token is single-use and should not be kept in shell
   history:

```bash
read -r -s TOKEN
sudo -u hardwarescope-agent /usr/local/bin/hardwarescope-agent enroll \
  --config /etc/hardwarescope/agent.json --token "$TOKEN" --name web-1
unset TOKEN
```

This writes `/var/lib/hardwarescope-agent/credential.json` (0600).

4. Install the example unit and start it.

## Uninstall

```bash
sudo systemctl disable --now hardwarescope-agent.service
sudo rm -f /etc/systemd/system/hardwarescope-agent.service
# Data is only removed when you explicitly decide to:
sudo rm -rf /var/lib/hardwarescope-agent
```

For the collector, revoke or remove hosts first, stop the service, then remove
the data directory only after exporting anything you need.

## Upgrade

1. Stop the service.
2. Replace the binary.
3. Run `config validate`.
4. Start the service. The collector migrates its schema transactionally; a
   newer schema is refused rather than downgraded.
5. The desktop opens the collector database read-only and never migrates it.

## Credential rotation and revocation

* Revoke: `hardwarescope-collector host revoke --config … --host h_…`. The old
  key stops working immediately and history is retained.
* Rotate: issue a new enrollment token and enroll the existing host again. The
  key generation increments and the old key is invalidated.
* Remove (deletes telemetry): `host remove --host h_… --confirm`.

## Docker access (optional)

Do not add the agent user to the `docker` group automatically. If an operator
decides Docker monitoring is worth the privilege, grant access deliberately
using your platform's mechanism. Without it the agent reports
`permission_restricted` and continues normally.

## systemd access (optional)

`systemctl show` for the configured units normally works unprivileged. If it
does not, the capability is reported as permission-restricted; the agent does
not escalate.

## Verification

```bash
hardwarescope-agent --version
hardwarescope-collector --version
hardwarescope-collector health --config /var/lib/hardwarescope-collector/collector.json
hardwarescope-collector hosts list --config /var/lib/hardwarescope-collector/collector.json
```
