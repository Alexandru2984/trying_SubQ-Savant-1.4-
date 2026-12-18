//! Bounded, explicitly initiated benchmark workloads.
//!
//! Safety rules enforced here:
//! - CPU/memory work is capped by `BenchmarkLimits` and can be cancelled.
//! - Memory buffers are small, explicitly allocated and checked against the
//!   available memory before use.
//! - Storage benchmarks only touch a uniquely created file inside a directory
//!   the user selected, never a raw block device, and always remove exactly
//!   that file, including after cancellation or failure.
//! - Nothing runs automatically.

use std::fs::{File, OpenOptions};
use std::hint::black_box;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::model::unix_millis;
use crate::platform::linux::direct_io::{AlignedBuffer, DEFAULT_ALIGNMENT};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Workload {
    CpuInteger,
    CpuFloat,
    /// Non-cryptographic FNV-1a hashing.
    CpuFnv1a,
    /// Cryptographic SHA-256 hashing.
    CpuSha256,
    MemoryCopy,
    MemoryLatency,
    StorageSequential,
    /// 4 KiB random access inside the owned benchmark file.
    StorageRandom,
    /// 4 KiB random reads only.
    StorageRandomRead,
    /// 4 KiB random writes only, with a bounded write budget.
    StorageRandomWrite,
    /// Zstandard compression and decompression of a synthetic dataset.
    CompressionZstd,
    /// Sequential memory read.
    MemoryRead,
    /// Sequential memory write.
    MemoryWrite,
    /// Pointer-chasing latency across several bounded working sets.
    MemoryLatencySweep,
    /// GPU vector addition validated against the CPU reference.
    GpuVectorAdd,
    /// Bounded GPU host/device transfer measurements.
    GpuTransfer,
}

impl Workload {
    pub fn all() -> [Self; 16] {
        [
            Self::CpuInteger,
            Self::CpuFloat,
            Self::CpuFnv1a,
            Self::CpuSha256,
            Self::MemoryCopy,
            Self::MemoryLatency,
            Self::StorageSequential,
            Self::StorageRandom,
            Self::StorageRandomRead,
            Self::StorageRandomWrite,
            Self::CompressionZstd,
            Self::MemoryRead,
            Self::MemoryWrite,
            Self::MemoryLatencySweep,
            Self::GpuVectorAdd,
            Self::GpuTransfer,
        ]
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::CpuInteger => "benchmarks.cpu_integer",
            Self::CpuFloat => "benchmarks.cpu_float",
            Self::CpuFnv1a => "benchmarks.cpu_fnv1a",
            Self::CpuSha256 => "benchmarks.cpu_sha256",
            Self::MemoryCopy => "benchmarks.memory_copy",
            Self::MemoryLatency => "benchmarks.memory_latency",
            Self::StorageSequential => "benchmarks.storage_sequential",
            Self::StorageRandom => "benchmarks.storage_random",
            Self::StorageRandomRead => "benchmarks.storage_random_read",
            Self::StorageRandomWrite => "benchmarks.storage_random_write",
            Self::CompressionZstd => "benchmarks.compression",
            Self::MemoryRead => "benchmarks.memory_read",
            Self::MemoryWrite => "benchmarks.memory_write",
            Self::MemoryLatencySweep => "benchmarks.memory_latency_sweep",
            Self::GpuVectorAdd => "benchmarks.gpu_vector_add",
            Self::GpuTransfer => "benchmarks.gpu_transfer",
        }
    }

    pub fn is_storage(self) -> bool {
        matches!(
            self,
            Self::StorageSequential
                | Self::StorageRandom
                | Self::StorageRandomRead
                | Self::StorageRandomWrite
        )
    }

    pub fn is_gpu(self) -> bool {
        matches!(self, Self::GpuVectorAdd | Self::GpuTransfer)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CpuInteger => "cpu_integer",
            Self::CpuFloat => "cpu_float",
            Self::CpuFnv1a => "cpu_fnv1a",
            Self::CpuSha256 => "cpu_sha256",
            Self::MemoryCopy => "memory_copy",
            Self::MemoryLatency => "memory_latency",
            Self::StorageSequential => "storage_sequential",
            Self::StorageRandom => "storage_random",
            Self::StorageRandomRead => "storage_random_read",
            Self::StorageRandomWrite => "storage_random_write",
            Self::CompressionZstd => "compression_zstd",
            Self::MemoryRead => "memory_read",
            Self::MemoryWrite => "memory_write",
            Self::MemoryLatencySweep => "memory_latency_sweep",
            Self::GpuVectorAdd => "gpu_vector_add",
            Self::GpuTransfer => "gpu_transfer",
        }
    }
}

/// Hard safety limits applied to every run, regardless of user input.
#[derive(Debug, Clone, Copy)]
pub struct BenchmarkLimits {
    pub max_duration: Duration,
    pub max_threads: usize,
    pub max_memory_bytes: u64,
    pub max_storage_file_bytes: u64,
}

