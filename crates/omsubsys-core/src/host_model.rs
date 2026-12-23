//! Saved machine identities, resolved SSH endpoints and connection state.
//!
//! Managed VMs resolve their current address through [`VmAddressProvider`] on
//! every connection attempt.

use crate::{
    host::Host,
    machine::{Machine, MachineConnection},
    platform::Platform,
};
pub use omsubsys_vm_contract::FirstBootSeed;
use omsubsys_vm_contract::{HostKeyPin, is_valid_sha256_fingerprint};
use std::{collections::BTreeMap, error::Error, fmt, net::Ipv4Addr, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MachineKind {
    Remote,
    Vm,
}

impl MachineKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Remote => "Remote",
            Self::Vm => "VM",
        }
    }
}

/// Stable identity of a saved machine, independent of its network address.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MachineIdentity {
    pub id: String,
    pub name: String,
    pub kind: MachineKind,
}

impl MachineIdentity {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: MachineKind) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind,
        }
    }
}

/// OpenSSH SHA-256 host-key fingerprint (`SHA256:...`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HostKeyFingerprint(String);

impl HostKeyFingerprint {
    pub fn new(value: impl Into<String>) -> Result<Self, HostModelError> {
        let value = value.into();
        if !is_valid_sha256_fingerprint(&value) {
            return Err(HostModelError::InvalidHostKey(value));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for HostKeyFingerprint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Address-independent host-key identity used for pinning and known_hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostKeyIdentity {
    /// OpenSSH's normal known_hosts destination (static SSH targets and legacy
    /// local port-forwarded VMs).
    Destination(String),
    /// Stable alias tied to the saved machine id, so a changed VM address
    /// still checks the same pinned key.
    MachineAlias(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostModelError {
    InvalidMachine(String),
    VmWaiting {
        machine_id: String,
        detail: String,
    },
    VmAddressUnavailable {
        machine_id: String,
        detail: String,
    },
    InvalidHostKey(String),
    InvalidSeed(String),
    HostKeyStorage(String),
    HostKeyNotPinned {
        machine_id: String,
    },
    HostKeyNotVerified(String),
    HostKeyMismatch {
        machine_id: String,
        expected: HostKeyFingerprint,
        actual: HostKeyFingerprint,
    },
}

impl fmt::Display for HostModelError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMachine(message) => formatter.write_str(message),
            Self::VmWaiting { machine_id, detail } => {
                write!(formatter, "Waiting for VM {machine_id}")?;
                write_detail(formatter, detail)
            }
            Self::VmAddressUnavailable { machine_id, detail } => {
                write!(
                    formatter,
                    "Could not resolve the address of VM {machine_id}"
                )?;
                write_detail(formatter, detail)
            }
            Self::InvalidHostKey(value) => {
                write!(formatter, "Invalid SSH host key fingerprint: {value}")
            }
            Self::InvalidSeed(message) => write!(formatter, "Invalid first-boot seed: {message}"),
            Self::HostKeyStorage(message) => {
                write!(formatter, "Could not store the SSH host key pin: {message}")
            }
            Self::HostKeyNotPinned { machine_id } => {
                write!(formatter, "No host key is pinned for machine {machine_id}.")
            }
            Self::HostKeyNotVerified(machine_id) => {
                write!(
                    formatter,
                    "Host key was not verified for machine {machine_id}."
                )
            }
            Self::HostKeyMismatch {
                machine_id,
                expected,
                actual,
            } => write!(
                formatter,
                "Host key mismatch for machine {machine_id}: expected {expected}, got {actual}."
            ),
        }
    }
}

fn write_detail(formatter: &mut fmt::Formatter<'_>, detail: &str) -> fmt::Result {
    if detail.is_empty() {
        formatter.write_str(".")
    } else {
        write!(formatter, ": {detail}")
    }
}

impl Error for HostModelError {}

/// Query passed to a VM address provider on every connect or reconnect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmAddressRequest<'a> {
    pub machine_id: &'a str,
    pub workspace: Option<&'a str>,
    pub port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VmAddressError {
    /// The VM is not reachable yet (for example still starting); retry later.
    Waiting(String),
    /// Address discovery failed and the launcher should show an error.
    Unavailable(String),
}

/// Look up a managed VM's current IPv4 address on every connection attempt.
pub trait VmAddressProvider: Send + Sync {
    fn current_ipv4(&self, request: &VmAddressRequest<'_>) -> Result<Ipv4Addr, VmAddressError>;
}

/// Deterministic in-memory provider for fixtures and tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StaticVmAddresses {
    addresses: BTreeMap<String, Ipv4Addr>,
}

impl StaticVmAddresses {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, vm_id: impl Into<String>, address: Ipv4Addr) {
        self.addresses.insert(vm_id.into(), address);
    }

    pub fn remove(&mut self, vm_id: &str) -> Option<Ipv4Addr> {
        self.addresses.remove(vm_id)
    }

    pub fn with(mut self, vm_id: impl Into<String>, address: Ipv4Addr) -> Self {
        self.set(vm_id, address);
        self
    }
}

impl VmAddressProvider for StaticVmAddresses {
    fn current_ipv4(&self, request: &VmAddressRequest<'_>) -> Result<Ipv4Addr, VmAddressError> {
        self.addresses
            .get(request.machine_id)
            .or_else(|| {
                request
                    .workspace
                    .and_then(|workspace| self.addresses.get(workspace))
            })
            .copied()
            .ok_or_else(|| {
                VmAddressError::Waiting(format!(
                    "No address is available for {}.",
                    request.machine_id
                ))
            })
    }
}

/// A saved machine resolved into the concrete SSH endpoint for one attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedEndpoint {
    pub machine: MachineIdentity,
    /// Whether the address is looked up again on every connect or reconnect.
    pub dynamic: bool,
    /// Current host or IP address for this connection.
    pub host: String,
    pub user: Option<String>,
    pub port: u16,
    /// Exact SSH destination operand passed after `--`.
    pub destination: String,
    pub identity_file: Option<PathBuf>,
    pub known_hosts_file: Option<PathBuf>,
    /// Stable OpenSSH `HostKeyAlias` for dynamic VMs so the pinned key follows
    /// the machine identity rather than its changing address.
    pub host_key_alias: Option<String>,
}

impl ResolvedEndpoint {
    pub fn host_key_identity(&self) -> HostKeyIdentity {
        match &self.host_key_alias {
            Some(alias) => HostKeyIdentity::MachineAlias(alias.clone()),
            None => HostKeyIdentity::Destination(self.destination.clone()),
        }
    }
}

/// Result of describing a saved machine without opening a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndpointSpec {
    Static(ResolvedEndpoint),
    Dynamic(ManagedVmEndpoint),
}

impl EndpointSpec {
    pub fn machine(&self) -> &MachineIdentity {
        match self {
            Self::Static(endpoint) => &endpoint.machine,
            Self::Dynamic(vm) => &vm.machine,
        }
    }

    pub fn is_dynamic(&self) -> bool {
        matches!(self, Self::Dynamic(_))
    }
}

