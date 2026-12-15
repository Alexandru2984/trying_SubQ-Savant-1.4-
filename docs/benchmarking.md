# Benchmarking

Benchmarking exists to answer practical questions about this machine, not to produce a
marketing score. Every run is explicitly initiated, bounded, cancellable and recorded locally.

## Safety model

- Nothing runs automatically, at startup or in the background.
- `BenchmarkLimits` are applied regardless of the requested configuration:
  duration ≤ configured maximum (UI maximum 120 s), threads ≤ available parallelism (≤ 8),
  memory ≤ 64 MiB, storage file ≤ configured maximum.
- Memory allocation is checked against `MemAvailable` before use, counting **all** vectors a
  workload allocates (the latency workload holds both an order vector and a pointer-chase
  vector). Fallible allocation is used; if available memory cannot be determined the workload
  refuses to run instead of guessing.
- Storage benchmarks only create a **new unique file** (`create_new`) inside a directory the
  user confirmed. Raw block devices (`/dev`) and non-directories are rejected. Free space is
  checked before creation. The file is removed by an owning guard on success, error or
  cancellation, and only if the pathname still refers to the same inode: a moved or substituted
  file is never deleted. No other file is ever touched.
- Benchmarks are not a thermal guarantee. Short, bounded workloads are used by default.
- No system power setting, governor or clock configuration is changed to improve results.

## Storage destination

The user must explicitly select an existing directory with the native chooser and then confirm
it. HardwareScope displays the filesystem type, mount point, device, available capacity and
whether the destination is memory-backed (tmpfs/ramfs) or network-backed, together with the
test file size and estimated write volume. Memory-backed and network-backed destinations are
warned about explicitly; tmpfs throughput is never presented as disk performance. Raw block
devices are rejected, free space is checked before creation, and only the uniquely created file
is removed (after verifying its inode).

## Workloads

| Workload | Method | Reported |
| --- | --- | --- |
| CPU integer | xorshift/shift/multiply chain per thread, `black_box`-protected | operations, ops/s |
| CPU floating point | dependent `sqrt` and multiply-add chain | operations, ops/s |
| CPU FNV-1a | Non-cryptographic FNV-1a over a 64-byte block | blocks, blocks/s, bytes/s |
| CPU SHA-256 | Cryptographic SHA-256 over a 64-byte block | blocks, blocks/s, bytes/s |
| Memory copy | Two explicitly allocated buffers, repeated `copy_from_slice` | bytes copied, B/s |
| Memory latency | Deterministic shuffled pointer chase over a bounded working set | accesses, average ns/access |
| Storage sequential | Unique file, synchronized writes, then buffered reads | bytes, write B/s (primary), read note |
| Storage random 4 KiB | Unique initialized file, aligned positioned reads with every fourth operation a synchronized write | IOPS, B/s, latency min/mean/p50/p95/p99/max |
| Compression (Zstandard) | Deterministic synthetic dataset, level 3, decompressed output verified against input | Input bytes, ratio, compression B/s, decompression B/s |

Multi-threaded CPU runs sum operations across worker threads and report the thread count.

Compression datasets come in three profiles (structured records, highly compressible,
pseudorandom). No personal file is ever read, and all codec buffers are included in the memory
budget.

## Interpretation

- Results are comparable only within the same build, workload parameters, thread count and
  machine conditions. The UI shows no universal score.
- CPU results can be affected by other running applications, thermals and frequency scaling.
- Memory copy is cache-sensitive; it is not a claim about physical DRAM bandwidth.
- Memory latency includes cache effects of the chosen working set.
- Storage reads may be served from the page cache; filesystem caches are never dropped
  globally. Writes are synchronized before measuring. Results do not establish the drive's
  internal NAND throughput.
- A cancelled result is stored as cancelled; it is not silently presented as a completed score.
- Latency percentiles use nearest-rank over at most 100,000 stored per-operation samples; they
  include system-call and filesystem overhead and do not prove every operation reached the
  physical device.

## Result record

Each stored result contains the workload, parameters, duration, threads, operations, unit,
throughput, optional latency, cancellation/error state, notes, CPU model and application
version. Records live in the local SQLite database only; there is no leaderboard and nothing is
uploaded.

## Automated coverage

Tests run millisecond-scale workloads and verify: positive operation counts for each CPU
workload, thread clamping, duration clamping, pre-cancellation, bounded memory benchmarks,
storage file creation and exact cleanup, preservation of unrelated files, rejection of raw
devices and missing directories, and cleanup after cancellation.
