#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;

use eframe::egui;
use std::sync::Arc;

fn main() -> eframe::Result<()> {
    install_crash_logger();

    let icon = build_app_icon();

    let viewport = egui::ViewportBuilder::default()
        .with_title("Windhawk Rust")
        .with_inner_size([1280.0, 840.0])
        .with_min_inner_size([920.0, 620.0])
        .with_icon(Arc::new(icon));

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let result = eframe::run_native(
        "Windhawk Rust",
        options,
        Box::new(|cc| Ok(Box::new(ui::WindhawkApp::new(cc)))),
    );
    if let Err(ref err) = result {
        let log_path = crash_log_path();
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&log_path, format!("eframe::run_native error: {err}\n"));
    }
    result
}

fn crash_log_path() -> std::path::PathBuf {
    #[cfg(target_os = "windows")]
    {
        std::path::PathBuf::from(r"C:\ProgramData\WindhawkRust\ui_crash.log")
    }
    #[cfg(not(target_os = "windows"))]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        std::path::PathBuf::from(home)
            .join(".config")
            .join("windhawk-rust")
            .join("ui_crash.log")
    }
}

fn install_crash_logger() {
    std::panic::set_hook(Box::new(|info| {
        let log_path = crash_log_path();
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&log_path, format!("Windhawk Rust panic: {info}\n"));
    }));
}

/// Load the 64x64 RGBA window icon generated from assets/icon.png.
fn build_app_icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../assets/icon_64.rgba").to_vec(),
        width: 64,
        height: 64,
    }
}
