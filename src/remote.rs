//! macOS remote facade over the shared core with the macOS platform adapter.
use crate::config::{Host, MacPlatform, platform};
use omsubsys_core::platform::Platform;
use std::{io, path::PathBuf, sync::Arc};

pub use omsubsys_core::remote::{App, Icons, Watch, push_shell_arg};
pub use omsubsys_core::transport::{Connection, Task};
pub use omsubsys_core::window_stream::WindowStream;

#[path = "remote/guest_server.rs"]
pub(crate) mod guest_server;

pub fn token() -> io::Result<String> {
    platform().token()
}

pub struct Reachability(omsubsys_core::transport::Reachability);

impl Reachability {
    pub fn confirm(&mut self) {
        self.0.confirm();
    }

    pub fn new() -> Self {
        Self(omsubsys_core::transport::Reachability::new())
    }

    pub fn state(&self) -> Connection {
        self.0.state()
    }

    pub fn tick(&mut self, host: &Host) -> Connection {
        self.0.tick(platform(), host)
    }
}

#[allow(dead_code, reason = "used by the native integration fixture")]
pub fn catalogue(host: &Host) -> Result<Task<Vec<App>>, String> {
    omsubsys_core::remote::catalogue(platform(), host)
}

pub struct Catalogue(omsubsys_core::remote::Catalogue);

impl Catalogue {
    pub fn start(host: &Host) -> Result<Self, String> {
        let platform: Arc<dyn Platform> = Arc::new(MacPlatform);
        Ok(Self(omsubsys_core::remote::Catalogue::start(
            platform, host,
        )?))
    }

    pub fn poll(&mut self) -> Option<Result<Vec<App>, String>> {
        self.0.poll()
    }
}

pub fn resource(name: &str) -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let path = executable.parent()?.join("../Resources").join(name);
    path.is_file().then_some(path)
}

pub fn agent_archive() -> Option<PathBuf> {
    resource("linux-agents.tar")
}

fn source_agent_installer() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    executable.ancestors().find_map(|directory| {
        let script = directory.join("scripts/install-dev-agent");
        (script.is_file() && directory.join("../x11-bridge/Cargo.toml").is_file()).then_some(script)
    })
}

pub fn can_install_agent() -> bool {
    agent_archive().is_some() || source_agent_installer().is_some()
}

pub fn install_agent(host: &Host) -> Result<Task<()>, String> {
    #[cfg(test)]
    if crate::config::playground() {
        return Err("Agent installation is disabled in the playground.".into());
    }
    let server = guest_server::enabled().then(guest_server::revision);
    let Some(path) = agent_archive() else {
        if server.is_some() {
            return Err("Use a release build to install the guest server.".into());
        }
        if let Some(installer) = source_agent_installer() {
            let mut command = std::process::Command::new("/bin/bash");
            command.arg(installer).arg(host.name());
            return Task::spawn(command, |mut stdout, _stdin| {
                io::copy(&mut stdout, &mut io::sink()).map(|_| ())
            });
        }
        return Err("Use a release build to install the bridge agent from omsubsys.".into());
    };
    omsubsys_core::remote::install_linux_bundle(platform(), host, &path, server)
}

#[allow(dead_code, reason = "used by the native integration fixture")]
pub(crate) fn install_linux_bundle(
    host: &Host,
    path: &std::path::Path,
    server: Option<&str>,
) -> Result<Task<()>, String> {
    omsubsys_core::remote::install_linux_bundle(platform(), host, path, server)
}

pub fn icons(host: &Host, apps: &[App]) -> Result<Task<Icons>, String> {
    omsubsys_core::remote::icons(platform(), host, apps)
}

pub fn watch(
    p: &Host,
    token: &str,
    app: &App,
    display: Option<(u32, u32)>,
) -> Result<Watch, String> {
    omsubsys_core::remote::watch(platform(), p, token, app, display)
}

pub fn stream(p: &Host, token: &str, xid: u32, app: &App) -> Result<WindowStream, String> {
    omsubsys_core::remote::stream(platform(), p, token, xid, app)
}