/// Everything a managed VM endpoint needs except its current address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedVmEndpoint {
    pub machine: MachineIdentity,
    pub user: String,
    pub port: u16,
    pub identity_file: PathBuf,
    /// Dedicated per-VM `known_hosts` file prepopulated from the seed host key.
    pub known_hosts_file: PathBuf,
    /// Stable OpenSSH `HostKeyAlias` keying the per-VM pin across address changes.
    pub host_key_alias: String,
}

/// Resolves saved machines and legacy [`Host`] targets into concrete endpoints.
pub struct HostModel<'a> {
    platform: &'a dyn Platform,
}

impl<'a> HostModel<'a> {
    pub fn new(platform: &'a dyn Platform) -> Self {
        Self { platform }
    }

    /// Describe a saved machine from its definition alone. This never opens a
    /// connection, starts a task or queries a VM address provider.
    pub fn describe(&self, machine: &Machine) -> Result<EndpointSpec, HostModelError> {
        let identity = machine.identity();
        match &machine.connection {
            MachineConnection::Remote { destination } => {
                let host = Host::parse(destination).map_err(HostModelError::InvalidMachine)?;
                let Host::Ssh(destination) = host else {
                    return Err(HostModelError::InvalidMachine(format!(
                        "Invalid SSH destination: {destination}"
                    )));
                };
                Ok(EndpointSpec::Static(static_endpoint(identity, destination)))
            }
            MachineConnection::Vm {
                user,
                port,
                workspace,
                unattended,
                ..
            } => {
                if *unattended && user.trim().is_empty() {
                    return Err(HostModelError::InvalidMachine(
                        "Finish provisioning the VM before connecting.".into(),
                    ));
                }
                let user = match crate::machine::vm_host(user, *port)
                    .map_err(HostModelError::InvalidMachine)?
                {
                    Host::LocalVm { user, .. } => user,
                    Host::Ssh(_) => unreachable!("vm_host only returns local VM hosts"),
                };
                let directory = self.platform.vm_ssh_directory();
                let host_key_alias = machine_host_key_alias(workspace.as_deref(), *port)?;
                let known_hosts_file = directory
                    .join("machines")
                    .join(&host_key_alias)
                    .join("known_hosts");
                Ok(EndpointSpec::Dynamic(ManagedVmEndpoint {
                    machine: identity,
                    user,
                    port: *port,
                    identity_file: directory.join("client"),
                    known_hosts_file,
                    host_key_alias,
                }))
            }
        }
    }

    /// Build the per-VM host-key pin from the first-boot seed.
    ///
    /// The pin line is keyed by the endpoint's stable `HostKeyAlias` and port
    /// (matching [`HostKeyPin::from_seed`] semantics), never by the VM's
    /// current address. Install it before the first SSH connection so OpenSSH
    /// has no trust-on-first-use prompt and a different host key fails closed.
    pub fn seed_host_key_pin(
        &self,
        machine: &Machine,
        seed: &FirstBootSeed,
    ) -> Result<SeedHostKeyPin, HostModelError> {
        let EndpointSpec::Dynamic(vm) = self.describe(machine)? else {
            return Err(HostModelError::InvalidMachine(
                "Only managed VMs use a first-boot seed host key.".into(),
            ));
        };
        let pin = HostKeyPin::from_seed(seed, &vm.host_key_alias, vm.port)
            .map_err(|error| HostModelError::InvalidSeed(error.to_string()))?;
        let fingerprint = HostKeyFingerprint::new(pin.fingerprint_sha256.clone())?;
        Ok(SeedHostKeyPin {
            machine: vm.machine,
            host_key_alias: vm.host_key_alias,
            known_hosts_file: vm.known_hosts_file,
            pin,
            fingerprint,
        })
    }

    /// Resolve the endpoint to use for one connection attempt.
    ///
    /// Static SSH targets are returned unchanged without touching the provider.
    /// Dynamic VMs query the provider every time so reconnect never reuses a
    /// stale address.
    pub fn resolve(
        &self,
        machine: &Machine,
        provider: &dyn VmAddressProvider,
    ) -> Result<ResolvedEndpoint, HostModelError> {
        match self.describe(machine)? {
            EndpointSpec::Static(endpoint) => Ok(endpoint),
            EndpointSpec::Dynamic(vm) => {
                let workspace = match &machine.connection {
                    MachineConnection::Vm { workspace, .. } => workspace.as_deref(),
                    MachineConnection::Remote { .. } => None,
                };
                let request = VmAddressRequest {
                    machine_id: &vm.machine.id,
                    workspace,
                    port: vm.port,
                };
                let address = provider
                    .current_ipv4(&request)
                    .map_err(|error| match error {
                        VmAddressError::Waiting(detail) => HostModelError::VmWaiting {
                            machine_id: vm.machine.id.clone(),
                            detail,
                        },
                        VmAddressError::Unavailable(detail) => {
                            HostModelError::VmAddressUnavailable {
                                machine_id: vm.machine.id.clone(),
                                detail,
                            }
                        }
                    })?;
                let host = address.to_string();
                Ok(ResolvedEndpoint {
                    machine: vm.machine,
                    dynamic: true,
                    destination: host.clone(),
                    host,
                    user: Some(vm.user),
                    port: vm.port,
                    identity_file: Some(vm.identity_file),
                    known_hosts_file: Some(vm.known_hosts_file),
                    host_key_alias: Some(vm.host_key_alias),
                })
            }
        }
    }

    /// Resolve a legacy [`Host`] destination for command construction.
    ///
    /// Static SSH hosts stay exactly as configured (identity and known_hosts
    /// files remain OpenSSH defaults). Legacy `vm://` hosts keep their local
    /// port-forwarded address and dedicated identity files.
    pub fn resolve_host(&self, host: &Host) -> ResolvedEndpoint {
        match host {
            Host::Ssh(destination) => {
                let identity = MachineIdentity::new(
                    format!("ssh:{destination}"),
                    destination.clone(),
                    MachineKind::Remote,
                );
                static_endpoint(identity, destination.clone())
            }
            Host::LocalVm { target, user, port } => {
                let directory = self.platform.vm_ssh_directory();
                let (name, user) = normalized_local_vm(target, user, *port);
                let identity =
                    MachineIdentity::new(format!("vm:local:{port}"), name, MachineKind::Vm);
                ResolvedEndpoint {
                    machine: identity,
                    dynamic: false,
                    host: "127.0.0.1".into(),
                    user,
                    port: *port,
                    destination: "127.0.0.1".into(),
                    identity_file: Some(directory.join("client")),
                    known_hosts_file: Some(directory.join("known_hosts")),
                    host_key_alias: None,
                }
            }
        }
    }
}

/// Normalize legacy `LocalVm` fields so a placeholder or empty account can
/// never leak into the SSH invocation or endpoint identity. The real host is
/// always local port-forwarding (`127.0.0.1`); when the account is missing or
/// is the parser's `"local"` placeholder, recover it from a valid `vm://`
/// target if possible, otherwise omit it rather than passing `-l local`.
fn normalized_local_vm(target: &str, user: &str, port: u16) -> (String, Option<String>) {
    let target = target.trim();
    let user = user.trim();
    let placeholder = user.is_empty() || user == "local";
    if !placeholder {
        let name = if target.is_empty() {
            format!("vm://{user}:{port}")
        } else {
            target.to_owned()
        };
        return (name, Some(user.to_owned()));
    }
    if let Ok(Host::LocalVm {
        target: parsed_target,
        user: parsed_user,
        port: parsed_port,
    }) = Host::parse(target)
        && parsed_port == port
    {
        return (parsed_target, Some(parsed_user));
    }
    let name = if target.is_empty() {
        format!("vm://:{port}")
    } else {
        target.to_owned()
    };
    (name, None)
}

