//! Prepare a private, unbooted disk and pin its SSH identity before launch.
use super::{
    factory_manifest, install_runtime, is_digest, prepare_factory, runtime_command, vm_script,
};
use crate::{
    config::{self, Host, HostExt},
    remote,
};
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

pub struct PreparedVm {
    pub result: Receiver<Result<(PathBuf, PathBuf, String), String>>,
    /// One line per setup step, for the UI to show while it waits.
    pub progress: Receiver<String>,
}

type Log = Sender<String>;

fn log(sender: &Log, line: impl Into<String>) {
    let _ = sender.send(line.into());
}

pub fn prepare_vm(
    data: PathBuf,
    workspace: PathBuf,
    name: String,
    user: String,
    port: u16,
    mut password: Vec<u8>,
) -> PreparedVm {
    let (sender, receiver) = mpsc::channel();
    let (progress, lines) = mpsc::channel();
    thread::spawn(move || {
        let result = (|| {
            check_docker(&progress)?;
            log(&progress, "Preparing the Omarchy runtime…");
            let helper = install_runtime(&data.join("Runtime"))?;
            prepare_disk(&helper, &workspace, &user, port, &mut password, &progress)?;
            Ok((helper, workspace, name))
        })();
        password.fill(0);
        let _ = sender.send(result);
    });
    PreparedVm {
        result: receiver,
        progress: lines,
    }
}

fn check_docker(progress: &Log) -> Result<(), String> {
    let script = vm_script("prepare-vm-disk")?;
    log(progress, "Checking Docker…");
    completed(
        Command::new("/bin/bash")
            .arg(&script)
            .arg("--check")
            .output(),
        "Docker is unavailable for automatic VM setup.",
    )?;
    Ok(())
}

