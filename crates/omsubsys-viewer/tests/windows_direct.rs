//! Windows-only direct x11-bridge launch fixture test.
//!
//! Compile-checked from macOS for `x86_64-pc-windows-msvc` and
//! `aarch64-pc-windows-msvc`. It runs on Windows when the disposable Linux SSH
//! fixture is configured with the same environment variables as the
//! `omsubsys-windows-ssh` fixture:
//!
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_CONFIG` — OpenSSH config defining the
//!   fixture host alias with `HostName`, `Port`, `User` and `IdentityFile`.
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_KNOWN_HOSTS` — matching `known_hosts` line.
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_HOST` — optional alias, default
//!   `omsubsys-fixture`.
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_APP` — optional desktop id, default
//!   `omsubsys-fixture.desktop`.
//! * `OMSUBSYS_WINDOWS_SSH_FIXTURE_SSH` — optional explicit `ssh.exe`.
//!
//! The fixture guest must expose the direct x11-bridge agent and a capturable
//! X11 desktop for the fixture app. Without the two required variables the test
//! skips cleanly; real X11 capture and Windows SSH host-key/process behaviour
//! remain OMS-15 hardware/fixture validation.
#![cfg(windows)]

use omsubsys_viewer::backend::{DirectBackend, DirectOptions, resolve_launch_target};
use omsubsys_viewer::lifecycle::{StreamId, ViewerModel};
use omsubsys_viewer::stream::{BackendContext, EventSink, StreamBackend, StreamCommand};
use omsubsys_windows_ssh::{AgentSetting, WindowsSshOptions, WindowsSshPlatform};
use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[test]
fn direct_backend_captures_fixture_window_and_detaches_cleanly() {
    let (Some(config), Some(known_hosts)) = (
        env::var_os("OMSUBSYS_WINDOWS_SSH_FIXTURE_CONFIG"),
        env::var_os("OMSUBSYS_WINDOWS_SSH_FIXTURE_KNOWN_HOSTS"),
    ) else {
        eprintln!(
            "skipping Windows direct backend fixture: set OMSUBSYS_WINDOWS_SSH_FIXTURE_CONFIG and \
             OMSUBSYS_WINDOWS_SSH_FIXTURE_KNOWN_HOSTS to run against the Linux SSH/X11 fixture"
        );
        return;
    };
    let alias =
        env::var("OMSUBSYS_WINDOWS_SSH_FIXTURE_HOST").unwrap_or_else(|_| "omsubsys-fixture".into());
    let app_id = env::var("OMSUBSYS_WINDOWS_SSH_FIXTURE_APP")
        .unwrap_or_else(|_| "omsubsys-fixture.desktop".into());
    let ssh_program = env::var_os("OMSUBSYS_WINDOWS_SSH_FIXTURE_SSH").map(PathBuf::from);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let options = WindowsSshOptions {
        product: format!("omsubsys-viewer-direct-test-{}-{nanos}", std::process::id()),
        ssh_program,
        user_ssh_config: Some(PathBuf::from(config)),
        user_known_hosts: Some(PathBuf::from(known_hosts)),
        include_user_ssh_config: true,
        include_user_known_hosts: true,
        identity_agent: AgentSetting::None,
        connect_timeout: Duration::from_secs(8),
        probe_connect_timeout: Duration::from_secs(3),
        probe_timeout: Duration::from_secs(10),
        operation_timeout: Duration::from_secs(30),
    };
    let platform =
        Arc::new(WindowsSshPlatform::with_options(options).expect("create Windows SSH platform"));
    struct RemoveAppDataOnDrop(PathBuf);
    impl Drop for RemoveAppDataOnDrop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = RemoveAppDataOnDrop(platform.root().to_path_buf());
    let target = resolve_launch_target(
        platform.as_ref(),
        &format!("ssh:{alias}"),
        &app_id,
        Some("Fixture App"),
        None,
        None,
    )
    .expect("resolve fixture launch");
    let stream = StreamId::new(1);
    let (sink, receiver) = EventSink::channel();
    let mut direct_options = DirectOptions::new(stream, target);
    direct_options.poll_interval = Duration::from_millis(10);
    direct_options.launch_timeout = Duration::from_secs(30);
    let mut backend = DirectBackend::new(platform, direct_options);
    backend
        .start(BackendContext::new(sink))
        .expect("start direct backend");

    let mut model = ViewerModel::new();
    model.expect_stream(stream);
    let deadline = Instant::now() + Duration::from_secs(45);
    let capturable = loop {
        if model
            .windows()
            .any(|(_, window)| window.frame_sequence() >= 1)
        {
            break true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break false;
        }
        match receiver.recv_timeout(remaining) {
            Ok(event) => {
                let finished_after = handle_event_and_check_finished(&event, &mut model);
                if finished_after {
                    break false;
                }
            }
            Err(_) => break false,
        }
    };
    backend.command(StreamCommand::DetachStream { stream });
    backend.shutdown();
    drop(backend);
    drop(_cleanup);
    assert!(
        capturable,
        "fixture launch reported no capturable window frame (builder may lack X11 or the agent)"
    );
}

fn handle_event_and_check_finished(
    event: &omsubsys_viewer::lifecycle::StreamEvent,
    model: &mut ViewerModel,
) -> bool {
    if let omsubsys_viewer::lifecycle::StreamEvent::Error { stage, message, .. } = event {
        eprintln!("direct fixture launch error [{stage}]: {message}");
    }
    let _ = model.handle(event.clone());
    model.is_finished()
}
