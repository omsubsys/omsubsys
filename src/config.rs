//! macOS platform adapter: paths, SSH invocation, randomness and atomic writes.
pub use omsubsys_core::host::Host;
use omsubsys_core::platform::{Platform, SshMode};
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
        self.ssh(
            host,
            matches!(mode, SshMode::Probe),
            matches!(mode, SshMode::Tty),
        )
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

    fn private_file(&self, metadata: &Metadata) -> bool {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o077 == 0
    }
}

impl MacPlatform {
    fn ssh(&self, host: &Host, probe: bool, tty: bool) -> Command {
        #[cfg(test)]
        if playground() {
            let mut cmd = Command::new("/bin/sh");
            cmd.args([
                "-c",
                include_str!("../tests/native/transport.sh"),
                host.name(),
            ]);
            if probe {
                cmd.arg("true");
            }
            return cmd;
        }
        let mut cmd = Command::new("/usr/bin/ssh");
        let destination = match host {
            Host::LocalVm { user, port, .. } => {
                let keys = vm_ssh_directory();
                cmd.args(["-F", "/dev/null", "-p", &port.to_string(), "-l", user])
                    .arg("-i")
                    .arg(keys.join("client"))
                    .arg("-o")
                    .arg(format!(
                        "UserKnownHostsFile={:?}",
                        keys.join("known_hosts").to_string_lossy()
                    ))
                    .args([
                        "-oIdentitiesOnly=yes",
                        "-oIdentityAgent=none",
                        "-oGlobalKnownHostsFile=/dev/null",
                        "-oControlPath=none",
                    ]);
                "127.0.0.1"
            }
            Host::Ssh(host) => host,
        };
        #[cfg(test)]
        if matches!(host, Host::Ssh(_))
            && let Some(path) = env::var_os("OMSUBSYS_FIXTURE_SSH_CONFIG")
        {
            let path = PathBuf::from(path);
            if !probe {
                cmd.arg("-S").arg(path.with_extension("sock"));
            }
            cmd.arg("-F").arg(path);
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
            if matches!(host, Host::Ssh(_)) {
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
            destination,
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
            "UserKnownHostsFile={:?}",
            vm_ssh_directory().join("known_hosts").to_string_lossy()
        );
        assert!(args.windows(2).any(|pair| pair == ["-o", &known_hosts]));
    }
}
