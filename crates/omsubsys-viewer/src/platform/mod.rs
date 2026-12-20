//! Host platform dispatch.

#[cfg(windows)]
pub mod windows;

#[cfg(windows)]
pub fn run(options: crate::cli::RunOptions) -> Result<(), String> {
    windows::run(&options)
}

#[cfg(not(windows))]
pub fn run(_options: crate::cli::RunOptions) -> Result<(), String> {
    Err("omsubsys-viewer host requires Windows".into())
}
