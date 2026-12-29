//! Desktop entry point: opens the jpdf window, optionally with a PDF path.
//! `jpdf --default-apps` opens Windows' Default apps page for jpdf (used by
//! the installer's Finish page and the in-app Settings button). Developer and
//! benchmark commands live in the console binary `jpdf-cli`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
mod explorer;
use jpdf::app::{JpdfApp, Launch};
use std::path::PathBuf;
use std::sync::Arc;

fn main() -> eframe::Result<()> {
    let mut paths = Vec::new();
    let mut launch = Launch::Normal;
    let mut open_default_apps = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--default-apps" => open_default_apps = true,
            "--library" => launch = Launch::Library,
            "--detached" => {
                launch = Launch::Detached(
                    std::env::var("JPDF_TAB_VIEW")
                        .ok()
                        .and_then(|view| serde_json::from_str(&view).ok()),
                )
            }
            _ => {
                let path = arg.trim_matches('"');
                if !path.is_empty() {
                    paths.push(
                        std::path::absolute(PathBuf::from(path)).unwrap_or_else(|_| path.into()),
                    );
                }
            }
        }
    }
    if open_default_apps {
        jpdf::shell::open_default_apps();
        return Ok(());
    }

    if !paths.is_empty() && matches!(launch, Launch::Normal) {
        launch = match explorer::route(&jpdf::storage::data_dir(), &paths) {
            Ok(None) => return Ok(()),
            Ok(Some(rx)) => Launch::Explorer(rx),
            Err(_) => Launch::Detached(None),
        };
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
        Box::new(move |cc| {
            if matches!(launch, Launch::Explorer(_)) {
                let _ = explorer::UI.set(cc.egui_ctx.clone());
            }
            Ok(Box::new(JpdfApp::new(cc, launch, paths)))
        }),
    )
}