impl Default for BenchmarkLimits {
    fn default() -> Self {
        Self {
            max_duration: Duration::from_secs(30),
            max_threads: 8,
            max_memory_bytes: 64 * 1024 * 1024,
            max_storage_file_bytes: 256 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkConfig {
    pub workload: Workload,
    pub duration: Duration,
    pub threads: usize,
    /// Destination directory for storage benchmarks (must be a directory).
    pub storage_dir: Option<PathBuf>,
    pub storage_file_bytes: u64,
    /// Explicit optional O_DIRECT mode for storage workloads. Unsupported
    /// filesystems produce an explicit error, never a silent fallback.
    #[serde(default)]
    pub direct_io: bool,
    /// Use the software Vulkan adapter for GPU workloads (development only).
    #[serde(default)]
    pub gpu_software: bool,
    /// Run one untimed warm-up iteration before measuring.
    #[serde(default)]
    pub warm_up: bool,
    /// Independent measured repetitions (1-5).
    #[serde(default = "default_repeats")]
    pub repeats: u32,
}

fn default_repeats() -> u32 {
    1
}

impl Default for BenchmarkConfig {
    fn default() -> Self {
        Self {
            workload: Workload::CpuInteger,
            duration: Duration::from_secs(2),
            threads: 1,
            storage_dir: None,
            storage_file_bytes: 16 * 1024 * 1024,
            direct_io: false,
            gpu_software: false,
            warm_up: false,
            repeats: 1,
        }
    }
}

/// Environment captured when a benchmark begins. All fields are optional
/// because a platform may not expose them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkEnvironment {
    pub kernel: Option<String>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub cpu_governor: Option<String>,
    pub frequency_driver: Option<String>,
    pub logical_processors: u32,
    pub total_memory_bytes: u64,
    pub power_source: Option<String>,
    pub ac_online: Option<bool>,
    pub battery_percent: Option<f64>,
    pub load_average_one: Option<f64>,
    pub max_cpu_temperature_c: Option<f64>,
    pub max_gpu_temperature_c: Option<f64>,
    pub gpu_adapter: Option<String>,
    pub gpu_driver: Option<String>,
}

/// Structured link between a benchmark run and a recorded telemetry window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkTelemetryLink {
    pub session_id: i64,
    pub start_ms: u64,
    pub end_ms: u64,
    pub warmup_end_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkResult {
    pub workload: Workload,
    pub started_at_ms: u64,
    pub duration_ms: u64,
    pub threads: usize,
    pub operations: u64,
    pub operation_unit: String,
    pub bytes: Option<u64>,
    pub throughput_ops_per_sec: Option<f64>,
    pub throughput_bytes_per_sec: Option<f64>,
    pub latency_ns: Option<f64>,
    #[serde(default)]
    pub latency_min_ns: Option<f64>,
    #[serde(default)]
    pub latency_p50_ns: Option<f64>,
    #[serde(default)]
    pub latency_p95_ns: Option<f64>,
    #[serde(default)]
    pub latency_p99_ns: Option<f64>,
    #[serde(default)]
    pub latency_max_ns: Option<f64>,
    #[serde(default)]
    pub latency_samples: Option<u64>,
    #[serde(default)]
    pub compression_ratio: Option<f64>,
    #[serde(default)]
    pub decompression_bytes_per_sec: Option<f64>,
    #[serde(default)]
    pub workload_version: u32,
    /// Multi-working-set latency points, when the workload is a sweep.
    #[serde(default)]
    pub sweep: Vec<LatencySweepPoint>,
    /// Adapter identity for GPU workloads (typed, not just a note).
    #[serde(default)]
    pub adapter: Option<String>,
    /// `software`, `physical` or `unavailable`.
    #[serde(default)]
    pub adapter_class: Option<String>,
    /// Workload parameters needed to judge comparability.
    #[serde(default)]
    pub workload_parameters: Option<String>,
    /// Number of measured repetitions contributing to the statistics.
    #[serde(default)]
    pub repeat_count: Option<u32>,
    /// Sample standard deviation across repetitions.
    #[serde(default)]
    pub throughput_stddev: Option<f64>,
    #[serde(default)]
    pub throughput_min: Option<f64>,
    #[serde(default)]
    pub throughput_max: Option<f64>,
    /// Coefficient of variation (stddev / mean).
    #[serde(default)]
    pub throughput_cv: Option<f64>,
    pub cancelled: bool,
    pub error: Option<String>,
    pub notes: Vec<String>,
    pub cpu_model: Option<String>,
    pub app_version: String,
    /// Full run boundaries, including warm-up and all repetitions.
    #[serde(default)]
    pub run_started_at_ms: u64,
    #[serde(default)]
    pub run_ended_at_ms: u64,
    #[serde(default)]
    pub environment: BenchmarkEnvironment,
    #[serde(default)]
    pub telemetry: Option<BenchmarkTelemetryLink>,
}

impl BenchmarkResult {
    pub(crate) fn empty(workload: Workload, threads: usize) -> Self {
        Self {
            workload,
            started_at_ms: unix_millis(),
            duration_ms: 0,
            threads,
            operations: 0,
            operation_unit: "ops".to_string(),
            bytes: None,
            throughput_ops_per_sec: None,
            throughput_bytes_per_sec: None,
            latency_ns: None,
            latency_min_ns: None,
            latency_p50_ns: None,
            latency_p95_ns: None,
            latency_p99_ns: None,
            latency_max_ns: None,
            latency_samples: None,
            compression_ratio: None,
            decompression_bytes_per_sec: None,
            workload_version: 1,
            sweep: Vec::new(),
            adapter: None,
            adapter_class: None,
            workload_parameters: None,
            repeat_count: None,
            throughput_stddev: None,
            throughput_min: None,
            throughput_max: None,
            throughput_cv: None,
            cancelled: false,
            error: None,
            notes: Vec::new(),
            cpu_model: cpu_model(),
            app_version: crate::VERSION.to_string(),
            run_started_at_ms: 0,
            run_ended_at_ms: 0,
            environment: BenchmarkEnvironment::default(),
            telemetry: None,
        }
    }
}

/// Read the CPU model name from `/proc/cpuinfo` (read-only, one line).
pub fn cpu_model() -> Option<String> {
    let contents = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    contents
        .lines()
        .find_map(|line| line.strip_prefix("model name"))
        .and_then(|rest| rest.split_once(':'))
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Effective configuration after applying limits.
pub fn bounded_config(config: &BenchmarkConfig, limits: &BenchmarkLimits) -> BenchmarkConfig {
    let max_threads = limits.max_threads.max(1);
    let mut bounded = config.clone();
    bounded.duration = config
        .duration
        .min(limits.max_duration)
        .max(Duration::from_millis(10));
    bounded.threads = config.threads.clamp(1, max_threads);
    bounded.storage_file_bytes = config
        .storage_file_bytes
        .min(limits.max_storage_file_bytes)
        .max(4096);
    bounded
}

fn set_progress(progress: &AtomicU8, value: u8) {
    progress.store(value.min(100), Ordering::Relaxed);
}

/// Run one bounded benchmark synchronously. Callers that need responsiveness
/// run it on a worker thread and poll the progress/cancel handles.
/// Run a bounded benchmark with optional warm-up and repeated measurement.
///
/// Each repetition executes the whole workload independently. The reported
/// throughput is the mean of the repetitions, with min/max, sample standard
/// deviation and coefficient of variation attached.
pub fn run_benchmark(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU8>,
) -> BenchmarkResult {
    let config = bounded_config(config, limits);
    let run_started_at_ms = unix_millis();
    let repeats = config.repeats.clamp(1, 5) as usize;
    let mut samples: Vec<f64> = Vec::new();
    let mut last: Option<BenchmarkResult> = None;
    let iterations = repeats + usize::from(config.warm_up);
    for index in 0..iterations {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        set_progress(&progress, (index as f64 / iterations as f64 * 100.0) as u8);
        let result = run_once(&config, limits, Arc::clone(&cancel), Arc::clone(&progress));
        let warm_up = config.warm_up && index == 0;
        if result.error.is_some() || result.cancelled || cancel.load(Ordering::Relaxed) {
            last = Some(result);
            break;
        }
        if !warm_up {
            if let Some(value) = result
                .throughput_ops_per_sec
                .or(result.throughput_bytes_per_sec)
            {
                samples.push(value);
            }
            last = Some(result);
        }
    }
    let mut result =
        last.unwrap_or_else(|| BenchmarkResult::empty(config.workload, config.threads));
    result.repeat_count = Some(samples.len() as u32);
    if let Some(stats) = crate::bench_suite::variability(&samples) {
        result.throughput_stddev = Some(stats.stddev);
        result.throughput_min = Some(stats.min);
        result.throughput_max = Some(stats.max);
        result.throughput_cv = Some(stats.coefficient_of_variation);
        if result.throughput_ops_per_sec.is_some() {
            result.throughput_ops_per_sec = Some(stats.mean);
        }
        if result.throughput_bytes_per_sec.is_some() {
            result.throughput_bytes_per_sec = Some(stats.mean);
        }
        result.notes.push(format!(
            "Repeated {} times{}; mean {:.2}, sd {:.2}, CV {:.1} %.",
            stats.samples,
            if config.warm_up { " after warm-up" } else { "" },
            stats.mean,
            stats.stddev,
            stats.coefficient_of_variation * 100.0
        ));
    }
    result.cancelled = cancel.load(Ordering::Relaxed);
    result.run_started_at_ms = run_started_at_ms;
    result.run_ended_at_ms = unix_millis();
    set_progress(&progress, 100);
    result
}

fn run_once(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicU8>,
) -> BenchmarkResult {
    let config = bounded_config(config, limits);
    let started = Instant::now();
    let mut result = match config.workload {
        Workload::CpuInteger | Workload::CpuFloat | Workload::CpuFnv1a | Workload::CpuSha256 => {
            run_cpu(&config, &cancel, &progress)
        }
        Workload::MemoryCopy => run_memory_copy(&config, limits, &cancel, &progress),
        Workload::MemoryLatency => run_memory_latency(&config, limits, &cancel, &progress),
        Workload::StorageSequential => run_storage(&config, limits, &cancel, &progress),
        Workload::StorageRandom => run_storage_random(&config, limits, &cancel, &progress),
        Workload::StorageRandomRead => run_storage_random_read(&config, limits, &cancel, &progress),
        Workload::StorageRandomWrite => {
            run_storage_random_write(&config, limits, &cancel, &progress)
        }
        Workload::CompressionZstd => run_compression(&config, limits, &cancel, &progress),
        Workload::MemoryRead => run_memory_read(&config, limits, &cancel, &progress),
        Workload::MemoryWrite => run_memory_write(&config, limits, &cancel, &progress),
        Workload::MemoryLatencySweep => {
            run_memory_latency_sweep(&config, limits, &cancel, &progress)
        }
        Workload::GpuVectorAdd => run_gpu_vector_add(&config, &cancel, &progress),
        Workload::GpuTransfer => run_gpu_transfer(&config, &cancel, &progress),
    };
    result.duration_ms = started.elapsed().as_millis() as u64;
    result.cancelled = cancel.load(Ordering::Relaxed);
    set_progress(&progress, 100);
    result
}

fn cpu_work(workload: Workload, deadline: Instant, cancel: &AtomicBool, seed: u64) -> u64 {
    use sha2::{Digest, Sha256};

    let mut operations = 0u64;
    let mut x = seed | 1;
    let mut float = 1.0f64;
    let hash_buffer = [0x5au8; 64];
    let mut sha = Sha256::new();
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        for _ in 0..2048 {
            match workload {
                Workload::CpuInteger => {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    x = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
                }
                Workload::CpuFloat => {
                    float = (float * 1.000_000_1 + 0.5).sqrt();
                }
                Workload::CpuFnv1a => {
                    // FNV-1a is a fast non-cryptographic hash, not a
                    // cryptographic digest.
                    let mut hash = 0xcbf2_9ce4_8422_2325u64;
                    for byte in hash_buffer {
                        hash ^= byte as u64;
                        hash = hash.wrapping_mul(0x100_0000_01b3);
                    }
                    x ^= hash;
                }
                Workload::CpuSha256 => {
                    sha.update(hash_buffer);
                }
                _ => break,
            }
            operations += 1;
        }
    }
    black_box(x);
    black_box(float);
    black_box(sha.finalize());
    operations
}

fn run_cpu(
    config: &BenchmarkConfig,
    cancel: &Arc<AtomicBool>,
    progress: &Arc<AtomicU8>,
) -> BenchmarkResult {
    let deadline = Instant::now() + config.duration;
    let started = Instant::now();
    let mut handles = Vec::new();
    for thread_index in 0..config.threads {
        let workload = config.workload;
        let cancel = Arc::clone(cancel);
        let progress = Arc::clone(progress);
        let duration = config.duration;
        handles.push(std::thread::spawn(move || {
            let local_deadline = Instant::now() + duration;
            let operations = cpu_work(
                workload,
                local_deadline,
                &cancel,
                0x9e37_79b9_7f4a_7c15 ^ thread_index as u64,
            );
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            set_progress(&progress, (elapsed / duration.as_secs_f64() * 100.0) as u8);
            operations
        }));
    }
    let operations: u64 = handles
        .into_iter()
        .filter_map(|handle| handle.join().ok())
        .sum();
    let elapsed = started.elapsed().as_secs_f64().max(0.001);
    let mut result = BenchmarkResult::empty(config.workload, config.threads);
    result.operations = operations;
    result.operation_unit = if matches!(config.workload, Workload::CpuFnv1a | Workload::CpuSha256) {
        "blocks".to_string()
    } else {
        "ops".to_string()
    };
    result.bytes = matches!(config.workload, Workload::CpuFnv1a | Workload::CpuSha256)
        .then_some(operations * 64);
    result.throughput_ops_per_sec = Some(operations as f64 / elapsed);
    result.throughput_bytes_per_sec = result.bytes.map(|bytes| bytes as f64 / elapsed);
    result.workload_parameters = Some(format!(
        "threads={}; algorithm={}; block_bytes=64; methodology=wall_clock_throughput",
        config.threads,
        config.workload.as_str()
    ));
    result.notes.push(
        "Synthetic workload; results are only comparable within the same build and parameters."
            .to_string(),
    );
    let _ = deadline;
    result
}

/// Available bytes for the filesystem containing `path`, from the system's
/// mounted filesystems (longest mount point wins). No privileged call.
fn available_space(path: &Path) -> Option<u64> {
    let canonical = std::fs::canonicalize(path).ok()?;
    let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
    let mut best: Option<(usize, u64)> = None;
    for disk in &disks {
        let mount = disk.mount_point();
        if canonical.starts_with(mount) {
            let length = mount.as_os_str().len();
            if best.is_none_or(|(best_length, _)| length > best_length) {
                best = Some((length, disk.available_space()));
            }
        }
    }
    best.map(|(_, available)| available)
}

/// Owns a uniquely created benchmark file and deletes exactly that file.
struct BenchmarkFile {
    path: PathBuf,
    file: File,
}

impl BenchmarkFile {
    fn create(
        directory: &Path,
        size: u64,
        limits: &BenchmarkLimits,
        direct: bool,
    ) -> Result<Self, String> {
        if !directory.is_dir() {
            return Err("destination must be an existing directory".to_string());
        }
        if directory.starts_with("/dev") {
            return Err("raw device paths are not allowed".to_string());
        }
        let available = available_space(directory)
            .ok_or_else(|| "cannot determine free space for the destination".to_string())?;
        let size = size.min(limits.max_storage_file_bytes);
        if available < size.saturating_mul(10).max(64 * 1024 * 1024) {
            return Err(format!(
                "not enough free space: need at least {}, available {}",
                crate::model::Unit::Bytes.format((size * 10) as f64),
                crate::model::Unit::Bytes.format(available as f64)
            ));
        }
        let unique = format!(
            "hardwarescope-bench-{}-{}.tmp",
            std::process::id(),
            unix_millis()
        );
        let path = directory.join(unique);
        let mut options = OpenOptions::new();
        options.write(true).read(true).create_new(true);
        if direct {
            // Explicit O_DIRECT; unsupported filesystems surface their error.
            options.custom_flags(libc::O_DIRECT);
        }
        let file = options
            .open(&path)
            .map_err(|error| format!("cannot create benchmark file: {error}"))?;
        Ok(Self { path, file })
    }

    fn file(&mut self) -> &mut File {
        &mut self.file
    }

    #[cfg(test)]
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for BenchmarkFile {
    fn drop(&mut self) {
        // Remove the path only if it still names the file this run created.
        // If it was moved or replaced, the replacement is left untouched.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let owned = self
                .file
                .metadata()
                .ok()
                .map(|meta| (meta.dev(), meta.ino()));
            let current = std::fs::symlink_metadata(&self.path)
                .ok()
                .map(|meta| (meta.dev(), meta.ino()));
            if owned.is_some() && owned == current {
                let _ = std::fs::remove_file(&self.path);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn run_storage(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::StorageSequential, 1);
    let Some(directory) = config.storage_dir.as_deref() else {
        result.error = Some("no destination directory selected".to_string());
        return result;
    };
    let direct = config.direct_io;
    let mut size = config.storage_file_bytes.min(limits.max_storage_file_bytes);
    if direct {
        size = (size / DEFAULT_ALIGNMENT as u64).max(1) * DEFAULT_ALIGNMENT as u64;
    }
    let mut guard = match BenchmarkFile::create(directory, size, limits, direct) {
        Ok(value) => value,
        Err(error) => {
            result.error = Some(error);
            return result;
        }
    };
    let file = guard.file();
    result.workload_parameters = Some(format!(
        "file_bytes={size}; direct_io={direct}; block_bytes=1048576; sync_policy=write_sync"
    ));
    result.notes.push(format!(
        "Working set {}; {} reads may be served from the page cache.",
        crate::model::Unit::Bytes.format(size as f64),
        if direct {
            "direct (O_DIRECT)"
        } else {
            "buffered"
        }
    ));
    result.notes.push(
        "Writes are synchronized before measuring; only the created file is removed.".to_string(),
    );

    const BLOCK: usize = 1024 * 1024;
    let aligned_write = if direct {
        match AlignedBuffer::new(BLOCK, DEFAULT_ALIGNMENT) {
            Ok(buffer) => Some(buffer),
            Err(error) => {
                result.error = Some(error);
                return result;
            }
        }
    } else {
        None
    };
    let plain_write = vec![0xa5u8; BLOCK];
    let write_started = Instant::now();
    let mut written = 0u64;
    while written < size {
        if cancel.load(Ordering::Relaxed) {
            return result;
        }
        let chunk = (size - written).min(BLOCK as u64) as usize;
        let data: &[u8] = match &aligned_write {
            Some(buffer) => &buffer.as_slice()[..chunk],
            None => &plain_write[..chunk],
        };
        if let Err(error) = file.write_all(data) {
            result.error = Some(format!("write failed: {error}"));
            return result;
        }
        written += chunk as u64;
        set_progress(progress, (written as f64 / size as f64 * 40.0) as u8);
    }
    if let Err(error) = file.sync_all() {
        result.error = Some(format!("synchronization failed: {error}"));
        return result;
    }
    let write_seconds = write_started.elapsed().as_secs_f64().max(0.001);
    result.bytes = Some(written);
    result.throughput_bytes_per_sec = Some(written as f64 / write_seconds);
    result.operations = written;

    if cancel.load(Ordering::Relaxed) {
        return result;
    }
    if let Err(error) = file.seek(SeekFrom::Start(0)) {
        result.error = Some(format!("seek failed: {error}"));
        return result;
    }
    let read_started = Instant::now();
    let mut read = 0u64;
    let mut aligned_read = if direct {
        match AlignedBuffer::new(BLOCK, DEFAULT_ALIGNMENT) {
            Ok(buffer) => Some(buffer),
            Err(error) => {
                result.error = Some(error);
                return result;
            }
        }
    } else {
        None
    };
    let mut plain_read = vec![0u8; BLOCK];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return result;
        }
        let buffer: &mut [u8] = match &mut aligned_read {
            Some(aligned) => aligned.as_mut_slice(),
            None => &mut plain_read,
        };
        match file.read(buffer) {
            Ok(0) => break,
            Ok(count) => {
                read += count as u64;
                black_box(&buffer[..count]);
                set_progress(progress, 40 + (read as f64 / size as f64 * 60.0) as u8);
            }
            Err(error) => {
                result.error = Some(format!("read failed: {error}"));
                return result;
            }
        }
    }
    let read_seconds = read_started.elapsed().as_secs_f64().max(0.001);
    result.notes.push(format!(
        "Sequential read: {} at {}",
        crate::model::Unit::Bytes.format(read as f64),
        crate::model::Unit::BytesPerSecond.format(read as f64 / read_seconds)
    ));
    drop(guard);
    result
}

fn ensure_memory_budget(required: u64, limits: &BenchmarkLimits) -> Result<(), String> {
    ensure_memory_budget_with(required, limits, available_memory())
}

fn ensure_memory_budget_with(
    required: u64,
    limits: &BenchmarkLimits,
    available: Option<u64>,
) -> Result<(), String> {
    if required > limits.max_memory_bytes {
        return Err(format!(
            "requested {} exceeds the {} benchmark memory limit",
            crate::model::Unit::Bytes.format(required as f64),
            crate::model::Unit::Bytes.format(limits.max_memory_bytes as f64)
        ));
    }
    let available = available
        .ok_or_else(|| "cannot determine available memory; refusing to allocate".to_string())?;
    if required > available / 2 {
        return Err(format!(
            "requested {} is too large for {} available memory",
            crate::model::Unit::Bytes.format(required as f64),
            crate::model::Unit::Bytes.format(available as f64)
        ));
    }
    Ok(())
}

fn allocate_bytes(size: usize, fill: u8) -> Result<Vec<u8>, String> {
    let mut buffer: Vec<u8> = Vec::new();
    buffer
        .try_reserve_exact(size)
        .map_err(|_| "memory allocation failed".to_string())?;
    buffer.resize(size, fill);
    Ok(buffer)
}

fn allocate_usize(size: usize) -> Result<Vec<usize>, String> {
    let mut buffer: Vec<usize> = Vec::new();
    buffer
        .try_reserve_exact(size)
        .map_err(|_| "memory allocation failed".to_string())?;
    buffer.resize(size, 0);
    Ok(buffer)
}

/// Deterministic synthetic input for compression benchmarks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionProfile {
    /// Repetitive structured records.
    Structured,
    /// Almost entirely repeating text.
    HighlyCompressible,
    /// Incompressible pseudorandom bytes.
    Pseudorandom,
}

impl CompressionProfile {
    pub const ALL: [Self; 3] = [
        Self::Structured,
        Self::HighlyCompressible,
        Self::Pseudorandom,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Self::Structured => "structured",
            Self::HighlyCompressible => "highly_compressible",
            Self::Pseudorandom => "pseudorandom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Structured => "Structured records",
            Self::HighlyCompressible => "Highly compressible",
            Self::Pseudorandom => "Pseudorandom",
        }
    }
}

/// Build a deterministic synthetic dataset. Never reads user files.
pub fn synthetic_dataset(size: usize, profile: CompressionProfile) -> Vec<u8> {
    let mut data = Vec::with_capacity(size);
    let mut state = 0x243f_6a88_85a3_08d3u64;
    let mut record = 0u64;
    while data.len() < size {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        match profile {
            CompressionProfile::Structured => {
                let line = format!(
                    "{{\"record\":{record},\"state\":{state:016x},\"kind\":\"synthetic\",\"payload\":[1,2,3,4,5]}}\n"
                );
                data.extend_from_slice(line.as_bytes());
            }
            CompressionProfile::HighlyCompressible => {
                data.extend_from_slice(b"HardwareScope synthetic compression input; ");
            }
            CompressionProfile::Pseudorandom => {
                data.extend_from_slice(&state.to_le_bytes());
            }
        }
        record += 1;
    }
    data.truncate(size);
    data
}

const COMPRESSION_INPUT_BYTES: usize = 4 * 1024 * 1024;

fn run_compression(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::CompressionZstd, 1);
    let profile = CompressionProfile::Structured;
    // input + compressed (worst case slightly larger) + decompressed copy,
    // with a small fixed overhead for the codec.
    let size = (((limits.max_memory_bytes.saturating_sub(128 * 1024)) / 3)
        .min(COMPRESSION_INPUT_BYTES as u64) as usize)
        .max(64 * 1024);
    let required = size as u64 * 3 + 128 * 1024;
    if let Err(error) = ensure_memory_budget(required, limits) {
        result.error = Some(error);
        return result;
    }
    let input = synthetic_dataset(size, profile);
    let level = 3;
    let deadline = Instant::now() + config.duration;
    let mut input_bytes = 0u64;
    let mut compressed_bytes = 0u64;
    let mut decompressed_bytes = 0u64;
    let mut decompression_seconds = 0.0f64;
    let mut iterations = 0u64;
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        let compressed = match zstd::bulk::compress(&input, level) {
            Ok(value) => value,
            Err(error) => {
                result.error = Some(format!("compression failed: {error}"));
                return result;
            }
        };
        let started = Instant::now();
        let decompressed = match zstd::bulk::decompress(&compressed, input.len()) {
            Ok(value) => value,
            Err(error) => {
                result.error = Some(format!("decompression failed: {error}"));
                return result;
            }
        };
        decompression_seconds += started.elapsed().as_secs_f64();
        if decompressed != input {
            result.error = Some("decompressed data does not match the input".to_string());
            return result;
        }
        input_bytes += input.len() as u64;
        compressed_bytes += compressed.len() as u64;
        decompressed_bytes += decompressed.len() as u64;
        iterations += 1;
        set_progress(
            progress,
            (deadline
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
                / config.duration.as_secs_f64()
                * 100.0) as u8,
        );
    }
    let elapsed = config.duration.as_secs_f64().max(0.001);
    result.operations = iterations;
    result.operation_unit = "iterations".to_string();
    result.bytes = Some(input_bytes);
    result.throughput_bytes_per_sec = Some(input_bytes as f64 / elapsed);
    result.decompression_bytes_per_sec =
        (decompression_seconds > 0.0).then_some(decompressed_bytes as f64 / decompression_seconds);
    result.compression_ratio =
        (input_bytes > 0).then_some(compressed_bytes as f64 / input_bytes as f64);
    result.workload_version = 1;
    result.workload_parameters = Some(format!(
        "input_bytes={size}; level={level}; profile={}; algorithm=zstd",
        profile.slug()
    ));
    result.notes.push(format!(
        "Zstandard level {level}, {} input, profile {}; decompressed output is compared with the input every iteration.",
        crate::model::Unit::Bytes.format(size as f64),
        profile.slug()
    ));
    result.notes.push(
        "Synthetic data only; ratios and throughput depend on the dataset profile.".to_string(),
    );
    set_progress(progress, 100);
    result
}

