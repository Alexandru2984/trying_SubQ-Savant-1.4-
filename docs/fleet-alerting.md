# Fleet alerting

The collector evaluates deterministic, user-defined rules on ingested metric
samples. There are no built-in universal hardware safety limits, and an alert
is evidence that a configured condition was met, not a diagnosis.

## Rule model

| Field | Meaning |
| --- | --- |
| `rule_id`, `name` | Stable identity and human label |
| `scope` | `host:<id>`, `group:<name>` or `all` |
| `metric` | Metric name, e.g. `cpu.utilization` |
| `comparison` | `above` or `below` |
| `threshold` | Numeric threshold |
| `min_duration_ms` | The condition must hold this long before firing |
| `hysteresis` | Recovery margin: `above` recovers at `threshold - hysteresis`, `below` at `threshold + hysteresis` |
| `cooldown_ms` | Minimum time between a recovery and the next fire |
| `severity` | `info`, `notice`, `warning` or `critical` |
| `description` | Operator note |

Rules are validated before storage: bounded names, finite thresholds,
non-negative hysteresis, bounded durations and valid host scope.

## Evaluation semantics

* Evaluation uses the collector's receipt time, not the agent's clock, for
  duration and cooldown. A wrong agent clock cannot hide a sustained
  condition.
* Only `availability = available` samples with finite values participate.
  Missing data never fires an alert.
* A metric with one sample per device (disk, filesystem, sensor) is evaluated
  on its worst device: the rule fires when any device breaches and recovers
  only when every device has.
* The first breaching sample starts the duration timer. Firing requires the
  breach to persist for `min_duration_ms`.
* While an alert is open, further breaches are deduplicated into the same
  event.
* Recovery requires crossing the hysteresis band. A value that merely dips
  below the threshold but stays inside the band keeps the alert open.
* A maintenance window for the host, the rule's group, or `all` suppresses
  firing. Evidence is still evaluated; the alert simply waits.
* Acknowledgment and silencing are stored on the event and do not hide it.
* Rules are reloaded from the database within five seconds, so enabling a
  rule does not require restarting the collector.
* Open alerts survive a collector restart or failover and can still recover.
* Disabling or deleting a rule closes its open alerts without announcing a
  recovery.

Each alert event stores a message and JSON evidence: metric, observed value,
threshold, comparison, breach start, evaluation time and a bounded list of
supporting values.

## Useful metrics from the agent

`cpu.utilization`, `cpu.iowait`, `cpu.load1`, `memory.utilization`,
`memory.pressure.some`, `memory.pressure.full`, `swap.used_bytes`,
`disk.utilization`, `disk.latency_ms`, `fs.used_percent`,
`fs.inode_used_percent`, `network.rx_errors`, `gpu.temperature_c`,
`service.failed`, `service.check.ok`, `service.check.latency_ms`,
`container.running`, `container.cpu_percent`, `container.memory_bytes`.

Anomalies detected by the statistical monitor are stored with the batch and
shown in investigation, but they are not yet a rule metric. Alerting on them
is a documented next step, not a claimed feature.

## CLI

```bash
hardwarescope-collector alerts add-rule --config collector.json \
  --name "Sustained CPU" --metric cpu.utilization --comparison above \
  --threshold 90 --min-duration-ms 300000 --hysteresis 10 --cooldown-ms 600000 \
  --severity warning

hardwarescope-collector alerts rules --config collector.json
hardwarescope-collector alerts disable-rule --config collector.json --rule rule_…
hardwarescope-collector alerts enable-rule --config collector.json --rule rule_…
hardwarescope-collector alerts delete-rule --config collector.json --rule rule_…
hardwarescope-collector alerts open --config collector.json
hardwarescope-collector alerts ack --config collector.json --id 12
hardwarescope-collector alerts silence --config collector.json --id 12 --until-ms 1700000000000
hardwarescope-collector alerts maintenance --config collector.json \
  --scope host --scope-value h_… --from-ms 1700000000000 --to-ms 1700003600000 \
  --reason "kernel upgrade"
```

## Notifications

External delivery is optional and disabled by default. When enabled, the
collector delivers alert firing and recovery events to one configured generic
webhook:

```json
"notifications": {
  "enabled": true,
  "webhook_url": "https://hooks.example.internal/hardwarescope",
  "secret_file": "/etc/hardwarescope/webhook-secret",
  "timeout_ms": 5000,
  "max_attempts": 3,
  "rate_limit_per_minute": 30,
  "min_severity": "warning"
}
```

* The destination must be HTTPS, except loopback HTTP (or an explicit
  `allow_insecure_http` decision).
* A secret is read from a 0600 file and sent in a header; it is never logged,
  stored in the outbox or included in evidence.
* Delivery is deduplicated per alert event/state, rate limited and recorded in
  `notification_outbox` with status, attempts and error.
* A notification that failed or was rate limited waits and is sent later. After
  `max_attempts` failed attempts, delivery pauses for 30 seconds; the pause
  doubles with every further failure, up to 15 minutes. Waiting ends 24 hours
  after the alert started or ended. Alerts that did not fail before go first.
* HTTP 400, 413, 415 and 422 mean that the destination refused the payload. The
  status is `rejected` and the notification is not repeated.
* An alert that ends while its notification waits is announced only as
  recovered.
* Historical events are marked as seen on startup, so a restart does not produce
  a notification storm. Only notifications that were waiting are resumed.
* The background loop only delivers locally generated alert rows. Imported
  evidence or agent payloads cannot define destinations.
* No webhook, email or other external service is contacted unless an operator
  explicitly configures it.

```bash
hardwarescope-collector notifications test --config collector.json
hardwarescope-collector notifications history --config collector.json
```

The desktop shows fleet alerts in the Infrastructure workspace; local desktop
notifications remain the existing opt-in feature for local alerts.