fn static_endpoint(identity: MachineIdentity, destination: String) -> ResolvedEndpoint {
    let (user, host) = match destination.split_once('@') {
        Some((user, host)) => (Some(user.to_owned()), host.to_owned()),
        None => (None, destination.clone()),
    };
    ResolvedEndpoint {
        machine: identity,
        dynamic: false,
        host,
        user,
        port: 22,
        destination,
        identity_file: None,
        known_hosts_file: None,
        host_key_alias: None,
    }
}

/// Expected host-key pin for a managed VM built from its first-boot seed.
///
/// Mirrors `omsubsys_vm_contract::HostKeyPin` semantics while tying the pin to
/// the saved machine identity and its per-VM known_hosts file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeedHostKeyPin {
    pub machine: MachineIdentity,
    pub host_key_alias: String,
    pub known_hosts_file: PathBuf,
    pin: HostKeyPin,
    fingerprint: HostKeyFingerprint,
}

impl SeedHostKeyPin {
    pub fn host_pattern(&self) -> &str {
        &self.pin.host_pattern
    }

    pub fn public_key_base64(&self) -> &str {
        &self.pin.public_key_base64
    }

    pub fn fingerprint(&self) -> &HostKeyFingerprint {
        &self.fingerprint
    }

    pub fn known_hosts_line(&self) -> String {
        self.pin.known_hosts_line()
    }

    pub fn known_hosts_contents(&self) -> String {
        self.pin.known_hosts_file()
    }

    /// Persist the alias-keyed pin as the per-VM `known_hosts` file and record
    /// the same expected fingerprint in `store` before any connection attempt.
    pub fn install(
        &self,
        platform: &dyn Platform,
        store: &mut HostKeyStore,
    ) -> Result<(), HostModelError> {
        if let Some(pinned) = store.pinned(&self.machine.id) {
            verify_pin(&self.machine.id, pinned, &self.fingerprint)?;
        }
        let expected = self.known_hosts_contents();
        let existing = match std::fs::read_to_string(&self.known_hosts_file) {
            Ok(contents) => Some(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(HostModelError::HostKeyStorage(format!(
                    "{}: {error}",
                    self.known_hosts_file.display()
                )));
            }
        };
        if let Some(existing) = &existing
            && !existing.trim().is_empty()
            && existing.trim() != expected.trim()
        {
            if let Some(actual) = known_hosts_fingerprint(existing)
                && actual != self.fingerprint
            {
                return Err(HostModelError::HostKeyMismatch {
                    machine_id: self.machine.id.clone(),
                    expected: self.fingerprint.clone(),
                    actual,
                });
            }
            return Err(HostModelError::HostKeyStorage(format!(
                "{}: existing known_hosts entry does not match the expected host key pin",
                self.known_hosts_file.display()
            )));
        }
        if existing.as_deref().map(str::trim) != Some(expected.trim()) {
            platform
                .write_atomic(&self.known_hosts_file, expected.as_bytes())
                .map_err(|error| {
                    HostModelError::HostKeyStorage(format!(
                        "{}: {error}",
                        self.known_hosts_file.display()
                    ))
                })?;
        }
        store.pin_expected(&self.machine, self.fingerprint.clone())
    }
}

fn known_hosts_fingerprint(contents: &str) -> Option<HostKeyFingerprint> {
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let _pattern = fields.next()?;
        let algorithm = fields.next()?;
        let key = fields.next()?;
        let parsed = omsubsys_vm_contract::parse_ssh_ed25519_public_key(
            "known_hosts",
            &format!("{algorithm} {key}"),
        )
        .ok()?;
        return HostKeyFingerprint::new(parsed.fingerprint_sha256).ok();
    }
    None
}

fn machine_host_key_alias(workspace: Option<&str>, port: u16) -> Result<String, HostModelError> {
    let Some(workspace) = workspace else {
        return Ok(format!("omsubsys-vm-local-{port}"));
    };
    if !crate::machine::valid_vm_workspace(workspace) {
        return Err(HostModelError::InvalidMachine(
            "Invalid VM workspace ID.".into(),
        ));
    }
    let mut alias = String::from("omsubsys-vm-");
    // Keep aliases of generated lowercase IDs stable, and distinguish
    // uppercase hex in older profiles even on case-insensitive file systems.
    for character in workspace.chars() {
        if character.is_ascii_uppercase() {
            alias.push('_');
        }
        alias.push(character.to_ascii_lowercase());
    }
    Ok(alias)
}

/// Proof that an endpoint's observed host key matched the pinned fingerprint
/// for its machine identity.
///
/// Fields are private to this module. Callers obtain a proof by verifying
/// the key against the stored pin, and a tracker accepts only proof from
/// its active connection attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedHostKey {
    machine_id: String,
    fingerprint: HostKeyFingerprint,
    attempt: u64,
}

impl VerifiedHostKey {
    pub fn machine_id(&self) -> &str {
        &self.machine_id
    }

    pub fn fingerprint(&self) -> &HostKeyFingerprint {
        &self.fingerprint
    }
}

/// Stores expected host-key fingerprints by stable machine identity.
/// Managed VM pins come from the first-boot seed via [`HostModel::seed_host_key_pin`].
/// Reprovisioning with a new host key requires a new VM workspace and machine
/// identity. A seed cannot silently replace an existing pin.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostKeyStore {
    pins: BTreeMap<String, HostKeyFingerprint>,
}

impl HostKeyStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pin the expected host key for a machine identity. Pinning a different
    /// key for an already pinned machine is rejected.
    pub fn pin_expected(
        &mut self,
        machine: &MachineIdentity,
        expected: HostKeyFingerprint,
    ) -> Result<(), HostModelError> {
        if let Some(pinned) = self.pins.get(&machine.id) {
            return verify_pin(&machine.id, pinned, &expected);
        }
        self.pins.insert(machine.id.clone(), expected);
        Ok(())
    }

    /// Verify an observed host key against the machine's expected pin.
    pub fn verify(
        &self,
        machine: &MachineIdentity,
        observed: &HostKeyFingerprint,
    ) -> Result<VerifiedHostKey, HostModelError> {
        let Some(pinned) = self.pins.get(&machine.id) else {
            return Err(HostModelError::HostKeyNotPinned {
                machine_id: machine.id.clone(),
            });
        };
        verify_pin(&machine.id, pinned, observed)?;
        Ok(VerifiedHostKey {
            machine_id: machine.id.clone(),
            fingerprint: observed.clone(),
            attempt: 0,
        })
    }

    pub fn pinned(&self, machine_id: &str) -> Option<&HostKeyFingerprint> {
        self.pins.get(machine_id)
    }
}

fn verify_pin(
    machine_id: &str,
    expected: &HostKeyFingerprint,
    actual: &HostKeyFingerprint,
) -> Result<(), HostModelError> {
    if expected == actual {
        Ok(())
    } else {
        Err(HostModelError::HostKeyMismatch {
            machine_id: machine_id.into(),
            expected: expected.clone(),
            actual: actual.clone(),
        })
    }
}