#[cfg(not(feature = "gpu-compute"))]
fn run_gpu_vector_add(
    _config: &BenchmarkConfig,
    _cancel: &AtomicBool,
    _progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::GpuVectorAdd, 1);
    result.error = Some("this build was compiled without the gpu-compute feature".to_string());
    result.adapter_class = Some("unavailable".to_string());
    result.workload_parameters = Some("gpu-compute feature disabled".to_string());
    result
}

#[cfg(feature = "gpu-compute")]
fn run_gpu_vector_add(
    config: &BenchmarkConfig,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    use crate::gpu_compute::AdapterChoice;
    const ELEMENTS: usize = 4096;
    let mut result = BenchmarkResult::empty(Workload::GpuVectorAdd, 1);
    if cancel.load(Ordering::Relaxed) {
        return result;
    }
    let choice = if config.gpu_software {
        AdapterChoice::Software
    } else {
        AdapterChoice::Physical
    };
    match crate::gpu_compute::vector_add_on_cancellable(choice, ELEMENTS, cancel) {
        Ok(outcome) => {
            result.operations = ELEMENTS as u64;
            result.operation_unit = "elements".to_string();
            // Throughput covers the dispatch only; setup, shader creation and
            // readback are reported separately.
            result.throughput_ops_per_sec =
                Some(ELEMENTS as f64 / (outcome.kernel_ms / 1000.0).max(1e-6));
            result.workload_version = 2;
            result.adapter = Some(outcome.adapter.clone());
            result.adapter_class = Some(
                if outcome.software {
                    "software"
                } else {
                    "physical"
                }
                .to_string(),
            );
            result.workload_parameters = Some(format!(
                "elements={ELEMENTS}; requested_adapter={}; methodology=dispatch_only_throughput",
                if config.gpu_software {
                    "software"
                } else {
                    "physical"
                }
            ));
            result.notes.push(format!(
                "adapter {} ({}, software={})",
                outcome.adapter, outcome.backend, outcome.software
            ));
            result.notes.push(format!(
                "Phases: setup {:.3} ms, shader {:.3} ms, warm-up {:.3} ms, dispatch {:.3} ms, copy {:.3} ms, readback {:.3} ms, total {:.3} ms.",
                outcome.setup_ms,
                outcome.shader_ms,
                outcome.warm_up_ms,
                outcome.kernel_ms,
                outcome.copy_ms,
                outcome.readback_ms,
                outcome.elapsed_ms
            ));
            result.notes.push(
                "Output validated against the CPU reference. This is a correctness workload, not a gaming FPS or universal score."
                    .to_string(),
            );
            if outcome.software {
                result.notes.push(
                    "Software adapter: this does not represent physical GPU performance."
                        .to_string(),
                );
            }
        }
        Err(error) => result.error = Some(error),
    }
    set_progress(progress, 100);
    result
}

