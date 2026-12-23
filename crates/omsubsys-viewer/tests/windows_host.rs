//! Windows-only host integration tests.
//!
//! These are compile-checked from macOS with `cargo check -p omsubsys-viewer
//! --target x86_64-pc-windows-msvc --tests` and must be run on Windows.
#![cfg(windows)]

use omsubsys_viewer::cli::RunOptions;
use omsubsys_viewer::geometry::PixelSize;
use omsubsys_viewer::job_model::ChildKind;
use omsubsys_viewer::platform::windows::dpi;
use omsubsys_viewer::platform::windows::job::JobGuard;
use omsubsys_viewer::platform::windows::run;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    DPI_AWARENESS_PER_MONITOR_AWARE, GetAwarenessFromDpiAwarenessContext,
    GetDpiAwarenessContextForProcess, GetThreadDpiAwarenessContext,
};

const HELPER_ENV: &str = "OMSUBSYS_JOB_CRASH_HELPER";
const HELPER_MARKER_ENV: &str = "OMSUBSYS_JOB_CRASH_MARKER";

#[test]
fn viewer_without_streams_exits_cleanly() {
    run(&RunOptions::default()).expect("viewer without streams exits cleanly");
}

#[test]
fn per_monitor_dpi_awareness_is_enabled() {
    // Other tests in this binary may already have set process awareness; the
    // context stays per-monitor v2 either way.
    let _ = dpi::enable_per_monitor_v2();
    assert_eq!(
        dpi::dpi_from_value(96),
        omsubsys_viewer::geometry::Dpi::STANDARD
    );

    // SAFETY: Query-only DPI calls with no pointer arguments.
    unsafe {
        let thread_context = GetThreadDpiAwarenessContext();
        let process_context = GetDpiAwarenessContextForProcess(GetCurrentProcess());
        assert!(
            AreDpiAwarenessContextsEqual(
                thread_context,
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            )
            .as_bool(),
            "viewer thread must be per-monitor DPI aware v2"
        );
        assert!(
            AreDpiAwarenessContextsEqual(
                process_context,
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            )
            .as_bool(),
            "viewer process must be per-monitor DPI aware v2"
        );
        assert_eq!(
            GetAwarenessFromDpiAwarenessContext(thread_context),
            DPI_AWARENESS_PER_MONITOR_AWARE
        );
    }
}

#[test]
fn job_handle_assigns_child_and_shutdown_terminates_it() {
    let mut guard = JobGuard::create().expect("job object");
    let handle = guard.handle();

    let mut child = Command::new("ping")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn ping");
    handle
        .assign_child_process(&child, ChildKind::Ssh)
        .expect("assign child to job");
    assert_eq!(handle.child_count(), 1);

    std::thread::sleep(Duration::from_millis(150));
    assert!(
        child.try_wait().expect("try_wait").is_none(),
        "child should still be running before shutdown"
    );

    let actions = guard.shutdown();
    assert_eq!(
        actions,
        vec![
            omsubsys_viewer::job_model::JobAction::TerminateJob { exit_code: 1 },
            omsubsys_viewer::job_model::JobAction::CloseHandle,
        ]
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait().expect("try_wait") {
            Some(_) => break,
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            None => {
                let _ = child.kill();
                panic!("job shutdown did not terminate the assigned child");
            }
        }
    }
}

