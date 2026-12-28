//! Glossa-RS entry point — lightweight Rust Windows bilingual desktop translator.

#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

use glossa_rs::bench_cli::run_bench_cli;
use glossa_rs::config::load_config;
use glossa_rs::controller::GlossaApp;
use glossa_rs::models::APP_NAME;
use glossa_rs::platform::single_instance::SingleInstanceGuard;

fn main() {
    #[cfg(windows)]
    glossa_rs::platform::screen::ensure_per_monitor_dpi_aware_process();

    let args: Vec<String> = std::env::args().skip(1).collect();

    if let Some(pos) = args.iter().position(|a| a == "--bench") {
        let code = run_bench_cli(&args[pos + 1..]);
        std::process::exit(code);
    }

    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("Glossa-RS — lightweight Rust Windows desktop translator");
        println!("Flags:");
        println!("  --open                 Open the translator popover immediately (default for manual launch)");
        println!("  --background           Start silently in the system tray (used at Windows startup)");
        println!("  --startup-probe        Initialize GUI and exit immediately (for startup benchmark)");
        println!("  --duplicate-probe      Acquire single-instance mutex and exit immediately");
        println!("  --bench <subcommand>   Run performance benchmark subcommand");
        return;
    }

    // Check single-instance mutex BEFORE creating GUI/runtime so duplicate launches exit in <5ms
    let mutex_name = args
        .iter()
        .position(|a| a == "--mutex-name")
        .and_then(|idx| args.get(idx + 1))
        .cloned();
    let background = args.iter().any(|a| a == "--background");
    let startup_probe = args.iter().any(|a| a == "--startup-probe");
    let duplicate_probe = args.iter().any(|a| a == "--duplicate-probe");

    let mut guard = match mutex_name {
        Some(name) => SingleInstanceGuard::new(name),
        None => SingleInstanceGuard::default_guard(),
    };
    let acquired = guard.acquire();

    if duplicate_probe {
        guard.release();
        std::process::exit(if acquired { 0 } else { 10 });
    }

    if !acquired {
        // Manual re-launch while Glossa-RS is already running in tray: pop open the existing popover!
        if !background && !startup_probe {
            let _ = glossa_rs::ui::tray::signal_existing_instance_open();
        }
        return;
    }

    let open_initially = !background && !startup_probe;
    let cfg = load_config(None, None);
    let init_w = cfg.popover_width.clamp(360, 1000) as f32;
    let init_h = if cfg.popover_height == 0 {
        420.0
    } else {
        cfg.popover_height.clamp(300, 900) as f32
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_inner_size([init_w, init_h])
        .with_min_inner_size([360.0, 260.0])
        // Always start visible at an onscreen position (with fully transparent clear_color)
        // so Windows DWM immediately delivers WM_PAINT and initializes hooks + tray on boot.
        .with_visible(true);

    if !open_initially || startup_probe {
        viewport = viewport
            .with_position([16.0, 16.0])
            .with_active(false)
            .with_mouse_passthrough(true);
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let _ = eframe::run_native(
        APP_NAME,
        native_options,
        Box::new(move |cc| Ok(Box::new(GlossaApp::new(cc, open_initially, startup_probe)))),
    );

    guard.release();
}
