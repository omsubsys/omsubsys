//! Windows OpenSSH discovery, per-machine configuration generation and the
//! core [`Platform`] adapter.

use crate::{
    SshError, SshOperation,
    known_hosts::{host_pattern, validate_known_hosts_contents, validate_known_hosts_for_pattern},
};
use omsubsys_core::{
    host::Host,
    host_model::{HostModel, MachineIdentity, MachineKind, ResolvedEndpoint},
    platform::{ChildPipes, Platform, SshMode},
    remote::App,
    transport::Task,
};
use omsubsys_windows::AppData;
use std::{
    env, fs, io,
    path::{Component, Path, PathBuf},
    process::Command,
    time::Duration,
};

/// Default Windows OpenSSH agent named pipe.
pub const WINDOWS_AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";
/// Default product directory under `%LOCALAPPDATA%`.
pub const DEFAULT_PRODUCT: &str = "omsubsys";

/// How remote SSH hosts locate the authentication agent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AgentSetting {
    /// Use the Windows OpenSSH agent named pipe
    /// (`\\.\pipe\openssh-ssh-agent`).
    #[default]
    WindowsAgent,
    /// Use an explicit `IdentityAgent` value (for example another local agent
    /// pipe or socket).
    Custom(String),
    /// Disable agent authentication (`IdentityAgent none`), as used for VMs.
    None,
}

impl AgentSetting {
    pub fn ssh_value(&self) -> Option<&str> {
        match self {
            Self::WindowsAgent => Some(WINDOWS_AGENT_PIPE),
            Self::Custom(value) => Some(value),
            Self::None => None,
        }
    }
}

/// Options for constructing a [`WindowsSshPlatform`].
#[derive(Clone, Debug)]
pub struct WindowsSshOptions {
    /// Owner-only app-data product directory under `%LOCALAPPDATA%`.
    pub product: String,
    /// Explicit `ssh.exe` path. `None` locates Windows OpenSSH.
    pub ssh_program: Option<PathBuf>,
    /// User OpenSSH configuration included for static SSH hosts. `None` uses
    /// `%USERPROFILE%\.ssh\config`.
    pub user_ssh_config: Option<PathBuf>,
    /// User `known_hosts` file trusted in addition to each machine's dedicated
    /// file for static SSH hosts. `None` uses `%USERPROFILE%\.ssh\known_hosts`.
    pub user_known_hosts: Option<PathBuf>,
    /// Include [`user_ssh_config`](Self::user_ssh_config) when it exists.
    pub include_user_ssh_config: bool,
    /// Include [`user_known_hosts`](Self::user_known_hosts) when it exists.
    pub include_user_known_hosts: bool,
    /// Agent policy for static SSH hosts. VMs always use `IdentityAgent none`.
    pub identity_agent: AgentSetting,
    /// `ConnectTimeout` for interactive/probe SSH commands.
    pub connect_timeout: Duration,
    /// `ConnectTimeout` for `SshMode::Probe`.
    pub probe_connect_timeout: Duration,
    /// Overall operation timeout for probe operations.
    pub probe_timeout: Duration,
    /// Overall operation timeout for catalogue operations.
    pub operation_timeout: Duration,
}

impl Default for WindowsSshOptions {
    fn default() -> Self {
        Self {
            product: DEFAULT_PRODUCT.to_owned(),
            ssh_program: None,
            user_ssh_config: None,
            user_known_hosts: None,
            include_user_ssh_config: true,
            include_user_known_hosts: true,
            identity_agent: AgentSetting::default(),
            connect_timeout: Duration::from_secs(8),
            probe_connect_timeout: Duration::from_secs(3),
            probe_timeout: Duration::from_secs(10),
            operation_timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Debug)]
enum Storage {
    #[cfg_attr(not(windows), allow(dead_code))]
    AppData(AppData),
    #[cfg(test)]
    Directory(PathBuf),
}

impl Storage {
    fn root(&self) -> &Path {
        match self {
            Self::AppData(app) => app.root(),
            #[cfg(test)]
            Self::Directory(root) => root,
        }
    }

    fn ensure_dir(&self, path: &Path) -> io::Result<()> {
        match self {
            Self::AppData(app) => {
                let root = app.root();
                if path == root {
                    return Ok(());
                }
                let relative = relative_under_root(root, path)?;
                app.ensure_dir(relative).map(|_| ())
            }
            #[cfg(test)]
            Self::Directory(_) => fs::create_dir_all(path),
        }
    }

    fn write_private(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        match self {
            Self::AppData(app) => {
                let root = app.root();
                if let Ok(relative) = relative_under_root(root, path) {
                    app.write_file(relative, contents).map(|_| ())
                } else {
                    #[cfg(windows)]
                    {
                        omsubsys_windows::write_private_file(path, contents)
                    }
                    #[cfg(not(windows))]
                    {
                        let _ = (path, contents);
                        Err(io::Error::new(
                            io::ErrorKind::Unsupported,
                            "private file writes outside app data are only supported on Windows",
                        ))
                    }
                }
            }
            #[cfg(test)]
            Self::Directory(_) => {
                if let Some(parent) = path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent)?;
                }
                #[cfg(windows)]
                {
                    omsubsys_windows::write_private_file(path, contents)
                }
                #[cfg(unix)]
                {
                    use std::{io::Write, os::unix::fs::OpenOptionsExt};
                    ensure_regular_write_target(path)?;
                    fs::OpenOptions::new()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .mode(0o600)
                        .open(path)?
                        .write_all(contents)
                }
                #[cfg(not(any(windows, unix)))]
                {
                    fs::write(path, contents)
                }
            }
        }
    }

    fn ensure_file(&self, path: &Path) -> io::Result<()> {
        match fs::symlink_metadata(path) {
            Ok(metadata) => {
                if metadata.is_file() && !metadata.file_type().is_symlink() {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("{} exists and is not a regular file", path.display()),
                    ))
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    self.ensure_dir(parent)?;
                }
                self.write_private(path, b"")
            }
            Err(error) => Err(error),
        }
    }
}

fn relative_under_root(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let relative = path.strip_prefix(root).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is outside {}", path.display(), root.display()),
        )
    })?;
    if relative.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path must name an entry below the app data root",
        ));
    }
    if relative
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
    {
        Ok(relative.to_path_buf())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains non-normal components",
        ))
    }
}