/// Structured connection failure suitable for launcher messages and retries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionFailure {
    WaitingForVm {
        machine: MachineIdentity,
        detail: String,
    },
    Resolve {
        machine: MachineIdentity,
        error: Box<HostModelError>,
    },
    HostKey {
        machine: MachineIdentity,
        error: Box<HostModelError>,
    },
    InvalidTransition {
        stage: ConnectionStage,
        action: &'static str,
    },
    Transport {
        endpoint: Box<ResolvedEndpoint>,
        message: String,
    },
}

impl ConnectionFailure {
    pub fn is_waiting(&self) -> bool {
        matches!(self, Self::WaitingForVm { .. })
    }

    pub fn message(&self) -> String {
        match self {
            Self::WaitingForVm { machine, detail } if detail.is_empty() => {
                format!("Waiting for {} to get an address.", machine.name)
            }
            Self::WaitingForVm { machine, detail } => {
                format!("Waiting for {} to get an address. {detail}", machine.name)
            }
            Self::Resolve { machine, error } => {
                format!("Could not resolve {}: {error}", machine.name)
            }
            Self::HostKey { machine, error } => {
                format!("Refused connection to {}: {error}", machine.name)
            }
            Self::InvalidTransition { stage, action } => {
                format!("Cannot {action} while connection is {}.", stage.label())
            }
            Self::Transport { endpoint, message } if message.is_empty() => {
                format!(
                    "Could not connect to {} at {}.",
                    endpoint.machine.name, endpoint.host
                )
            }
            Self::Transport { endpoint, message } => format!(
                "Could not connect to {} at {}. {message}",
                endpoint.machine.name, endpoint.host
            ),
        }
    }
}

impl fmt::Display for ConnectionFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message())
    }
}

impl Error for ConnectionFailure {}

/// Coarse stage for launcher UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionStage {
    Idle,
    WaitingForVm,
    Resolving,
    Connecting,
    Connected,
    Failed,
}

impl ConnectionStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::WaitingForVm => "Waiting for VM",
            Self::Resolving => "Resolving",
            Self::Connecting => "Connecting",
            Self::Connected => "Connected",
            Self::Failed => "Failed",
        }
    }
}

/// Structured connection state for one machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Idle,
    WaitingForVm {
        machine: MachineIdentity,
        detail: String,
    },
    ResolvingEndpoint {
        machine: MachineIdentity,
    },
    Connecting {
        endpoint: ResolvedEndpoint,
    },
    Connected {
        endpoint: ResolvedEndpoint,
    },
    Failed {
        failure: ConnectionFailure,
    },
}

impl ConnectionState {
    pub fn stage(&self) -> ConnectionStage {
        match self {
            Self::Idle => ConnectionStage::Idle,
            Self::WaitingForVm { .. } => ConnectionStage::WaitingForVm,
            Self::ResolvingEndpoint { .. } => ConnectionStage::Resolving,
            Self::Connecting { .. } => ConnectionStage::Connecting,
            Self::Connected { .. } => ConnectionStage::Connected,
            Self::Failed { .. } => ConnectionStage::Failed,
        }
    }

    pub fn failure(&self) -> Option<&ConnectionFailure> {
        match self {
            Self::Failed { failure } => Some(failure),
            _ => None,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Idle => "Ready to connect.".into(),
            Self::WaitingForVm { machine, detail } => ConnectionFailure::WaitingForVm {
                machine: machine.clone(),
                detail: detail.clone(),
            }
            .message(),
            Self::ResolvingEndpoint { machine } => {
                format!("Resolving endpoint for {}...", machine.name)
            }
            Self::Connecting { endpoint } => format!(
                "Connecting to {} at {}...",
                endpoint.machine.name, endpoint.host
            ),
            Self::Connected { endpoint } => format!("Connected to {}.", endpoint.machine.name),
            Self::Failed { failure } => failure.message(),
        }
    }
}

/// Drives connect and reconnect attempts for one saved machine.
///
/// The tracker owns the host-key pin store keyed by machine identity. Calling
/// [`begin_connect`](Self::begin_connect) again for a reconnect discards any
/// earlier endpoint and re-resolves the VM address through the provider.
/// Reaching [`ConnectionState::Connected`] requires verified host-key proof
/// from [`verify_host_key`](Self::verify_host_key) passed to
/// [`mark_connected`](Self::mark_connected).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionTracker {
    state: ConnectionState,
    host_keys: HostKeyStore,
    attempt: u64,
}

impl Default for ConnectionTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectionTracker {
    pub fn new() -> Self {
        Self {
            state: ConnectionState::Idle,
            host_keys: HostKeyStore::new(),
            attempt: 0,
        }
    }

    pub fn state(&self) -> &ConnectionState {
        &self.state
    }

    pub fn host_keys(&self) -> &HostKeyStore {
        &self.host_keys
    }

    pub fn host_keys_mut(&mut self) -> &mut HostKeyStore {
        &mut self.host_keys
    }

    pub fn idle(&mut self) {
        self.state = ConnectionState::Idle;
    }

    /// Resolve the machine's current endpoint and move to the connecting
    /// state. Waiting for a VM and resolution failures update `state` to a
    /// structured waiting/failed value before returning the failure.
    pub fn begin_connect(
        &mut self,
        model: &HostModel<'_>,
        machine: &Machine,
        provider: &dyn VmAddressProvider,
    ) -> Result<ResolvedEndpoint, ConnectionFailure> {
        let identity = machine.identity();
        self.attempt = self.attempt.saturating_add(1);
        self.state = ConnectionState::ResolvingEndpoint {
            machine: identity.clone(),
        };
        match model.resolve(machine, provider) {
            Ok(endpoint) => {
                self.state = ConnectionState::Connecting {
                    endpoint: endpoint.clone(),
                };
                Ok(endpoint)
            }
            Err(HostModelError::VmWaiting { detail, .. }) => {
                self.state = ConnectionState::WaitingForVm {
                    machine: identity.clone(),
                    detail: detail.clone(),
                };
                Err(ConnectionFailure::WaitingForVm {
                    machine: identity,
                    detail,
                })
            }
            Err(error) => {
                let failure = ConnectionFailure::Resolve {
                    machine: identity,
                    error: Box::new(error),
                };
                self.state = ConnectionState::Failed {
                    failure: failure.clone(),
                };
                Err(failure)
            }
        }
    }

    /// Verify an observed host key for the endpoint currently connecting.
    /// Returns proof required by [`mark_connected`](Self::mark_connected); a
    /// mismatch or missing pin moves the tracker to the failed state.
    pub fn verify_host_key(
        &mut self,
        observed: &HostKeyFingerprint,
    ) -> Result<VerifiedHostKey, ConnectionFailure> {
        let endpoint = match &self.state {
            ConnectionState::Connecting { endpoint } => endpoint.clone(),
            _ => {
                return Err(ConnectionFailure::InvalidTransition {
                    stage: self.state.stage(),
                    action: "verify a host key",
                });
            }
        };
        match self.host_keys.verify(&endpoint.machine, observed) {
            Ok(mut proof) => {
                proof.attempt = self.attempt;
                Ok(proof)
            }
            Err(error) => {
                let failure = ConnectionFailure::HostKey {
                    machine: endpoint.machine,
                    error: Box::new(error),
                };
                self.state = ConnectionState::Failed {
                    failure: failure.clone(),
                };
                Err(failure)
            }
        }
    }

