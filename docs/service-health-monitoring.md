# Service health checks

The agent can check explicitly configured services. There is no scanning,
port discovery or automatic URL fetching: only the destinations written by the
operator are contacted.

```json
"service_checks": [
  {
    "name": "web",
    "target": "https://example.internal/health",
    "expect_status": 200,
    "expect_body_contains": "ok",
    "timeout_ms": 5000
  },
  {
    "name": "postgres",
    "target": "tcp://127.0.0.1:5432",
    "timeout_ms": 1000
  }
]
```

## Supported targets

| Scheme | Behavior |
| --- | --- |
| `http://host[:port]/path` | `GET`, no redirects, bounded response |
| `https://host[:port]/path` | Same with certificate verification against the system trust store |
| `tcp://host:port` | Connect only |

Rules:

* credentials (`user:pass@`) in URLs are rejected;
* at most 64 checks, unique names, timeouts 100 ms..60 s;
* response headers are bounded to 16 KiB and the body to 64 KiB;
* only an optional expected substring is evaluated; the body is **not stored**;
* `expect_status` defaults to any 2xx/3xx;
* failure is reported as a failed check, which is not by itself proof that the
  application is broken (network, DNS and certificate problems are distinct
  possibilities recorded in the detail text).

Results are stored per host with latency, status code and a short detail, and
appear in the Infrastructure workspace, alert rules (`service.check.failed`)
and evidence bundles.

## Privacy

No request headers beyond `Host`, `User-Agent: HardwareScope-agent`,
`Accept: */*` and `Connection: close` are sent. No cookies or credentials are
configured, and response bodies are discarded.