#[cfg(not(feature = "gpu-compute"))]
fn run_gpu_transfer(
    _config: &BenchmarkConfig,
    _cancel: &AtomicBool,
    _progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::GpuTransfer, 1);
    result.error = Some("this build was compiled without the gpu-compute feature".to_string());
    result.adapter_class = Some("unavailable".to_string());
    result.workload_parameters = Some("gpu-compute feature disabled".to_string());
    result
}

#[cfg(feature = "gpu-compute")]
fn run_gpu_transfer(
    _config: &BenchmarkConfig,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::GpuTransfer, 1);
    if cancel.load(Ordering::Relaxed) {
        return result;
    }
    match crate::gpu_compute::transfer_fixture_with(8 * 1024 * 1024, cancel) {
        Ok(outcome) => {
            result.operations = outcome.bytes;
            result.operation_unit = "bytes".to_string();
            result.bytes = Some(outcome.bytes);
            result.throughput_bytes_per_sec = Some(outcome.device_copy);
            result.workload_version = 1;
            result.adapter = Some(outcome.adapter.clone());
            result.adapter_class = Some("physical".to_string());
            result.workload_parameters = Some(format!(
                "bytes={}; adapter_class=physical; methodology=wall_clock_phases",
                outcome.bytes
            ));
            result
                .notes
                .push(format!("adapter {} ({})", outcome.adapter, outcome.backend));
            result.notes.push(format!(
                "Host to device {:.1} GiB/s, device to host {:.1} GiB/s, device copy {:.1} GiB/s. Wall-clock measurements, not a PCIe specification result.",
                outcome.host_to_device / (1024.0 * 1024.0 * 1024.0),
                outcome.device_to_host / (1024.0 * 1024.0 * 1024.0),
                outcome.device_copy / (1024.0 * 1024.0 * 1024.0)
            ));
        }
        Err(error) => result.error = Some(error),
    }
    set_progress(progress, 100);
    result
}

