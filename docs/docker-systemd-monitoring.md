# Docker and systemd monitoring

Both integrations are **optional**, disabled by default and read-only.

## Docker

Enable explicitly in the agent configuration:

```json
"collectors": { "docker": true },
"docker": {
  "socket": "/var/run/docker.sock",
  "max_containers": 64
}
```

`collectors.docker` controls collection; `docker.socket` selects the socket and
`docker.max_containers` bounds the work per cycle.

Collected through the documented Docker Engine HTTP API over the Unix socket:

* `GET /containers/json` – id, name, image reference, running state, health
  text from the status string and the configured maximum count.
* `GET /containers/{id}/stats?stream=false` – CPU percentage from cumulative
  deltas, memory usage minus cache, memory limit, network RX/TX and block
  read/write counters.

Docker needs one to two seconds for the statistics of one container, so up to
16 requests run side by side. Statistics that are not requested within 15
seconds are skipped, and those containers are reported without them.

Not collected: environment variables, mounts, secrets, labels, logs, process
lists, container filesystems. There are no start/stop/restart/delete/exec calls.

Access to the Docker socket is effectively root-equivalent on many systems.
The agent will **not** add its user to the `docker` group. If the socket is
missing, inaccessible or returns an error, Docker monitoring reports
`unsupported`, `permission_restricted` or `temporarily_unavailable`; it never
broadens privileges automatically. A read-only bind mount of the socket does
not make the Docker API read-only by itself; this client simply contains no
mutating request path.

## systemd

```json
"collectors": { "systemd": true },
"systemd": {
  "enabled": false,
  "units": ["nginx.service", "postgresql.service"]
}
```

Only the explicitly listed units (maximum 256) are queried. For each unit the
agent runs:

```text
systemctl show --no-pager --property=Id,LoadState,ActiveState,SubState,ActiveEnterTimestampMonotonic,InactiveEnterTimestampMonotonic,MainPID,MemoryCurrent,CPUUsageNSec,NRestarts,Result <unit>
```

with a timeout, bounded output and no shell. Unit names are validated, so
configuration cannot inject arguments. The agent never starts, stops,
restarts, enables or disables a unit, edits unit files or reads the journal.

Observed fields: unit name, load/active/sub states, active/inactive enter
times, main PID, memory, CPU time, restart counter and failure result. These
are stored per host and shown in the Infrastructure workspace and evidence
bundles.

Why a subprocess: systemd exposes state through a manager API rather than a
stable plain file. The call is opt-in, slow (15 s) and bounded instead of
adding a D-Bus stack to the agent. If `systemctl` is unavailable or access is
denied, the capability is reported as unsupported or permission-restricted.

## Limitations

* Container restart counts require Docker inspect (which also exposes
  environment data), so they are currently absent rather than approximated.
* Health status is parsed from Docker's status text; a container without a
  health check has no health value.
* systemd timestamps are converted from monotonic microseconds using the boot
  time estimate and clamped to "now"; small skew is possible.
* Neither integration is available on non-Linux platforms.