/// Child-process helper for `job_kill_on_close_cleans_up_child_after_parent_termination`.
///
/// When `HELPER_ENV` is set, creates a job, spawns a long-running grandchild
/// assigned to it, writes the grandchild pid to the marker file and then
/// sleeps holding the job handle. The parent test kills this process without
/// letting it run `JobGuard::shutdown`; Windows must close the last job handle
/// and terminate the grandchild via `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
#[test]
// The helper is killed while it still holds the grandchild; waiting on the
// grandchild here would defeat the kill-on-close test.
#[allow(clippy::zombie_processes)]
fn job_kill_on_close_cleanup_helper() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }
    let marker =
        PathBuf::from(std::env::var_os(HELPER_MARKER_ENV).expect("helper marker path env"));
    let guard = JobGuard::create().expect("helper job object");
    let handle = guard.handle();
    let child = Command::new("ping")
        .args(["-n", "60", "127.0.0.1"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("helper spawn ping");
    handle
        .assign_child_process(&child, ChildKind::Bridge)
        .expect("helper assign grandchild to job");
    std::fs::write(&marker, child.id().to_string()).expect("write helper marker");
    // Intentionally never call guard.shutdown(): process termination must be
    // what triggers kill-on-close cleanup.
    loop {
        std::thread::sleep(Duration::from_secs(5));
    }
}

#[test]
fn job_kill_on_close_cleans_up_child_after_parent_termination() {
    let exe = std::env::current_exe().expect("current test executable");
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let marker = std::env::temp_dir().join(format!(
        "omsubsys-job-crash-{}-{unique}.pid",
        std::process::id()
    ));
    let mut helper = Command::new(exe)
        .args(["--exact", "job_kill_on_close_cleanup_helper", "--nocapture"])
        .env(HELPER_ENV, "1")
        .env(HELPER_MARKER_ENV, &marker)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn job helper process");

    let deadline = Instant::now() + Duration::from_secs(10);
    let grandchild_pid = loop {
        if let Ok(text) = std::fs::read_to_string(&marker)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        if let Ok(Some(status)) = helper.try_wait() {
            let _ = std::fs::remove_file(&marker);
            panic!("job helper exited before reporting grandchild pid: {status}");
        }
        if Instant::now() >= deadline {
            let _ = helper.kill();
            let _ = helper.wait();
            let _ = std::fs::remove_file(&marker);
            panic!(
                "timed out waiting for job helper marker at {}",
                marker.display()
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    assert!(
        process_exists(grandchild_pid).expect("tasklist query before kill"),
        "grandchild {grandchild_pid} should be running before helper termination"
    );

    // Kill the helper without running its destructors. The kernel closes the
    // helper's job handle; KILL_ON_JOB_CLOSE terminates the assigned ping.
    helper.kill().expect("kill job helper");
    let _ = helper.wait();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match process_exists(grandchild_pid) {
            Ok(false) => break,
            Ok(true) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(true) => {
                let _ = std::fs::remove_file(&marker);
                panic!("grandchild {grandchild_pid} survived termination of its job-owning parent");
            }
            Err(error) => {
                let _ = std::fs::remove_file(&marker);
                panic!("failed to query grandchild process: {error}");
            }
        }
    }
    let _ = std::fs::remove_file(&marker);
}

fn process_exists(pid: u32) -> Result<bool, String> {
    let filter = format!("PID eq {pid}");
    let output = Command::new("tasklist")
        .args(["/FI", &filter, "/NH", "/FO", "CSV"])
        .output()
        .map_err(|error| format!("tasklist failed to start: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "tasklist failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout.contains(&format!("\"{pid}\"")))
}

#[test]
#[ignore = "requires an interactive Windows desktop session; run on Windows hardware"]
fn synthetic_viewer_opens_multiple_windows_and_exits() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let identity = omsubsys_viewer::taskbar::ViewerIdentity::new(
        format!("interactive-test-machine-{}-{unique}", std::process::id()),
        "interactive-multi-window.desktop",
        Some("Interactive Multi Window".into()),
    )
    .expect("valid identity");
    let options = RunOptions {
        synthetic: true,
        synthetic_windows: 2,
        synthetic_frames: 20,
        frame_size: PixelSize::new(320, 180),
        hide_cycle: true,
        identity: Some(identity.clone()),
        host: None,
    };
    run(&options).expect("synthetic viewer run");
    // A graceful run must have removed its single-instance endpoint metadata.
    assert!(
        omsubsys_viewer::platform::windows::control::load_endpoint(&identity)
            .expect("endpoint lookup")
            .is_none()
    );
}
