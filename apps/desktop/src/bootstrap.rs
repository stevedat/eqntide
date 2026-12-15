//! Startup flags, window options, single-instance dispatch, and crash reporting.
//!
//! args -> worker/version or instance -> renderer -> application event loop

use super::*;
use crate::renderer::*;
use std::sync::{mpsc, Arc};

/// Returns the per-user log file path inside the EqnTide data directory, creating it if needed.
pub(crate) fn log_file_path(filename: &str) -> Option<std::path::PathBuf> {
    let log_dir = eqntide::config::data_local_dir()?.join("logs");
    let _ = eqntide::config::ensure_private_dir(&log_dir);
    Some(log_dir.join(filename))
}

fn desktop_viewport() -> eframe::egui::ViewportBuilder {
    let icon =
        eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/brand/icon.png")).ok();
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_app_id("eqntide")
        .with_title("EqnTide — Equation Editor")
        .with_inner_size(app::MIN_WINDOW_SIZE)
        .with_min_inner_size(app::MIN_WINDOW_SIZE);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    viewport
}

fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let (tx, rx) = mpsc::channel();
    let tx = EventSender::new(tx);
    let Some(instance) = instance::acquire(&args, tx.clone())? else {
        return Ok(());
    };
    #[cfg(target_os = "linux")]
    {
        let sender = tx.clone();
        smithay_clipboard::file_drag::set_handler(move |event| {
            let _ = sender.send(Event::FileDrag(event));
        });
    }
    let viewport = desktop_viewport();

    let renderer_env = std::env::var("EQNTIDE_RENDERER").unwrap_or_default();
    let use_software =
        args.iter().any(|arg| arg == "--software") || renderer_env.eq_ignore_ascii_case("software");
    let use_wgpu =
        args.iter().any(|arg| arg == "--wgpu") || renderer_env.eq_ignore_ascii_case("wgpu");
    let use_glow =
        args.iter().any(|arg| arg == "--glow") || renderer_env.eq_ignore_ascii_case("glow");

    let present_env = std::env::var("EQNTIDE_PRESENT_MODE").unwrap_or_default();
    let use_vsync =
        args.iter().any(|arg| arg == "--vsync") || present_env.eq_ignore_ascii_case("vsync");

    let wgpu_options = {
        let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
        #[cfg(not(debug_assertions))]
        if std::env::var_os("WGPU_VALIDATION").is_none() {
            setup.instance_descriptor.flags = eframe::egui_wgpu::wgpu::InstanceFlags::empty();
        }
        setup.device_descriptor = Arc::new(|adapter| {
            let info = adapter.get_info();
            let adapter_limits = adapter.limits();
            let base = if info.backend == eframe::egui_wgpu::wgpu::Backend::Gl {
                eframe::egui_wgpu::wgpu::Limits::downlevel_webgl2_defaults()
            } else {
                eframe::egui_wgpu::wgpu::Limits::default()
            };
            let max_dim = if info.device_type == eframe::egui_wgpu::wgpu::DeviceType::Cpu {
                adapter_limits.max_texture_dimension_2d.min(8192)
            } else {
                adapter_limits.max_texture_dimension_2d
            };
            eframe::egui_wgpu::wgpu::DeviceDescriptor {
                label: Some("egui wgpu device"),
                required_limits: eframe::egui_wgpu::wgpu::Limits {
                    max_texture_dimension_2d: max_dim,
                    ..base
                },
                ..Default::default()
            }
        });

        let mut config = eframe::egui_wgpu::WgpuConfiguration {
            wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
            ..Default::default()
        };
        config.surface.present_mode = if use_vsync {
            eframe::egui_wgpu::wgpu::PresentMode::AutoVsync
        } else {
            eframe::egui_wgpu::wgpu::PresentMode::AutoNoVsync
        };
        config.surface.desired_maximum_frame_latency = Some(1);
        config
    };

    let selected = select_renderer(use_software, use_wgpu, use_glow, || {
        probe_wgpu_adapter(&wgpu_options)
    });

    match selected {
        SelectedRenderer::Wgpu => {
            return wgpu_runner::run(
                viewport,
                wgpu_runner::RunnerBackend::Wgpu {
                    config: Box::new(wgpu_options),
                    force: use_wgpu,
                },
                instance,
                tx,
                rx,
                args,
            );
        }
        SelectedRenderer::Software => {
            return wgpu_runner::run(
                viewport,
                wgpu_runner::RunnerBackend::Software,
                instance,
                tx,
                rx,
                args,
            );
        }
        SelectedRenderer::Glow => {}
    }

    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        wgpu_options,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        dithering: false,
        ..Default::default()
    };
    eframe::run_native(
        "EqnTide",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, instance, tx, rx, args)))),
    )?;
    Ok(())
}

/// Initialize panic reporting and run the desktop entry point.
pub(super) fn run_main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Handle headless CLI sub-modes before installing GUI MessageDialog hooks so a
    // worker panic/error exits immediately instead of hanging on a modal dialog.
    if args.iter().any(|arg| arg == "--version") {
        println!("eqntide-desktop {}", version::app_version());
        return;
    }
    if args.iter().any(|arg| arg == "--batch-worker") {
        if let Err(err) = batch::run_worker_stdio() {
            eprintln!("EqnTide batch worker failed: {err}");
            std::process::exit(1);
        }
        return;
    }

    std::panic::set_hook(Box::new(|info| {
        let msg = format!("EqnTide crashed unexpectedly:\n\n{info}");
        if let Some(path) = log_file_path("desktop_panic.log") {
            let _ = std::fs::write(&path, &msg);
        }
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("EqnTide Crash")
            .set_description(&msg)
            .show();
    }));

    if let Err(err) = run(args) {
        let msg = format!("Failed to start EqnTide desktop:\n\n{err}");
        if let Some(path) = log_file_path("desktop_error.log") {
            let _ = std::fs::write(&path, &msg);
        }
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("EqnTide Startup Failed")
            .set_description(&msg)
            .show();
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_viewport_sets_app_id_icon_and_compact_default_size() {
        let viewport = desktop_viewport();
        assert_eq!(viewport.app_id.as_deref(), Some("eqntide"));
        assert!(viewport.icon.is_some());
        assert_eq!(
            viewport.inner_size,
            Some(eframe::egui::Vec2::from(app::MIN_WINDOW_SIZE))
        );
        assert_eq!(
            viewport.min_inner_size,
            Some(eframe::egui::Vec2::from(app::MIN_WINDOW_SIZE))
        );
    }

    #[test]
    fn renderer_selection_prefers_explicit_overrides_and_falls_back_on_cpu_adapters() {
        assert_eq!(
            select_renderer(true, true, true, || AdapterProbe::HardwareWgpu),
            SelectedRenderer::Software
        );
        assert_eq!(
            select_renderer(false, true, true, || AdapterProbe::SoftwareWgpu),
            SelectedRenderer::Wgpu
        );
        assert_eq!(
            select_renderer(false, false, true, || AdapterProbe::HardwareWgpu),
            SelectedRenderer::Glow
        );
        assert_eq!(
            select_renderer(false, false, false, || AdapterProbe::HardwareWgpu),
            SelectedRenderer::Wgpu
        );
        assert_eq!(
            select_renderer(false, false, false, || AdapterProbe::SoftwareWgpu),
            SelectedRenderer::Software
        );
        assert_eq!(
            select_renderer(false, false, false, || AdapterProbe::Unavailable),
            SelectedRenderer::Software
        );
    }
}
