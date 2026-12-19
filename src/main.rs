//! Desktop entry point: opens the jpdf window, optionally with a PDF path.
//! `jpdf --default-apps` opens Windows' Default apps page for jpdf (used by
//! the installer's Finish page and the in-app Settings button). Developer and
//! benchmark commands live in the console binary `jpdf-cli`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use jpdf::app::JpdfApp;
use std::path::PathBuf;
use std::sync::Arc;

fn main() -> eframe::Result<()> {
    let mut initial: Option<PathBuf> = None;
    let mut open_default_apps = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--default-apps" => open_default_apps = true,
            _ => {
                let path = arg.trim_matches('"');
                if initial.is_none() && !path.is_empty() {
                    initial = Some(PathBuf::from(path));
                }
            }
        }
    }
    if open_default_apps {
        jpdf::shell::open_default_apps();
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("jpdf")
            .with_app_id("jpdf")
            .with_icon(Arc::new(jpdf::icon::app_icon()))
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([840.0, 560.0]),
        // Bundled Source Sans 3 (+ system Consolas for hints) is loaded by
        // `theme::install_fonts`; skip egui's system-font fallback scan.
        system_font_fallback: false,
        ..Default::default()
    };

    eframe::run_native(
        "jpdf",
        options,
        Box::new(move |cc| Ok(Box::new(JpdfApp::new(cc, initial)))),
    )
}
