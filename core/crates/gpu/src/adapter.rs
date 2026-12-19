//! Which GPU adapter to run on, when there is a choice.
//!
//! wgpu's own `request_adapter` sorts adapters by device type only and keeps them in backend order
//! (Vulkan before DX12), so on Windows a Vulkan driver would win over DX12 on the same card. The
//! app and the export device pick with [`pick`] there instead: discrete GPU first, then
//! integrated, then the rest; on equal type DX12, then Vulkan, then OpenGL. On macOS there is
//! one backend (Metal), so wgpu's choice is used unchanged.

/// Lower is better: (device type, backend).
pub fn rank(backend: wgpu::Backend, device: wgpu::DeviceType) -> (u8, u8) {
    let device = match device {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::Other => 2,
        wgpu::DeviceType::VirtualGpu => 3,
        wgpu::DeviceType::Cpu => 4,
    };
    let backend = match backend {
        wgpu::Backend::Dx12 => 0,
        wgpu::Backend::Vulkan => 1,
        wgpu::Backend::Metal => 1,
        wgpu::Backend::Gl => 2,
        _ => 3,
    };
    (device, backend)
}

/// Index of the best adapter in `infos` by [`rank`] (the first of equals), `None` when empty.
pub fn pick(infos: &[wgpu::AdapterInfo]) -> Option<usize> {
    infos.iter().enumerate().min_by_key(|(i, a)| (rank(a.backend, a.device_type), *i)).map(|(i, _)| i)
}

/// One line for logs and reports: `NVIDIA GeForce RTX 4070 (Dx12, DiscreteGpu, driver 566.36)`.
pub fn describe(info: &wgpu::AdapterInfo) -> String {
    let driver = [info.driver.as_str(), info.driver_info.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
    if driver.is_empty() {
        format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type)
    } else {
        format!("{} ({:?}, {:?}, driver {driver})", info.name, info.backend, info.device_type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str, backend: wgpu::Backend, device_type: wgpu::DeviceType) -> wgpu::AdapterInfo {
        let mut i = wgpu::AdapterInfo::new(device_type, backend);
        i.name = name.into();
        i
    }

    #[test]
    fn dx12_discrete_beats_vulkan_and_integrated() {
        use wgpu::{Backend::*, DeviceType::*};
        // wgpu's enumeration order on Windows: Vulkan first, then DX12, then GL
        let list = [
            info("RTX (vk)", Vulkan, DiscreteGpu),
            info("Iris (vk)", Vulkan, IntegratedGpu),
            info("RTX (dx12)", Dx12, DiscreteGpu),
            info("Iris (dx12)", Dx12, IntegratedGpu),
            info("WARP", Dx12, Cpu),
            info("RTX (gl)", Gl, Other),
        ];
        assert_eq!(pick(&list), Some(2));
        // no DX12 driver for the discrete card: its Vulkan adapter still beats the integrated one
        assert_eq!(pick(&[info("Iris", Dx12, IntegratedGpu), info("RTX", Vulkan, DiscreteGpu)]), Some(1));
        // only integrated: DX12 over Vulkan
        assert_eq!(pick(&[info("Iris", Vulkan, IntegratedGpu), info("Iris", Dx12, IntegratedGpu)]), Some(1));
        // the software rasteriser is the last resort, GL before it
        assert_eq!(pick(&[info("WARP", Dx12, Cpu), info("GL", Gl, Other)]), Some(1));
        assert_eq!(pick(&[info("WARP", Dx12, Cpu)]), Some(0));
        assert_eq!(pick(&[]), None);
        // ties keep the first
        assert_eq!(pick(&[info("A", Dx12, DiscreteGpu), info("B", Dx12, DiscreteGpu)]), Some(0));
    }

    #[test]
    fn describe_names_backend_and_type() {
        let mut i = info("RTX 4070", wgpu::Backend::Dx12, wgpu::DeviceType::DiscreteGpu);
        assert_eq!(describe(&i), "RTX 4070 (Dx12, DiscreteGpu)");
        i.driver = "NVIDIA".into();
        i.driver_info = "566.36".into();
        assert_eq!(describe(&i), "RTX 4070 (Dx12, DiscreteGpu, driver NVIDIA 566.36)");
    }
}