#[cfg(all(test, unix))]
fn ensure_regular_write_target(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} exists and is not a regular file", path.display()),
            ))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Locate Windows OpenSSH (`%SystemRoot%\System32\OpenSSH\ssh.exe` first, then
/// `ssh.exe` entries on `PATH`).
pub fn locate_openssh() -> Result<PathBuf, SshError> {
    let system_root = env::var_os("SystemRoot").map(PathBuf::from);
    let path_dirs = env::var_os("PATH")
        .map(|path| env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default();
    find_openssh(system_root.as_deref(), &path_dirs)
}

/// Locate `ssh.exe` from an explicit `SystemRoot` and `PATH` entry list.
pub fn find_openssh(
    system_root: Option<&Path>,
    path_dirs: &[PathBuf],
) -> Result<PathBuf, SshError> {
    let mut searched = Vec::new();
    let mut candidates = Vec::new();
    if let Some(root) = system_root {
        candidates.push(root.join("System32").join("OpenSSH").join("ssh.exe"));
    }
    candidates.extend(path_dirs.iter().map(|dir| dir.join("ssh.exe")));
    for candidate in candidates {
        searched.push(candidate.clone());
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    searched.dedup();
    Err(SshError::OpenSshNotFound { searched })
}

/// Paths and effective policy generated for one resolved SSH endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedMachine {
    pub machine: MachineIdentity,
    pub directory: PathBuf,
    pub config_file: PathBuf,
    pub dedicated_known_hosts: PathBuf,
    pub known_hosts_files: Vec<PathBuf>,
    pub identity_file: Option<PathBuf>,
    pub host_key_alias: Option<String>,
    pub user_config: Option<PathBuf>,
    pub dynamic: bool,
    pub kind: MachineKind,
}

/// Windows OpenSSH platform adapter.
///
/// Implements [`omsubsys_core::platform::Platform`]: builds strict, per-machine
/// `ssh.exe` invocations, owns generated config/known_hosts files under
/// owner-only app data, and spawns every SSH child in a kill-on-close Job
/// Object without a console window.
#[derive(Debug)]
pub struct WindowsSshPlatform {
    ssh_program: PathBuf,
    storage: Storage,
    root: PathBuf,
    user_ssh_config: Option<PathBuf>,
    user_known_hosts: Option<PathBuf>,
    identity_agent: AgentSetting,
    connect_timeout: Duration,
    probe_connect_timeout: Duration,
    probe_timeout: Duration,
    operation_timeout: Duration,
}

impl WindowsSshPlatform {
    /// Open the production adapter using `%LOCALAPPDATA%\omsubsys` and the
    /// default Windows OpenSSH location/config.
    pub fn new() -> Result<Self, SshError> {
        Self::with_options(WindowsSshOptions::default())
    }

    /// Open the adapter with explicit options.
    ///
    /// Custom `IdentityAgent` values are validated here, before either the
    /// config-file or `-o` command-line path can consume them.
    pub fn with_options(options: WindowsSshOptions) -> Result<Self, SshError> {
        validate_agent_setting(&options.identity_agent)?;
        #[cfg(windows)]
        {
            let ssh_program = match options.ssh_program.clone() {
                Some(program) => program,
                None => locate_openssh()?,
            };
            let app = AppData::open(&options.product).map_err(|error| {
                SshError::io(format!("creating app data for {}", options.product), error)
            })?;
            Ok(Self::from_parts(
                ssh_program,
                Storage::AppData(app),
                options,
            ))
        }
        #[cfg(not(windows))]
        {
            let _ = options;
            Err(SshError::Unsupported {
                operation: "Windows OpenSSH transport",
            })
        }
    }

    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    fn from_parts(ssh_program: PathBuf, storage: Storage, options: WindowsSshOptions) -> Self {
        let root = storage.root().to_path_buf();
        let default_home = env::var_os("USERPROFILE").map(PathBuf::from);
        let user_ssh_config = if options.include_user_ssh_config {
            options.user_ssh_config.or_else(|| {
                default_home
                    .as_ref()
                    .map(|home| home.join(".ssh").join("config"))
            })
        } else {
            None
        };
        let user_known_hosts = if options.include_user_known_hosts {
            options.user_known_hosts.or_else(|| {
                default_home
                    .as_ref()
                    .map(|home| home.join(".ssh").join("known_hosts"))
            })
        } else {
            None
        };
        Self {
            ssh_program,
            storage,
            root,
            user_ssh_config,
            user_known_hosts,
            identity_agent: options.identity_agent,
            connect_timeout: options.connect_timeout,
            probe_connect_timeout: options.probe_connect_timeout,
            probe_timeout: options.probe_timeout,
            operation_timeout: options.operation_timeout,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        root: PathBuf,
        ssh_program: impl Into<PathBuf>,
        options: WindowsSshOptions,
    ) -> Self {
        let storage = Storage::Directory(root.clone());
        Self::from_parts(ssh_program.into(), storage, options)
    }

    /// Located OpenSSH executable path.
    pub fn ssh_program(&self) -> &Path {
        &self.ssh_program
    }

    /// Owner-only app-data root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn connect_timeout(&self) -> Duration {
        self.connect_timeout
    }

    pub fn probe_timeout(&self) -> Duration {
        self.probe_timeout
    }

    pub fn operation_timeout(&self) -> Duration {
        self.operation_timeout
    }

    /// Resolve and prepare a legacy core [`Host`] target.
    pub fn prepare_host(&self, host: &Host) -> Result<PreparedMachine, SshError> {
        let endpoint = HostModel::new(self).resolve_host(host);
        self.prepare(&endpoint)
    }

    /// Generate/refresh the per-machine SSH configuration and dedicated
    /// known_hosts files for `endpoint`.
    pub fn prepare(&self, endpoint: &ResolvedEndpoint) -> Result<PreparedMachine, SshError> {
        validate_endpoint(endpoint)?;
        let is_vm = endpoint.machine.kind == MachineKind::Vm;
        let directory = self.machine_directory(&endpoint.machine);
        self.storage
            .ensure_dir(&directory)
            .map_err(|error| SshError::io(format!("creating {}", directory.display()), error))?;
        let config_file = directory.join("config");
        let dedicated_known_hosts = self.dedicated_known_hosts_path(endpoint);
        let mut known_hosts_files = Vec::new();
        if is_vm {
            self.storage
                .ensure_file(&dedicated_known_hosts)
                .map_err(|error| {
                    SshError::io(
                        format!("preparing {}", dedicated_known_hosts.display()),
                        error,
                    )
                })?;
            known_hosts_files.push(dedicated_known_hosts.clone());
        } else {
            self.storage
                .ensure_file(&dedicated_known_hosts)
                .map_err(|error| {
                    SshError::io(
                        format!("preparing {}", dedicated_known_hosts.display()),
                        error,
                    )
                })?;
            known_hosts_files.push(dedicated_known_hosts.clone());
            if let Some(path) = &endpoint.known_hosts_file
                && path != &dedicated_known_hosts
            {
                self.storage.ensure_file(path).map_err(|error| {
                    SshError::io(format!("preparing {}", path.display()), error)
                })?;
                known_hosts_files.push(path.clone());
            }
            if let Some(user_known_hosts) = &self.user_known_hosts
                && user_known_hosts.is_file()
                && !known_hosts_files.contains(user_known_hosts)
            {
                known_hosts_files.push(user_known_hosts.clone());
            }
        }

        let identity_file = match &endpoint.identity_file {
            Some(path) => {
                if let Ok(metadata) = fs::symlink_metadata(path)
                    && (!metadata.is_file() || metadata.file_type().is_symlink())
                {
                    return Err(SshError::InvalidEndpoint(format!(
                        "identity file {} is not a regular file",
                        path.display()
                    )));
                }
                Some(path.clone())
            }
            None => None,
        };
        let host_key_alias = match &endpoint.host_key_alias {
            Some(alias) => {
                if alias.is_empty()
                    || alias.len() > 255
                    || !alias.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                    })
                {
                    return Err(SshError::InvalidEndpoint(format!(
                        "invalid HostKeyAlias: {alias:?}"
                    )));
                }
                Some(alias.clone())
            }
            None => None,
        };
        let user_config = if is_vm {
            None
        } else {
            self.user_ssh_config
                .as_ref()
                .filter(|path| path.is_file())
                .cloned()
        };
        let prepared = PreparedMachine {
            machine: endpoint.machine.clone(),
            directory,
            config_file,
            dedicated_known_hosts,
            known_hosts_files,
            identity_file,
            host_key_alias,
            user_config,
            dynamic: endpoint.dynamic,
            kind: endpoint.machine.kind,
        };
        let text = self.render_config(endpoint, &prepared)?;
        self.storage
            .write_private(&prepared.config_file, text.as_bytes())
            .map_err(|error| {
                SshError::config(
                    &prepared.config_file,
                    format!("could not write SSH configuration: {error}"),
                )
            })?;
        Ok(prepared)
    }

    fn machine_directory(&self, machine: &MachineIdentity) -> PathBuf {
        self.root
            .join("ssh")
            .join("machines")
            .join(machine_key(machine))
    }

    fn dedicated_known_hosts_path(&self, endpoint: &ResolvedEndpoint) -> PathBuf {
        if endpoint.machine.kind == MachineKind::Vm {
            endpoint.known_hosts_file.clone().unwrap_or_else(|| {
                self.vm_ssh_directory()
                    .join("machines")
                    .join(machine_key(&endpoint.machine))
                    .join("known_hosts")
            })
        } else {
            self.machine_directory(&endpoint.machine)
                .join("known_hosts")
        }
    }

    fn render_config(
        &self,
        endpoint: &ResolvedEndpoint,
        prepared: &PreparedMachine,
    ) -> Result<String, SshError> {
        let is_vm = prepared.kind == MachineKind::Vm;
        let mut text = String::from(
            "# Generated by omsubsys Windows SSH transport. Do not edit.\n\
             # User-specific settings are included below for static SSH hosts only.\n\
             Host *\n\
             \x20   StrictHostKeyChecking yes\n\
             \x20   BatchMode yes\n\
             \x20   IdentitiesOnly yes\n\
             \x20   PasswordAuthentication no\n\
             \x20   KbdInteractiveAuthentication no\n\
             \x20   PreferredAuthentications publickey\n\
             \x20   ControlMaster no\n\
             \x20   ControlPath none\n\
             \x20   UpdateHostKeys no\n\
             \x20   GlobalKnownHostsFile NUL\n",
        );
        text.push_str("    UserKnownHostsFile ");
        text.push_str(&known_hosts_list(&prepared.known_hosts_files)?);
        text.push('\n');
        if is_vm || endpoint.dynamic {
            text.push_str("    HostKeyAlgorithms ssh-ed25519\n");
        }
        if is_vm {
            text.push_str("    IdentityAgent none\n");
        } else {
            match &self.identity_agent {
                AgentSetting::None => text.push_str("    IdentityAgent none\n"),
                AgentSetting::WindowsAgent => {
                    text.push_str("    IdentityAgent ");
                    text.push_str(&ssh_option_value(WINDOWS_AGENT_PIPE));
                    text.push('\n');
                }
                AgentSetting::Custom(value) => {
                    validate_agent_value(value)?;
                    text.push_str("    IdentityAgent ");
                    text.push_str(&ssh_option_value(value));
                    text.push('\n');
                }
            }
        }
        if let Some(identity) = &prepared.identity_file {
            let identity = ssh_path_text(identity)?;
            text.push_str("    IdentityFile ");
            text.push_str(&ssh_quote(&identity));
            text.push('\n');
        }
        if let Some(alias) = &prepared.host_key_alias {
            text.push_str("    HostKeyAlias ");
            text.push_str(&ssh_escape(alias));
            text.push('\n');
        }
        if let Some(user_config) = &prepared.user_config {
            let user_config = ssh_path_text(user_config)?;
            text.push_str("Include ");
            text.push_str(&ssh_quote(&user_config));
            text.push('\n');
        }
        let _ = endpoint;
        Ok(text)
    }

    /// Deterministic command returned by the infallible `Platform` methods when
    /// per-machine configuration preparation fails. The sentinel path is never
    /// created, so spawning fails instead of launching a bare `ssh.exe`. A
    /// sanitized summary of the preparation error is included as a path
    /// component so the spawn error names the actual cause.
    fn failure_command(&self, error: &SshError) -> Command {
        let mut directory = self.root.join("ssh-config-preparation-failed");
        let reason = sanitize_path_component(&error.to_string());
        if !reason.is_empty() {
            directory.push(reason);
        }
        let mut command = Command::new(directory.join("missing-ssh.exe"));
        apply_sanitized_environment(&mut command);
        command.arg("--omsubsys-ssh-config-preparation-failed");
        command
    }

    /// Build a fallible SSH command for a resolved endpoint, preparing its
    /// per-machine configuration first.
    pub fn endpoint_command(
        &self,
        endpoint: &ResolvedEndpoint,
        mode: SshMode,
    ) -> Result<Command, SshError> {
        let prepared = self.prepare(endpoint)?;
        let known_hosts = known_hosts_list(&prepared.known_hosts_files)?;
        self.build_command(endpoint, &prepared, mode, &known_hosts)
    }

    fn build_command(
        &self,
        endpoint: &ResolvedEndpoint,
        prepared: &PreparedMachine,
        mode: SshMode,
        known_hosts: &str,
    ) -> Result<Command, SshError> {
        validate_agent_setting(&self.identity_agent)?;
        let is_vm = prepared.kind == MachineKind::Vm;
        let mut command = Command::new(&self.ssh_program);
        apply_sanitized_environment(&mut command);
        command.arg("-F").arg(&prepared.config_file);
        if is_vm {
            command.arg("-p").arg(endpoint.port.to_string());
            if let Some(user) = &endpoint.user {
                command.arg("-l").arg(user);
            }
        }
        if let Some(identity) = &prepared.identity_file {
            command.arg("-i").arg(identity);
        }
        command
            .arg("-oStrictHostKeyChecking=yes")
            .arg("-oBatchMode=yes")
            .arg("-oIdentitiesOnly=yes")
            .arg("-oPasswordAuthentication=no")
            .arg("-oKbdInteractiveAuthentication=no")
            .arg("-oPreferredAuthentications=publickey")
            .arg("-oControlMaster=no")
            .arg("-oControlPath=none")
            .arg("-oUpdateHostKeys=no")
            .arg("-oGlobalKnownHostsFile=NUL");
        command
            .arg("-o")
            .arg(format!("UserKnownHostsFile={known_hosts}"));
        if is_vm {
            command.arg("-oHostKeyAlgorithms=ssh-ed25519");
            command.arg("-oIdentityAgent=none");
        } else {
            match &self.identity_agent {
                AgentSetting::None => {
                    command.arg("-oIdentityAgent=none");
                }
                AgentSetting::WindowsAgent => {
                    command.arg("-o").arg(format!(
                        "IdentityAgent={}",
                        ssh_option_value(WINDOWS_AGENT_PIPE)
                    ));
                }
                AgentSetting::Custom(value) => {
                    command
                        .arg("-o")
                        .arg(format!("IdentityAgent={}", ssh_option_value(value)));
                }
            }
        }
        if let Some(alias) = &prepared.host_key_alias {
            command
                .arg("-o")
                .arg(format!("HostKeyAlias={}", ssh_escape(alias)));
        }
        let probe = matches!(mode, SshMode::Probe);
        let tty = matches!(mode, SshMode::Tty);
        let connect_timeout = if probe {
            self.probe_connect_timeout
        } else {
            self.connect_timeout
        };
        let connect_seconds = connect_timeout.as_secs().max(1);
        if probe {
            command.args([
                "-oControlMaster=no",
                "-oControlPath=none",
                &format!("-oConnectTimeout={connect_seconds}"),
            ]);
        } else {
            command.args([
                &format!("-oConnectTimeout={connect_seconds}"),
                "-oServerAliveInterval=10",
                "-oServerAliveCountMax=3",
                "-oCompression=yes",
            ]);
        }
        command.arg(if tty { "-tt" } else { "-T" }).arg("-x");
        command.arg("--").arg(&endpoint.destination);
        if probe {
            command.arg("true");
        }
        Ok(command)
    }

    /// Prepare and spawn a probe (`ssh ... true`) without blocking the caller.
    pub fn probe(&self, host: &Host) -> Result<SshOperation<()>, SshError> {
        let endpoint = HostModel::new(self).resolve_host(host);
        self.probe_endpoint(&endpoint)
    }

    /// Start a probe for a resolved endpoint without blocking the caller.
    pub fn probe_endpoint(
        &self,
        endpoint: &ResolvedEndpoint,
    ) -> Result<SshOperation<()>, SshError> {
        let command = self.endpoint_command(endpoint, SshMode::Probe)?;
        let host = endpoint.machine.name.clone();
        let task = Task::spawn_on(self, command, |mut stdout, _stdin| {
            io::copy(&mut stdout, &mut io::sink())?;
            Ok(())
        })
        .map_err(|message| SshError::Spawn {
            program: self.ssh_program.clone(),
            error: io::Error::other(message),
        })?;
        Ok(SshOperation::new(
            task,
            host,
            "probe",
            self.probe_timeout,
            self.probe_connect_timeout,
        ))
    }

    /// Start the core direct x11-bridge catalogue flow with structured polling,
    /// cancellation and timeout.
    pub fn catalogue(&self, host: &Host) -> Result<SshOperation<Vec<App>>, SshError> {
        let endpoint = HostModel::new(self).resolve_host(host);
        self.prepare(&endpoint)?;
        let task =
            omsubsys_core::remote::catalogue(self, host).map_err(|message| SshError::Spawn {
                program: self.ssh_program.clone(),
                error: io::Error::other(message),
            })?;
        Ok(SshOperation::new(
            task,
            endpoint.machine.name.clone(),
            "catalogue",
            self.operation_timeout,
            self.connect_timeout,
        ))
    }

    /// Endpoint-derived OpenSSH known_hosts host pattern: the stable
    /// `HostKeyAlias` when present, otherwise the endpoint host and port. For
    /// static SSH aliases whose included user config resolves a different
    /// `HostName`/`Port`, callers that need the resolved pattern should pass it
    /// explicitly to [`write_known_hosts_for_pattern`](Self::write_known_hosts_for_pattern).
    pub fn expected_known_hosts_pattern(
        &self,
        endpoint: &ResolvedEndpoint,
    ) -> Result<String, SshError> {
        validate_endpoint(endpoint)?;
        match &endpoint.host_key_alias {
            Some(alias) => host_pattern(alias, endpoint.port),
            None => host_pattern(&endpoint.host, endpoint.port),
        }
    }

    /// Write validated pinned host-key contents to the dedicated known_hosts
    /// file for `endpoint`.
    ///
    /// Broad patterns (wildcards, lists, hashed hosts, trust markers) are
    /// always rejected. VM endpoints (dynamic with `HostKeyAlias` and legacy
    /// local VMs) additionally require every entry to match the exact
    /// endpoint pattern. Static SSH hosts only require exact non-broadening
    /// patterns because their included user SSH config may resolve an alias to
    /// a different `HostName`/`Port` (for example `studio` ->
    /// `[example.com]:2222`); use
    /// [`write_known_hosts_for_pattern`](Self::write_known_hosts_for_pattern)
    /// when the caller knows the resolved pattern.
    pub fn write_known_hosts(
        &self,
        endpoint: &ResolvedEndpoint,
        contents: &str,
    ) -> Result<PathBuf, SshError> {
        validate_endpoint(endpoint)?;
        match endpoint.machine.kind {
            MachineKind::Vm => {
                let expected = self.expected_known_hosts_pattern(endpoint)?;
                self.write_known_hosts_for_pattern(endpoint, &expected, contents)
            }
            MachineKind::Remote if endpoint.host_key_alias.is_some() => {
                let expected = self.expected_known_hosts_pattern(endpoint)?;
                self.write_known_hosts_for_pattern(endpoint, &expected, contents)
            }
            MachineKind::Remote => {
                validate_known_hosts_contents(contents)?;
                self.write_known_hosts_file(endpoint, contents)
            }
        }
    }

    /// Write validated pinned host-key contents to the dedicated known_hosts
    /// file for `endpoint`, requiring every entry to match `expected_pattern`
    /// exactly (no wildcards, lists, hashed hosts or trust markers).
    pub fn write_known_hosts_for_pattern(
        &self,
        endpoint: &ResolvedEndpoint,
        expected_pattern: &str,
        contents: &str,
    ) -> Result<PathBuf, SshError> {
        validate_endpoint(endpoint)?;
        validate_known_hosts_for_pattern(contents, expected_pattern)?;
        self.write_known_hosts_file(endpoint, contents)
    }

    fn write_known_hosts_file(
        &self,
        endpoint: &ResolvedEndpoint,
        contents: &str,
    ) -> Result<PathBuf, SshError> {
        let target = self.dedicated_known_hosts_path(endpoint);
        if let Some(parent) = target.parent()
            && !parent.as_os_str().is_empty()
        {
            self.storage
                .ensure_dir(parent)
                .map_err(|error| SshError::io(format!("creating {}", parent.display()), error))?;
        }
        self.storage
            .write_private(&target, contents.as_bytes())
            .map_err(|error| {
                SshError::config(&target, format!("could not write known_hosts: {error}"))
            })?;
        Ok(target)
    }
}

