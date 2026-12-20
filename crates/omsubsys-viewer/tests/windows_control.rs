//! Windows-only integration tests for the taskbar control channel.
//!
//! Compile-checked from macOS with `cargo check -p omsubsys-viewer --target
//! x86_64-pc-windows-msvc --tests` and run on Windows. Tests marked `#[ignore]`
//! need an interactive desktop session (see `docs/windows-testing.md`).
#![cfg(windows)]

use omsubsys_viewer::control::{
    ControlBackend, ControlError, EndpointRecord, ErrorReport, PROTOCOL_VERSION, ReopenResult,
    Reply, Request, ViewerStatus, endpoint_relative_path,
};
use omsubsys_viewer::platform::windows::control::{
    ControlConnection, ControlServer, LaunchOutcome, cleanup_endpoint_files, launch_or_reopen,
    load_endpoint, reopen_existing, store_endpoint,
};
use omsubsys_viewer::platform::windows::taskbar;
use omsubsys_viewer::taskbar::{LAUNCHER_AUMID, ViewerIdentity};
use omsubsys_windows::{AppData, PipeClient, PipeServer, SecretString, random_token};
use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn unique_identity(label: &str) -> ViewerIdentity {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    ViewerIdentity::new(
        format!("test-machine-{}-{nanos}", std::process::id()),
        format!("test-{label}.desktop"),
        Some(format!("Test {label}")),
    )
    .expect("valid identity")
}

struct FakeBackend {
    reopens: Mutex<Vec<Option<u64>>>,
    errors: Mutex<Vec<ErrorReport>>,
    close_detaches: Mutex<Vec<Option<u64>>>,
}

impl FakeBackend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            reopens: Mutex::new(Vec::new()),
            errors: Mutex::new(Vec::new()),
            close_detaches: Mutex::new(Vec::new()),
        })
    }

    fn last_reopen(&self) -> Option<Option<u64>> {
        self.reopens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last()
            .copied()
    }
}

impl ControlBackend for FakeBackend {
    fn handle_request(&self, request: Request) -> Result<Reply, ControlError> {
        match request {
            Request::Launch {
                machine_identity: _,
                app_id: _,
                app_name: _,
            } => Ok(Reply::LaunchAccepted {
                viewer_pid: std::process::id(),
                duplicate: true,
                windows: 2,
            }),
            Request::Reopen { window } => {
                self.reopens
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(window);
                Ok(Reply::Reopened {
                    windows: 2,
                    restored: true,
                })
            }
            Request::CloseDetach { window } => {
                self.close_detaches
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(window);
                Ok(Reply::CloseDetached { window })
            }
            Request::ReportError(report) => {
                self.errors
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(report);
                Ok(Reply::ErrorReported)
            }
            Request::Ping => Ok(Reply::Status(ViewerStatus {
                viewer_pid: std::process::id(),
                machine_identity: "test-machine".into(),
                app_id: "test.desktop".into(),
                windows: 2,
                streams: 1,
                errors: 0,
                close_detaches: 0,
            })),
            Request::Subscribe => Err(ControlError::Protocol(
                "subscribe is handled by the server".into(),
            )),
        }
    }
}

fn start_test_server(identity: &ViewerIdentity) -> (ControlServer, Arc<FakeBackend>) {
    let backend = FakeBackend::new();
    let server =
        ControlServer::start(identity.clone(), backend.clone()).expect("control server starts");
    (server, backend)
}