    /// Transition from resolving/connecting to [`ConnectionState::Connected`]
    /// only with verified host-key proof for the connecting endpoint and this
    /// tracker's pinned key. Any unverified or mismatched proof fails the
    /// connection instead of becoming connected.
    pub fn mark_connected(&mut self, proof: VerifiedHostKey) -> Result<(), ConnectionFailure> {
        let endpoint = match &self.state {
            ConnectionState::Connecting { endpoint } => endpoint.clone(),
            _ => {
                return Err(ConnectionFailure::InvalidTransition {
                    stage: self.state.stage(),
                    action: "mark connected",
                });
            }
        };
        let verified = proof.attempt == self.attempt
            && proof.machine_id == endpoint.machine.id
            && self.host_keys.pinned(&endpoint.machine.id) == Some(&proof.fingerprint);
        if !verified {
            let failure = ConnectionFailure::HostKey {
                machine: endpoint.machine.clone(),
                error: Box::new(HostModelError::HostKeyNotVerified(
                    endpoint.machine.id.clone(),
                )),
            };
            self.state = ConnectionState::Failed {
                failure: failure.clone(),
            };
            return Err(failure);
        }
        self.state = ConnectionState::Connected { endpoint };
        Ok(())
    }

    pub fn fail_transport(
        &mut self,
        endpoint: ResolvedEndpoint,
        message: impl Into<String>,
    ) -> ConnectionFailure {
        let failure = ConnectionFailure::Transport {
            endpoint: Box::new(endpoint),
            message: message.into(),
        };
        self.state = ConnectionState::Failed {
            failure: failure.clone(),
        };
        failure
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{machine::VmSpecs, platform::SshMode, test_support::TestPlatform};
    use std::{fs, process::Command};

    const WORKSPACE: &str = "0123456789abcdef0123456789abcdef";
    const SEED_FINGERPRINT: &str = "SHA256:58W2hV7EVrRFr45qq6uJ3RtwLFI092Rek+4H+ojHPN8";
    const SEED_JSON: &str = include_str!("../../omsubsys-vm-contract/fixtures/seed/seed.json");

    fn vm_machine(user: &str, port: u16) -> Machine {
        Machine {
            name: "Dev VM".into(),
            connection: MachineConnection::Vm {
                workspace: Some(WORKSPACE.into()),
                user: user.into(),
                port,
                unattended: false,
                specs: VmSpecs::default(),
            },
        }
    }

    fn static_machine(destination: &str) -> Machine {
        Machine {
            name: destination.into(),
            connection: MachineConnection::Remote {
                destination: destination.into(),
            },
        }
    }

    fn fingerprint(value: &str) -> HostKeyFingerprint {
        HostKeyFingerprint::new(value).unwrap()
    }

    fn fixture_seed() -> FirstBootSeed {
        FirstBootSeed::parse(SEED_JSON.as_bytes()).unwrap()
    }

    struct PanicProvider;

    impl VmAddressProvider for PanicProvider {
        fn current_ipv4(
            &self,
            _request: &VmAddressRequest<'_>,
        ) -> Result<Ipv4Addr, VmAddressError> {
            panic!("static SSH targets must not query a VM address provider");
        }
    }

    struct FixedProvider(Result<Ipv4Addr, VmAddressError>);

    impl VmAddressProvider for FixedProvider {
        fn current_ipv4(
            &self,
            _request: &VmAddressRequest<'_>,
        ) -> Result<Ipv4Addr, VmAddressError> {
            self.0.clone()
        }
    }

    #[test]
    fn host_key_fingerprints_require_openssh_sha256_form() {
        let valid = fingerprint(SEED_FINGERPRINT);
        assert_eq!(valid.as_str(), SEED_FINGERPRINT);
        assert!(HostKeyFingerprint::new(format!("SHA256:{}", "A".repeat(43))).is_ok());

        let mut invalid = vec![
            String::new(),
            "key-a".into(),
            "SHA256:".into(),
            "SHA1:58W2hV7EVrRFr45qq6uJ3RtwLFI092Rek+4H+ojHPN8".into(),
            "sha256:58W2hV7EVrRFr45qq6uJ3RtwLFI092Rek+4H+ojHPN8".into(),
            "SHA256:short".into(),
            format!("SHA256:{}", "A".repeat(42)),
            format!("SHA256:{}A", "A".repeat(43)),
            format!("SHA256:{}=", "A".repeat(43)),
            format!("SHA256:{} ", "A".repeat(43)),
            format!("SHA256:{}\n", "A".repeat(43)),
        ];
        let mut bad_char = SEED_FINGERPRINT.to_string();
        bad_char.pop();
        bad_char.push('!');
        invalid.push(bad_char);
        for value in invalid {
            assert!(
                matches!(
                    HostKeyFingerprint::new(value.clone()),
                    Err(HostModelError::InvalidHostKey(_))
                ),
                "accepted invalid fingerprint {value:?}"
            );
        }
    }

    #[test]
    fn static_ssh_targets_describe_without_a_provider_or_connection() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);

        let studio = static_machine("studio");
        let spec = model.describe(&studio).unwrap();
        let EndpointSpec::Static(endpoint) = &spec else {
            panic!("static SSH targets must describe as static endpoints");
        };
        assert_eq!(endpoint.machine, studio.identity());
        assert_eq!(endpoint.machine.kind, MachineKind::Remote);
        assert_eq!(endpoint.host, "studio");
        assert_eq!(endpoint.user, None);
        assert_eq!(endpoint.port, 22);
        assert_eq!(endpoint.destination, "studio");
        assert!(!endpoint.dynamic);
        assert_eq!(endpoint.identity_file, None);
        assert_eq!(endpoint.known_hosts_file, None);
        assert_eq!(endpoint.host_key_alias, None);
        assert_eq!(
            endpoint.host_key_identity(),
            HostKeyIdentity::Destination("studio".into())
        );
        assert_eq!(
            model.resolve(&studio, &PanicProvider).unwrap(),
            endpoint.clone()
        );

