//! macOS facade over the shared guest-server control protocol.
use super::{App, Task};
use crate::config::{Host, platform};
use std::path::PathBuf;

pub use omsubsys_core::guest_server::{Attachment, Target, revision};

pub fn marker() -> PathBuf {
    omsubsys_core::guest_server::marker(platform())
}

pub fn enabled() -> bool {
    omsubsys_core::guest_server::enabled(platform())
}

pub fn attach(
    host: &Host,
    app: &App,
    previous: Option<Target>,
) -> Result<Task<Attachment>, String> {
    omsubsys_core::guest_server::attach(platform(), host, app, previous)
}

pub fn hold(host: &Host, target: Target) -> Result<Task<()>, String> {
    omsubsys_core::guest_server::hold(platform(), host, target)
}

pub fn close(host: &Host, target: Target) -> Result<Task<()>, String> {
    omsubsys_core::guest_server::close(platform(), host, target)
}
