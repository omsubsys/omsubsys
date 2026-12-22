//! Native Windows viewer for remote x11-bridge application windows.

pub mod backend;
pub mod cli;
pub mod clipboard;
pub mod control;
pub mod frame;
pub use omsubsys_core::geometry;
pub mod icon;
pub mod job_model;
pub mod lifecycle;
pub mod placement;
pub mod platform;
pub mod render;
pub mod resize;
pub mod stream;
pub mod taskbar;

pub use cli::{CliAction, RunOptions, USAGE, parse_args};

/// Runs the viewer host described by `options`.
///
/// With no streams configured this returns `Ok(())` cleanly without opening a
/// window. On non-Windows hosts it returns an error because the Win32 host is
/// not compiled there.
pub fn run(options: RunOptions) -> Result<(), String> {
    platform::run(options)
}
