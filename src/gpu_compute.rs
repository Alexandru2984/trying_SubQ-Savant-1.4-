//! Optional, bounded GPU-compute correctness fixture.
//!
//! Adapter selection is explicit and restricted to a *software* Vulkan device
//! (lavapipe/llvmpipe). A runtime-suspended discrete GPU is never selected or
//! initialized. This is a correctness fixture, not a GPU performance claim.

use std::sync::mpsc;

use wgpu::util::DeviceExt as _;

pub struct ComputeOutcome {
    pub adapter: String,
    pub backend: String,
    pub software: bool,
    pub max_error: f32,
    /// Total wall time, including adapter/device setup and shader creation.
    pub elapsed_ms: f64,
    /// Adapter/device/buffer setup.
    pub setup_ms: f64,
    /// Shader module, pipeline, bind group and pass encoding.
    pub shader_ms: f64,
    /// One untimed dispatch before measurement.
    pub warm_up_ms: f64,
    /// Dispatch submission to completion (no copy).
    pub kernel_ms: f64,
    /// Copy-to-readback submission to completion.
    pub copy_ms: f64,
    /// Mapping and reading back the result buffer.
    pub readback_ms: f64,
}

const WORKGROUP: u32 = 64;

/// Hard deadline for every GPU synchronization or channel wait.
pub const GPU_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Map a poll result to an actionable error. Separated so the timeout and
/// device-failure paths can be tested without inducing a real driver fault.
fn poll_result(result: Result<wgpu::PollStatus, wgpu::PollError>) -> Result<(), String> {
    match result {
        Ok(_) => Ok(()),
        Err(wgpu::PollError::Timeout) => Err(format!(
            "GPU synchronization timed out after {} s",
            GPU_WAIT_TIMEOUT.as_secs()
        )),
        Err(error) => Err(format!("GPU synchronization failed: {error}")),
    }
}

/// Wait for GPU work with a deadline instead of indefinitely.
fn wait_bounded(device: &wgpu::Device) -> Result<(), String> {
    poll_result(device.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(GPU_WAIT_TIMEOUT),
    }))
}

/// Explicit adapter policy for development verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterChoice {
    /// lavapipe/llvmpipe only.
    Software,
    /// A physical Vulkan adapter, never NVIDIA.
    Physical,
}

fn is_software_adapter(info: &wgpu::AdapterInfo) -> bool {
    let name = info.name.to_ascii_lowercase();
    info.device_type == wgpu::DeviceType::Cpu
        || name.contains("llvmpipe")
        || name.contains("lavapipe")
}

fn is_physical_adapter(info: &wgpu::AdapterInfo) -> bool {
    let name = info.name.to_ascii_lowercase();
    info.device_type != wgpu::DeviceType::Cpu
        && !name.contains("nvidia")
        && !name.contains("llvmpipe")
        && !name.contains("lavapipe")
}

/// Run vector addition on the chosen adapter class, validated against the CPU.
pub fn vector_add_on(choice: AdapterChoice, size: usize) -> Result<ComputeOutcome, String> {
    let never = std::sync::atomic::AtomicBool::new(false);
    vector_add_on_cancellable(choice, size, &never)
}