fn prepare_disk(
    helper: &Path,
    workspace: &Path,
    user: &str,
    port: u16,
    password: &mut Vec<u8>,
    progress: &Log,
) -> Result<(), String> {
    let script = vm_script("prepare-vm-disk")?;
    let keys = config::vm_ssh_directory();
    let client = ensure_client_key(&keys)?;
    log(progress, "Checking the shared Omarchy image…");
    let deadline = Instant::now() + Duration::from_secs(1800);
    let (guard, cached) = loop {
        if let Some(lock) = prepare_factory(helper, workspace).map_err(|e| e.to_string())? {
            break lock;
        }
        if Instant::now() >= deadline {
            return Err("Timed out waiting for the shared Omarchy image.".into());
        }
        log(
            progress,
            "Waiting for another VM to finish the shared Omarchy image…",
        );
        thread::sleep(Duration::from_secs(1));
    };

    let shell = workspace.join("shell");
    if shell.symlink_metadata().is_ok() {
        return Err("Automatic setup requires a fresh VM disk.".into());
    }
    let stage = private_directory(workspace).map_err(|e| e.to_string())?;
    let result = (|| {
        let cache = fs::canonicalize(workspace.join(super::FACTORY_DIRECTORY))
            .map_err(|e| e.to_string())?;
        symlink(&cache, stage.join(super::FACTORY_DIRECTORY)).map_err(|e| e.to_string())?;
        let (guest, digest, _) = factory_manifest(helper).map_err(|e| e.to_string())?;
        let launcher = guest.join("../scripts/run-qemu-gpu.sh");
        let mut dry_run = runtime_command(&launcher);
        dry_run
            .env("OMARCHY_QEMU_GPU_DRY_RUN", "1")
            .env("OMARCHY_QEMU_GPU_STATE_ROOT", &stage);
        if !cached {
            dry_run.env(
                "OMARCHY_QEMU_GPU_FACTORY_IMAGE",
                download_factory(&guest, &cache, &digest, progress)?,
            );
        }
        log(progress, "Creating the VM disk…");
        completed(dry_run.output(), "Could not create the Omarchy VM disk.")?;
        drop(guard);

        let staged_shell = stage.join("shell");
        if password.is_empty() {
            *password = remote::token().map_err(|e| e.to_string())?.into_bytes();
            password.push(b'\n');
            config::write_atomic(&staged_shell.join("guest-password"), password)
                .map_err(|e| format!("Could not save the generated guest password. {e}"))?;
        } else {
            password.push(b'\n');
        }
        log(progress, "Configuring the guest account and SSH access…");
        let mut process = Command::new("/bin/bash")
            .arg(script)
            .arg(staged_shell.join("disk.img"))
            .arg(user)
            .arg(client)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let sent = process.stdin.take().unwrap().write_all(password);
        password.fill(0);
        let output = completed(
            process.wait_with_output(),
            "Could not configure the Omarchy guest.",
        )?;
        sent.map_err(|e| e.to_string())?;
        pin_host_key(&keys, port, &output.stdout)?;
        fs::rename(staged_shell, shell).map_err(|e| e.to_string())?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(stage);
    result
}

fn private_directory(parent: &Path) -> io::Result<PathBuf> {
    let stage = parent.join(format!(".prepare-{}", remote::token()?));
    fs::DirBuilder::new().mode(0o700).create(&stage)?;
    Ok(stage)
}

fn completed(output: io::Result<Output>, failure: &str) -> Result<Output, String> {
    let output = output.map_err(|e| format!("{failure} {e}"))?;
    if output.status.success() {
        return Ok(output);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.lines().rev().find(|line| !line.trim().is_empty());
    Err(detail.map_or_else(
        || failure.to_owned(),
        |detail| format!("{failure} {detail}"),
    ))
}

fn ensure_client_key(keys: &Path) -> Result<PathBuf, String> {
    let _lock = crate::instance::acquire(&keys.join(".launchpad.lock"))
        .map_err(|e| e.to_string())?
        .ok_or("Another operation is configuring VM SSH access.")?;
    let private = keys.join("client");
    if !private.is_file() {
        completed(
            Command::new("/usr/bin/ssh-keygen")
                .args([
                    "-q",
                    "-t",
                    "ed25519",
                    "-N",
                    "",
                    "-C",
                    "seams-local-vm",
                    "-f",
                ])
                .arg(&private)
                .output(),
            "Could not generate the omsubsys SSH key.",
        )?;
    }
    let public = keys.join("client.pub");
    let key = completed(
        Command::new("/usr/bin/ssh-keygen")
            .args(["-y", "-P", "", "-f"])
            .arg(private)
            .output(),
        "Could not read the omsubsys SSH public key.",
    )?;
    config::write_atomic(&public, &key.stdout).map_err(|e| e.to_string())?;
    Ok(public)
}

fn pin_host_key(keys: &Path, port: u16, public: &[u8]) -> Result<(), String> {
    let public = std::str::from_utf8(public)
        .map_err(|e| e.to_string())?
        .trim();
    let fields: Vec<_> = public.split_ascii_whitespace().collect();
    let ["ssh-ed25519", key] = fields.as_slice() else {
        return Err("The VM setup did not return an ED25519 host key.".into());
    };
    if !key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
    {
        return Err("The VM setup returned an invalid SSH host key.".into());
    }
    let _lock = crate::instance::acquire(&keys.join(".launchpad.lock"))
        .map_err(|e| e.to_string())?
        .ok_or("Another operation is configuring VM SSH access.")?;
    let address = format!("[127.0.0.1]:{port}");
    let known = keys.join("known_hosts");
    let stage = private_directory(keys).map_err(|e| e.to_string())?;
    let result = (|| {
        let candidate = stage.join("known_hosts");
        let old = match fs::read(&known) {
            Ok(old) => old,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.to_string()),
        };
        config::write_atomic(&candidate, &old).map_err(|e| e.to_string())?;
        completed(
            Command::new("/usr/bin/ssh-keygen")
                .args(["-R", &address, "-f"])
                .arg(&candidate)
                .output(),
            "Could not replace the VM's previous SSH host key.",
        )?;
        let mut entries = fs::read(candidate).map_err(|e| e.to_string())?;
        if !entries.is_empty() && !entries.ends_with(b"\n") {
            entries.push(b'\n');
        }
        writeln!(entries, "{address} ssh-ed25519 {key}").map_err(|e| e.to_string())?;
        config::write_atomic(&known, &entries).map_err(|e| e.to_string())
    })();
    let _ = fs::remove_dir_all(stage);
    result
}

#[derive(Deserialize)]
struct Image {
    bytes: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct Part {
    url: String,
    #[serde(flatten)]
    image: Image,
}

#[derive(Deserialize)]
struct Download {
    format: u8,
    kind: String,
    identity: String,
    image: Image,
    parts: Vec<Part>,
}

fn matches_image(path: &Path, image: &Image) -> Result<bool, String> {
    if !path
        .symlink_metadata()
        .is_ok_and(|file| file.is_file() && file.len() == image.bytes)
    {
        return Ok(false);
    }
    let output = completed(
        Command::new("/usr/bin/shasum")
            .args(["-a", "256"])
            .arg(path)
            .output(),
        "Could not verify the Omarchy image.",
    )?;
    Ok(output
        .stdout
        .split(|byte| byte.is_ascii_whitespace())
        .next()
        == Some(image.sha256.as_bytes()))
}

fn download_factory(
    guest: &Path,
    cache: &Path,
    digest: &str,
    progress: &Log,
) -> Result<PathBuf, String> {
    let manifest = fs::read(guest.join("download.json")).map_err(|e| e.to_string())?;
    let download: Download = serde_json::from_slice(&manifest).map_err(|e| e.to_string())?;
    if download.format != 1
        || download.kind != "try-omarchy-factory-download"
        || download.identity != digest
        || !is_digest(&download.image.sha256)
        || !(1..=64).contains(&download.parts.len())
        || download.parts.iter().any(|part| {
            part.image.bytes == 0
                || !is_digest(&part.image.sha256)
                || !part.url.starts_with("https://")
        })
        || download
            .parts
            .iter()
            .try_fold(0u64, |size, part| size.checked_add(part.image.bytes))
            != Some(download.image.bytes)
    {
        return Err("Invalid Omarchy factory download manifest.".into());
    }
    let image = cache.join(format!("{digest}.img.zst"));
    log(progress, "Checking for a downloaded Omarchy image…");
    if matches_image(&image, &download.image)? {
        return Ok(image);
    }
    let parts = cache.join(format!(".{digest}.parts"));
    fs::create_dir_all(&parts).map_err(|e| e.to_string())?;
    let total = download.image.bytes;
    let received = AtomicU64::new(0);
    let report = |bytes: u64| {
        let done = received.fetch_add(bytes, Ordering::Relaxed) + bytes;
        log(progress, download_line(done, total));
    };
    report(0);
    for (batch, group) in download.parts.chunks(4).enumerate() {
        thread::scope(|scope| {
            let workers: Vec<_> = group
                .iter()
                .enumerate()
                .map(|(offset, part)| {
                    let index = batch * 4 + offset;
                    let path = parts.join(index.to_string());
                    let report = &report;
                    scope.spawn(move || {
                        download_part(&path, part, report)
                            .map_err(|error| format!("Omarchy image part {}. {error}", index + 1))
                    })
                })
                .collect();
            for worker in workers {
                worker
                    .join()
                    .map_err(|_| "Factory download worker stopped.")??;
            }
            Ok::<(), String>(())
        })?;
    }
    let joined = parts.join("joined");
    let mut output = File::create(&joined).map_err(|e| e.to_string())?;
    for index in 0..download.parts.len() {
        let mut part = File::open(parts.join(index.to_string())).map_err(|e| e.to_string())?;
        io::copy(&mut part, &mut output).map_err(|e| e.to_string())?;
    }
    drop(output);
    log(progress, "Verifying the Omarchy image…");
    if !matches_image(&joined, &download.image)? {
        return Err("The Omarchy factory image failed verification.".into());
    }
    fs::rename(joined, &image).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(parts);
    Ok(image)
}

fn download_line(done: u64, total: u64) -> String {
    const MB: u64 = 1024 * 1024;
    format!(
        "Downloading the Omarchy image… {} of {} MB ({}%)",
        done / MB,
        total / MB,
        done * 100 / total.max(1)
    )
}

fn download_part(path: &Path, part: &Part, report: &(dyn Fn(u64) + Sync)) -> Result<(), String> {
    if matches_image(path, &part.image)? {
        report(part.image.bytes);
        return Ok(());
    }
    let mut output = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    let mut offset = output.metadata().map_err(|e| e.to_string())?.len();
    if offset >= part.image.bytes {
        output.set_len(0).map_err(|e| e.to_string())?;
        offset = 0;
    }
    report(offset);
    // Keep completed ranges on disk so a stalled transfer can retry only its
    // current range. The signed manifest authenticates each complete part.
    let chunk = path.with_extension("chunk");
    while offset < part.image.bytes {
        let size = (part.image.bytes - offset).min(64 * 1024 * 1024);
        let end = offset + size - 1;
        let response = completed(
            Command::new("/usr/bin/curl")
                .args([
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--fail",
                    "--silent",
                    "--show-error",
                    "--location",
                    "--retry",
                    "2",
                    "--connect-timeout",
                    "15",
                    "--max-time",
                    "120",
                    "--write-out",
                    "%{http_code}",
                    "--range",
                ])
                .arg(format!("{offset}-{end}"))
                .arg("--max-filesize")
                .arg(size.to_string())
                .arg("--output")
                .arg(&chunk)
                .arg(&part.url)
                .output(),
            "Could not download the Omarchy factory image.",
        )?;
        let mut input = File::open(&chunk).map_err(|e| e.to_string())?;
        if response.stdout != b"206" || input.metadata().map_err(|e| e.to_string())?.len() != size {
            return Err("The image server returned an incomplete byte range.".into());
        }
        io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
        fs::remove_file(&chunk).map_err(|e| e.to_string())?;
        offset += size;
        report(size);
    }
    drop(output);
    if !matches_image(path, &part.image)? {
        fs::remove_file(path).map_err(|e| e.to_string())?;
        return Err("The downloaded data failed verification.".into());
    }
    Ok(())
}

pub fn wait_for_desktop(host: Host) -> Receiver<Result<(), String>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(600);
        while Instant::now() < deadline {
            if desktop_is_ready(&host) {
                let _ = sender.send(Ok(()));
                return;
            }
            thread::sleep(Duration::from_secs(2));
        }
        let _ = sender.send(Err("Timed out waiting for the Omarchy desktop.".into()));
    });
    receiver
}

fn desktop_is_ready(host: &Host) -> bool {
    host.ssh_command()
        .arg("timeout 5s systemd-run --user --pipe --wait --quiet xdpyinfo >/dev/null 2>&1")
        .output()
        .is_ok_and(|output| output.status.success())
}
