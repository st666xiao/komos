//! Disk discovery and reconciliation of CBZ libraries.

mod barcode;
mod catalog;
mod cover;
mod plan;
mod progress;
mod service;
pub mod tree;

pub use catalog::{generated_thumbnail_event, recount_series};
pub use cover::CoverSource;
pub use plan::{check_scan_marker, stamp};
pub use service::{Scanner, save_archive_index};

pub const DEFAULT_DIRECTORY_EXCLUSIONS: &[&str] = &["@eaDir", "#recycle", "@Recycle"];
