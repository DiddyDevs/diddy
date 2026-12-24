//! Which graphics driver Diddy starts with on Linux: the rule that `vendor/gpui_renderer_wgpu` adds
//! to GPUI's renderer. That crate is not part of the workspace, so its own tests do not run.
#![cfg(target_os = "linux")]

use gpui_renderer_wgpu::wgpu::{AdapterInfo, Backend, DeviceType};
use gpui_renderer_wgpu::{AdapterRank, CompositorGpuHint};

fn adapter(backend: Backend, device_type: DeviceType, device: u32) -> AdapterInfo {
    AdapterInfo {
        vendor: 0x8086,
        device,
        ..AdapterInfo::new(device_type, backend)
    }
}

const TYPES: [DeviceType; 5] = [
    DeviceType::DiscreteGpu,
    DeviceType::IntegratedGpu,
    DeviceType::Other,
    DeviceType::VirtualGpu,
    DeviceType::Cpu,
];
/// What wgpu makes of the name of a GL driver.
const GL_TYPES: [DeviceType; 3] = [
    DeviceType::IntegratedGpu,
    DeviceType::Other,
    DeviceType::Cpu,
];
const COMPOSITOR: CompositorGpuHint = CompositorGpuHint {
    vendor_id: 0x8086,
    device_id: 7,
};

#[test]
fn hardware_vulkan_does_not_need_the_gl_driver() {
    let settled = |device_type, filter, compositor| {
        AdapterRank::new(
            &adapter(Backend::Vulkan, device_type, 7),
            filter,
            compositor,
        )
        .precedes_every_gl_adapter()
    };
    assert!(settled(DeviceType::DiscreteGpu, None, None));
    assert!(settled(DeviceType::IntegratedGpu, None, None));
    // A software or unknown one may have a hardware GL adapter next to it.
    assert!(!settled(DeviceType::Cpu, None, None));
    assert!(!settled(DeviceType::VirtualGpu, None, None));
    assert!(!settled(DeviceType::Other, None, None));
    // Unless it was asked for, or it is the GPU of the display server.
    assert!(settled(DeviceType::Cpu, Some(7), None));
    assert!(settled(DeviceType::Cpu, None, Some(&COMPOSITOR)));
    assert!(!settled(DeviceType::Cpu, Some(8), None));
}

/// Asking GL only when needed tries the adapters in the same order as asking both at once.
#[test]
fn gl_is_left_out_only_when_it_ranks_behind() {
    for (filter, compositor) in [
        (None, None),
        (Some(7), None),
        (None, Some(&COMPOSITOR)),
        (Some(8), Some(&COMPOSITOR)),
    ] {
        for vulkan in TYPES {
            let vulkan = AdapterRank::new(&adapter(Backend::Vulkan, vulkan, 7), filter, compositor);
            for gl in GL_TYPES {
                let gl = AdapterRank::new(&adapter(Backend::Gl, gl, 0), filter, compositor);
                assert!(gl >= AdapterRank::BEST_GL);
                assert!(!vulkan.precedes_every_gl_adapter() || vulkan < gl);
            }
        }
    }
}

#[test]
fn adapters_are_tried_from_the_best_to_software() {
    let rank = |backend, device_type, device| {
        AdapterRank::new(
            &adapter(backend, device_type, device),
            Some(9),
            Some(&COMPOSITOR),
        )
    };
    let order = [
        rank(Backend::Vulkan, DeviceType::Cpu, 9),
        rank(Backend::Vulkan, DeviceType::IntegratedGpu, 7),
        rank(Backend::Vulkan, DeviceType::DiscreteGpu, 1),
        rank(Backend::Vulkan, DeviceType::IntegratedGpu, 1),
        rank(Backend::Gl, DeviceType::IntegratedGpu, 0),
        rank(Backend::Vulkan, DeviceType::Other, 1),
        rank(Backend::Gl, DeviceType::Other, 0),
        rank(Backend::Vulkan, DeviceType::VirtualGpu, 1),
        rank(Backend::Vulkan, DeviceType::Cpu, 1),
        rank(Backend::Gl, DeviceType::Cpu, 0),
    ];
    assert!(order.is_sorted());
}
