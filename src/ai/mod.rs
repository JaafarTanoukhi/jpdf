//! Native, PDF-scoped AI harness: provider auth, model catalog, Responses API
//! streaming, the tool loop and local conversation storage.

pub mod agent;
pub mod chatgpt;
pub mod clipboard;
pub mod crypto;
pub mod go_provider;
pub mod html_text;
pub mod marks;
pub mod models;
pub mod overlay;
pub mod pdf_worker;
pub mod responses;
pub mod store;
pub mod tools;
pub mod util;
pub mod visual;
pub mod web_image;
pub mod web_pdf;
pub mod web_research;
pub mod workflow;
