pub mod app;
pub mod archive;
pub mod branding;
pub mod licenses;
pub mod model;
mod move_journal;
pub mod platform;
pub mod progress;
mod release;
pub mod safety;
pub mod state;

/// Stable release label shared by the UI, reports, filenames and shortcuts.
pub const DISPLAY_VERSION: &str = env!("VARRECOMP_DISPLAY_VERSION");