/// Cancellable variant used by the benchmark engine.
pub fn vector_add_on_cancellable(
    choice: AdapterChoice,
    size: usize,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<ComputeOutcome, String> {
    match choice {
        AdapterChoice::Software => vector_add_with(size, is_software_adapter, cancel),
        AdapterChoice::Physical => vector_add_with(size, is_physical_adapter, cancel),
    }
}

/// Run vector addition on a software Vulkan adapter and compare with the CPU.
pub fn vector_add_fixture(size: usize) -> Result<ComputeOutcome, String> {
    let never = std::sync::atomic::AtomicBool::new(false);
    vector_add_with(size, is_software_adapter, &never)
}

/// Run on a real physical Vulkan adapter, explicitly excluding NVIDIA so a
/// runtime-suspended discrete GPU is never initialized. Correctness only; this
/// is not a performance score.
pub fn vector_add_physical_fixture(size: usize) -> Result<ComputeOutcome, String> {
    let never = std::sync::atomic::AtomicBool::new(false);
    vector_add_with(size, is_physical_adapter, &never)
}

fn vector_add_with(
    size: usize,
    select: impl Fn(&wgpu::AdapterInfo) -> bool,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<ComputeOutcome, String> {
    use std::sync::atomic::Ordering;
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled before GPU setup".to_string());
    }
    if size == 0 || size > 1 << 20 {
        return Err("vector size must be between 1 and 1048576".to_string());
    }
    let started = std::time::Instant::now();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        flags: wgpu::InstanceFlags::default(),
        memory_budget_thresholds: Default::default(),
        backend_options: Default::default(),
        display: None,
    });
    // Enumerating physical devices only queries properties; a device is
    // created exclusively on the selected software adapter below.
    let adapter = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|adapter| select(&adapter.get_info()))
        .ok_or_else(|| "no matching Vulkan adapter is available".to_string())?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("hardwarescope-gpu-fixture"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults(),
        ..Default::default()
    }))
    .map_err(|error| format!("device creation failed: {error}"))?;
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled after device creation".to_string());
    }

    let left: Vec<f32> = (0..size).map(|index| index as f32 * 0.5).collect();
    let right: Vec<f32> = (0..size).map(|index| 1.0 - index as f32 * 0.25).collect();
    let bytes = (size * std::mem::size_of::<f32>()) as u64;
    let to_bytes = |values: &[f32]| -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    };
    let storage =
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
    let buffer_left = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("left"),
        contents: &to_bytes(&left),
        usage: storage,
    });
    let buffer_right = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("right"),
        contents: &to_bytes(&right),
        usage: storage,
    });
    let buffer_output = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("output"),
        size: bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let buffer_readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let setup_ms = started.elapsed().as_secs_f64() * 1000.0;

    let shader_started = std::time::Instant::now();
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("vector-add"),
        source: wgpu::ShaderSource::Wgsl(include_str!("gpu_vector_add.wgsl").into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("vector-add"),
        layout: None,
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let layout = pipeline.get_bind_group_layout(0);
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("vector-add"),
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer_left.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: buffer_right.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: buffer_output.as_entire_binding(),
            },
        ],
    });
    let shader_ms = shader_started.elapsed().as_secs_f64() * 1000.0;

    let dispatch = |device: &wgpu::Device, queue: &wgpu::Queue| {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("vector-add"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("vector-add"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.dispatch_workgroups((size as u32).div_ceil(WORKGROUP), 1, 1);
        }
        queue.submit(Some(encoder.finish()));
    };

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled before warm-up".to_string());
    }
    // Warm-up: driver and pipeline caches are populated before measuring.
    let warm_up_started = std::time::Instant::now();
    dispatch(&device, &queue);
    wait_bounded(&device)?;
    let warm_up_ms = warm_up_started.elapsed().as_secs_f64() * 1000.0;

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled before dispatch".to_string());
    }
    let kernel_started = std::time::Instant::now();
    dispatch(&device, &queue);
    wait_bounded(&device)?;
    let kernel_ms = kernel_started.elapsed().as_secs_f64() * 1000.0;

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled before readback copy".to_string());
    }
    let copy_started = std::time::Instant::now();
    let mut copy_encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("readback-copy"),
    });
    copy_encoder.copy_buffer_to_buffer(&buffer_output, 0, &buffer_readback, 0, bytes);
    queue.submit(Some(copy_encoder.finish()));
    wait_bounded(&device)?;
    let copy_ms = copy_started.elapsed().as_secs_f64() * 1000.0;

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled before readback".to_string());
    }
    let readback_started = std::time::Instant::now();
    let slice = buffer_readback.slice(..);
    let (sender, receiver) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    wait_bounded(&device)?;
    receiver
        .recv_timeout(GPU_WAIT_TIMEOUT)
        .map_err(|error| format!("GPU readback did not complete: {error}"))?
        .map_err(|error| format!("map failed: {error}"))?;
    let mapped = slice
        .get_mapped_range()
        .map_err(|error| format!("mapped range unavailable: {error}"))?;
    let output: Vec<f32> = mapped
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect();
    drop(mapped);
    buffer_readback.unmap();
    let readback_ms = readback_started.elapsed().as_secs_f64() * 1000.0;

    let max_error = validate_compute_output(&output, &left, &right)?;
    Ok(ComputeOutcome {
        adapter: info.name,
        backend: format!("{:?}", info.backend),
        software: info.device_type == wgpu::DeviceType::Cpu,
        max_error,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
        setup_ms,
        shader_ms,
        warm_up_ms,
        kernel_ms,
        copy_ms,
        readback_ms,
    })
}