#[test]
fn control_handshake_reopen_subscribe_and_single_instance_dedup() {
    let identity = unique_identity("dedup");
    let (server, backend) = start_test_server(&identity);
    let (record, token) = load_endpoint(&identity)
        .expect("endpoint lookup")
        .expect("endpoint published");
    assert_eq!(record.protocol, PROTOCOL_VERSION);
    assert_eq!(record.pid, server.pid());
    assert_eq!(record.pipe_name, server.pipe_name());

    // Typed client API: ping/status, reopen, launch, error report, close-detach.
    let mut client = ControlConnection::connect(&record, &token).expect("connect");
    assert_eq!(client.info().viewer_pid, server.pid());
    let status = client.ping().expect("ping");
    assert_eq!(status.windows, 2);
    let reopened = client.reopen(Some(42)).expect("reopen");
    assert_eq!(
        reopened,
        ReopenResult {
            windows: 2,
            restored: true
        }
    );
    assert_eq!(backend.last_reopen(), Some(Some(42)));
    let launch = client
        .launch(&identity.machine_identity, &identity.app_id, Some("Test"))
        .expect("launch");
    assert!(launch.duplicate);
    assert_eq!(launch.windows, 2);
    client
        .report_error(ErrorReport {
            stage: "launch".into(),
            message: "bridge failed".into(),
        })
        .expect("report error");
    assert_eq!(
        backend
            .errors
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        1
    );
    assert_eq!(client.close_detach(Some(3)).expect("close"), Some(3));
    drop(client);

    // Launcher single-instance path must reopen the existing owner and never
    // run the spawn closure, even when called again immediately.
    let spawned = AtomicUsize::new(0);
    let outcome = launch_or_reopen(&identity, None, |_| {
        spawned.fetch_add(1, Ordering::SeqCst);
        Ok(9999)
    })
    .expect("reopen existing");
    match outcome {
        LaunchOutcome::Reopened {
            viewer_pid,
            windows,
            restored,
        } => {
            assert_eq!(viewer_pid, server.pid());
            assert_eq!(windows, 2);
            assert!(restored);
        }
        LaunchOutcome::Spawned { pid } => panic!("dedup failed, spawned pid {pid}"),
    }
    assert_eq!(spawned.load(Ordering::SeqCst), 0);
    assert_eq!(backend.last_reopen(), Some(None));

    let explicit = reopen_existing(&identity, Some(7))
        .expect("reopen")
        .expect("existing endpoint");
    assert_eq!(
        explicit.1,
        ReopenResult {
            windows: 2,
            restored: true
        }
    );
    assert_eq!(backend.last_reopen(), Some(Some(7)));

    // A second server start for the same app also refuses to duplicate the
    // owner and leaves the original endpoint in place.
    let duplicate = ControlServer::start(identity.clone(), backend.clone());
    assert!(matches!(
        duplicate,
        Err(ControlError::AlreadyRunning { pid }) if pid == server.pid()
    ));
    let (still_record, _) = load_endpoint(&identity)
        .expect("lookup")
        .expect("original endpoint still published");
    assert_eq!(still_record.pid, server.pid());

    // Subscribers receive close-detach and exit notifications.
    let subscriber_token = load_endpoint(&identity)
        .expect("lookup")
        .expect("endpoint")
        .1;
    let subscriber = ControlConnection::connect(&record, &subscriber_token)
        .expect("connect subscriber")
        .subscribe()
        .expect("subscribe");
    server.notifier().close_detached(Some(5));
    let mut subscription = subscriber;
    assert_eq!(
        subscription
            .next_notification()
            .expect("close notification"),
        omsubsys_viewer::control::Notification::CloseDetached { window: Some(5) }
    );
    let report = ErrorReport {
        stage: "launch".into(),
        message: "host key was rejected".into(),
    };
    server.notifier().error_reported(report.clone());
    assert_eq!(
        subscription
            .next_notification()
            .expect("error notification"),
        omsubsys_viewer::control::Notification::ErrorReported { report }
    );

    server.shutdown();
    let exit_notification = subscription.next_notification().expect("exit notification");
    assert!(matches!(
        exit_notification,
        omsubsys_viewer::control::Notification::ViewerExited { .. }
    ));
    assert!(load_endpoint(&identity).expect("lookup").is_none());

    // Once the viewer exited, metadata is gone and a launch spawns once.
    let outcome = launch_or_reopen(&identity, None, |_| {
        spawned.fetch_add(1, Ordering::SeqCst);
        Ok(4242)
    })
    .expect("spawn");
    assert_eq!(outcome, LaunchOutcome::Spawned { pid: 4242 });
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
}

#[test]
fn pipe_handshake_rejects_wrong_token_and_wrong_peer_sid() {
    let identity = unique_identity("auth");
    let (server, _backend) = start_test_server(&identity);
    let (record, token) = load_endpoint(&identity).expect("lookup").expect("endpoint");

    // Wrong token: rejected by the authenticated handshake and disconnected.
    let wrong_token = SecretString::new("0".repeat(64));
    let wrong = ControlConnection::connect(&record, &wrong_token)
        .expect_err("wrong token must be rejected");
    assert_eq!(wrong, ControlError::AuthenticationFailed);
    // The server remains healthy for the correct token.
    let mut client = ControlConnection::connect(&record, &token).expect("valid token connects");
    assert_eq!(client.ping().expect("ping").windows, 2);
    drop(client);
    server.shutdown();

    // Wrong peer identity: the current-user pipe DACL accepts the client but
    // the server expects a different SID and rejects with PermissionDenied.
    let server = PipeServer::new_with_expected_sid_for_test("omsubsys-test", "S-1-5-18")
        .expect("pipe server");
    let name = server.name().to_owned();
    let client_thread = thread::spawn(move || {
        if let Ok(mut connection) = PipeClient::connect(&name) {
            use std::io::Write;
            let _ = connection.write_all(b"untrusted");
        }
    });
    let result = server.accept();
    assert!(
        matches!(&result, Err(error) if error.kind() == ErrorKind::PermissionDenied),
        "expected PermissionDenied, got {:?}",
        result.err().map(|error| error.kind())
    );
    client_thread.join().expect("client thread");
}