/// One point of a bounded cache/memory latency sweep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatencySweepPoint {
    pub working_set_bytes: u64,
    /// Both vectors (order and chase) allocated for this point.
    pub allocated_bytes: u64,
    pub latency_ns: f64,
    pub accesses: u64,
}

/// Working-set sizes for the latency sweep, from cache-sensitive to memory.
pub const LATENCY_SWEEP_SIZES: [usize; 5] = [
    64 * 1024,
    256 * 1024,
    1024 * 1024,
    4 * 1024 * 1024,
    16 * 1024 * 1024,
];

fn run_memory_read(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::MemoryRead, 1);
    let size = ((limits.max_memory_bytes).min(64 * 1024 * 1024) as usize).max(4096);
    if let Err(error) = ensure_memory_budget(size as u64, limits) {
        result.error = Some(error);
        return result;
    }
    let source = match allocate_bytes(size, 0x5a) {
        Ok(buffer) => buffer,
        Err(error) => {
            result.error = Some(error);
            return result;
        }
    };
    let deadline = Instant::now() + config.duration;
    let mut bytes = 0u64;
    let mut checksum = 0u64;
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        for byte in &source {
            checksum = checksum.wrapping_add(*byte as u64);
        }
        black_box(checksum);
        bytes += size as u64;
    }
    result.operations = bytes;
    result.operation_unit = "bytes".to_string();
    result.bytes = Some(bytes);
    result.throughput_bytes_per_sec = Some(bytes as f64 / config.duration.as_secs_f64().max(0.001));
    result.workload_parameters = Some(format!(
        "bytes={size}; pattern=sequential_read; methodology=wall_clock_throughput"
    ));
    result.notes.push(format!(
        "Sequential read of a {} buffer; cache-sensitive, not a DRAM bandwidth claim.",
        crate::model::Unit::Bytes.format(size as f64)
    ));
    set_progress(progress, 100);
    result
}

fn run_memory_write(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::MemoryWrite, 1);
    let size = ((limits.max_memory_bytes).min(64 * 1024 * 1024) as usize).max(4096);
    if let Err(error) = ensure_memory_budget(size as u64, limits) {
        result.error = Some(error);
        return result;
    }
    let mut destination = match allocate_bytes(size, 0) {
        Ok(buffer) => buffer,
        Err(error) => {
            result.error = Some(error);
            return result;
        }
    };
    let deadline = Instant::now() + config.duration;
    let mut bytes = 0u64;
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        for byte in destination.iter_mut() {
            *byte = 0xa5;
        }
        black_box(&destination);
        bytes += size as u64;
    }
    result.operations = bytes;
    result.operation_unit = "bytes".to_string();
    result.bytes = Some(bytes);
    result.throughput_bytes_per_sec = Some(bytes as f64 / config.duration.as_secs_f64().max(0.001));
    result.workload_parameters = Some(format!(
        "bytes={size}; pattern=sequential_write; methodology=wall_clock_throughput"
    ));
    result.notes.push(format!(
        "Sequential write of a {} buffer; cache-sensitive, not a DRAM bandwidth claim.",
        crate::model::Unit::Bytes.format(size as f64)
    ));
    set_progress(progress, 100);
    result
}

fn run_memory_latency_sweep(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::MemoryLatencySweep, 1);
    // Check the aggregate allocation of the largest point that can actually
    // run under the limit, not the nominal maximum.
    let maximum = (*LATENCY_SWEEP_SIZES.last().unwrap()).min(limits.max_memory_bytes as usize / 2);
    if maximum < 8 * 1024 {
        result.error = Some("memory limit is too small for a latency sweep".to_string());
        return result;
    }
    if let Err(error) = ensure_memory_budget((maximum * 2) as u64, limits) {
        result.error = Some(error);
        return result;
    }
    let per_point = config.duration / LATENCY_SWEEP_SIZES.len() as u32;
    let mut total_accesses = 0u64;
    for requested in LATENCY_SWEEP_SIZES {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let bytes = requested.min(limits.max_memory_bytes as usize / 2);
        if bytes < 8 * 1024
            || result
                .sweep
                .last()
                .is_some_and(|point| point.working_set_bytes == bytes as u64)
        {
            continue;
        }
        let entries = bytes / std::mem::size_of::<usize>();
        let mut order = match allocate_usize(entries) {
            Ok(buffer) => buffer,
            Err(error) => {
                result.error = Some(error);
                return result;
            }
        };
        for (index, value) in order.iter_mut().enumerate() {
            *value = index;
        }
        let mut state = 0x1234_5678_9abc_def0u64 ^ entries as u64;
        for index in (1..entries).rev() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let swap = (state as usize) % (index + 1);
            order.swap(index, swap);
        }
        let mut next = match allocate_usize(entries) {
            Ok(buffer) => buffer,
            Err(error) => {
                result.error = Some(error);
                return result;
            }
        };
        for index in 0..entries {
            next[order[index]] = order[(index + 1) % entries];
        }
        let deadline = Instant::now() + per_point;
        let mut cursor = order[0];
        let mut accesses = 0u64;
        let started = Instant::now();
        while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
            for _ in 0..4096 {
                cursor = next[cursor];
                accesses += 1;
            }
            black_box(cursor);
        }
        let elapsed = started.elapsed().as_secs_f64().max(0.000_001);
        if accesses > 0 {
            result.sweep.push(LatencySweepPoint {
                working_set_bytes: bytes as u64,
                allocated_bytes: (entries * std::mem::size_of::<usize>() * 2) as u64,
                latency_ns: elapsed * 1e9 / accesses as f64,
                accesses,
            });
            total_accesses += accesses;
        }
    }
    result.operations = total_accesses;
    result.operation_unit = "accesses".to_string();
    result.workload_version = 1;
    result.latency_ns = if result.sweep.is_empty() {
        None
    } else {
        Some(
            result
                .sweep
                .iter()
                .map(|point| point.latency_ns)
                .sum::<f64>()
                / result.sweep.len() as f64,
        )
    };
    result.workload_parameters = Some(format!(
        "working_sets={LATENCY_SWEEP_SIZES:?}; max_aggregate_bytes={}",
        maximum * 2
    ));
    result.notes.push(
        "Each point is a deterministic pointer chase over a bounded working set; cache-boundary claims are not made from these samples alone."
            .to_string(),
    );
    set_progress(progress, 100);
    result
}

/// Latency summary in nanoseconds from raw per-operation samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatencySummary {
    pub min: f64,
    pub mean: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
    pub samples: u64,
}

/// Nearest-rank percentiles. Samples are sorted in place.
pub fn summarize_latencies(samples: &mut [u64]) -> Option<LatencySummary> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    let at = |fraction: f64| -> f64 {
        let rank = ((samples.len() as f64 * fraction).ceil() as usize).clamp(1, samples.len()) - 1;
        samples[rank] as f64
    };
    let sum: u128 = samples.iter().map(|value| *value as u128).sum();
    Some(LatencySummary {
        min: samples[0] as f64,
        mean: sum as f64 / samples.len() as f64,
        p50: at(0.50),
        p95: at(0.95),
        p99: at(0.99),
        max: samples[samples.len() - 1] as f64,
        samples: samples.len() as u64,
    })
}

const RANDOM_BLOCK_BYTES: usize = 4096;
const MAX_LATENCY_SAMPLES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RandomMode {
    Read,
    Write,
    Mixed,
}

fn run_storage_random(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    run_storage_random_mode(config, limits, cancel, progress, RandomMode::Mixed)
}

fn run_storage_random_read(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    run_storage_random_mode(config, limits, cancel, progress, RandomMode::Read)
}

fn run_storage_random_write(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    run_storage_random_mode(config, limits, cancel, progress, RandomMode::Write)
}