/// Validate a compute readback against the CPU reference.
///
/// Rejects length mismatches, non-finite values (NaN/inf) and disagreement
/// beyond the documented tolerance.
pub fn validate_compute_output(output: &[f32], left: &[f32], right: &[f32]) -> Result<f32, String> {
    if output.len() != left.len() || output.len() != right.len() {
        return Err(format!(
            "GPU returned {} elements, expected {}",
            output.len(),
            left.len()
        ));
    }
    if output
        .iter()
        .chain(left.iter())
        .chain(right.iter())
        .any(|value| !value.is_finite())
    {
        return Err("GPU compute produced non-finite values".to_string());
    }
    let mut max_error = 0.0f32;
    for index in 0..output.len() {
        let expected = left[index] + right[index];
        max_error = max_error.max((output[index] - expected).abs());
    }
    if max_error > 1e-4 {
        return Err(format!(
            "GPU output differs from the CPU reference by {max_error}"
        ));
    }
    Ok(max_error)
}

/// Validate every transferred byte against the expected pattern.
pub fn verify_transfer(expected: &[u8], actual: &[u8]) -> Result<(), String> {
    if expected.len() != actual.len() {
        return Err(format!(
            "transfer length mismatch: expected {}, got {}",
            expected.len(),
            actual.len()
        ));
    }
    if let Some(index) = expected
        .iter()
        .zip(actual.iter())
        .position(|(expected, actual)| expected != actual)
    {
        return Err(format!(
            "transferred byte {index} differs: expected {:#04x}, got {:#04x}",
            expected[index], actual[index]
        ));
    }
    Ok(())
}

/// Deterministic, non-uniform payload so a copy that only moves part of the
/// buffer cannot pass a naive check.
pub fn transfer_pattern(bytes: usize) -> Vec<u8> {
    (0..bytes)
        .map(|index| ((index.wrapping_mul(31) ^ (index >> 3)).wrapping_add(7) & 0xff) as u8)
        .collect()
}

/// Bounded transfer measurements. These are wall-clock observations of the
/// API path, not a PCIe specification test: an integrated GPU shares memory
/// with the CPU.
pub struct TransferOutcome {
    pub adapter: String,
    pub backend: String,
    pub bytes: u64,
    /// Instance, adapter, device and buffer creation.
    pub setup_ms: f64,
    /// One complete untimed round.
    pub warm_up_ms: f64,
    /// Average per round: write + explicit submit + completion.
    pub host_to_device_ms: f64,
    /// Average per round: device buffer copy submit + completion.
    pub device_copy_ms: f64,
    /// Average per round: copy to staging, submit, map, wait, verify.
    pub device_to_host_ms: f64,
    /// Whole fixture including setup.
    pub total_ms: f64,
    pub host_to_device: f64,
    pub device_to_host: f64,
    pub device_copy: f64,
}

fn physical_adapter(instance: &wgpu::Instance) -> Option<wgpu::Adapter> {
    pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .into_iter()
        .find(|adapter| {
            let info = adapter.get_info();
            let name = info.name.to_ascii_lowercase();
            info.device_type != wgpu::DeviceType::Cpu
                && !name.contains("nvidia")
                && !name.contains("llvmpipe")
                && !name.contains("lavapipe")
        })
}

/// Measure transfer phases with explicit submission boundaries.
pub fn transfer_fixture(size: usize) -> Result<TransferOutcome, String> {
    let never = std::sync::atomic::AtomicBool::new(false);
    transfer_fixture_with(size, &never)
}

/// Cancellable transfer measurement. Cancellation is checked between phases
/// and rounds; a single GPU wait is still bounded by its deadline.
pub fn transfer_fixture_with(
    size: usize,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<TransferOutcome, String> {
    use std::sync::atomic::Ordering;

    let total_started = std::time::Instant::now();
    let bytes = ((size.clamp(4096, 64 * 1024 * 1024)) & !3) as u64;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        flags: wgpu::InstanceFlags::default(),
        memory_budget_thresholds: Default::default(),
        backend_options: Default::default(),
        display: None,
    });
    let adapter = physical_adapter(&instance)
        .ok_or_else(|| "no physical non-NVIDIA Vulkan adapter is available".to_string())?;
    let info = adapter.get_info();
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled before device creation".to_string());
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("hardwarescope-transfer-fixture"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults(),
        ..Default::default()
    }))
    .map_err(|error| format!("device creation failed: {error}"))?;

    let host = transfer_pattern(bytes as usize);
    let source = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("source"),
        size: bytes,
        usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let destination = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("destination"),
        size: bytes,
        usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("staging"),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let setup_ms = total_started.elapsed().as_secs_f64() * 1000.0;

    // One round is executed untimed so driver and pipeline setup do not leak
    // into the measured phases.
    let warm_up_started = std::time::Instant::now();
    run_transfer_round(
        &device,
        &queue,
        &source,
        &destination,
        &staging,
        &host,
        cancel,
    )?;
    let warm_up_ms = warm_up_started.elapsed().as_secs_f64() * 1000.0;

    const ROUNDS: usize = 3;
    let mut h2d = 0.0f64;
    let mut copy = 0.0f64;
    let mut d2h = 0.0f64;
    for _ in 0..ROUNDS {
        if cancel.load(Ordering::Relaxed) {
            return Err("cancelled during transfer rounds".to_string());
        }
        let (round_h2d, round_copy, round_d2h) = run_transfer_round(
            &device,
            &queue,
            &source,
            &destination,
            &staging,
            &host,
            cancel,
        )?;
        h2d += round_h2d;
        copy += round_copy;
        d2h += round_d2h;
    }
    let host_to_device_ms = h2d / ROUNDS as f64;
    let device_copy_ms = copy / ROUNDS as f64;
    let device_to_host_ms = d2h / ROUNDS as f64;
    let bytes_f = bytes as f64;
    Ok(TransferOutcome {
        adapter: info.name,
        backend: format!("{:?}", info.backend),
        bytes,
        setup_ms,
        warm_up_ms,
        host_to_device_ms,
        device_copy_ms,
        device_to_host_ms,
        total_ms: total_started.elapsed().as_secs_f64() * 1000.0,
        host_to_device: bytes_f / (host_to_device_ms / 1000.0).max(1e-9),
        device_copy: bytes_f / (device_copy_ms / 1000.0).max(1e-9),
        device_to_host: bytes_f / (device_to_host_ms / 1000.0).max(1e-9),
    })
}

