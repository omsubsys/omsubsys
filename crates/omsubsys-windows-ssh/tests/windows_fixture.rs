//! Non-interactive Windows integration tests against a disposable Linux SSH
//! fixture.
//!
//! The fixture tests run when these environment variables are present and skip
//! cleanly when they are absent:
//!
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_CONFIG` — OpenSSH config file defining the
//!   fixture host alias (for example `Host omsubsys-fixture` with `HostName`,
//!   `Port`, `User` and `IdentityFile`). The fixture key must be usable by
//!   Windows OpenSSH without a prompt.
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_KNOWN_HOSTS` — valid `known_hosts` file with
//!   the fixture server's host key for its address/port.
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_HOST` — optional alias, default
//!   `omsubsys-fixture`.
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_APP` — optional expected desktop id in the
//!   catalogue (for the standard fixture, `omsubsys-fixture.desktop`).
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_WRONG_KNOWN_HOSTS` — optional known_hosts
//!   file with a different valid host key for the same host/port. When absent
//!   the test generates one with the sibling `ssh-keygen.exe` and skips only
//!   the changed-key subtest if that tool is unavailable.
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_SSH` — optional explicit `ssh.exe` path.
#![cfg(windows)]

use omsubsys_core::{Host, HostModel};
use omsubsys_windows::process::spawn_supervised_command;
use omsubsys_windows_ssh::{
    AgentSetting, SshError, SshErrorKind, SshOperation, WindowsSshOptions, WindowsSshPlatform,
    locate_openssh,
};
use std::{
    env, fs,
    io::{BufRead, BufReader},
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct Fixture {
    config: PathBuf,
    known_hosts: PathBuf,
    alias: String,
    expected_app: Option<String>,
    wrong_known_hosts: Option<PathBuf>,
    ssh_program: Option<PathBuf>,
}

fn fixture() -> Option<Fixture> {
    let config = env::var_os("OMSUBSYS_WINDOWS_SSH_FIXTURE_CONFIG")?;
    let known_hosts = env::var_os("OMSUBSYS_WINDOWS_SSH_FIXTURE_KNOWN_HOSTS")?;
    let alias =
        env::var("OMSUBSYS_WINDOWS_SSH_FIXTURE_HOST").unwrap_or_else(|_| "omsubsys-fixture".into());
    let expected_app = env::var("OMSUBSYS_WINDOWS_SSH_FIXTURE_APP").ok();
    let wrong_known_hosts =
        env::var_os("OMSUBSYS_WINDOWS_SSH_FIXTURE_WRONG_KNOWN_HOSTS").map(PathBuf::from);
    let ssh_program = env::var_os("OMSUBSYS_WINDOWS_SSH_FIXTURE_SSH").map(PathBuf::from);
    Some(Fixture {
        config: PathBuf::from(config),
        known_hosts: PathBuf::from(known_hosts),
        alias,
        expected_app,
        wrong_known_hosts,
        ssh_program,
    })
}

fn skip_if_no_fixture() -> Option<Fixture> {
    let fixture = fixture();
    if fixture.is_none() {
        eprintln!(
            "skipping Windows SSH fixture test: set OMSUBSYS_WINDOWS_SSH_FIXTURE_CONFIG and \
             OMSUBSYS_WINDOWS_SSH_FIXTURE_KNOWN_HOSTS to run against the Linux SSH fixture"
        );
    }
    fixture
}

fn unique_id() -> (u64, u128) {
    let counter = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    (counter, nanos)
}

fn temp_dir(tag: &str) -> PathBuf {
    let (counter, nanos) = unique_id();
    let path = env::temp_dir().join(format!(
        "omsubsys-windows-ssh-test-{tag}-{}-{nanos}-{counter}",
        std::process::id()
    ));
    fs::create_dir_all(&path).expect("create test temp dir");
    path
}

struct ScopedPlatform {
    platform: WindowsSshPlatform,
    root: PathBuf,
}

impl std::ops::Deref for ScopedPlatform {
    type Target = WindowsSshPlatform;

    fn deref(&self) -> &Self::Target {
        &self.platform
    }
}

impl Drop for ScopedPlatform {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[allow(clippy::too_many_arguments)]
fn build_platform(
    product_tag: &str,
    ssh_program: Option<PathBuf>,
    user_ssh_config: Option<PathBuf>,
    user_known_hosts: Option<PathBuf>,
    include_user_ssh_config: bool,
    include_user_known_hosts: bool,
    probe_timeout: Duration,
) -> ScopedPlatform {
    let (counter, nanos) = unique_id();
    let product = format!(
        "omsubsys-ssh-test-{product_tag}-{}-{nanos}-{counter}",
        std::process::id()
    );
    let options = WindowsSshOptions {
        product,
        ssh_program,
        user_ssh_config,
        user_known_hosts,
        include_user_ssh_config,
        include_user_known_hosts,
        identity_agent: AgentSetting::None,
        connect_timeout: Duration::from_secs(5),
        probe_connect_timeout: Duration::from_secs(3),
        probe_timeout,
        operation_timeout: Duration::from_secs(30),
    };
    let platform = WindowsSshPlatform::with_options(options).expect("create Windows SSH platform");
    let root = platform.root().to_path_buf();
    ScopedPlatform { platform, root }
}

fn fixture_platform(
    fixture: &Fixture,
    tag: &str,
    known_hosts: PathBuf,
    probe_timeout: Duration,
) -> ScopedPlatform {
    build_platform(
        tag,
        fixture.ssh_program.clone(),
        Some(fixture.config.clone()),
        Some(known_hosts),
        true,
        true,
        probe_timeout,
    )
}

fn wait<T: Send + 'static>(mut operation: SshOperation<T>, limit: Duration) -> Result<T, SshError> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(result) = operation.poll() {
            return result;
        }
        if Instant::now() >= deadline {
            operation.cancel();
            panic!("SSH operation did not finish within {limit:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn process_terminated(pid: u32) -> bool {
    // SAFETY: OpenProcess/WaitForSingleObject/CloseHandle are called with a
    // pid from this test's own child and the returned handle is checked.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return true;
        }
        let waited = WaitForSingleObject(handle, 0);
        CloseHandle(handle);
        waited == WAIT_OBJECT_0
    }
}

