//! Platform-neutral connection, catalogue, window stream and machine-profile
//! logic shared by the macOS and Windows clients. Platform SSH invocation,
//! randomness, paths and secure file handling are supplied through [`platform::Platform`].
pub mod clipboard;
pub mod geometry;
pub mod guest_server;
pub mod host;
pub mod host_model;
pub mod keys;
pub mod machine;
pub mod platform;
pub mod remote;
pub mod transport;
pub mod window_stream;

#[cfg(test)]
pub(crate) mod test_support;

pub use clipboard::ClipboardSync;
pub use host::Host;
pub use host_model::{
    ConnectionFailure, ConnectionStage, ConnectionState, ConnectionTracker, EndpointSpec,
    FirstBootSeed, HostKeyFingerprint, HostKeyIdentity, HostKeyStore, HostModel, MachineIdentity,
    MachineKind, ManagedVmEndpoint, ResolvedEndpoint, SeedHostKeyPin, VerifiedHostKey,
};
pub use platform::{Platform, SshMode};
pub use transport::{Connection, Task};
pub use window_stream::WindowStream;
