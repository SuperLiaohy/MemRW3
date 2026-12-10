#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod app;
mod dwarf;
mod i18n;
mod model;
mod probe;
mod ui;

use anyhow::{Result, anyhow};

use crate::app::MemRW3App;

fn resolve_wgpu_backends(env_override: Option<eframe::wgpu::Backends>) -> eframe::wgpu::Backends {
    // Avoid probing OpenGL/WGL by default on Windows: AMD's OpenGL ICD
    // (atio6axx.dll) can access-violate during wgpu-hal WGL initialization on
    // hybrid-graphics laptops, while DX12 (including WARP) and Vulkan cover
    // Windows systems natively.
    #[cfg(target_os = "windows")]
    let fallback = eframe::wgpu::Backends::PRIMARY;
    #[cfg(not(target_os = "windows"))]
    let fallback = eframe::wgpu::Backends::PRIMARY | eframe::wgpu::Backends::GL;

    env_override.unwrap_or(fallback)
}

fn default_wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    let mut options = eframe::egui_wgpu::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(create_new) = &mut options.wgpu_setup {
        create_new.instance_descriptor.backends =
            resolve_wgpu_backends(eframe::wgpu::Backends::from_env());
    }
    options
}

fn main() -> Result<()> {
    let dwarf_state = dwarf::types::DwarfState::new(Vec::new());

    eframe::run_native(
        "MemRW3 - Memory Read/Write Monitor",
        eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_inner_size([1280.0, 720.0])
                .with_min_inner_size([800.0, 500.0]),
            wgpu_options: default_wgpu_options(),
            ..Default::default()
        },
        Box::new(move |cc| {
            app::setup_fonts(&cc.egui_ctx);
            Ok(Box::new(MemRW3App::new(dwarf_state, cc.egui_ctx.clone())))
        }),
    )
    .map_err(|e| anyhow!("{}", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use eframe::wgpu::Backends;

    use super::resolve_wgpu_backends;

    #[test]
    fn default_wgpu_backends_skip_gl_on_windows_and_respect_env_override() {
        let default_backends = resolve_wgpu_backends(None);
        assert!(default_backends.contains(Backends::PRIMARY));
        #[cfg(target_os = "windows")]
        assert!(!default_backends.contains(Backends::GL));
        #[cfg(not(target_os = "windows"))]
        assert!(default_backends.contains(Backends::GL));

        assert_eq!(resolve_wgpu_backends(Some(Backends::GL)), Backends::GL);
    }
}