        let backup = static_machine("user@backup");
        let EndpointSpec::Static(endpoint) = model.describe(&backup).unwrap() else {
            panic!("expected a static endpoint");
        };
        assert_eq!(endpoint.machine.id, "ssh:user@backup");
        assert_eq!(endpoint.host, "backup");
        assert_eq!(endpoint.user.as_deref(), Some("user"));
        assert_eq!(endpoint.destination, "user@backup");
        assert_eq!(model.resolve(&backup, &PanicProvider).unwrap(), endpoint);
    }

    #[test]
    fn legacy_hosts_keep_static_and_local_vm_endpoint_behaviour() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);

        let ssh = Host::parse("user@box").unwrap();
        let endpoint = model.resolve_host(&ssh);
        assert_eq!(endpoint.machine.kind, MachineKind::Remote);
        assert_eq!(endpoint.destination, "user@box");
        assert_eq!(endpoint.host, "box");
        assert_eq!(endpoint.user.as_deref(), Some("user"));
        assert_eq!(endpoint.identity_file, None);
        assert_eq!(endpoint.known_hosts_file, None);
        assert!(!endpoint.dynamic);

        let vm = Host::parse("vm://guest:2222").unwrap();
        let endpoint = model.resolve_host(&vm);
        assert_eq!(endpoint.machine.kind, MachineKind::Vm);
        assert_eq!(endpoint.machine.name, "vm://guest:2222");
        assert_eq!(endpoint.host, "127.0.0.1");
        assert_eq!(endpoint.destination, "127.0.0.1");
        assert_eq!(endpoint.user.as_deref(), Some("guest"));
        assert_eq!(endpoint.port, 2222);
        assert_eq!(
            endpoint.identity_file,
            Some(platform.vm_ssh_directory().join("client"))
        );
        assert_eq!(
            endpoint.known_hosts_file,
            Some(platform.vm_ssh_directory().join("known_hosts"))
        );
        assert_eq!(endpoint.host_key_alias, None);
        assert!(!endpoint.dynamic);
    }

    #[test]
    fn dynamic_vm_endpoint_resolves_current_address_with_stable_identity() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let machine = vm_machine("guest", 2222);
        let identity = machine.identity();

        let spec = model.describe(&machine).unwrap();
        let EndpointSpec::Dynamic(vm) = &spec else {
            panic!("managed VMs describe as dynamic endpoints");
        };
        assert_eq!(vm.machine, identity);
        assert_eq!(vm.machine.id, format!("vm:{WORKSPACE}"));
        assert_eq!(vm.user, "guest");
        assert_eq!(vm.port, 2222);
        assert_eq!(vm.identity_file, platform.vm_ssh_directory().join("client"));
        assert_eq!(vm.host_key_alias, format!("omsubsys-vm-{WORKSPACE}"));
        assert_eq!(
            vm.known_hosts_file,
            platform
                .vm_ssh_directory()
                .join("machines")
                .join(&vm.host_key_alias)
                .join("known_hosts")
        );
        assert_ne!(
            vm.known_hosts_file,
            platform.vm_ssh_directory().join("known_hosts")
        );

        let first: Ipv4Addr = "192.168.64.10".parse().unwrap();
        let second: Ipv4Addr = "192.168.64.25".parse().unwrap();
        let mut addresses = StaticVmAddresses::new().with(identity.id.clone(), first);
        let initial = model.resolve(&machine, &addresses).unwrap();
        assert!(initial.dynamic);
        assert_eq!(initial.machine, identity);
        assert_eq!(initial.host, "192.168.64.10");
        assert_eq!(initial.destination, "192.168.64.10");
        assert_eq!(initial.user.as_deref(), Some("guest"));
        assert_eq!(initial.port, 2222);
        assert_eq!(
            initial.identity_file,
            Some(platform.vm_ssh_directory().join("client"))
        );
        assert_eq!(initial.known_hosts_file, Some(vm.known_hosts_file.clone()));
        assert_eq!(
            initial.host_key_identity(),
            HostKeyIdentity::MachineAlias(vm.host_key_alias.clone())
        );

        addresses.set(identity.id.clone(), second);
        let reconnected = model.resolve(&machine, &addresses).unwrap();
        assert_eq!(reconnected.host, "192.168.64.25");
        assert_eq!(reconnected.machine, initial.machine);
        assert_eq!(reconnected.host_key_identity(), initial.host_key_identity());
        assert_eq!(reconnected.known_hosts_file, initial.known_hosts_file);
    }

    #[test]
    fn legacy_local_vm_placeholders_normalise_to_a_valid_endpoint() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let endpoint = model.resolve_host(&Host::LocalVm {
            target: "vm://guest:2222".into(),
            user: "local".into(),
            port: 2222,
        });
        assert_eq!(endpoint.host, "127.0.0.1");
        assert_eq!(endpoint.destination, "127.0.0.1");
        assert_eq!(endpoint.user.as_deref(), Some("guest"));
        assert_eq!(endpoint.machine.name, "vm://guest:2222");

        let endpoint = model.resolve_host(&Host::LocalVm {
            target: String::new(),
            user: "local".into(),
            port: 2222,
        });
        assert_eq!(endpoint.host, "127.0.0.1");
        assert_eq!(endpoint.destination, "127.0.0.1");
        assert_eq!(endpoint.user, None);
    }

    #[test]
    fn install_rejects_a_stale_known_hosts_pin_on_disk() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let machine = vm_machine("scott", 2222);
        let identity = machine.identity();
        let seed = fixture_seed();
        let pin = model.seed_host_key_pin(&machine, &seed).unwrap();

        let mut other_seed = fixture_seed();
        let other_key = omsubsys_vm_contract::SigningKey::from_bytes(&[0x55; 32]);
        other_seed.guest_host_key.public_key =
            omsubsys_vm_contract::encode_ssh_ed25519_public_key(&other_key.verifying_key(), None)
                .unwrap();
        let stale = model.seed_host_key_pin(&machine, &other_seed).unwrap();
        platform
            .write_atomic(
                &pin.known_hosts_file,
                stale.known_hosts_contents().as_bytes(),
            )
            .unwrap();

        let mut store = HostKeyStore::new();
        let error = pin.install(&platform, &mut store).unwrap_err();
        assert!(matches!(
            error,
            HostModelError::HostKeyMismatch { ref machine_id, ref expected, ref actual }
                if machine_id == &identity.id
                    && expected == pin.fingerprint()
                    && actual == stale.fingerprint()
        ));
        assert_eq!(
            fs::read_to_string(&pin.known_hosts_file).unwrap(),
            stale.known_hosts_contents()
        );
        assert!(store.pinned(&identity.id).is_none());

        // Installing the matching pin over a compatible pre-existing file is
        // idempotent and still records the expected pin.
        platform
            .write_atomic(&pin.known_hosts_file, pin.known_hosts_contents().as_bytes())
            .unwrap();
        let mut store = HostKeyStore::new();
        pin.install(&platform, &mut store).unwrap();
        assert_eq!(store.pinned(&identity.id), Some(pin.fingerprint()));
        assert_eq!(
            fs::read_to_string(&pin.known_hosts_file).unwrap(),
            pin.known_hosts_contents()
        );
    }

    #[test]
    fn seed_guest_host_key_builds_alias_keyed_per_vm_pin_without_tofu() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let machine = vm_machine("scott", 2222);
        let identity = machine.identity();
        let alias = format!("omsubsys-vm-{WORKSPACE}");
        let seed = fixture_seed();
        let expected = HostKeyPin::from_seed(&seed, &alias, 2222).unwrap();
        let pin = model.seed_host_key_pin(&machine, &seed).unwrap();

        assert_eq!(pin.machine, identity);
        assert_eq!(pin.host_key_alias, alias);
        assert_eq!(pin.host_pattern(), format!("[{alias}]:2222"));
        assert_eq!(pin.public_key_base64(), expected.public_key_base64);
        assert_eq!(pin.fingerprint().as_str(), expected.fingerprint_sha256);
        assert_eq!(pin.fingerprint().as_str(), SEED_FINGERPRINT);
        assert_eq!(pin.known_hosts_line(), expected.known_hosts_line());
        assert_eq!(pin.known_hosts_contents(), expected.known_hosts_file());
        assert_eq!(
            pin.known_hosts_file,
            platform
                .vm_ssh_directory()
                .join("machines")
                .join(&alias)
                .join("known_hosts")
        );

        let mut store = HostKeyStore::new();
        pin.install(&platform, &mut store).unwrap();
        assert_eq!(
            fs::read_to_string(&pin.known_hosts_file).unwrap(),
            pin.known_hosts_contents()
        );
        assert_eq!(store.pinned(&identity.id), Some(pin.fingerprint()));
        assert!(
            store
                .verify(&identity, &fingerprint(SEED_FINGERPRINT))
                .is_ok()
        );

        let mut failed_pin = pin.clone();
        failed_pin.known_hosts_file = pin.known_hosts_file.join("blocked");
        let mut empty_store = HostKeyStore::new();
        assert!(matches!(
            failed_pin.install(&platform, &mut empty_store),
            Err(HostModelError::HostKeyStorage(_))
        ));
        assert!(empty_store.pinned(&identity.id).is_none());

        // A different seed host key for the same machine cannot replace the
        // installed pin or known_hosts file.
        let mut other_seed = fixture_seed();
        let other_key = omsubsys_vm_contract::SigningKey::from_bytes(&[0x45; 32]);
        other_seed.guest_host_key.public_key =
            omsubsys_vm_contract::encode_ssh_ed25519_public_key(&other_key.verifying_key(), None)
                .unwrap();
        let other_pin = model.seed_host_key_pin(&machine, &other_seed).unwrap();
        assert_ne!(other_pin.fingerprint(), pin.fingerprint());
        let before = fs::read(&pin.known_hosts_file).unwrap();
        assert!(matches!(
            other_pin.install(&platform, &mut store),
            Err(HostModelError::HostKeyMismatch { .. })
        ));
        assert_eq!(fs::read(&pin.known_hosts_file).unwrap(), before);

        // Seed pins apply only to managed VMs.
        assert!(matches!(
            model.seed_host_key_pin(&static_machine("studio"), &seed),
            Err(HostModelError::InvalidMachine(_))
        ));
    }

    #[test]
    fn reconnect_after_address_change_keeps_pin_and_rejects_a_different_key() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let machine = vm_machine("guest", 2222);
        let identity = machine.identity();
        let key_a = fingerprint(SEED_FINGERPRINT);
        let key_b = fingerprint(&format!("SHA256:{}", "A".repeat(43)));
        let first: Ipv4Addr = "192.168.64.10".parse().unwrap();
        let second: Ipv4Addr = "192.168.64.11".parse().unwrap();
        let mut addresses = StaticVmAddresses::new().with(identity.id.clone(), first);
        let mut tracker = ConnectionTracker::new();
        tracker
            .host_keys_mut()
            .pin_expected(&identity, key_a.clone())
            .unwrap();
        assert_eq!(tracker.state().stage(), ConnectionStage::Idle);

        let initial = tracker.begin_connect(&model, &machine, &addresses).unwrap();
        assert_eq!(initial.host, "192.168.64.10");
        assert_eq!(tracker.state().stage(), ConnectionStage::Connecting);
        let proof = tracker.verify_host_key(&key_a).unwrap();
        assert_eq!(proof.machine_id(), identity.id);
        tracker.mark_connected(proof).unwrap();
        assert_eq!(tracker.state().stage(), ConnectionStage::Connected);

        addresses.set(identity.id.clone(), second);
        let reconnected = tracker.begin_connect(&model, &machine, &addresses).unwrap();
        assert_eq!(reconnected.host, "192.168.64.11");
        assert_eq!(reconnected.machine, identity);
        assert!(matches!(
            reconnected.host_key_identity(),
            HostKeyIdentity::MachineAlias(_)
        ));
        assert_eq!(
            reconnected.host_key_alias,
            initial_alias(&machine, &platform)
        );
        let proof = tracker.verify_host_key(&key_a).unwrap();
        tracker.mark_connected(proof).unwrap();
        assert_eq!(tracker.state().stage(), ConnectionStage::Connected);
        assert_eq!(tracker.host_keys().pinned(&identity.id), Some(&key_a));

        tracker.begin_connect(&model, &machine, &addresses).unwrap();
        let failure = tracker.verify_host_key(&key_b).unwrap_err();
        let ConnectionFailure::HostKey { error, .. } = &failure else {
            panic!("expected a host-key failure, got {failure:?}");
        };
        assert!(
            matches!(
                error.as_ref(),
                HostModelError::HostKeyMismatch {
                    machine_id,
                    expected,
                    actual,
                } if machine_id == &identity.id
                    && expected == &key_a
                    && actual == &key_b
            ),
            "{error:?}"
        );
        assert_eq!(tracker.state().stage(), ConnectionStage::Failed);
        assert!(failure.message().contains("Host key mismatch"));
        assert!(failure.message().contains(&identity.id));
        assert!(!failure.is_waiting());
    }

    #[test]
    fn connected_requires_verified_host_key_proof() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let machine = vm_machine("guest", 2222);
        let identity = machine.identity();
        let key_a = fingerprint(SEED_FINGERPRINT);
        let key_b = fingerprint(&format!("SHA256:{}", "A".repeat(43)));
        let address: Ipv4Addr = "192.168.64.10".parse().unwrap();
        let addresses = StaticVmAddresses::new().with(identity.id.clone(), address);

        // Without a pinned expected key, verifying an observed key fails and
        // there is no proof that could transition to Connected.
        let mut tracker = ConnectionTracker::new();
        tracker.begin_connect(&model, &machine, &addresses).unwrap();
        assert_eq!(tracker.state().stage(), ConnectionStage::Connecting);
        let failure = tracker.verify_host_key(&key_a).unwrap_err();
        assert!(matches!(
            failure,
            ConnectionFailure::HostKey { ref error, .. }
                if matches!(error.as_ref(), HostModelError::HostKeyNotPinned { .. })
        ));
        assert_eq!(tracker.state().stage(), ConnectionStage::Failed);

        // A mismatched observed key fails verification and cannot connect.
        let mut tracker = ConnectionTracker::new();
        tracker
            .host_keys_mut()
            .pin_expected(&identity, key_a.clone())
            .unwrap();
        tracker.begin_connect(&model, &machine, &addresses).unwrap();
        let failure = tracker.verify_host_key(&key_b).unwrap_err();
        assert!(matches!(
            failure,
            ConnectionFailure::HostKey { ref error, .. }
                if matches!(error.as_ref(), HostModelError::HostKeyMismatch { .. })
        ));
        assert_eq!(tracker.state().stage(), ConnectionStage::Failed);

        assert!(matches!(
            tracker.mark_connected(VerifiedHostKey {
                machine_id: identity.id.clone(),
                fingerprint: key_a.clone(),
                attempt: 1,
            }),
            Err(ConnectionFailure::InvalidTransition {
                stage: ConnectionStage::Failed,
                ..
            })
        ));

        // Proof created for another machine identity is rejected even though
        // the tracker has a pin for its own machine.
        let other = MachineIdentity::new("vm:other", "Other VM", MachineKind::Vm);
        let mut tracker = ConnectionTracker::new();
        tracker
            .host_keys_mut()
            .pin_expected(&identity, key_a.clone())
            .unwrap();
        tracker
            .host_keys_mut()
            .pin_expected(&other, key_a.clone())
            .unwrap();
        tracker.begin_connect(&model, &machine, &addresses).unwrap();
        let other_proof = tracker.host_keys().verify(&other, &key_a).unwrap();
        let failure = tracker.mark_connected(other_proof).unwrap_err();
        assert!(matches!(
            failure,
            ConnectionFailure::HostKey { ref error, .. }
                if matches!(error.as_ref(), HostModelError::HostKeyNotVerified(_))
        ));
        assert_eq!(tracker.state().stage(), ConnectionStage::Failed);

        // Only successful verification produces the proof that reaches
        // Connected.
        let mut tracker = ConnectionTracker::new();
        tracker
            .host_keys_mut()
            .pin_expected(&identity, key_a.clone())
            .unwrap();
        tracker.begin_connect(&model, &machine, &addresses).unwrap();
        let proof = tracker.verify_host_key(&key_a).unwrap();
        assert_eq!(tracker.state().stage(), ConnectionStage::Connecting);
        tracker.mark_connected(proof).unwrap();
        assert_eq!(tracker.state().stage(), ConnectionStage::Connected);

        // A proof from an earlier connection attempt cannot be replayed to mark
        // a new reconnect connected without verifying that attempt.
        let mut tracker = ConnectionTracker::new();
        tracker
            .host_keys_mut()
            .pin_expected(&identity, key_a.clone())
            .unwrap();
        tracker.begin_connect(&model, &machine, &addresses).unwrap();
        let old_proof = tracker.verify_host_key(&key_a).unwrap();
        tracker.begin_connect(&model, &machine, &addresses).unwrap();
        let failure = tracker.mark_connected(old_proof).unwrap_err();
        assert!(matches!(
            failure,
            ConnectionFailure::HostKey { ref error, .. }
                if matches!(error.as_ref(), HostModelError::HostKeyNotVerified(_))
        ));
        assert_eq!(tracker.state().stage(), ConnectionStage::Failed);
    }

    fn initial_alias(machine: &Machine, platform: &TestPlatform) -> Option<String> {
        match HostModel::new(platform).describe(machine).unwrap() {
            EndpointSpec::Dynamic(vm) => Some(vm.host_key_alias),
            EndpointSpec::Static(_) => None,
        }
    }

    #[test]
    fn stale_address_is_not_reused_when_the_vm_is_waiting_or_unavailable() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let machine = vm_machine("guest", 2222);
        let identity = machine.identity();
        let key = fingerprint(SEED_FINGERPRINT);
        let first: Ipv4Addr = "192.168.64.10".parse().unwrap();
        let mut addresses = StaticVmAddresses::new().with(identity.id.clone(), first);
        let mut tracker = ConnectionTracker::new();
        tracker
            .host_keys_mut()
            .pin_expected(&identity, key.clone())
            .unwrap();

        tracker.begin_connect(&model, &machine, &addresses).unwrap();
        let proof = tracker.verify_host_key(&key).unwrap();
        tracker.mark_connected(proof).unwrap();
        assert_eq!(tracker.state().stage(), ConnectionStage::Connected);

        addresses.remove(&identity.id);
        let failure = tracker
            .begin_connect(&model, &machine, &addresses)
            .unwrap_err();
        assert!(failure.is_waiting());
        assert_eq!(tracker.state().stage(), ConnectionStage::WaitingForVm);
        let ConnectionState::WaitingForVm {
            machine: waiting,
            detail,
        } = tracker.state()
        else {
            panic!("expected waiting state");
        };
        assert_eq!(waiting, &identity);
        assert!(detail.contains(&identity.id));
        assert!(tracker.state().message().contains("Waiting for Dev VM"));
        assert!(!tracker.state().message().contains("192.168.64.10"));

        let unavailable = FixedProvider(Err(VmAddressError::Unavailable(
            "Hyper-V RPC failed".into(),
        )));
        let failure = tracker
            .begin_connect(&model, &machine, &unavailable)
            .unwrap_err();
        assert!(!failure.is_waiting());
        assert_eq!(tracker.state().stage(), ConnectionStage::Failed);
        assert!(failure.message().contains("Could not resolve Dev VM"));
        assert!(failure.message().contains("Hyper-V RPC failed"));
    }

    #[test]
    fn connection_states_describe_waiting_resolving_connecting_connected_and_failed() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let machine = vm_machine("guest", 2222);
        let identity = machine.identity();
        let key = fingerprint(SEED_FINGERPRINT);
        let address: Ipv4Addr = "192.168.64.10".parse().unwrap();

        let idle = ConnectionState::Idle;
        assert_eq!(idle.stage(), ConnectionStage::Idle);
        assert_eq!(idle.message(), "Ready to connect.");

        let resolving = ConnectionState::ResolvingEndpoint {
            machine: identity.clone(),
        };
        assert_eq!(resolving.stage(), ConnectionStage::Resolving);
        assert_eq!(resolving.message(), "Resolving endpoint for Dev VM...");

        let mut tracker = ConnectionTracker::new();
        let waiting = FixedProvider(Err(VmAddressError::Waiting("VM is starting".into())));
        let failure = tracker
            .begin_connect(&model, &machine, &waiting)
            .unwrap_err();
        assert!(failure.is_waiting());
        assert_eq!(tracker.state().stage(), ConnectionStage::WaitingForVm);
        assert!(tracker.state().message().contains("VM is starting"));

        tracker
            .host_keys_mut()
            .pin_expected(&identity, key.clone())
            .unwrap();
        let provider = StaticVmAddresses::new().with(identity.id.clone(), address);
        let endpoint = tracker.begin_connect(&model, &machine, &provider).unwrap();
        assert_eq!(tracker.state().stage(), ConnectionStage::Connecting);
        assert_eq!(
            tracker.state().message(),
            "Connecting to Dev VM at 192.168.64.10..."
        );
        let proof = tracker.verify_host_key(&key).unwrap();
        tracker.mark_connected(proof).unwrap();
        assert_eq!(tracker.state().stage(), ConnectionStage::Connected);
        assert_eq!(tracker.state().message(), "Connected to Dev VM.");

        let failure = tracker.fail_transport(endpoint, "SSH handshake timed out");
        assert_eq!(tracker.state().stage(), ConnectionStage::Failed);
        assert_eq!(tracker.state().failure(), Some(&failure));
        assert!(failure.message().contains("192.168.64.10"));
        assert!(failure.message().contains("SSH handshake timed out"));
        assert!(matches!(
            tracker.state(),
            ConnectionState::Failed {
                failure: ConnectionFailure::Transport { .. }
            }
        ));
    }

    #[test]
    fn invalid_vm_user_fails_describing_with_the_existing_message() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let machine = vm_machine("", 2222);
        assert_eq!(
            model.describe(&machine).unwrap_err().to_string(),
            "Enter your Omarchy guest username."
        );
    }

    #[test]
    fn test_platform_ssh_endpoint_command_is_the_platform_boundary() {
        let platform = TestPlatform::new();
        let model = HostModel::new(&platform);
        let endpoint = model.resolve_host(&Host::parse("studio").unwrap());
        assert_eq!(
            platform
                .ssh_endpoint_command(&endpoint, SshMode::Interactive)
                .get_program(),
            Command::new("ssh").get_program()
        );
    }
}