fn run_storage_random_mode(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
    mode: RandomMode,
) -> BenchmarkResult {
    use std::os::unix::fs::FileExt as _;

    let workload = match mode {
        RandomMode::Read => Workload::StorageRandomRead,
        RandomMode::Write => Workload::StorageRandomWrite,
        RandomMode::Mixed => Workload::StorageRandom,
    };
    let mut result = BenchmarkResult::empty(workload, 1);
    let Some(directory) = config.storage_dir.as_deref() else {
        result.error = Some("no destination directory selected".to_string());
        return result;
    };
    let size = config
        .storage_file_bytes
        .min(limits.max_storage_file_bytes)
        .max(RANDOM_BLOCK_BYTES as u64 * 16);
    let mut guard = match BenchmarkFile::create(directory, size, limits, config.direct_io) {
        Ok(value) => value,
        Err(error) => {
            result.error = Some(error);
            return result;
        }
    };
    let file = guard.file();
    let fill = vec![0x3cu8; 1024 * 1024];
    let mut written = 0u64;
    while written < size {
        if cancel.load(Ordering::Relaxed) {
            return result;
        }
        let chunk = (size - written).min(fill.len() as u64) as usize;
        if let Err(error) = file.write_all(&fill[..chunk]) {
            result.error = Some(format!("initialization failed: {error}"));
            return result;
        }
        written += chunk as u64;
    }
    if let Err(error) = file.sync_all() {
        result.error = Some(format!("synchronization failed: {error}"));
        return result;
    }

    let blocks = (size / RANDOM_BLOCK_BYTES as u64).max(1);
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut aligned = if config.direct_io {
        match AlignedBuffer::new(RANDOM_BLOCK_BYTES, DEFAULT_ALIGNMENT) {
            Ok(buffer) => Some(buffer),
            Err(error) => {
                result.error = Some(error);
                return result;
            }
        }
    } else {
        None
    };
    let mut plain = vec![0u8; RANDOM_BLOCK_BYTES];
    let buffer: &mut [u8] = match &mut aligned {
        Some(aligned) => aligned.as_mut_slice(),
        None => &mut plain,
    };
    let mut latencies = Vec::with_capacity(4096);
    let mut operations = 0u64;
    let mut bytes = 0u64;
    // A write-only run may rewrite the owned file at most once.
    let write_budget = if mode == RandomMode::Write {
        size
    } else {
        u64::MAX
    };
    let mut written_volume = 0u64;
    let deadline = Instant::now() + config.duration;
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let offset = (state % blocks) * RANDOM_BLOCK_BYTES as u64;
        // Offsets provably stay inside the file this run owns.
        if offset + RANDOM_BLOCK_BYTES as u64 > size {
            result.error = Some("computed offset outside the owned file".to_string());
            return result;
        }
        let is_write = match mode {
            RandomMode::Read => false,
            RandomMode::Write => true,
            RandomMode::Mixed => operations % 4 == 3,
        };
        if is_write && written_volume + RANDOM_BLOCK_BYTES as u64 > write_budget {
            break;
        }
        let started = Instant::now();
        let outcome = if is_write {
            file.write_all_at(buffer, offset)
                .and_then(|()| file.sync_data())
        } else {
            file.read_exact_at(buffer, offset)
        };
        let elapsed = started.elapsed().as_nanos() as u64;
        if let Err(error) = outcome {
            result.error = Some(format!("random I/O failed: {error}"));
            return result;
        }
        if is_write {
            written_volume += RANDOM_BLOCK_BYTES as u64;
        }
        operations += 1;
        bytes += RANDOM_BLOCK_BYTES as u64;
        if latencies.len() < MAX_LATENCY_SAMPLES {
            latencies.push(elapsed);
        }
        set_progress(
            progress,
            (started.elapsed().as_secs_f64() / config.duration.as_secs_f64() * 100.0) as u8,
        );
    }
    // The workload must never change the owned file's size.
    if let Ok(metadata) = file.metadata()
        && metadata.len() != size
    {
        result.error = Some("random workload changed the owned file size".to_string());
        return result;
    }
    let elapsed = config.duration.as_secs_f64().max(0.001);
    result.operations = operations;
    result.operation_unit = "ops".to_string();
    result.bytes = Some(if mode == RandomMode::Write {
        written_volume
    } else {
        bytes
    });
    result.throughput_ops_per_sec = Some(operations as f64 / elapsed);
    result.throughput_bytes_per_sec = Some(bytes as f64 / elapsed);
    if let Some(summary) = summarize_latencies(&mut latencies) {
        result.latency_ns = Some(summary.mean);
        result.latency_min_ns = Some(summary.min);
        result.latency_p50_ns = Some(summary.p50);
        result.latency_p95_ns = Some(summary.p95);
        result.latency_p99_ns = Some(summary.p99);
        result.latency_max_ns = Some(summary.max);
        result.latency_samples = Some(summary.samples);
    }
    result.workload_parameters = Some(format!(
        "file_bytes={size}; direct_io={}; block_bytes=4096; mode={mode:?}; write_budget={write_budget}",
        config.direct_io
    ));
    result.notes.push(format!(
        "{} 4 KiB operations on a {} owned file, queue depth 1; {}.",
        match mode {
            RandomMode::Read => "Random read",
            RandomMode::Write => "Random write",
            RandomMode::Mixed => "Mixed read/write",
        },
        crate::model::Unit::Bytes.format(size as f64),
        if mode == RandomMode::Write {
            format!(
                "write budget {} (actual {})",
                crate::model::Unit::Bytes.format(write_budget as f64),
                crate::model::Unit::Bytes.format(written_volume as f64)
            )
        } else {
            "writes are synchronized in the mixed mode".to_string()
        }
    ));
    result.notes.push(
        "Latency includes system-call and filesystem overhead; not every operation reaches the physical device."
            .to_string(),
    );
    drop(guard);
    result
}

fn run_memory_copy(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::MemoryCopy, 1);
    // Two buffers exist at once, so half the budget is the working set.
    let size = ((limits.max_memory_bytes / 2).min(32 * 1024 * 1024) as usize).max(4096);
    if let Err(error) = ensure_memory_budget(size as u64 * 2, limits) {
        result.error = Some(error);
        return result;
    }
    let source = match allocate_bytes(size, 0x5a) {
        Ok(buffer) => buffer,
        Err(error) => {
            result.error = Some(error);
            return result;
        }
    };
    let mut destination = match allocate_bytes(size, 0) {
        Ok(buffer) => buffer,
        Err(error) => {
            result.error = Some(error);
            return result;
        }
    };
    let deadline = Instant::now() + config.duration;
    let mut copied = 0u64;
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        destination.copy_from_slice(&source);
        black_box(&destination);
        copied += size as u64;
    }
    let elapsed = config.duration.as_secs_f64().max(0.001);
    result.bytes = Some(copied);
    result.operations = copied;
    result.operation_unit = "bytes".to_string();
    result.throughput_bytes_per_sec = Some(copied as f64 / elapsed);
    result.workload_parameters = Some(format!(
        "bytes={size}; buffers=2; pattern=copy; methodology=wall_clock_throughput"
    ));
    result.notes.push(format!(
        "Working set {} (two buffers), cache-sensitive; this is not a DRAM bandwidth claim.",
        crate::model::Unit::Bytes.format((size * 2) as f64)
    ));
    set_progress(progress, 100);
    result
}

fn available_memory() -> Option<u64> {
    let contents = std::fs::read_to_string("/proc/meminfo").ok()?;
    contents.lines().find_map(|line| {
        line.strip_prefix("MemAvailable:")
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|value| value.parse::<u64>().ok())
            .map(|kib| kib * 1024)
    })
}