fn wait_process_gone(pid: u32, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if process_terminated(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn openssh_available() -> bool {
    if let Some(path) = env::var_os("OMSUBSYS_WINDOWS_SSH_FIXTURE_SSH") {
        return Path::new(&path).is_file();
    }
    locate_openssh().is_ok()
}

fn generated_wrong_known_hosts(fixture: &Fixture, dir: &Path) -> Option<PathBuf> {
    if let Some(path) = &fixture.wrong_known_hosts {
        return Some(path.clone());
    }
    let ssh = fixture
        .ssh_program
        .clone()
        .or_else(|| locate_openssh().ok())?;
    let keygen = ssh.with_file_name("ssh-keygen.exe");
    if !keygen.is_file() {
        return None;
    }
    let valid = fs::read_to_string(&fixture.known_hosts).ok()?;
    let pattern = valid
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))?
        .split_whitespace()
        .next()?
        .to_owned();
    let key_path = dir.join("wrong_host_key");
    let status = Command::new(&keygen)
        .arg("-q")
        .arg("-t")
        .arg("ed25519")
        .arg("-N")
        .arg("")
        .arg("-f")
        .arg(&key_path)
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let public = fs::read_to_string(key_path.with_extension("pub")).ok()?;
    let mut fields = public.split_whitespace();
    let key_type = fields.next()?;
    let key = fields.next()?;
    let wrong = dir.join("wrong_known_hosts");
    fs::write(&wrong, format!("{pattern} {key_type} {key}\n")).ok()?;
    Some(wrong)
}

