//! Poll-based SSH operations with non-blocking cancellation and timeouts.

use crate::error::{SshError, classify_failure};
use omsubsys_core::transport::Task;
use std::time::{Duration, Instant};

impl<T> std::fmt::Debug for SshOperation<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SshOperation")
            .field("host", &self.host)
            .field("operation", &self.operation)
            .field("timeout", &self.timeout)
            .field("cancelled", &self.cancelled)
            .field("finished", &self.finished)
            .finish()
    }
}

/// A spawned probe or catalogue operation polled from the UI thread.
///
/// Dropping or cancelling the operation drops the underlying platform task,
/// which terminates the SSH child process tree immediately. [`poll`](Self::poll)
/// never blocks: it only reads a channel and checks the monotonic clock.
pub struct SshOperation<T> {
    task: Option<Task<T>>,
    started: Instant,
    timeout: Duration,
    connect_timeout: Duration,
    host: String,
    operation: &'static str,
    cancelled: bool,
    finished: bool,
}

impl<T: Send + 'static> SshOperation<T> {
    pub(crate) fn new(
        task: Task<T>,
        host: String,
        operation: &'static str,
        timeout: Duration,
        connect_timeout: Duration,
    ) -> Self {
        Self {
            task: Some(task),
            started: Instant::now(),
            timeout,
            connect_timeout,
            host,
            operation,
            cancelled: false,
            finished: false,
        }
    }

    /// Check for completion, timeout or cancellation without blocking.
    ///
    /// Returns `None` while still running. Once a value is returned the
    /// operation is finished and later calls return `None`.
    pub fn poll(&mut self) -> Option<Result<T, SshError>> {
        if self.finished {
            return None;
        }
        if self.cancelled {
            self.finished = true;
            self.task = None;
            return Some(Err(SshError::Cancelled {
                host: self.host.clone(),
            }));
        }
        let Some(task) = self.task.as_ref() else {
            // `task` is only cleared together with `cancelled` or `finished`,
            // both handled above. Reaching here means the state machine was
            // corrupted; report a distinct internal error rather than
            // masquerading it as a user cancellation.
            self.finished = true;
            return Some(Err(SshError::io(
                "internal error: SSH operation lost its task without cancellation",
                std::io::Error::other("operation task missing while active"),
            )));
        };
        match task.poll_result() {
            Some(Ok(value)) => {
                self.task = None;
                self.finished = true;
                Some(Ok(value))
            }
            Some(Err(failure)) => {
                let message = failure.message().to_owned();
                let exit_code = failure.exit_code();
                self.task = None;
                self.finished = true;
                Some(Err(classify_failure(
                    &self.host,
                    &message,
                    exit_code,
                    self.connect_timeout,
                )))
            }
            None if self.started.elapsed() >= self.timeout => {
                let stderr_tail = task.stderr_tail();
                self.task = None;
                self.finished = true;
                Some(Err(SshError::Timeout {
                    host: self.host.clone(),
                    operation: self.operation,
                    timeout: self.timeout,
                    stderr_tail,
                }))
            }
            None => None,
        }
    }

    /// Cancel the operation now, terminating its SSH child process tree.
    ///
    /// The next [`poll`](Self::poll) returns `SshError::Cancelled`. Cancelling a
    /// finished operation is a no-op.
    pub fn cancel(&mut self) {
        if !self.finished && !self.cancelled {
            self.cancelled = true;
            // Dropping the task terminates the child immediately.
            self.task = None;
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Operating-system process id of the child while the operation runs.
    pub fn child_id(&self) -> Option<u32> {
        self.task.as_ref().and_then(Task::process_id)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::{
        io::{self, Write as _},
        process::Command,
        thread,
    };

    #[cfg(unix)]
    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[cfg(unix)]
    fn wait(operation: &mut SshOperation<()>, limit: Duration) -> Option<Result<(), SshError>> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(result) = operation.poll() {
                return Some(result);
            }
            assert!(Instant::now() < deadline, "operation did not finish");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    #[test]
    fn success_failure_classification_timeout_and_cancellation_are_non_blocking() {
        let mut ok = SshOperation::new(
            Task::spawn(shell("cat"), |mut stdout, mut stdin| {
                stdin.write_all(b"hello")?;
                drop(stdin);
                let mut reply = String::new();
                use std::io::Read as _;
                stdout.read_to_string(&mut reply)?;
                assert_eq!(reply, "hello");
                Ok(())
            })
            .unwrap(),
            "fixture".into(),
            "probe",
            Duration::from_secs(5),
            Duration::from_secs(1),
        );
        assert!(wait(&mut ok, Duration::from_secs(2)).unwrap().is_ok());
        assert!(ok.is_finished());
        assert!(ok.poll().is_none());

        let mut failed = SshOperation::new(
            Task::spawn(
                shell("echo 'Permission denied (publickey).' >&2; exit 255"),
                |mut stdout, _stdin| {
                    use std::io::Read as _;
                    let mut sink = Vec::new();
                    stdout.read_to_end(&mut sink)?;
                    Ok(())
                },
            )
            .unwrap(),
            "fixture".into(),
            "probe",
            Duration::from_secs(5),
            Duration::from_secs(1),
        );
        let error = wait(&mut failed, Duration::from_secs(2))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), crate::SshErrorKind::AuthenticationFailed);
        assert!(error.stderr_tail().contains("Permission denied"));

        let mut remote = SshOperation::new(
            Task::spawn(
                shell("echo 'ls: cannot access /missing' >&2; exit 2"),
                |mut stdout, _stdin| {
                    use std::io::Read as _;
                    let mut sink = Vec::new();
                    stdout.read_to_end(&mut sink)?;
                    Ok(())
                },
            )
            .unwrap(),
            "fixture".into(),
            "catalogue",
            Duration::from_secs(5),
            Duration::from_secs(1),
        );
        let error = wait(&mut remote, Duration::from_secs(2))
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), crate::SshErrorKind::RemoteCommandFailed);
        assert!(matches!(
            error,
            SshError::RemoteCommandFailed {
                exit_code: Some(2),
                ..
            }
        ));
        assert!(error.stderr_tail().contains("ls: cannot access"));

        let mut timed = SshOperation::new(
            Task::spawn(
                shell("echo 'connection diagnostic' >&2; sleep 5"),
                |mut stdout, _stdin| {
                    use std::io::Read as _;
                    let mut sink = Vec::new();
                    stdout.read_to_end(&mut sink)?;
                    Ok(())
                },
            )
            .unwrap(),
            "fixture".into(),
            "catalogue",
            Duration::from_millis(150),
            Duration::from_secs(1),
        );
        let started = Instant::now();
        let error = wait(&mut timed, Duration::from_secs(1))
            .unwrap()
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(1));
        match error {
            SshError::Timeout {
                operation: "catalogue",
                stderr_tail,
                ..
            } => assert!(
                stderr_tail.contains("connection diagnostic"),
                "timeout should preserve stderr tail: {stderr_tail:?}"
            ),
            other => panic!("expected timeout, got {other:?}"),
        }

        let mut cancelled = SshOperation::new(
            Task::spawn(shell("sleep 5"), |mut stdout, _stdin| {
                use std::io::Read as _;
                let mut sink = Vec::new();
                stdout.read_to_end(&mut sink)?;
                Ok(())
            })
            .unwrap(),
            "fixture".into(),
            "probe",
            Duration::from_secs(30),
            Duration::from_secs(1),
        );
        assert!(cancelled.poll().is_none());
        cancelled.cancel();
        let started = Instant::now();
        let result = cancelled.poll().unwrap();
        assert!(matches!(result, Err(SshError::Cancelled { .. })));
        assert!(started.elapsed() < Duration::from_millis(100));
        assert!(cancelled.is_cancelled());
        assert!(cancelled.is_finished());
        assert!(cancelled.poll().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn missing_task_without_cancellation_is_an_internal_error_not_cancelled() {
        let mut operation = SshOperation::<()> {
            task: None,
            started: Instant::now(),
            timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(1),
            host: "fixture".into(),
            operation: "probe",
            cancelled: false,
            finished: false,
        };
        let error = operation.poll().unwrap().unwrap_err();
        assert_eq!(error.kind(), crate::SshErrorKind::Io);
        assert!(error.to_string().contains("internal error"));
        assert!(operation.is_finished());
        assert!(operation.poll().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn io_errors_from_worker_are_reported_without_panicking() {
        let mut operation = SshOperation::new(
            Task::spawn(shell("exit 0"), |_out, _in| {
                Err(io::Error::other("worker failed"))
            })
            .unwrap(),
            "fixture".into(),
            "probe",
            Duration::from_secs(5),
            Duration::from_secs(1),
        );
        let error = wait(&mut operation, Duration::from_secs(2))
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("worker failed"));
    }
}
