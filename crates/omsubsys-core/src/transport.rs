//! Blocking child-process transport and connection probing shared by clients.
use crate::{
    host::Host,
    host_model::HostModel,
    platform::{ChildPipes, Platform, ProcessHandle, SshMode, spawn_std},
};
use std::{
    io::{self, Read, Write},
    process::Command,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

pub struct Task<T> {
    process: Arc<dyn ProcessHandle>,
    done: Receiver<Result<T, TaskFailure>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
}

/// Structured failure from a transport task, including the exit code when the
/// platform provided one and the bounded stderr tail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskFailure {
    message: String,
    exit_code: Option<i32>,
}

impl TaskFailure {
    /// Diagnostic message, usually the captured stderr tail.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Child exit code when available. `None` means the process was killed or
    /// exited without a platform status.
    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    pub(crate) fn vm_is_starting(&self) -> bool {
        match self.exit_code {
            Some(75) => true, // The guest's Xwayland probe is still failing.
            // The guest RPC reader can see EOF and stop SSH before it exits.
            Some(255) | None => self.message.lines().any(|line| {
                line.ends_with("Omarchy Xwayland is not ready.")
                    || line.contains("Connection refused")
                    || line.contains("Connection timed out")
                    || line.contains("Operation timed out")
                    || line.contains("Connection reset")
                    || line.contains("Connection closed by ")
            }),
            _ => false,
        }
    }
}

impl<T: Send + 'static> Task<T> {
    /// Spawn a command with piped stdio using the standard library.
    pub fn spawn(
        command: Command,
        work: impl FnOnce(Box<dyn Read + Send>, Box<dyn Write + Send>) -> io::Result<T> + Send + 'static,
    ) -> Result<Self, String> {
        let pipes = spawn_std(command).map_err(|error| error.to_string())?;
        Ok(Self::from_pipes(pipes, work))
    }

    /// Spawn a command through the platform adapter so its process lifecycle
    /// (for example a Windows kill-on-close Job Object) is owned by the
    /// platform.
    pub fn spawn_on(
        platform: &dyn Platform,
        command: Command,
        work: impl FnOnce(Box<dyn Read + Send>, Box<dyn Write + Send>) -> io::Result<T> + Send + 'static,
    ) -> Result<Self, String> {
        let pipes = platform.spawn(command).map_err(|error| error.to_string())?;
        Ok(Self::from_pipes(pipes, work))
    }

    fn from_pipes(
        pipes: ChildPipes,
        work: impl FnOnce(Box<dyn Read + Send>, Box<dyn Write + Send>) -> io::Result<T> + Send + 'static,
    ) -> Self {
        let ChildPipes {
            stdin,
            stdout,
            stderr,
            process,
        } = pipes;
        let task_process = process.clone();
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let reader_tail = stderr_tail.clone();
        let (tx, done) = mpsc::channel();
        thread::spawn(move || {
            let (errors_done, errors) = mpsc::channel();
            let reader_output = reader_tail.clone();
            thread::spawn(move || {
                let mut stderr = stderr;
                let mut buf = [0; 1024];
                loop {
                    match stderr.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            let chunk = &buf[..n];
                            eprint!("{}", String::from_utf8_lossy(chunk));
                            let mut tail = reader_tail
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            tail.extend_from_slice(chunk);
                            if tail.len() > 4096 {
                                let excess = tail.len() - 4096;
                                tail.drain(..excess);
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
                let _ = errors_done.send(());
            });
            let result = work(stdout, stdin);
            // Give SSH time to report a remote exit code after the protocol
            // reader sees EOF, then terminate if the child is still running.
            // A failed protocol gets a short grace; a completed protocol gets
            // a longer one so a descendant holding stdout open cannot keep the
            // transport thread and Task alive forever.
            let wait_limit = if result.is_err() {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(1000)
            };
            let grace = Instant::now() + wait_limit;
            let mut terminated_at = None;
            let status = loop {
                match process.try_wait() {
                    Ok(None) => {
                        let now = Instant::now();
                        match terminated_at {
                            None if now >= grace => {
                                let _ = process.terminate();
                                terminated_at = Some(now);
                            }
                            Some(at) if now >= at + Duration::from_millis(500) => {
                                break Ok(None);
                            }
                            _ => {}
                        }
                    }
                    other => break other,
                }
                thread::sleep(Duration::from_millis(20));
            };
            // A descendant can hold stderr open after the child exits.
            let _ = errors.recv_timeout(Duration::from_millis(100));
            let detail = stderr_message(&reader_output);
            let exit_code = match &status {
                Ok(Some(code)) => *code,
                _ => None,
            };
            let value = match (result, status) {
                (Ok(value), Ok(Some(Some(0)))) => Ok(value),
                (Err(e), _) => Err(format!("{e} {detail}").trim().to_owned()),
                (_, _) => Err(if detail.is_empty() {
                    format!(
                        "SSH transport ended (exit code {exit_code:?}). Check host access and agent installation."
                    )
                } else {
                    detail
                }),
            };
            let _ = tx.send(value.map_err(|message| TaskFailure { message, exit_code }));
        });
        Self {
            process: task_process,
            done,
            stderr_tail,
        }
    }

    pub fn poll(&self) -> Option<Result<T, String>> {
        self.poll_result()
            .map(|result| result.map_err(|error| error.message))
    }

    /// Operating-system process id of the owned child, when available.
    pub fn process_id(&self) -> Option<u32> {
        self.process.id()
    }

    /// Bounded stderr tail captured so far (safe to call while running).
    pub fn stderr_tail(&self) -> String {
        stderr_message(&self.stderr_tail)
    }

    /// Structured completion result including the child exit code.
    pub fn poll_result(&self) -> Option<Result<T, TaskFailure>> {
        match self.done.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(TaskFailure {
                message: "SSH worker stopped unexpectedly.".into(),
                exit_code: None,
            })),
        }
    }
}

