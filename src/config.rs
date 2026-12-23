//! macOS platform adapter: paths, SSH invocation, randomness and atomic writes.
pub use omsubsys_core::host::Host;
use omsubsys_core::{
    host_model::{HostModel, MachineKind, ResolvedEndpoint},
    platform::{Platform, SshMode},
};
use std::{
    env, fs,
    fs::Metadata,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(test)]
pub fn playground() -> bool {
    env::var_os("OMSUBSYS_PLAYGROUND").is_some()
}

pub fn directory() -> PathBuf {
    PathBuf::from(env::var_os("HOME").expect("HOME must exist"))
        .join("Library/Application Support/omarchy-launchpad")
}

pub fn vm_ssh_directory() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("~"))
        .join(".ssh/seams-vm")
}

pub fn host_path() -> PathBuf {
    env::var_os("OMSUBSYS_CONFIG")
        .or_else(|| env::var_os("OMARCHY_LAUNCHPAD_CONFIG"))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            // Both target/debug/omsubsys and dist/omsubsys.app live below the checkout.
            let exe = env::current_exe().ok();
            exe.as_deref()
                .and_then(|p| {
                    p.ancestors().find(|dir| {
                        dir.join("Cargo.toml").is_file()
                            && dir.join(omsubsys_core::host::TARGET_FILE).is_file()
                    })
                })
                .map(|dir| dir.join(omsubsys_core::host::TARGET_FILE))
                .unwrap_or_else(|| directory().join(omsubsys_core::host::TARGET_FILE))
        })
}

pub struct MacPlatform;

pub static MAC_PLATFORM: MacPlatform = MacPlatform;

pub fn platform() -> &'static MacPlatform {
    &MAC_PLATFORM
}

pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    platform().write_atomic(path, contents)
}

impl Platform for MacPlatform {
    fn token(&self) -> io::Result<String> {
        let mut bytes = [0; 16];
        fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    fn ssh_command(&self, host: &Host, mode: SshMode) -> Command {
        let endpoint = HostModel::new(self).resolve_host(host);
        self.ssh_endpoint_command(&endpoint, mode)
    }

    fn ssh_endpoint_command(&self, endpoint: &ResolvedEndpoint, mode: SshMode) -> Command {
        self.ssh(
            endpoint,
            matches!(mode, SshMode::Probe),
            matches!(mode, SshMode::Tty),
        )
    }

    fn vm_ssh_directory(&self) -> PathBuf {
        vm_ssh_directory()
    }

    fn config_path(&self) -> PathBuf {
        host_path()
    }

    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;

        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let scratch = parent.join(format!(".omsubsys-{}", self.token()?));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&scratch)?;
        let result = file
            .write_all(contents)
            .and_then(|_| fs::rename(&scratch, path));
        if result.is_err() {
            let _ = fs::remove_file(scratch);
        }
        result
    }

    fn create_private_dir(&self, path: &Path) -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }

    fn private_file(&self, _path: &Path, metadata: &Metadata) -> bool {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o077 == 0
    }
}

fn user_known_hosts_option(path: &Path) -> String {
    // Pass the bare path: OpenSSH parses `-o Keyword=value` as one value and
    // quoting with `{:?}` would inject literal quotes/backslash escapes.
    format!("UserKnownHostsFile={}", path.to_string_lossy())
}

impl MacPlatform {
    fn ssh(&self, endpoint: &ResolvedEndpoint, probe: bool, tty: bool) -> Command {
        #[cfg(test)]
        if playground() {
            let mut cmd = Command::new("/bin/sh");
            cmd.args([
                "-c",
                include_str!("../tests/native/transport.sh"),
                &endpoint.machine.name,
            ]);
            if probe {
                cmd.arg("true");
            }
            return cmd;
        }
        let mut cmd = Command::new("/usr/bin/ssh");
        match endpoint.machine.kind {
            MachineKind::Vm => {
                cmd.args(["-F", "/dev/null", "-p", &endpoint.port.to_string()]);
                if let Some(user) = &endpoint.user {
                    cmd.args(["-l", user]);
                }
                if let Some(identity) = &endpoint.identity_file {
                    cmd.arg("-i").arg(identity);
                }
                if let Some(known_hosts) = &endpoint.known_hosts_file {
                    cmd.arg("-o").arg(user_known_hosts_option(known_hosts));
                }
                if let Some(alias) = &endpoint.host_key_alias {
                    cmd.arg("-o").arg(format!("HostKeyAlias={alias}"));
                }
                cmd.args([
                    "-oHostKeyAlgorithms=ssh-ed25519",
                    "-oUpdateHostKeys=no",
                    "-oIdentitiesOnly=yes",
                    "-oIdentityAgent=none",
                    "-oGlobalKnownHostsFile=/dev/null",
                    "-oControlPath=none",
                ]);
            }
            MachineKind::Remote =>
            {
                #[cfg(test)]
                if let Some(path) = env::var_os("OMSUBSYS_FIXTURE_SSH_CONFIG") {
                    let path = PathBuf::from(path);
                    if !probe {
                        cmd.arg("-S").arg(path.with_extension("sock"));
                    }
                    cmd.arg("-F").arg(path);
                }
            }
        }
        if probe {
            // A fresh connection cannot get stuck waiting for a stale control master.
            cmd.args([
                "-q",
                "-S",
                "none",
                "-oControlMaster=no",
                "-oConnectTimeout=3",
            ]);
        } else {
            if endpoint.machine.kind == MachineKind::Remote {
                cmd.args([
                    "-oControlMaster=auto",
                    "-oControlPersist=120",
                    "-oControlPath=~/.ssh/omarchy-launchpad-z-%C",
                ]);
            }
            cmd.args([
                "-oCompression=yes",
                "-oConnectTimeout=8",
                "-oServerAliveInterval=10",
                "-oServerAliveCountMax=3",
            ]);
        }
        cmd.args([
            if tty { "-tt" } else { "-T" },
            "-x",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "--",
            &endpoint.destination,
        ]);
        if probe {
            cmd.arg("true");
        }
        cmd
    }
}

