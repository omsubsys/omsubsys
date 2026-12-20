use crate::{
    host::Host,
    host_model::ResolvedEndpoint,
    platform::{Platform, SshMode},
};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(1);

pub(crate) struct TestPlatform {
    root: PathBuf,
}

impl TestPlatform {
    pub(crate) fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Self {
            root: std::env::temp_dir()
                .join(format!("omsubsys-core-test-{}-{id}", std::process::id())),
        }
    }
}

impl Platform for TestPlatform {
    fn token(&self) -> io::Result<String> {
        let value = NEXT.fetch_add(1, Ordering::Relaxed);
        Ok(format!("{value:016x}{:016x}", value ^ 0x5a5a))
    }

    fn ssh_command(&self, _host: &Host, _mode: SshMode) -> Command {
        Command::new("ssh")
    }

    fn ssh_endpoint_command(&self, _endpoint: &ResolvedEndpoint, _mode: SshMode) -> Command {
        Command::new("ssh")
    }

    fn vm_ssh_directory(&self) -> PathBuf {
        self.root.join("ssh")
    }

    fn config_path(&self) -> PathBuf {
        self.root.join("target.local")
    }

    fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let scratch = parent.join(format!(".omsubsys-{}", self.token()?));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&scratch)?;
        let written = file.write_all(contents);
        drop(file);
        let result = written.and_then(|()| {
            #[cfg(not(unix))]
            let _ = fs::remove_file(path);
            fs::rename(&scratch, path)
        });
        if result.is_err() {
            let _ = fs::remove_file(&scratch);
        }
        result
    }

    fn create_private_dir(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(path)
        }
        #[cfg(not(unix))]
        {
            fs::create_dir(path)
        }
    }

    fn private_file(&self, _path: &Path, metadata: &fs::Metadata) -> bool {
        if !metadata.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.permissions().mode() & 0o077 == 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    }
}
