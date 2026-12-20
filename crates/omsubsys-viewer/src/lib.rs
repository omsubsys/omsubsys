//! Native Windows viewer host for omsubsys remote application windows.
//!
//! The crate is split into platform-neutral modules (geometry, frame storage,
//! software reference renderer, lifecycle state machine, job ownership model,
//! backend seam and CLI parsing) and a Windows-only Win32/Direct2D host. The
//! neutral modules are unit-tested on the macOS development host; the Windows
//! host is compile-checked for `x86_64-pc-windows-msvc` and
//! `aarch64-pc-windows-msvc` and must be validated on Windows hardware.

pub mod backend;
pub mod cli;
pub mod control;
pub mod frame;
pub mod geometry;
pub mod icon;
pub mod job_model;
pub mod lifecycle;
pub mod platform;
pub mod render;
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