/// One transfer round, returning (H2D ms, copy ms, D2H ms).
fn run_transfer_round(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    source: &wgpu::Buffer,
    destination: &wgpu::Buffer,
    staging: &wgpu::Buffer,
    host: &[u8],
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(f64, f64, f64), String> {
    use std::sync::atomic::Ordering;
    let bytes = host.len() as u64;

    let h2d_started = std::time::Instant::now();
    queue.write_buffer(source, 0, host);
    // Queue writes are deferred; an explicit empty submission makes the
    // completion time include the actual transfer.
    queue.submit(std::iter::empty());
    wait_bounded(device)?;
    let h2d_ms = h2d_started.elapsed().as_secs_f64() * 1000.0;

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled before device copy".to_string());
    }
    let copy_started = std::time::Instant::now();
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("copy"),
    });
    encoder.copy_buffer_to_buffer(source, 0, destination, 0, bytes);
    queue.submit(Some(encoder.finish()));
    wait_bounded(device)?;
    let copy_ms = copy_started.elapsed().as_secs_f64() * 1000.0;

    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled before readback".to_string());
    }
    let d2h_started = std::time::Instant::now();
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("readback"),
    });
    encoder.copy_buffer_to_buffer(destination, 0, staging, 0, bytes);
    queue.submit(Some(encoder.finish()));
    let slice = staging.slice(..);
    let (sender, receiver) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    wait_bounded(device)?;
    receiver
        .recv_timeout(GPU_WAIT_TIMEOUT)
        .map_err(|error| format!("GPU readback did not complete: {error}"))?
        .map_err(|error| format!("map failed: {error}"))?;
    let mapped = slice
        .get_mapped_range()
        .map_err(|error| format!("mapped range unavailable: {error}"))?;
    let verification = verify_transfer(host, &mapped);
    drop(mapped);
    staging.unmap();
    verification?;
    let d2h_ms = d2h_started.elapsed().as_secs_f64() * 1000.0;
    Ok((h2d_ms, copy_ms, d2h_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_vector_add_matches_the_cpu_reference() {
        // Mandatory where the software Vulkan adapter is installed (CI does).
        let outcome =
            vector_add_fixture(4096).expect("software Vulkan adapter (lavapipe) must be available");
        assert!(outcome.software, "only a software adapter is selected");
        assert!(outcome.max_error <= 1e-4);
        assert!(outcome.kernel_ms >= 0.0);
        eprintln!(
            "software GPU fixture: {} ({}) max_error={} setup={:.1} shader={:.1} warm-up={:.1} kernel={:.1} readback={:.1} total={:.1} ms",
            outcome.adapter,
            outcome.backend,
            outcome.max_error,
            outcome.setup_ms,
            outcome.shader_ms,
            outcome.warm_up_ms,
            outcome.kernel_ms,
            outcome.readback_ms,
            outcome.elapsed_ms
        );
    }

    fn software_adapter() -> wgpu::Adapter {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            flags: wgpu::InstanceFlags::default(),
            memory_budget_thresholds: Default::default(),
            backend_options: Default::default(),
            display: None,
        });
        pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
            .into_iter()
            .find(|adapter| {
                let info = adapter.get_info();
                let name = info.name.to_ascii_lowercase();
                info.device_type == wgpu::DeviceType::Cpu
                    || name.contains("llvmpipe")
                    || name.contains("lavapipe")
            })
            .expect("software Vulkan adapter")
    }

    #[test]
    fn poll_errors_are_actionable() {
        assert_eq!(poll_result(Ok(wgpu::PollStatus::QueueEmpty)), Ok(()));
        let timeout = poll_result(Err(wgpu::PollError::Timeout)).unwrap_err();
        assert!(timeout.contains("timed out"), "{timeout}");
        let failed = poll_result(Err(wgpu::PollError::CantWait)).unwrap_err();
        assert!(failed.contains("failed"), "{failed}");
    }

    #[test]
    fn destroyed_device_wait_returns_promptly() {
        let adapter = software_adapter();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("device-loss"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults(),
            ..Default::default()
        }))
        .expect("software device");
        let source = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let destination = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        encoder.copy_buffer_to_buffer(&source, 0, &destination, 0, 16);
        queue.submit(Some(encoder.finish()));
        // Force device loss before the synchronization.
        device.destroy();
        let started = std::time::Instant::now();
        // wgpu reports no error for an idle destroyed device; the required
        // property is a prompt bounded return. poll_errors_are_actionable
        // covers the timeout/device-failure mapping.
        let _outcome = wait_bounded(&device);
        assert!(
            started.elapsed() < GPU_WAIT_TIMEOUT,
            "the wait must return promptly, not at the deadline"
        );
    }

    #[test]
    fn validator_rejects_non_finite_and_mismatched_output() {
        let left = [1.0f32, 2.0];
        let right = [3.0f32, 4.0];
        assert_eq!(validate_compute_output(&[4.0, 6.0], &left, &right), Ok(0.0));
        assert!(validate_compute_output(&[f32::NAN, 6.0], &left, &right).is_err());
        assert!(validate_compute_output(&[f32::INFINITY, 6.0], &left, &right).is_err());
        assert!(validate_compute_output(&[4.0], &left, &right).is_err());
        assert!(validate_compute_output(&[4.0, 7.0], &left, &right).is_err());
    }

    #[test]
    #[ignore = "requires a physical non-NVIDIA Vulkan adapter"]
    fn vector_add_matches_cpu_on_a_physical_non_nvidia_adapter() {
        let outcome =
            vector_add_physical_fixture(4096).expect("physical non-NVIDIA Vulkan adapter required");
        assert!(!outcome.software, "a physical adapter was requested");
        assert!(!outcome.adapter.to_ascii_lowercase().contains("nvidia"));
        assert!(outcome.max_error <= 1e-4);
        eprintln!(
            "physical GPU fixture: {} ({}) max_error={} kernel={:.1} ms",
            outcome.adapter, outcome.backend, outcome.max_error, outcome.kernel_ms
        );
    }

    #[test]
    fn transfer_verification_rejects_corruption() {
        let expected = transfer_pattern(4096);
        assert!(
            expected.windows(2).any(|pair| pair[0] != pair[1]),
            "pattern must be non-uniform"
        );
        assert_eq!(verify_transfer(&expected, &expected), Ok(()));
        let mut corrupt = expected.clone();
        corrupt[123] ^= 0xff;
        assert!(verify_transfer(&expected, &corrupt).is_err());
        assert!(verify_transfer(&expected, &expected[..100]).is_err());
    }

    #[test]
    #[ignore = "requires a physical non-NVIDIA Vulkan adapter"]
    fn transfer_measurements_are_bounded_and_positive() {
        let outcome =
            transfer_fixture(8 * 1024 * 1024).expect("physical non-NVIDIA Vulkan adapter required");
        {
            assert!(!outcome.adapter.to_ascii_lowercase().contains("nvidia"));
            assert!(outcome.bytes >= 4096);
            assert!(outcome.host_to_device > 0.0);
            assert!(outcome.device_to_host > 0.0);
            assert!(outcome.device_copy > 0.0);
            eprintln!(
                "transfer fixture: {} ({}) {} bytes: H2D {:.1} GiB/s, D2H {:.1} GiB/s, copy {:.1} GiB/s",
                outcome.adapter,
                outcome.backend,
                outcome.bytes,
                outcome.host_to_device / (1024.0 * 1024.0 * 1024.0),
                outcome.device_to_host / (1024.0 * 1024.0 * 1024.0),
                outcome.device_copy / (1024.0 * 1024.0 * 1024.0)
            );
        }
    }

    #[test]
    fn invalid_sizes_are_rejected() {
        assert!(vector_add_fixture(0).is_err());
        assert!(vector_add_fixture((1 << 20) + 1).is_err());
    }
}