fn validate_endpoint(endpoint: &ResolvedEndpoint) -> Result<(), SshError> {
    let invalid = |message: String| Err(SshError::InvalidEndpoint(message));
    if endpoint.destination.is_empty()
        || endpoint.destination.starts_with('-')
        || endpoint.destination.chars().any(|character| {
            character.is_control() || character.is_whitespace() || character == '\0'
        })
    {
        return invalid(format!(
            "invalid SSH destination: {:?}",
            endpoint.destination
        ));
    }
    if endpoint.port == 0 {
        return invalid("SSH port must not be zero".into());
    }
    host_pattern(&endpoint.host, endpoint.port)?;
    if endpoint.machine.id.is_empty()
        || endpoint
            .machine
            .id
            .chars()
            .any(|character| character.is_control() || character == '\0')
    {
        return invalid("machine identity id is empty or invalid".into());
    }
    if let Some(user) = &endpoint.user
        && (user.is_empty()
            || user.chars().any(|character| {
                character.is_control() || character.is_whitespace() || character == '\0'
            }))
    {
        return invalid(format!("invalid SSH user: {user:?}"));
    }
    if let Some(path) = &endpoint.identity_file {
        ssh_path_text(path)?;
    }
    if let Some(path) = &endpoint.known_hosts_file {
        ssh_path_text(path)?;
    }
    if let Some(alias) = &endpoint.host_key_alias
        && (alias.is_empty()
            || alias.len() > 255
            || !alias
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')))
    {
        return invalid(format!("invalid HostKeyAlias: {alias:?}"));
    }
    Ok(())
}

fn validate_agent_value(value: &str) -> Result<(), SshError> {
    if value.is_empty()
        || value
            .chars()
            .any(|character| character.is_control() || character == '\0')
    {
        Err(SshError::InvalidEndpoint(
            "invalid IdentityAgent value: must be non-empty and contain no NUL or control characters"
                .into(),
        ))
    } else {
        Ok(())
    }
}

fn validate_agent_setting(agent: &AgentSetting) -> Result<(), SshError> {
    if let AgentSetting::Custom(value) = agent {
        validate_agent_value(value)?;
    }
    Ok(())
}

fn machine_key(machine: &MachineIdentity) -> String {
    let mut prefix = String::new();
    for character in machine.id.chars().take(48) {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
            prefix.push(character);
        } else {
            prefix.push('-');
        }
    }
    if prefix.is_empty() || prefix.starts_with('.') {
        prefix.insert_str(0, "m-");
    }
    let mut hash = 0xcbf29ce484222325u64;
    for byte in machine.id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{prefix}-{hash:016x}")
}