fn stderr_message(tail: &Mutex<Vec<u8>>) -> String {
    let tail = tail.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    String::from_utf8_lossy(&tail).trim().to_owned()
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        let _ = self.process.terminate();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    Checking,
    Online,
    Offline,
}

pub struct Reachability {
    state: Connection,
    probe: Option<(Instant, Task<()>)>,
    next_probe: Instant,
}

impl Default for Reachability {
    fn default() -> Self {
        Self::new()
    }
}

impl Reachability {
    const INTERVAL: Duration = Duration::from_secs(5);

    pub fn confirm(&mut self) {
        self.state = Connection::Online;
        self.next_probe = Instant::now() + Self::INTERVAL;
    }

    pub fn new() -> Self {
        Self {
            state: Connection::Checking,
            probe: None,
            next_probe: Instant::now(),
        }
    }

    pub fn state(&self) -> Connection {
        self.state
    }

    pub fn tick(&mut self, platform: &dyn Platform, host: &Host) -> Connection {
        const TIMEOUT: Duration = Duration::from_secs(3);
        let now = Instant::now();
        if let Some((started, task)) = &self.probe {
            if now - *started >= TIMEOUT {
                self.probe = None;
                self.state = Connection::Offline;
            } else if let Some(result) = task.poll() {
                self.probe = None;
                self.state = if result.is_ok() {
                    Connection::Online
                } else {
                    Connection::Offline
                };
            }
        }
        if self.probe.is_none() && now >= self.next_probe {
            self.next_probe = now + Self::INTERVAL;
            let endpoint = HostModel::new(platform).resolve_host(host);
            let command = match platform.try_ssh_endpoint_command(&endpoint, SshMode::Probe) {
                Ok(command) => command,
                Err(_) => {
                    self.state = Connection::Offline;
                    return self.state;
                }
            };
            match Task::spawn_on(platform, command, |mut out, _in| {
                io::copy(&mut out, &mut io::sink())?;
                Ok(())
            }) {
                Ok(task) => self.probe = Some((now, task)),
                Err(_) => self.state = Connection::Offline,
            }
        }
        self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn successful_protocol_waits_are_bounded_when_the_child_lingers() {
        let mut command = Command::new("sh");
        command.args(["-c", "exec sleep 5"]);
        let task = Task::<()>::spawn(command, |_output, _input| Ok(())).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        let result = loop {
            if let Some(result) = task.poll_result() {
                break result;
            }
            assert!(
                Instant::now() < deadline,
                "transport waited forever for a child that would not exit"
            );
            thread::sleep(Duration::from_millis(10));
        };
        assert!(result.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn protocol_eof_preserves_the_child_exit_code() {
        let mut command = Command::new("sh");
        command.args(["-c", "exec 1>&-; sleep 0.04; exit 75"]);
        let task = Task::<()>::spawn(command, |mut output, _| {
            use std::io::Read;
            output.read_exact(&mut [0])?;
            Ok(())
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let failure = loop {
            if let Some(result) = task.poll_result() {
                break result.unwrap_err();
            }
            assert!(Instant::now() < deadline, "transport did not complete");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(failure.exit_code(), Some(75));
        assert!(failure.vm_is_starting());
    }

    #[test]
    fn classifies_vm_startup_failures_from_exit_code_and_transport_text() {
        let failure = |message: &str, exit_code| TaskFailure {
            message: message.into(),
            exit_code,
        };
        assert!(failure("anything", Some(75)).vm_is_starting());
        assert!(failure("stderr: Omarchy Xwayland is not ready.", Some(255)).vm_is_starting());
        assert!(failure("ssh: Connection refused", None).vm_is_starting());
        assert!(failure("Connection reset by peer", Some(255)).vm_is_starting());
        assert!(!failure("Permission denied (publickey).", Some(255)).vm_is_starting());
        assert!(!failure("Omarchy Xwayland is not ready.", Some(1)).vm_is_starting());
    }
}
