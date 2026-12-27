//! jpdf — a fast, lightweight desktop PDF reader.
//!
//! The crate is split into a UI-independent core (`model`, `storage`, `engine`)
//! and the egui-based desktop application (`app`, `viewer`, `theme`, `icons`,
//! `widgets`).

pub mod ai;
pub mod ai_ui;
pub mod ai_workflow_ui;
pub mod app;
pub mod covers;
pub mod document;
pub mod engine;
pub mod find;
pub mod history;
pub mod http;
pub mod icon;
pub mod icons;
pub mod library;
pub mod model;
pub mod patch;
pub mod sha256;
pub mod shell;
pub mod storage;
pub mod theme;
pub mod update;
pub mod viewer;
pub mod widgets;
pub mod workspace;