fn ssh_escape(value: &str) -> String {
    // OpenSSH's config/option parser treats backslash as an escape, so double
    // it and escape double quotes.
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn ssh_quote(value: &str) -> String {
    format!("\"{}\"", ssh_escape(value))
}

fn ssh_option_value(value: &str) -> String {
    if value.chars().any(char::is_whitespace) {
        ssh_quote(value)
    } else {
        ssh_escape(value)
    }
}

fn ssh_path_text(path: &Path) -> Result<String, SshError> {
    let text = path.to_string_lossy();
    if text.is_empty()
        || text.contains('\0')
        || text.chars().any(|character| character.is_control())
    {
        return Err(SshError::InvalidEndpoint(format!(
            "invalid SSH path: {text:?}"
        )));
    }
    // Forward slashes avoid config/option backslash escaping and work with
    // Windows OpenSSH APIs.
    Ok(text.replace('\\', "/"))
}

fn known_hosts_list(paths: &[PathBuf]) -> Result<String, SshError> {
    let mut quoted = Vec::with_capacity(paths.len());
    for path in paths {
        quoted.push(ssh_quote(&ssh_path_text(path)?));
    }
    Ok(quoted.join(" "))
}

fn sanitize_path_component(message: &str) -> String {
    let mut slug = String::new();
    for character in message.chars().take(120) {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
            slug.push(character);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

/// Apply a fresh sanitized environment snapshot to `command`.
///
/// The environment is snapshotted from the current process on each call, so
/// long-lived platforms pick up environment changes between command builds.
/// Both the normal and preparation-failure commands go through this helper.
fn apply_sanitized_environment(command: &mut Command) {
    command.env_clear();
    for (key, value) in omsubsys_windows::Environment::sanitized().iter() {
        command.env(key, value);
    }
}

#[cfg(windows)]
struct WindowsProcess {
    inner: omsubsys_windows::process::SupervisedProcess,
}

#[cfg(windows)]
impl omsubsys_core::platform::ProcessHandle for WindowsProcess {
    fn try_wait(&self) -> io::Result<Option<Option<i32>>> {
        self.inner.try_wait()
    }

    fn terminate(&self) -> io::Result<()> {
        self.inner.terminate()
    }

    fn id(&self) -> Option<u32> {
        Some(self.inner.id())
    }
}

impl Platform for WindowsSshPlatform {
    fn token(&self) -> io::Result<String> {
        #[cfg(windows)]
        {
            let bytes = omsubsys_windows::random_bytes(16)?;
            Ok(omsubsys_windows::random::encode_hex(&bytes))
        }
        #[cfg(not(windows))]
        {
            #[cfg(test)]
            if matches!(self.storage, Storage::Directory(_)) {
                use std::sync::atomic::{AtomicU64, Ordering};
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let counter = NEXT.fetch_add(1, Ordering::Relaxed);
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_nanos() as u64)
                    .unwrap_or(0);
                return Ok(format!(
                    "{counter:016x}{:016x}",
                    nanos ^ self.root.to_string_lossy().len() as u64
                ));
            }
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "BCryptGenRandom is only supported on Windows",
            ))
        }
    }

    fn ssh_command(&self, host: &Host, mode: SshMode) -> Command {
        let endpoint = HostModel::new(self).resolve_host(host);
        self.ssh_endpoint_command(&endpoint, mode)
    }

    fn ssh_endpoint_command(&self, endpoint: &ResolvedEndpoint, mode: SshMode) -> Command {
        match self.endpoint_command(endpoint, mode) {
            Ok(command) => command,
            // Infallible trait callers get a deterministic no-exec failure
            // command instead of falling back to a bare ssh.exe; its sentinel
            // path includes a sanitized summary of the preparation error. Core
            // callers that can propagate errors use `try_ssh_endpoint_command`.
            Err(error) => self.failure_command(&error),
        }
    }

    fn try_ssh_endpoint_command(
        &self,
        endpoint: &ResolvedEndpoint,
        mode: SshMode,
    ) -> io::Result<Command> {
        self.endpoint_command(endpoint, mode)
            .map_err(|error| io::Error::other(error.to_string()))
    }

    fn vm_ssh_directory(&self) -> PathBuf {
        self.root.join("ssh").join("vm")
    }

    fn config_path(&self) -> PathBuf {
        self.root.join(omsubsys_core::host::TARGET_FILE)
    }

    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        self.storage.write_private(path, contents)
    }

    fn create_private_dir(&self, path: &Path) -> io::Result<()> {
        if let Storage::AppData(app) = &self.storage
            && let Ok(relative) = relative_under_root(app.root(), path)
        {
            app.ensure_dir(relative).map(|_| ())
        } else {
            #[cfg(windows)]
            {
                fs::create_dir(path)?;
                omsubsys_windows::protect_owner_only(path)
            }
            #[cfg(not(windows))]
            {
                fs::create_dir(path)
            }
        }
    }

    fn private_file(&self, path: &Path, metadata: &fs::Metadata) -> bool {
        #[cfg(windows)]
        {
            metadata.is_file()
                && !metadata.file_type().is_symlink()
                && omsubsys_windows::path_has_owner_only_acl(path).unwrap_or(false)
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = path;
            metadata.is_file() && metadata.permissions().mode() & 0o077 == 0
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (path, metadata);
            false
        }
    }

    fn spawn(&self, command: Command) -> io::Result<ChildPipes> {
        #[cfg(windows)]
        {
            use omsubsys_core::platform::ProcessHandle;
            use std::sync::Arc;
            let mut command = command;
            let supervised = omsubsys_windows::process::spawn_supervised_command(&mut command)?;
            let (stdin, stdout, stderr, process) = supervised.into_parts();
            let process: Arc<dyn ProcessHandle> = Arc::new(WindowsProcess { inner: process });
            Ok(ChildPipes {
                stdin: Box::new(stdin),
                stdout: Box::new(stdout),
                stderr: Box::new(stderr),
                process,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = &self;
            omsubsys_core::platform::spawn_std(command)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SshErrorKind;
    use omsubsys_core::host_model::{HostModel, MachineKind, StaticVmAddresses};
    use omsubsys_core::machine::{Machine, MachineConnection, VmSpecs};
    use std::time::Instant;

    fn temp_root(label: &str) -> PathBuf {
        let id =
            std::sync::atomic::AtomicU64::new(1).fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "omsubsys-windows-ssh-{label}-{}-{nanos}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn command_args(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn fixture_platform(root: &Path) -> WindowsSshPlatform {
        let user_config = root.join("user_config");
        fs::write(
            &user_config,
            "Host studio\n    HostName example.com\n    User alice\n    Port 2222\n    ProxyJump bastion\n    IdentityFile /keys/studio\n",
        )
        .unwrap();
        let user_known_hosts = root.join("user_known_hosts");
        fs::write(
            &user_known_hosts,
            "[example.com]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
        )
        .unwrap();
        let options = WindowsSshOptions {
            product: "omsubsys-test".into(),
            ssh_program: Some(root.join("ssh.exe")),
            user_ssh_config: Some(user_config),
            user_known_hosts: Some(user_known_hosts),
            include_user_ssh_config: true,
            include_user_known_hosts: true,
            identity_agent: AgentSetting::WindowsAgent,
            connect_timeout: Duration::from_secs(8),
            probe_connect_timeout: Duration::from_secs(3),
            probe_timeout: Duration::from_secs(10),
            operation_timeout: Duration::from_secs(30),
        };
        WindowsSshPlatform::for_test(root.join("appdata"), root.join("ssh.exe"), options)
    }

    #[test]
    fn locate_prefers_system32_openssh_then_path_and_reports_searched_locations() {
        let root = temp_root("locate");
        let system_root = root.join("Windows");
        let system_ssh = system_root.join("System32").join("OpenSSH").join("ssh.exe");
        fs::create_dir_all(system_ssh.parent().unwrap()).unwrap();
        fs::write(&system_ssh, b"").unwrap();
        let path_dir = root.join("bin");
        fs::create_dir_all(&path_dir).unwrap();
        let path_ssh = path_dir.join("ssh.exe");
        fs::write(&path_ssh, b"").unwrap();
        assert_eq!(
            find_openssh(Some(&system_root), std::slice::from_ref(&path_dir)).unwrap(),
            system_ssh
        );
        fs::remove_file(&system_ssh).unwrap();
        assert_eq!(
            find_openssh(Some(&system_root), std::slice::from_ref(&path_dir)).unwrap(),
            path_ssh
        );
        fs::remove_file(&path_ssh).unwrap();
        let error = find_openssh(Some(&system_root), &[path_dir]).unwrap_err();
        assert_eq!(error.kind(), SshErrorKind::OpenSshNotFound);
        assert!(error.to_string().contains("OpenSSH"));
        if let SshError::OpenSshNotFound { searched } = &error {
            assert!(searched.len() >= 2);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn static_ssh_config_is_strict_includes_user_config_and_uses_dedicated_known_hosts() {
        let root = temp_root("config");
        let platform = fixture_platform(&root);
        let host = Host::parse("studio").unwrap();
        let endpoint = HostModel::new(&platform).resolve_host(&host);
        let prepared = platform.prepare(&endpoint).unwrap();
        assert!(prepared.config_file.starts_with(platform.root()));
        assert!(prepared.config_file.is_file());
        assert!(prepared.dedicated_known_hosts.is_file());
        assert_eq!(prepared.known_hosts_files.len(), 2);
        assert_eq!(
            prepared.known_hosts_files[0],
            prepared.dedicated_known_hosts
        );
        let user_known_hosts = root.join("user_known_hosts");
        assert!(prepared.known_hosts_files.contains(&user_known_hosts));

        let config = fs::read_to_string(&prepared.config_file).unwrap();
        assert!(config.contains("StrictHostKeyChecking yes"));
        assert!(config.contains("BatchMode yes"));
        assert!(config.contains("IdentitiesOnly yes"));
        assert!(config.contains("PasswordAuthentication no"));
        assert!(config.contains("KbdInteractiveAuthentication no"));
        assert!(config.contains("PreferredAuthentications publickey"));
        assert!(config.contains("ControlMaster no"));
        assert!(config.contains("ControlPath none"));
        assert!(config.contains("UpdateHostKeys no"));
        assert!(config.contains("GlobalKnownHostsFile NUL"));
        assert!(config.contains("UserKnownHostsFile"));
        assert!(config.contains("IdentityAgent"));
        assert!(config.contains("Include "));
        let escaped_config = root
            .join("user_config")
            .to_string_lossy()
            .replace('\\', "/");
        assert!(config.contains(&format!("Include \"{escaped_config}\"")));
        assert!(!config.contains("accept-new"));
        assert!(!config.contains("ControlMaster auto"));
        let _ = endpoint;

        let command = platform
            .endpoint_command(&endpoint, SshMode::Interactive)
            .unwrap();
        assert_eq!(command.get_program(), platform.ssh_program());
        let args = command_args(&command);
        for expected in [
            "-F",
            "-oStrictHostKeyChecking=yes",
            "-oBatchMode=yes",
            "-oIdentitiesOnly=yes",
            "-oPasswordAuthentication=no",
            "-oKbdInteractiveAuthentication=no",
            "-oPreferredAuthentications=publickey",
            "-oControlMaster=no",
            "-oControlPath=none",
            "-oUpdateHostKeys=no",
            "-oGlobalKnownHostsFile=NUL",
            "-oConnectTimeout=8",
            "-oServerAliveInterval=10",
            "-oServerAliveCountMax=3",
            "-oCompression=yes",
            "-T",
            "-x",
        ] {
            assert!(
                args.contains(&expected.to_owned()),
                "missing {expected}: {args:?}"
            );
        }
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-F", &prepared.config_file.to_string_lossy()])
        );
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == "-o" && pair[1].starts_with("UserKnownHostsFile="))
        );
        assert!(
            args.iter()
                .any(|arg| arg.starts_with("IdentityAgent=") && arg.contains("openssh-ssh-agent"))
        );
        assert!(args.ends_with(&["--".to_owned(), "studio".to_owned()]));
        assert!(args.iter().all(|arg| !arg.contains("accept-new")));
        assert!(!args.contains(&"-q".to_owned()));

        let env_keys: Vec<_> = command
            .get_envs()
            .filter_map(|(key, _)| key.to_str().map(str::to_owned))
            .collect();
        assert!(
            !env_keys
                .iter()
                .any(|key| key.eq_ignore_ascii_case("SSH_AUTH_SOCK"))
        );
        assert!(env_keys.iter().all(|key| !key.contains("TOKEN")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn vm_endpoint_is_dedicated_with_no_user_config_or_agent() {
        let root = temp_root("vm");
        let platform = fixture_platform(&root);
        let host = Host::parse("vm://guest:2222\n").unwrap();
        let endpoint = HostModel::new(&platform).resolve_host(&host);
        let prepared = platform.prepare(&endpoint).unwrap();
        let config = fs::read_to_string(&prepared.config_file).unwrap();
        assert!(!config.contains("Include "));
        assert!(!config.contains(root.join("user_config").to_string_lossy().as_ref()));
        assert!(config.contains("IdentityAgent none"));
        assert!(config.contains("HostKeyAlgorithms ssh-ed25519"));
        assert!(config.contains("UserKnownHostsFile"));
        assert!(config.contains(&format!(
            "IdentityFile \"{}\"",
            platform
                .vm_ssh_directory()
                .join("client")
                .to_string_lossy()
                .replace('\\', "/")
        )));
        assert_eq!(
            prepared.dedicated_known_hosts,
            platform.vm_ssh_directory().join("known_hosts")
        );
        assert_eq!(
            prepared.known_hosts_files,
            vec![platform.vm_ssh_directory().join("known_hosts")]
        );
        assert!(prepared.dedicated_known_hosts.is_file());
        assert!(prepared.known_hosts_files[0].is_file());
        assert!(
            !platform
                .machine_directory(&endpoint.machine)
                .join("known_hosts")
                .exists(),
            "VM preparation must not create an unused machine-dir known_hosts"
        );
        assert!(prepared.user_config.is_none());
        let args = command_args(
            &platform
                .endpoint_command(&endpoint, SshMode::Interactive)
                .unwrap(),
        );
        assert!(args.windows(2).any(|pair| pair == ["-p", "2222"]));
        assert!(args.windows(2).any(|pair| pair == ["-l", "guest"]));
        assert!(args.windows(2).any(|pair| pair
            == [
                "-i",
                &platform.vm_ssh_directory().join("client").to_string_lossy()
            ]));
        assert!(args.contains(&"-oIdentityAgent=none".to_owned()));
        assert!(args.contains(&"-oHostKeyAlgorithms=ssh-ed25519".to_owned()));
        assert!(args.contains(&"-oGlobalKnownHostsFile=NUL".to_owned()));
        assert!(args.ends_with(&["--".to_owned(), "127.0.0.1".to_owned()]));
        assert!(!args.iter().any(|arg| arg.contains("openssh-ssh-agent")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dynamic_vm_endpoint_uses_host_key_alias_strict_options_and_stable_config() {
        let root = temp_root("dynamic");
        let platform = fixture_platform(&root);
        let machine = Machine {
            name: "Dev VM".into(),
            connection: MachineConnection::Vm {
                workspace: Some("0123456789abcdef0123456789abcdef".into()),
                user: "guest".into(),
                port: 2222,
                unattended: false,
                specs: VmSpecs::default(),
            },
        };
        let identity = machine.identity();
        let mut addresses = StaticVmAddresses::new();
        addresses.set(identity.id.clone(), "192.168.64.42".parse().unwrap());
        let model = HostModel::new(&platform);
        let endpoint = model.resolve(&machine, &addresses).unwrap();
        assert!(endpoint.dynamic);
        assert_eq!(endpoint.machine.kind, MachineKind::Vm);
        let prepared = platform.prepare(&endpoint).unwrap();
        assert!(prepared.dynamic);
        assert_eq!(
            prepared.dedicated_known_hosts,
            endpoint.known_hosts_file.clone().unwrap()
        );
        assert!(
            prepared
                .dedicated_known_hosts
                .to_string_lossy()
                .contains("omsubsys-vm-")
        );
        assert!(
            !platform
                .machine_directory(&identity)
                .join("known_hosts")
                .exists()
        );
        let config = fs::read_to_string(&prepared.config_file).unwrap();
        assert!(!config.contains("Include "));
        assert!(config.contains("StrictHostKeyChecking yes"));
        assert!(config.contains("BatchMode yes"));
        assert!(config.contains("IdentitiesOnly yes"));
        assert!(config.contains("IdentityAgent none"));
        assert!(config.contains("HostKeyAlgorithms ssh-ed25519"));
        assert!(config.contains("UpdateHostKeys no"));
        assert!(config.contains(&format!(
            "HostKeyAlias {}",
            endpoint.host_key_alias.as_ref().unwrap()
        )));
        assert!(config.contains(&format!(
            "UserKnownHostsFile \"{}\"",
            endpoint
                .known_hosts_file
                .as_ref()
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        )));

        let command = platform
            .endpoint_command(&endpoint, SshMode::Interactive)
            .unwrap();
        let args = command_args(&command);
        for expected in [
            "-oStrictHostKeyChecking=yes",
            "-oBatchMode=yes",
            "-oIdentitiesOnly=yes",
            "-oIdentityAgent=none",
            "-oHostKeyAlgorithms=ssh-ed25519",
            "-oUpdateHostKeys=no",
        ] {
            assert!(args.contains(&expected.to_owned()), "{expected}: {args:?}");
        }
        assert!(args.iter().any(
            |arg| arg == &format!("HostKeyAlias={}", endpoint.host_key_alias.as_ref().unwrap())
        ));
        assert!(args.ends_with(&["--".to_owned(), "192.168.64.42".to_owned()]));

        addresses.set(identity.id.clone(), "192.168.64.43".parse().unwrap());
        let moved = model.resolve(&machine, &addresses).unwrap();
        let moved_prepared = platform.prepare(&moved).unwrap();
        assert_eq!(moved_prepared.config_file, prepared.config_file);
        assert_eq!(moved_prepared.host_key_alias, prepared.host_key_alias);
        assert_eq!(
            moved_prepared.dedicated_known_hosts,
            prepared.dedicated_known_hosts
        );
        let moved_args = command_args(
            &platform
                .endpoint_command(&moved, SshMode::Interactive)
                .unwrap(),
        );
        assert!(moved_args.ends_with(&["--".to_owned(), "192.168.64.43".to_owned()]));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ssh_modes_probe_tty_and_sanitized_environment() {
        let root = temp_root("modes");
        let platform = fixture_platform(&root);
        let host = Host::parse("studio").unwrap();
        let endpoint = HostModel::new(&platform).resolve_host(&host);

        let probe = command_args(
            &platform
                .endpoint_command(&endpoint, SshMode::Probe)
                .unwrap(),
        );
        assert!(probe.contains(&"-oConnectTimeout=3".to_owned()));
        assert!(probe.contains(&"-oControlMaster=no".to_owned()));
        assert!(probe.contains(&"-oControlPath=none".to_owned()));
        assert!(probe.contains(&"-T".to_owned()));
        assert!(probe.contains(&"-x".to_owned()));
        assert!(probe.ends_with(&["--".to_owned(), "studio".to_owned(), "true".to_owned()]));

        let tty = command_args(&platform.endpoint_command(&endpoint, SshMode::Tty).unwrap());
        assert!(tty.contains(&"-tt".to_owned()));
        assert!(!tty.contains(&"-T".to_owned()));
        assert!(tty.ends_with(&["--".to_owned(), "studio".to_owned()]));

        let interactive = command_args(
            &platform
                .endpoint_command(&endpoint, SshMode::Interactive)
                .unwrap(),
        );
        assert!(!interactive.contains(&"-tt".to_owned()));
        assert!(!interactive.ends_with(&["true".to_owned()]));
        assert!(!interactive.iter().any(|arg| arg.contains("ControlPersist")));
        const _: fn() -> AgentSetting = || AgentSetting::WindowsAgent;
        assert_eq!(
            AgentSetting::WindowsAgent.ssh_value(),
            Some(WINDOWS_AGENT_PIPE)
        );
        assert_eq!(
            AgentSetting::Custom("pipe".into()).ssh_value(),
            Some("pipe")
        );
        assert_eq!(AgentSetting::None.ssh_value(), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn known_hosts_pins_are_written_owner_only_to_dedicated_paths_and_unknown_changed_keys_classify()
     {
        let root = temp_root("knownhosts");
        let platform = fixture_platform(&root);
        let host = Host::parse("studio").unwrap();
        let endpoint = HostModel::new(&platform).resolve_host(&host);
        // The fixture user config resolves the `studio` alias to
        // HostName example.com / Port 2222, so OpenSSH's known_hosts pattern is
        // [example.com]:2222 rather than `studio`.
        let line = "[example.com]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n";
        let path = platform.write_known_hosts(&endpoint, line).unwrap();
        assert_eq!(
            path,
            platform
                .machine_directory(&endpoint.machine)
                .join("known_hosts")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), line);
        assert!(platform.write_known_hosts(&endpoint, "").is_err());
        assert!(
            platform
                .write_known_hosts(&endpoint, "not a key\n")
                .is_err()
        );
        // Wildcards, lists, hashed hosts and trust markers are rejected for
        // static pinned files too.
        for bad in [
            "*.example.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "studio,other ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "|1|hash==|salt== ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "@cert-authority studio ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
            "@revoked studio ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n",
        ] {
            assert!(
                platform.write_known_hosts(&endpoint, bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        // Explicit resolved-pattern matching accepts the resolved static host
        // and rejects a truly mismatched pattern.
        assert!(
            platform
                .write_known_hosts_for_pattern(&endpoint, "[example.com]:2222", line)
                .is_ok()
        );
        assert!(
            platform
                .write_known_hosts_for_pattern(&endpoint, "studio", line)
                .is_err()
        );
        assert!(
            platform
                .write_known_hosts_for_pattern(
                    &endpoint,
                    "[example.com]:2222",
                    "other.example ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n"
                )
                .is_err()
        );
        let line = "[127.0.0.1]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n";
        assert!(
            platform.write_known_hosts(&endpoint, line).is_ok(),
            "static host validation must not require the alias pattern"
        );

        let changed = crate::error::classify_failure(
            "studio",
            "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! Host key verification failed.",
            Some(255),
            Duration::from_secs(8),
        );
        assert_eq!(changed.kind(), SshErrorKind::HostKeyChanged);
        let unknown = crate::error::classify_failure(
            "studio",
            "Host key verification failed.",
            Some(255),
            Duration::from_secs(8),
        );
        assert_eq!(unknown.kind(), SshErrorKind::HostKeyUnknown);

        let vm_endpoint =
            HostModel::new(&platform).resolve_host(&Host::parse("vm://guest:2222").unwrap());
        assert!(
            platform
                .write_known_hosts(
                    &vm_endpoint,
                    "[example.com]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA==\n"
                )
                .is_err(),
            "VM pins enforce the exact endpoint pattern"
        );
        let path = platform.write_known_hosts(&vm_endpoint, line).unwrap();
        assert_eq!(path, platform.vm_ssh_directory().join("known_hosts"));
        assert_eq!(fs::read_to_string(path).unwrap(), line);
        assert!(
            platform
                .write_known_hosts_for_pattern(&vm_endpoint, "studio", line)
                .is_err()
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn platform_trait_paths_tokens_and_atomic_writes_work_in_test_storage() {
        let root = temp_root("trait");
        let platform = fixture_platform(&root);
        assert_eq!(
            platform.vm_ssh_directory(),
            platform.root().join("ssh").join("vm")
        );
        assert_eq!(
            platform.config_path(),
            platform.root().join(omsubsys_core::host::TARGET_FILE)
        );
        let first = platform.token().unwrap();
        let second = platform.token().unwrap();
        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|character| character.is_ascii_hexdigit()));
        assert_ne!(first, second);
        let file = platform.root().join("nested").join("state.json");
        platform.write_atomic(&file, b"{}").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"{}");
        #[cfg(unix)]
        {
            let victim = platform.root().join("victim");
            fs::write(&victim, b"safe").unwrap();
            let link = platform.root().join("nested").join("link.json");
            std::os::unix::fs::symlink(&victim, &link).unwrap();
            assert!(platform.write_atomic(&link, b"overwritten").is_err());
            assert_eq!(fs::read(&victim).unwrap(), b"safe");
            assert!(
                platform
                    .write_atomic(&platform.root().join("nested"), b"x")
                    .is_err()
            );
        }
        let dir = platform.root().join("private-dir");
        platform.create_private_dir(&dir).unwrap();
        assert!(dir.is_dir());
        assert!(platform.private_file(&file, &fs::metadata(&file).unwrap()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(!platform.private_file(&file, &fs::metadata(&file).unwrap()));
        }
        assert!(!platform.private_file(&root, &fs::metadata(&root).unwrap()));

        // The trait SSH command uses the same per-machine configuration.
        let host = Host::parse("studio").unwrap();
        let endpoint = HostModel::new(&platform).resolve_host(&host);
        let from_trait = command_args(&platform.ssh_command(&host, SshMode::Interactive));
        let direct = command_args(
            &platform
                .endpoint_command(&endpoint, SshMode::Interactive)
                .unwrap(),
        );
        assert_eq!(from_trait, direct);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_endpoints_are_rejected_before_spawning() {
        let root = temp_root("invalid");
        let platform = fixture_platform(&root);
        let mut endpoint = HostModel::new(&platform).resolve_host(&Host::parse("studio").unwrap());
        endpoint.destination = "-oProxyCommand=evil".into();
        assert!(platform.prepare(&endpoint).is_err());
        endpoint.destination = "studio".into();
        endpoint.port = 0;
        assert!(platform.prepare(&endpoint).is_err());
        endpoint.port = 22;
        endpoint.host_key_alias = Some("bad alias".into());
        assert!(platform.prepare(&endpoint).is_err());
        endpoint.host_key_alias = None;
        endpoint.host = "bad,host".into();
        assert!(platform.prepare(&endpoint).is_err());
        endpoint.host = "[fd00::1]".into();
        assert!(platform.prepare(&endpoint).is_err());
        endpoint.host = "fd00::1".into();
        assert!(platform.prepare(&endpoint).is_ok());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn custom_identity_agent_rejects_control_characters_on_every_path() {
        let root = temp_root("agent");
        let mut options = WindowsSshOptions {
            ssh_program: Some(root.join("ssh.exe")),
            include_user_ssh_config: false,
            include_user_known_hosts: false,
            identity_agent: AgentSetting::Custom("pipe\nIdentityFile /tmp/evil".into()),
            ..WindowsSshOptions::default()
        };
        assert_eq!(
            WindowsSshPlatform::with_options(options.clone())
                .unwrap_err()
                .kind(),
            SshErrorKind::InvalidEndpoint
        );
        let platform = fixture_platform(&root);
        let host = Host::parse("studio").unwrap();
        let endpoint = HostModel::new(&platform).resolve_host(&host);
        options.identity_agent = AgentSetting::Custom("safe-pipe".into());
        let platform =
            WindowsSshPlatform::for_test(root.join("appdata2"), root.join("ssh.exe"), options);
        let _ = platform
            .endpoint_command(&endpoint, SshMode::Interactive)
            .unwrap();
        let bad_platform = WindowsSshPlatform::for_test(
            root.join("appdata3"),
            root.join("ssh.exe"),
            WindowsSshOptions {
                include_user_ssh_config: false,
                include_user_known_hosts: false,
                identity_agent: AgentSetting::Custom("pipe\nIdentityFile /tmp/evil".into()),
                ..WindowsSshOptions::default()
            },
        );
        let error = bad_platform
            .endpoint_command(&endpoint, SshMode::Interactive)
            .unwrap_err();
        assert_eq!(error.kind(), SshErrorKind::InvalidEndpoint);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn probe_and_catalogue_report_structured_spawn_failures() {
        let root = temp_root("spawnfail");
        let platform = fixture_platform(&root);
        let host = Host::parse("studio").unwrap();
        // The test ssh.exe path does not exist, so spawning fails cleanly.
        let error = platform.probe(&host).unwrap_err();
        assert_eq!(error.kind(), SshErrorKind::Spawn);
        let error = platform.catalogue(&host).unwrap_err();
        assert_eq!(error.kind(), SshErrorKind::Spawn);
        fs::remove_dir_all(root).unwrap();
    }

    fn sleep_command() -> Command {
        if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/C", "ping -n 30 127.0.0.1 >NUL"]);
            command
        } else {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "sleep 30"]);
            command
        }
    }

    #[test]
    fn operation_timeout_and_cancellation_use_configured_durations() {
        let root = temp_root("timeouts");
        let options = WindowsSshOptions {
            ssh_program: Some(root.join("ssh.exe")),
            include_user_ssh_config: false,
            include_user_known_hosts: false,
            probe_timeout: Duration::from_millis(100),
            operation_timeout: Duration::from_millis(200),
            ..WindowsSshOptions::default()
        };
        let platform =
            WindowsSshPlatform::for_test(root.join("appdata"), root.join("ssh.exe"), options);
        assert_eq!(platform.probe_timeout(), Duration::from_millis(100));
        assert_eq!(platform.operation_timeout(), Duration::from_millis(200));
        assert_eq!(platform.connect_timeout(), Duration::from_secs(8));

        // Exercise the real timeout state machine with the configured probe
        // duration and a cross-platform sleeping child.
        let mut timed = SshOperation::new(
            Task::spawn_on(&platform, sleep_command(), |mut stdout, _stdin| {
                std::io::copy(&mut stdout, &mut std::io::sink())?;
                Ok(())
            })
            .unwrap(),
            "stub".into(),
            "probe",
            platform.probe_timeout(),
            platform.connect_timeout(),
        );
        let started = Instant::now();
        let result = loop {
            if let Some(result) = timed.poll() {
                break result;
            }
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "configured timeout was not applied"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        match result {
            Err(SshError::Timeout {
                operation: "probe",
                timeout,
                ..
            }) => assert_eq!(timeout, Duration::from_millis(100)),
            other => panic!("expected probe timeout, got {other:?}"),
        }
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(timed.is_finished());

        // Exercise cancellation with the configured operation timeout.
        let mut cancelled = SshOperation::new(
            Task::spawn_on(&platform, sleep_command(), |mut stdout, _stdin| {
                std::io::copy(&mut stdout, &mut std::io::sink())?;
                Ok(())
            })
            .unwrap(),
            "stub".into(),
            "catalogue",
            platform.operation_timeout(),
            platform.connect_timeout(),
        );
        assert!(cancelled.poll().is_none());
        cancelled.cancel();
        let started = Instant::now();
        let result = cancelled.poll().expect("cancelled operation returns");
        assert!(matches!(result, Err(SshError::Cancelled { .. })));
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(cancelled.is_cancelled());
        assert!(cancelled.is_finished());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ssh_endpoint_command_prepare_failure_uses_no_exec_failure_sentinel() {
        let root = temp_root("prepare-failure");
        fs::write(root.join("appdata"), b"not a directory").unwrap();
        let platform = WindowsSshPlatform::for_test(
            root.join("appdata"),
            root.join("ssh.exe"),
            WindowsSshOptions {
                include_user_ssh_config: false,
                include_user_known_hosts: false,
                ..WindowsSshOptions::default()
            },
        );
        let endpoint = HostModel::new(&platform).resolve_host(&Host::parse("studio").unwrap());
        let error = platform.prepare(&endpoint).unwrap_err();
        assert_eq!(error.kind(), SshErrorKind::Io);
        assert!(
            platform
                .endpoint_command(&endpoint, SshMode::Interactive)
                .is_err()
        );
        assert!(
            platform
                .try_ssh_endpoint_command(&endpoint, SshMode::Interactive)
                .is_err()
        );
        let mut command = platform.ssh_endpoint_command(&endpoint, SshMode::Interactive);
        assert_ne!(command.get_program(), platform.ssh_program());
        let program = command.get_program().to_string_lossy().into_owned();
        assert!(program.contains("ssh-config-preparation-failed"));
        assert!(
            program.contains("creating"),
            "sentinel path should surface preparation error context: {program}"
        );
        assert!(
            command.spawn().is_err(),
            "prepare-failure sentinel must deterministically fail to spawn"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