#[test]
fn fixture_probe_and_catalogue_succeed_with_known_host_key() {
    let Some(fixture) = skip_if_no_fixture() else {
        return;
    };
    let platform = fixture_platform(
        &fixture,
        "probe",
        fixture.known_hosts.clone(),
        Duration::from_secs(15),
    );
    let host = Host::parse(&fixture.alias).expect("parse fixture alias");
    let endpoint = HostModel::new(&platform.platform).resolve_host(&host);
    let prepared = platform
        .prepare(&endpoint)
        .expect("prepare fixture machine");
    assert!(prepared.config_file.is_file());
    let config = fs::read_to_string(&prepared.config_file).expect("read generated config");
    assert!(config.contains("StrictHostKeyChecking yes"));
    assert!(config.contains("BatchMode yes"));
    assert!(config.contains("IdentitiesOnly yes"));
    assert!(config.contains("Include "));
    assert!(!config.contains("accept-new"));
    let config_include = fixture.config.to_string_lossy().replace('\\', "/");
    assert!(config.contains(&format!("Include \"{config_include}\"")));

    wait(
        platform.probe(&host).expect("start probe"),
        Duration::from_secs(15),
    )
    .expect("probe with known host key succeeds");
    wait(
        platform
            .probe_endpoint(&endpoint)
            .expect("start endpoint probe"),
        Duration::from_secs(15),
    )
    .expect("endpoint probe with known host key succeeds");

    let apps = wait(
        platform.catalogue(&host).expect("start catalogue"),
        Duration::from_secs(30),
    )
    .expect("catalogue with known host key succeeds");
    assert!(!apps.is_empty(), "fixture catalogue should contain apps");
    if let Some(expected) = &fixture.expected_app {
        assert!(
            apps.iter().any(|app| &app.id == expected),
            "catalogue missing expected app {expected}"
        );
    }
}