#[test]
fn stale_endpoint_metadata_is_cleaned_up() {
    let identity = unique_identity("stale");
    let app_data = AppData::open("omsubsys").expect("app data");
    let endpoint_relative = endpoint_relative_path(&identity);

    // Case 1: dead PID with an unreachable pipe.
    let mut exited = std::process::Command::new("cmd")
        .args(["/C", "exit", "0"])
        .spawn()
        .expect("spawn short-lived process");
    let dead_pid = exited.id();
    let _ = exited.wait();
    let pipe_name = format!(r"\\.\pipe\omsubsys-ctl-{}", "a".repeat(64));
    let record = EndpointRecord::new(pipe_name.clone(), dead_pid, &identity).expect("record");
    let token = random_token().expect("token");
    store_endpoint(&identity, &record, &token).expect("store stale endpoint");
    assert!(load_endpoint(&identity).expect("lookup").is_some());

    let spawned = AtomicUsize::new(0);
    let outcome = launch_or_reopen(&identity, None, |_| {
        spawned.fetch_add(1, Ordering::SeqCst);
        Ok(100)
    })
    .expect("launch after stale cleanup");
    assert_eq!(outcome, LaunchOutcome::Spawned { pid: 100 });
    assert_eq!(spawned.load(Ordering::SeqCst), 1);
    assert!(load_endpoint(&identity).expect("lookup").is_none());
    assert!(app_data.read_file(&endpoint_relative).is_err());

    // Case 2: metadata claims this live process but the pipe does not exist.
    let alive_record =
        EndpointRecord::new(pipe_name, std::process::id(), &identity).expect("record");
    store_endpoint(&identity, &alive_record, &token).expect("store missing-pipe endpoint");
    let outcome = launch_or_reopen(&identity, None, |_| {
        spawned.fetch_add(1, Ordering::SeqCst);
        Ok(101)
    })
    .expect("launch after missing-pipe cleanup");
    assert_eq!(outcome, LaunchOutcome::Spawned { pid: 101 });
    assert_eq!(spawned.load(Ordering::SeqCst), 2);
    assert!(load_endpoint(&identity).expect("lookup").is_none());

    // Case 3: corrupt endpoint payload is removed and treated as stale.
    app_data
        .write_file(&endpoint_relative, b"not valid protected endpoint")
        .expect("write corrupt endpoint");
    assert!(load_endpoint(&identity).expect("lookup").is_none());
    assert!(reopen_existing(&identity, None).expect("reopen").is_none());
    assert!(app_data.read_file(&endpoint_relative).is_err());
}

#[test]
fn shutdown_removes_only_its_own_endpoint_instance() {
    let identity = unique_identity("owned-cleanup");
    let (server, _backend) = start_test_server(&identity);
    let mut exited = std::process::Command::new("cmd")
        .args(["/C", "exit", "0"])
        .spawn()
        .expect("spawn short-lived process");
    let dead_pid = exited.id();
    let _ = exited.wait();
    let foreign_record = EndpointRecord::new(
        format!(r"\\.\pipe\omsubsys-ctl-{}", "b".repeat(64)),
        dead_pid,
        &identity,
    )
    .expect("record");
    let foreign_token = random_token().expect("token");
    store_endpoint(&identity, &foreign_record, &foreign_token).expect("overwrite endpoint");
    server.shutdown();
    // The stale file belonged to a different endpoint instance, so shutdown
    // must not delete it just because metadata was present.
    let (left_record, left_token) = load_endpoint(&identity)
        .expect("lookup")
        .expect("foreign endpoint file retained");
    assert_eq!(left_record, foreign_record);
    assert_eq!(left_token.expose_secret(), foreign_token.expose_secret());
    cleanup_endpoint_files(&identity);
    assert!(load_endpoint(&identity).expect("lookup").is_none());
}

#[test]
fn concurrent_launches_publish_a_single_owner() {
    let identity = unique_identity("concurrent");
    let backend = FakeBackend::new();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let identity = identity.clone();
        let backend = backend.clone();
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            ControlServer::start(identity, backend)
        }));
    }
    let results: Vec<Result<ControlServer, ControlError>> = handles
        .into_iter()
        .map(|handle| handle.join().expect("start thread"))
        .collect();
    let ok_count = results.iter().filter(|result| result.is_ok()).count();
    let already_count = results
        .iter()
        .filter(|result| {
            matches!(
                result,
                Err(ControlError::AlreadyRunning { pid }) if *pid == std::process::id()
            )
        })
        .count();
    assert_eq!(ok_count, 1, "exactly one owner may publish the endpoint");
    assert_eq!(
        already_count, 1,
        "the other start must report AlreadyRunning"
    );
    for server in results.into_iter().flatten() {
        server.shutdown();
    }
    assert!(load_endpoint(&identity).expect("lookup").is_none());
}