/// macOS host helpers layered over the platform adapter and core [`Host`].
pub trait HostExt {
    fn path() -> PathBuf;
    fn load() -> Result<Self, String>
    where
        Self: Sized;
    fn save(&self) -> io::Result<()>;
    fn save_to(&self, path: &Path) -> io::Result<()>;
    fn ssh_command(&self) -> Command;
    #[allow(dead_code, reason = "platform facade for probe commands")]
    fn reachability_command(&self) -> Command;
    fn terminal_command(&self) -> Command;
}

impl HostExt for Host {
    fn path() -> PathBuf {
        host_path()
    }

    fn load() -> Result<Self, String> {
        Self::load_from(&host_path())
    }

    fn save(&self) -> io::Result<()> {
        self.save_to(&Self::path())
    }

    fn save_to(&self, path: &Path) -> io::Result<()> {
        write_atomic(path, format!("{}\n", self.name()).as_bytes())
    }

    fn ssh_command(&self) -> Command {
        platform().ssh_command(self, SshMode::Interactive)
    }

    fn reachability_command(&self) -> Command {
        platform().ssh_command(self, SshMode::Probe)
    }

    fn terminal_command(&self) -> Command {
        platform().ssh_command(self, SshMode::Tty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_ssh_command_keeps_existing_defaults() {
        let host = Host::parse("user@backup").unwrap();
        let cmd = host.ssh_command();
        let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
        assert!(args.ends_with(&["--", "user@backup"]));
        assert!(args.contains(&"-oStrictHostKeyChecking=yes"));
        assert!(args.contains(&"-oControlMaster=auto"));
        assert!(!args.contains(&"-i"));
        assert!(!args.contains(&"-p"));
        assert!(
            !args
                .iter()
                .any(|arg| arg.starts_with("UserKnownHostsFile="))
        );
        assert!(!args.iter().any(|arg| arg.starts_with("HostKeyAlias=")));
        assert!(
            !args.windows(2).any(|pair| pair == ["-F", "/dev/null"]),
            "static hosts must keep ~/.ssh/config: {args:?}"
        );
        assert!(!args.contains(&"/dev/null"));
    }

    #[test]
    fn dynamic_vm_command_uses_the_resolved_address_and_machine_host_key_alias() {
        use omsubsys_core::{
            host_model::{HostModel, StaticVmAddresses},
            machine::{Machine, MachineConnection, VmSpecs},
        };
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
        let model = HostModel::new(platform());
        let endpoint = model.resolve(&machine, &addresses).unwrap();
        let cmd = platform().ssh_endpoint_command(&endpoint, SshMode::Interactive);
        let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
        assert!(args.ends_with(&["--", "192.168.64.42"]));
        assert!(
            args.windows(4)
                .any(|window| window == ["-p", "2222", "-l", "guest"])
        );
        assert!(
            args.iter()
                .any(|arg| arg.starts_with("HostKeyAlias=omsubsys-vm-"))
        );
        let known_hosts = args
            .iter()
            .find(|arg| arg.starts_with("UserKnownHostsFile="))
            .expect("dynamic VM must use a dedicated known_hosts file");
        assert!(known_hosts.contains("machines"));
        assert!(known_hosts.contains("omsubsys-vm-"));
        assert!(args.contains(&"-F") && args.contains(&"/dev/null"));
        let has_option = |name: &str| {
            args.contains(&format!("-o{name}").as_str())
                || args
                    .windows(2)
                    .any(|pair| pair[0] == "-o" && pair[1] == name)
        };
        for option in [
            "StrictHostKeyChecking=yes",
            "HostKeyAlgorithms=ssh-ed25519",
            "UpdateHostKeys=no",
            "GlobalKnownHostsFile=/dev/null",
            "BatchMode=yes",
            "IdentityAgent=none",
            "IdentitiesOnly=yes",
        ] {
            assert!(has_option(option), "missing {option}: {args:?}");
        }

        addresses.set(identity.id, "192.168.64.43".parse().unwrap());
        let endpoint = model.resolve(&machine, &addresses).unwrap();
        let cmd = platform().ssh_endpoint_command(&endpoint, SshMode::Interactive);
        let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
        assert!(args.ends_with(&["--", "192.168.64.43"]));
    }

    #[test]
    fn vm_ssh_command_uses_only_the_local_port_and_dedicated_identity() {
        let host = Host::parse("vm://guest:2222\n").unwrap();
        let cmd = host.ssh_command();
        let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
        assert!(args.ends_with(&["--", "127.0.0.1"]));
        assert!(
            args.windows(4)
                .any(|pair| pair == ["-p", "2222", "-l", "guest"])
        );
        assert!(args.contains(&"-oStrictHostKeyChecking=yes"));
        let known_hosts = format!(
            "UserKnownHostsFile={}",
            vm_ssh_directory().join("known_hosts").to_string_lossy()
        );
        assert!(args.windows(2).any(|pair| pair == ["-o", &known_hosts]));
        assert_eq!(
            user_known_hosts_option(Path::new("/tmp/a b/known_hosts")),
            "UserKnownHostsFile=/tmp/a b/known_hosts"
        );
    }
}
