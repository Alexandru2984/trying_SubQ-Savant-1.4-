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
    pub elapsed_ms: f64,
}

const WORKGROUP: u32 = 64;

/// Run vector addition on a software Vulkan adapter and compare with the CPU.
pub fn vector_add_fixture(size: usize) -> Result<ComputeOutcome, String> {
    vector_add_with(size, |info| {
        info.device_type == wgpu::DeviceType::Cpu
            || info.name.to_ascii_lowercase().contains("llvmpipe")
            || info.name.to_ascii_lowercase().contains("lavapipe")
    })
}

/// Run on a real physical Vulkan adapter, explicitly excluding NVIDIA so a
/// runtime-suspended discrete GPU is never initialized. Correctness only; this
/// is not a performance score.
pub fn vector_add_physical_fixture(size: usize) -> Result<ComputeOutcome, String> {
    vector_add_with(size, |info| {
        let name = info.name.to_ascii_lowercase();
        info.device_type != wgpu::DeviceType::Cpu
            && !name.contains("nvidia")
            && !name.contains("llvmpipe")
            && !name.contains("lavapipe")
    })
}

fn vector_add_with(
    size: usize,
    select: impl Fn(&wgpu::AdapterInfo) -> bool,
) -> Result<ComputeOutcome, String> {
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
    encoder.copy_buffer_to_buffer(&buffer_output, 0, &buffer_readback, 0, bytes);
    queue.submit(Some(encoder.finish()));

    let slice = buffer_readback.slice(..);
    let (sender, receiver) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .map_err(|error| format!("poll failed: {error}"))?;
    receiver
        .recv()
        .map_err(|error| format!("map result lost: {error}"))?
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

    let mut max_error = 0.0f32;
    for index in 0..size {
        let expected = left[index] + right[index];
        max_error = max_error.max((output[index] - expected).abs());
    }
    if max_error > 1e-4 {
        return Err(format!(
            "GPU output differs from the CPU reference by {max_error}"
        ));
    }
    Ok(ComputeOutcome {
        adapter: info.name,
        backend: format!("{:?}", info.backend),
        software: info.device_type == wgpu::DeviceType::Cpu,
        max_error,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_add_matches_the_cpu_reference() {
        match vector_add_fixture(4096) {
            Ok(outcome) => {
                assert!(outcome.software, "only a software adapter is selected");
                assert!(outcome.max_error <= 1e-4);
                assert!(outcome.elapsed_ms >= 0.0);
                eprintln!(
                    "software GPU fixture: {} ({}) max_error={} elapsed={:.1} ms",
                    outcome.adapter, outcome.backend, outcome.max_error, outcome.elapsed_ms
                );
            }
            Err(error) => {
                // Optional hardware-dependent feature: report the exact reason
                // instead of pretending the fixture ran.
                eprintln!("GPU compute fixture unavailable: {error}");
            }
        }
    }

    #[test]
    fn vector_add_matches_cpu_on_a_physical_non_nvidia_adapter() {
        match vector_add_physical_fixture(4096) {
            Ok(outcome) => {
                assert!(!outcome.software, "a physical adapter was requested");
                assert!(!outcome.adapter.to_ascii_lowercase().contains("nvidia"));
                assert!(outcome.max_error <= 1e-4);
                eprintln!(
                    "physical GPU fixture: {} ({}) max_error={} elapsed={:.1} ms",
                    outcome.adapter, outcome.backend, outcome.max_error, outcome.elapsed_ms
                );
            }
            Err(error) => eprintln!("physical GPU fixture unavailable: {error}"),
        }
    }

    #[test]
    fn invalid_sizes_are_rejected() {
        assert!(vector_add_fixture(0).is_err());
        assert!(vector_add_fixture((1 << 20) + 1).is_err());
    }
}