#[test]
fn pipe_accept_loop_handles_concurrent_clients_and_idle_connection() {
    let identity = unique_identity("stress");
    let (server, _backend) = start_test_server(&identity);
    let (record, token) = load_endpoint(&identity).expect("lookup").expect("endpoint");

    // An idle raw client occupies one handler slot without handshaking; it
    // must not block other clients or shutdown.
    let idle = PipeClient::connect(&record.pipe_name).expect("idle client");
    let barrier = Arc::new(std::sync::Barrier::new(12));
    let mut handles = Vec::new();
    for _ in 0..12 {
        let record = record.clone();
        let token = SecretString::new(token.expose_secret().to_owned());
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            let mut client = ControlConnection::connect(&record, &token).expect("connect");
            assert_eq!(client.ping().expect("ping").windows, 2);
            assert_eq!(client.reopen(Some(1)).expect("reopen").windows, 2);
        }));
    }
    for handle in handles {
        handle.join().expect("client thread");
    }
    let started = Instant::now();
    server.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "shutdown must stay bounded with an idle same-user connection"
    );
    drop(idle);
    cleanup_endpoint_files(&identity);
}

#[test]
fn taskbar_identity_ids_are_distinct_from_launcher_and_each_other() {
    let first = unique_identity("taskbar-a");
    let second = unique_identity("taskbar-b");
    cleanup_endpoint_files(&first);
    cleanup_endpoint_files(&second);
    let a = first.aumid();
    let b = second.aumid();
    assert_ne!(a, b);
    assert_ne!(a, LAUNCHER_AUMID);
    assert_ne!(b, LAUNCHER_AUMID);
    assert!(a.len() <= 128);
    // Setting the process AUMID succeeds or is gracefully ignored; querying it
    // back proves the shell API accepted the derived id on Windows.
    taskbar::set_process_app_id(&a).expect("set process AUMID");
    let current = unsafe {
        windows::Win32::UI::Shell::GetCurrentProcessExplicitAppUserModelID()
            .expect("query process AUMID")
    };
    let mut length = 0usize;
    while unsafe { *current.0.add(length) } != 0 {
        length += 1;
    }
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(current.0, length) });
    unsafe {
        windows::Win32::System::Com::CoTaskMemFree(Some(current.0.cast()));
    }
    assert_eq!(text, a);
}

#[test]
#[ignore = "requires an interactive Windows desktop session; run on Windows hardware"]
#[allow(clippy::zombie_processes)]
fn synthetic_viewer_reopen_and_dedup_end_to_end() {
    let identity = unique_identity("viewer");
    let executable = env!("CARGO_BIN_EXE_omsubsys-viewer");
    let mut child = std::process::Command::new(executable)
        .args([
            "--synthetic",
            "--frames",
            "100000",
            "--frame-width",
            "32",
            "--frame-height",
            "32",
            "--machine-id",
            &identity.machine_identity,
            "--app-id",
            &identity.app_id,
            "--app-name",
            "Test Viewer",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn viewer");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut connected = false;
    while Instant::now() < deadline {
        if let Ok(Some((record, token))) = load_endpoint(&identity)
            && let Ok(mut client) = ControlConnection::connect(&record, &token)
            && let Ok(status) = client.ping()
            && status.windows >= 1
        {
            connected = true;
            break;
        }
        if let Ok(Some(_)) = child.try_wait() {
            panic!("viewer exited before publishing its control endpoint");
        }
        thread::sleep(Duration::from_millis(50));
    }
    if !connected {
        let _ = child.kill();
        let _ = child.wait();
        cleanup_endpoint_files(&identity);
        panic!("timed out waiting for synthetic viewer control endpoint");
    }

    let reopened = reopen_existing(&identity, None)
        .expect("reopen existing viewer")
        .expect("existing endpoint");
    assert!(reopened.0.pid == child.id());
    assert!(reopened.1.windows >= 1);
    assert!(reopened.1.restored);

    let spawned = AtomicBool::new(false);
    let outcome = launch_or_reopen(&identity, None, |_| {
        spawned.store(true, Ordering::SeqCst);
        Ok(999_999)
    })
    .expect("dedup launch");
    assert!(matches!(outcome, LaunchOutcome::Reopened { .. }));
    assert!(
        !spawned.load(Ordering::SeqCst),
        "second launch spawned a duplicate viewer"
    );

    let _ = child.kill();
    let _ = child.wait();
    cleanup_endpoint_files(&identity);
}