fn run_memory_latency(
    config: &BenchmarkConfig,
    limits: &BenchmarkLimits,
    cancel: &AtomicBool,
    progress: &AtomicU8,
) -> BenchmarkResult {
    let mut result = BenchmarkResult::empty(Workload::MemoryLatency, 1);
    let bytes = ((limits.max_memory_bytes / 2).min(16 * 1024 * 1024) as usize).max(8 * 1024);
    let entries = bytes / std::mem::size_of::<usize>();
    // The order vector and the pointer-chase vector both hold `entries`
    // elements; the nominal working set is only one of them.
    let total_allocated = (entries * std::mem::size_of::<usize>() * 2) as u64;
    if let Err(error) = ensure_memory_budget(total_allocated, limits) {
        result.error = Some(error);
        return result;
    }
    let mut order = match allocate_usize(entries) {
        Ok(buffer) => buffer,
        Err(error) => {
            result.error = Some(error);
            return result;
        }
    };
    for (index, value) in order.iter_mut().enumerate() {
        *value = index;
    }
    let mut state = 0x1234_5678_9abc_def0u64;
    for index in (1..entries).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let swap = (state as usize) % (index + 1);
        order.swap(index, swap);
    }
    let mut next = match allocate_usize(entries) {
        Ok(buffer) => buffer,
        Err(error) => {
            result.error = Some(error);
            return result;
        }
    };
    for index in 0..entries {
        next[order[index]] = order[(index + 1) % entries];
    }
    let deadline = Instant::now() + config.duration;
    let mut cursor = order[0];
    let mut accesses = 0u64;
    let started = Instant::now();
    while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
        for _ in 0..4096 {
            cursor = next[cursor];
            accesses += 1;
        }
        black_box(cursor);
    }
    let elapsed = started.elapsed().as_secs_f64().max(0.000_001);
    result.operations = accesses;
    result.operation_unit = "accesses".to_string();
    result.latency_ns = (accesses > 0).then_some(elapsed * 1e9 / accesses as f64);
    result.throughput_ops_per_sec = Some(accesses as f64 / elapsed);
    result.notes.push(format!(
        "Pointer chasing over a {} working set ({} allocated across two vectors); includes cache effects.",
        crate::model::Unit::Bytes.format(bytes as f64),
        crate::model::Unit::Bytes.format(total_allocated as f64)
    ));
    set_progress(progress, 100);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(config: BenchmarkConfig, limits: BenchmarkLimits) -> BenchmarkResult {
        run_benchmark(
            &config,
            &limits,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU8::new(0)),
        )
    }

    fn fast_limits() -> BenchmarkLimits {
        BenchmarkLimits {
            max_duration: Duration::from_millis(60),
            max_threads: 2,
            max_memory_bytes: 8 * 1024 * 1024,
            max_storage_file_bytes: 1024 * 1024,
        }
    }

    #[test]
    fn cpu_benchmark_produces_operations() {
        for workload in [
            Workload::CpuInteger,
            Workload::CpuFloat,
            Workload::CpuFnv1a,
            Workload::CpuSha256,
        ] {
            let result = run(
                BenchmarkConfig {
                    workload,
                    duration: Duration::from_millis(30),
                    ..Default::default()
                },
                fast_limits(),
            );
            assert!(result.error.is_none(), "{:?}", result.error);
            assert!(result.operations > 0, "{workload:?} produced no operations");
            assert!(result.throughput_ops_per_sec.unwrap() > 0.0);
            assert!(!result.cancelled);
        }
    }

    #[test]
    fn multi_thread_operations_are_summed_and_bounded() {
        let result = run(
            BenchmarkConfig {
                workload: Workload::CpuInteger,
                duration: Duration::from_millis(30),
                threads: 999,
                ..Default::default()
            },
            fast_limits(),
        );
        assert_eq!(result.threads, 2, "thread count must be clamped");
        assert!(result.operations > 0);
    }

    #[test]
    fn duration_is_clamped_by_limits() {
        let started = Instant::now();
        let result = run(
            BenchmarkConfig {
                workload: Workload::CpuInteger,
                duration: Duration::from_secs(3600),
                ..Default::default()
            },
            BenchmarkLimits {
                max_duration: Duration::from_millis(50),
                ..fast_limits()
            },
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(result.duration_ms < 5000);
    }

    #[test]
    fn pre_cancelled_benchmark_stops_quickly() {
        let cancel = Arc::new(AtomicBool::new(true));
        let started = Instant::now();
        let result = run_benchmark(
            &BenchmarkConfig {
                duration: Duration::from_secs(5),
                ..Default::default()
            },
            &fast_limits(),
            Arc::clone(&cancel),
            Arc::new(AtomicU8::new(0)),
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(result.cancelled);
    }

    #[test]
    fn memory_benchmarks_are_bounded() {
        let copy = run(
            BenchmarkConfig {
                workload: Workload::MemoryCopy,
                duration: Duration::from_millis(30),
                ..Default::default()
            },
            fast_limits(),
        );
        assert!(copy.error.is_none());
        assert!(copy.bytes.unwrap() > 0);

        let latency = run(
            BenchmarkConfig {
                workload: Workload::MemoryLatency,
                duration: Duration::from_millis(30),
                ..Default::default()
            },
            fast_limits(),
        );
        assert!(latency.latency_ns.unwrap() > 0.0);
        assert!(latency.operations > 0);
    }

    #[test]
    fn storage_benchmark_creates_and_removes_only_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let sentinel = dir.path().join("keep-me.txt");
        std::fs::write(&sentinel, b"do not delete").unwrap();
        let result = run(
            BenchmarkConfig {
                workload: Workload::StorageSequential,
                duration: Duration::from_millis(10),
                storage_dir: Some(dir.path().to_path_buf()),
                storage_file_bytes: 256 * 1024,
                ..Default::default()
            },
            fast_limits(),
        );
        assert!(result.error.is_none(), "{:?}", result.error);
        assert!(result.bytes.unwrap() > 0);
        assert!(sentinel.exists(), "unrelated files must be preserved");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("hardwarescope-bench-")
            })
            .collect();
        assert!(leftovers.is_empty(), "benchmark file was not cleaned up");
    }

    #[test]
    fn storage_rejects_raw_devices_and_missing_directories() {
        for directory in [PathBuf::from("/dev"), PathBuf::from("/definitely/not/here")] {
            let result = run(
                BenchmarkConfig {
                    workload: Workload::StorageSequential,
                    storage_dir: Some(directory),
                    ..Default::default()
                },
                fast_limits(),
            );
            assert!(result.error.is_some());
        }
    }

    #[test]
    fn storage_cancellation_still_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = Arc::new(AtomicBool::new(true));
        let result = run_benchmark(
            &BenchmarkConfig {
                workload: Workload::StorageSequential,
                storage_dir: Some(dir.path().to_path_buf()),
                storage_file_bytes: 256 * 1024,
                ..Default::default()
            },
            &fast_limits(),
            cancel,
            Arc::new(AtomicU8::new(0)),
        );
        assert!(result.cancelled);
        let leftovers = std::fs::read_dir(dir.path()).unwrap().flatten().count();
        assert_eq!(leftovers, 0, "cancelled benchmark left files behind");
    }

    #[test]
    fn synthetic_compression_datasets_are_deterministic_and_distinct() {
        let first = synthetic_dataset(4096, CompressionProfile::Structured);
        let again = synthetic_dataset(4096, CompressionProfile::Structured);
        assert_eq!(first, again);
        assert_eq!(first.len(), 4096);
        let compressible = synthetic_dataset(4096, CompressionProfile::HighlyCompressible);
        let random = synthetic_dataset(4096, CompressionProfile::Pseudorandom);
        // Compressibility differs in the expected direction.
        assert!(
            zstd::bulk::compress(&compressible, 3).unwrap().len()
                < zstd::bulk::compress(&random, 3).unwrap().len()
        );
        assert_ne!(first, random);
        assert_eq!(CompressionProfile::ALL.len(), 3);
    }

    #[test]
    fn gpu_workloads_are_available_only_with_the_optional_feature() {
        for workload in [Workload::GpuVectorAdd, Workload::GpuTransfer] {
            let result = run(
                BenchmarkConfig {
                    workload,
                    ..Default::default()
                },
                fast_limits(),
            );
            #[cfg(not(feature = "gpu-compute"))]
            {
                assert!(
                    result
                        .error
                        .as_deref()
                        .unwrap_or("")
                        .contains("gpu-compute"),
                    "{workload:?}: {:?}",
                    result.error
                );
            }
            #[cfg(feature = "gpu-compute")]
            {
                assert!(result.error.is_none(), "{workload:?}: {:?}", result.error);
                assert!(!result.notes.is_empty());
                assert!(result.adapter.is_some());
                assert!(matches!(
                    result.adapter_class.as_deref(),
                    Some("software" | "physical")
                ));
                assert!(result.workload_parameters.is_some());
            }
            #[cfg(not(feature = "gpu-compute"))]
            {
                assert_eq!(result.adapter_class.as_deref(), Some("unavailable"));
                assert!(result.workload_parameters.is_some());
            }
        }
    }

    #[test]
    fn compression_workload_round_trips_and_reports_units() {
        let result = run(
            BenchmarkConfig {
                workload: Workload::CompressionZstd,
                duration: Duration::from_millis(25),
                ..Default::default()
            },
            fast_limits(),
        );
        assert!(result.error.is_none(), "{:?}", result.error);
        assert!(result.bytes.unwrap() > 0);
        assert!(result.compression_ratio.unwrap() > 0.0);
        assert!(result.decompression_bytes_per_sec.unwrap() > 0.0);
        assert!(result.throughput_bytes_per_sec.unwrap() > 0.0);
        assert_eq!(result.workload_version, 1);
    }

    #[test]
    fn direct_storage_mode_is_explicit_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let result = run(
            BenchmarkConfig {
                workload: Workload::StorageSequential,
                storage_dir: Some(dir.path().to_path_buf()),
                storage_file_bytes: 128 * 1024,
                direct_io: true,
                ..Default::default()
            },
            fast_limits(),
        );
        match &result.error {
            Some(error) => {
                // Unsupported filesystems must report the exact failure, never
                // silently fall back to buffered I/O.
                let lower = error.to_lowercase();
                assert!(
                    lower.contains("invalid argument")
                        || lower.contains("not supported")
                        || lower.contains("direct"),
                    "unexpected direct I/O error: {error}"
                );
            }
            None => {
                assert!(result.bytes.unwrap() > 0);
                assert!(result.notes.iter().any(|note| note.contains("O_DIRECT")));
            }
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn memory_read_write_and_latency_sweep_are_bounded() {
        for workload in [Workload::MemoryRead, Workload::MemoryWrite] {
            let result = run(
                BenchmarkConfig {
                    workload,
                    duration: Duration::from_millis(20),
                    ..Default::default()
                },
                fast_limits(),
            );
            assert!(result.error.is_none(), "{workload:?}: {:?}", result.error);
            assert!(result.bytes.unwrap() > 0);
            assert!(result.throughput_bytes_per_sec.unwrap() > 0.0);
        }
        let sweep = run(
            BenchmarkConfig {
                workload: Workload::MemoryLatencySweep,
                duration: Duration::from_millis(60),
                ..Default::default()
            },
            fast_limits(),
        );
        assert!(sweep.error.is_none(), "{:?}", sweep.error);
        assert!(sweep.sweep.len() >= 3, "{:?}", sweep.sweep);
        assert!(
            sweep
                .sweep
                .windows(2)
                .all(|pair| pair[0].working_set_bytes < pair[1].working_set_bytes)
        );
        for point in &sweep.sweep {
            assert!(point.latency_ns > 0.0);
            assert!(point.accesses > 0);
            assert_eq!(point.allocated_bytes, point.working_set_bytes * 2);
        }
        // Aggregate allocation is refused when even one point cannot fit.
        let tiny = BenchmarkLimits {
            max_memory_bytes: 1024,
            ..fast_limits()
        };
        let refused = run(
            BenchmarkConfig {
                workload: Workload::MemoryLatencySweep,
                duration: Duration::from_millis(10),
                ..Default::default()
            },
            tiny,
        );
        assert!(refused.error.is_some());
    }

    #[test]
    fn every_workload_reports_configuration_parameters() {
        for workload in [
            Workload::CpuInteger,
            Workload::MemoryRead,
            Workload::MemoryWrite,
            Workload::MemoryCopy,
            Workload::MemoryLatencySweep,
            Workload::CompressionZstd,
        ] {
            let result = run(
                BenchmarkConfig {
                    workload,
                    duration: Duration::from_millis(15),
                    ..Default::default()
                },
                fast_limits(),
            );
            assert!(result.error.is_none(), "{workload:?}: {:?}", result.error);
            let parameters = result.workload_parameters.expect("parameters");
            assert!(!parameters.is_empty(), "{workload:?}");
        }
        let dir = tempfile::tempdir().unwrap();
        for workload in [
            Workload::StorageSequential,
            Workload::StorageRandom,
            Workload::StorageRandomRead,
            Workload::StorageRandomWrite,
        ] {
            let result = run(
                BenchmarkConfig {
                    workload,
                    duration: Duration::from_millis(20),
                    storage_dir: Some(dir.path().to_path_buf()),
                    storage_file_bytes: 128 * 1024,
                    ..Default::default()
                },
                fast_limits(),
            );
            assert!(result.error.is_none(), "{workload:?}: {:?}", result.error);
            let parameters = result.workload_parameters.unwrap();
            assert!(
                parameters.contains("file_bytes="),
                "{workload:?}: {parameters}"
            );
        }
    }

    #[test]
    fn repeated_runs_report_variability_and_warm_up_is_untimed() {
        let result = run(
            BenchmarkConfig {
                workload: Workload::CpuInteger,
                duration: Duration::from_millis(10),
                repeats: 3,
                warm_up: true,
                ..Default::default()
            },
            fast_limits(),
        );
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(result.repeat_count, Some(3));
        let stddev = result.throughput_stddev.expect("stddev");
        assert!(stddev >= 0.0);
        let min = result.throughput_min.unwrap();
        let max = result.throughput_max.unwrap();
        assert!(min <= max);
        let mean = result.throughput_ops_per_sec.unwrap();
        assert!(mean >= min && mean <= max);
        assert!(result.throughput_cv.is_some());
        assert!(
            result
                .notes
                .iter()
                .any(|note| note.contains("after warm-up")),
            "{:?}",
            result.notes
        );

        // Defaults preserve the previous single-run behavior.
        let single = run(
            BenchmarkConfig {
                workload: Workload::CpuInteger,
                duration: Duration::from_millis(10),
                ..Default::default()
            },
            fast_limits(),
        );
        assert_eq!(single.repeat_count, Some(1));
        assert_eq!(single.throughput_stddev, Some(0.0));
    }

    #[test]
    fn latency_summary_uses_nearest_rank() {
        let mut samples: Vec<u64> = (1..=100).collect();
        let summary = summarize_latencies(&mut samples).unwrap();
        assert_eq!(summary.min, 1.0);
        assert_eq!(summary.max, 100.0);
        assert_eq!(summary.p50, 50.0);
        assert_eq!(summary.p95, 95.0);
        assert_eq!(summary.p99, 99.0);
        assert_eq!(summary.samples, 100);
        assert!(summarize_latencies(&mut []).is_none());
    }

    #[test]
    fn random_storage_workload_is_bounded_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let result = run(
            BenchmarkConfig {
                workload: Workload::StorageRandom,
                duration: Duration::from_millis(40),
                storage_dir: Some(dir.path().to_path_buf()),
                storage_file_bytes: 256 * 1024,
                ..Default::default()
            },
            fast_limits(),
        );
        assert!(result.error.is_none(), "{:?}", result.error);
        assert!(result.operations > 0);
        assert!(result.latency_p95_ns.unwrap() > 0.0);
        assert!(result.latency_p99_ns.unwrap() >= result.latency_p95_ns.unwrap());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn separated_random_read_and_write_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        for workload in [Workload::StorageRandomRead, Workload::StorageRandomWrite] {
            let result = run(
                BenchmarkConfig {
                    workload,
                    duration: Duration::from_millis(40),
                    storage_dir: Some(dir.path().to_path_buf()),
                    storage_file_bytes: 256 * 1024,
                    ..Default::default()
                },
                fast_limits(),
            );
            assert!(result.error.is_none(), "{workload:?}: {:?}", result.error);
            assert!(result.operations > 0);
            assert!(result.latency_p95_ns.unwrap() > 0.0);
            assert!(result.latency_p99_ns.unwrap() >= result.latency_p95_ns.unwrap());
            if workload == Workload::StorageRandomWrite {
                assert!(
                    result.bytes.unwrap() <= 256 * 1024,
                    "write volume must stay within the owned file budget"
                );
            }
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn existing_file_names_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        // create_new is used; an existing benchmark-looking file is untouched.
        let existing = dir.path().join("hardwarescope-bench-existing.tmp");
        std::fs::write(&existing, b"precious").unwrap();
        let result = run(
            BenchmarkConfig {
                workload: Workload::StorageSequential,
                storage_dir: Some(dir.path().to_path_buf()),
                storage_file_bytes: 4096,
                ..Default::default()
            },
            fast_limits(),
        );
        assert!(result.error.is_none());
        assert_eq!(std::fs::read(&existing).unwrap(), b"precious");
    }

    #[test]
    fn cleanup_never_removes_a_replacement_file() {
        let dir = tempfile::tempdir().unwrap();
        let guard = BenchmarkFile::create(dir.path(), 4096, &fast_limits(), false).unwrap();
        let path = guard.path().to_path_buf();
        let moved = dir.path().join("moved-original");
        std::fs::rename(&path, &moved).unwrap();
        std::fs::write(&path, b"replacement owned by someone else").unwrap();
        drop(guard);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"replacement owned by someone else",
            "cleanup must not follow a substituted pathname"
        );
        assert!(moved.exists());
    }

    #[test]
    fn aggregate_memory_budget_is_enforced_before_allocation() {
        let tight = BenchmarkLimits {
            max_memory_bytes: 1024 * 1024,
            ..fast_limits()
        };
        for workload in [Workload::MemoryCopy, Workload::MemoryLatency] {
            let result = run(
                BenchmarkConfig {
                    workload,
                    duration: Duration::from_millis(10),
                    ..Default::default()
                },
                tight,
            );
            assert!(result.error.is_none(), "{workload:?}: {:?}", result.error);
        }
        let impossible = BenchmarkLimits {
            max_memory_bytes: 1,
            ..fast_limits()
        };
        for workload in [Workload::MemoryCopy, Workload::MemoryLatency] {
            let result = run(
                BenchmarkConfig {
                    workload,
                    duration: Duration::from_millis(10),
                    ..Default::default()
                },
                impossible,
            );
            assert!(
                result.error.is_some(),
                "{workload:?} must refuse to allocate"
            );
        }
    }

    #[test]
    fn memory_budget_requires_available_information() {
        let limits = fast_limits();
        assert!(ensure_memory_budget_with(1024, &limits, None).is_err());
        assert!(ensure_memory_budget_with(1024, &limits, Some(1024 * 1024)).is_ok());
        assert!(ensure_memory_budget_with(1024, &limits, Some(1024)).is_err());
        assert!(ensure_memory_budget_with(u64::MAX, &limits, Some(u64::MAX)).is_err());
    }

    #[test]
    fn failed_allocation_is_reported_not_panicked() {
        assert!(allocate_bytes(usize::MAX, 0).is_err());
        assert!(allocate_usize(usize::MAX / std::mem::size_of::<usize>()).is_err());
    }
}
