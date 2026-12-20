//! Shared remote-window protocol and client API.
pub use omsubsys_core as core;
pub use omsubsys_core::{
    Host, clipboard, guest_server, host, host_model, keys, machine, platform, remote, transport,
    window_stream,
};
pub use x11_bridge_protocol::{client, messages, protocol};