#[test]
fn fixture_unknown_host_key_is_rejected_without_tofu() {
    let Some(fixture) = skip_if_no_fixture() else {
        return;
    };
    let dir = temp_dir("unknown");
    let empty_known_hosts = dir.join("empty_known_hosts");
    fs::write(&empty_known_hosts, b"").expect("write empty known_hosts");
    let platform = fixture_platform(
        &fixture,
        "unknown",
        empty_known_hosts,
        Duration::from_secs(15),
    );
    let host = Host::parse(&fixture.alias).expect("parse fixture alias");
    let endpoint = HostModel::new(&platform.platform).resolve_host(&host);
    let prepared = platform
        .prepare(&endpoint)
        .expect("prepare fixture machine");
    let result = wait(
        platform.probe(&host).expect("start probe"),
        Duration::from_secs(15),
    );
    let error = result.expect_err("unknown host key must be rejected");
    assert_eq!(error.kind(), SshErrorKind::HostKeyUnknown, "{error}");
    assert!(
        !error.stderr_tail().is_empty(),
        "stderr tail should be captured"
    );
    assert!(
        error
            .stderr_tail()
            .to_ascii_lowercase()
            .contains("host key verification failed"),
        "unexpected stderr tail: {}",
        error.stderr_tail()
    );
    for path in &prepared.known_hosts_files {
        assert_eq!(
            fs::metadata(path)
                .map(|metadata| metadata.len())
                .unwrap_or(0),
            0,
            "strict verification must not write TOFU keys to {}",
            path.display()
        );
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn fixture_changed_host_key_is_rejected() {
    let Some(fixture) = skip_if_no_fixture() else {
        return;
    };
    let dir = temp_dir("changed");
    let Some(wrong) = generated_wrong_known_hosts(&fixture, &dir) else {
        eprintln!(
            "skipping changed-host-key subtest: ssh-keygen.exe or wrong known_hosts unavailable"
        );
        let _ = fs::remove_dir_all(dir);
        return;
    };
    let platform = fixture_platform(&fixture, "changed", wrong, Duration::from_secs(15));
    let host = Host::parse(&fixture.alias).expect("parse fixture alias");
    let result = wait(
        platform.probe(&host).expect("start probe"),
        Duration::from_secs(15),
    );
    let error = result.expect_err("changed host key must be rejected");
    assert_eq!(error.kind(), SshErrorKind::HostKeyChanged, "{error}");
    assert!(
        !error.stderr_tail().is_empty(),
        "stderr tail should be captured"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn fixture_probe_timeout_is_structured_and_kills_child() {
    if !openssh_available() {
        eprintln!("skipping timeout test: Windows OpenSSH ssh.exe is unavailable");
        return;
    }
    let dir = temp_dir("timeout");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stalling listener");
    let port = listener.local_addr().expect("listener address").port();
    let alias = format!("omsubsys-stall-timeout-{}", std::process::id());
    let config = dir.join("stall_config");
    fs::write(
        &config,
        format!("Host {alias}\n    HostName 127.0.0.1\n    Port {port}\n    User bridge\n"),
    )
    .expect("write stall config");
    let platform = build_platform(
        "timeout",
        None,
        Some(config),
        None,
        true,
        false,
        Duration::from_millis(500),
    );
    let host = Host::parse(&alias).expect("parse stall alias");
    let mut operation = platform.probe(&host).expect("start stalling probe");
    let pid = operation.child_id().expect("probe child process id");
    let started = Instant::now();
    let result = loop {
        if let Some(result) = operation.poll() {
            break result;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "stalling probe did not honor its operation timeout"
        );
        thread::sleep(Duration::from_millis(10));
    };
    let elapsed = started.elapsed();
    match result {
        Err(SshError::Timeout {
            operation: "probe",
            timeout,
            ..
        }) => assert_eq!(timeout, Duration::from_millis(500)),
        other => panic!("expected structured probe timeout, got {other:?}"),
    }
    assert!(
        elapsed >= Duration::from_millis(400),
        "returned too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "timeout blocked too long: {elapsed:?}"
    );
    assert!(operation.is_finished());
    assert!(
        wait_process_gone(pid, Duration::from_secs(5)),
        "SSH child {pid} survived timeout"
    );
    drop(listener);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn fixture_cancellation_and_drop_return_structured_errors_and_kill_ssh() {
    if !openssh_available() {
        eprintln!("skipping cancellation test: Windows OpenSSH ssh.exe is unavailable");
        return;
    }
    let dir = temp_dir("cancel");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stalling listener");
    let port = listener.local_addr().expect("listener address").port();
    let alias = format!("omsubsys-stall-cancel-{}", std::process::id());
    let config = dir.join("stall_config");
    fs::write(
        &config,
        format!("Host {alias}\n    HostName 127.0.0.1\n    Port {port}\n    User bridge\n"),
    )
    .expect("write stall config");
    let platform = build_platform(
        "cancel",
        None,
        Some(config),
        None,
        true,
        false,
        Duration::from_secs(30),
    );
    let host = Host::parse(&alias).expect("parse stall alias");

    let mut operation = platform.probe(&host).expect("start cancellable probe");
    let pid = operation.child_id().expect("probe child process id");
    assert!(
        operation.poll().is_none(),
        "expected probe to still be running before cancellation"
    );
    thread::sleep(Duration::from_millis(50));
    operation.cancel();
    let started = Instant::now();
    let result = operation
        .poll()
        .expect("cancelled probe returns immediately");
    assert!(
        matches!(result, Err(SshError::Cancelled { .. })),
        "{result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "cancellation blocked the caller"
    );
    assert!(operation.is_cancelled());
    assert!(operation.is_finished());
    assert!(
        wait_process_gone(pid, Duration::from_secs(5)),
        "SSH child {pid} survived cancellation"
    );

    // Dropping an operation models a closing viewer: kill-on-close Job
    // ownership must terminate the SSH process tree.
    let dropped = platform.probe(&host).expect("start droppable probe");
    let dropped_pid = dropped.child_id().expect("dropped probe child id");
    drop(dropped);
    assert!(
        wait_process_gone(dropped_pid, Duration::from_secs(5)),
        "SSH child {dropped_pid} survived viewer drop"
    );
    drop(listener);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn job_object_kills_child_and_descendants_when_owner_drops() {
    use std::os::windows::process::CommandExt;

    let mut command =
        Command::new(env::var_os("COMSPEC").unwrap_or_else(|| std::ffi::OsString::from("cmd.exe")));
    command
        .args(["/d", "/c"])
        .raw_arg(
            r#"powershell.exe -NoProfile -NonInteractive -Command "Write-Output $PID; Start-Sleep -Seconds 30""#,
        );
    let environment = omsubsys_windows::Environment::sanitized();
    command.env_clear();
    for (key, value) in environment.iter() {
        command.env(key, value);
    }
    let child = spawn_supervised_command(&mut command).expect("spawn supervised command");
    let (_, stdout, _, process) = child.into_parts();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .expect("read descendant process id");
    let pid: u32 = line
        .trim()
        .trim_start_matches('\u{feff}')
        .parse()
        .unwrap_or_else(|_| panic!("unexpected PowerShell pid output: {line:?}"));
    assert_eq!(
        process.try_wait().expect("poll supervised child"),
        None,
        "child exited before cleanup check"
    );
    drop(process);
    assert!(
        wait_process_gone(pid, Duration::from_secs(5)),
        "descendant process {pid} survived Job Object close"
    );
}
