//! Blocking child-process transport and connection probing shared by clients.
use crate::{
    host::Host,
    host_model::HostModel,
    platform::{Platform, SshMode},
};
use std::{
    io::{self, Read},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

pub struct Task<T> {
    child: Arc<Mutex<Child>>,
    done: Receiver<Result<T, TaskFailure>>,
}

pub(crate) struct TaskFailure {
    pub(crate) message: String,
    pub(crate) exit_code: Option<i32>,
}

impl TaskFailure {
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
    pub fn spawn(
        mut cmd: Command,
        work: impl FnOnce(ChildStdout, ChildStdin) -> io::Result<T> + Send + 'static,
    ) -> Result<Self, String> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let child = Arc::new(Mutex::new(child));
        let process = child.clone();
        let (tx, done) = mpsc::channel();
        thread::spawn(move || {
            let errors = thread::spawn(move || {
                let mut tail = Vec::new();
                let mut buf = [0; 1024];
                while let Ok(n) = stderr.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let chunk = &buf[..n];
                    eprint!("{}", String::from_utf8_lossy(chunk));
                    tail.extend_from_slice(chunk);
                    if tail.len() > 4096 {
                        tail.drain(..tail.len() - 4096);
                    }
                }
                String::from_utf8_lossy(&tail).trim().to_owned()
            });
            let result = work(stdout, stdin);
            if result.is_err() {
                let _ = process.lock().unwrap().kill();
            }
            let status = loop {
                match process.lock().unwrap().try_wait() {
                    Ok(None) => (),
                    other => break other,
                }
                thread::sleep(Duration::from_millis(20));
            };
            let detail = errors.join().unwrap_or_default();
            let exit_code = status.as_ref().ok().and_then(|status| (*status)?.code());
            let value = match (result, status) {
                (Ok(value), Ok(Some(status))) if status.success() => Ok(value),
                (Err(e), _) => Err(format!("{e} {detail}").trim().to_owned()),
                (_, status) => Err(if detail.is_empty() {
                    format!(
                        "SSH transport ended ({status:?}). Check host access and agent installation."
                    )
                } else {
                    detail
                }),
            };
            let _ = tx.send(value.map_err(|message| TaskFailure { message, exit_code }));
        });
        Ok(Self { child, done })
    }

    pub fn poll(&self) -> Option<Result<T, String>> {
        self.poll_result()
            .map(|result| result.map_err(|error| error.message))
    }

    pub(crate) fn poll_result(&self) -> Option<Result<T, TaskFailure>> {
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

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        let _ = self.child.lock().unwrap().kill();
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
            match Task::spawn(
                platform.ssh_endpoint_command(&endpoint, SshMode::Probe),
                |mut out, _in| {
                    io::copy(&mut out, &mut io::sink())?;
                    Ok(())
                },
            ) {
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
