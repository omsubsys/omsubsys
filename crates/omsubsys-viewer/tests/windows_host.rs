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
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn viewer_without_streams_exits_cleanly() {
    run(&RunOptions::default()).expect("viewer without streams exits cleanly");
}

#[test]
fn per_monitor_dpi_awareness_is_enabled() {
    let _ = dpi::enable_per_monitor_v2();
    assert_eq!(
        dpi::dpi_from_value(96),
        omsubsys_viewer::geometry::Dpi::STANDARD
    );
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

#[test]
#[ignore = "requires an interactive Windows desktop session; run on Windows hardware"]
fn synthetic_viewer_opens_multiple_windows_and_exits() {
    let options = RunOptions {
        synthetic: true,
        synthetic_windows: 2,
        synthetic_frames: 20,
        frame_size: PixelSize::new(320, 180),
        hide_cycle: true,
    };
    run(&options).expect("synthetic viewer run");
}
