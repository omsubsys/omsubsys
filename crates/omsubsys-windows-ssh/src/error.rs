//! Structured SSH transport errors and stderr classification.

use std::{error::Error, fmt, io, path::PathBuf, time::Duration};

/// Maximum number of stderr bytes retained for diagnostics.
pub const STDERR_TAIL_LIMIT: usize = 4096;

/// Coarse error category suitable for UI decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshErrorKind {
    OpenSshNotFound,
    Unsupported,
    Io,
    Config,
    InvalidEndpoint,
    Spawn,
    Cancelled,
    ConnectTimeout,
    Timeout,
    HostKeyUnknown,
    HostKeyChanged,
    AuthenticationFailed,
    RemoteCommandFailed,
    ConnectionFailed,
}

/// Structured failures from the Windows SSH adapter and its operations.
#[derive(Debug)]
pub enum SshError {
    OpenSshNotFound {
        searched: Vec<PathBuf>,
    },
    Unsupported {
        operation: &'static str,
    },
    Io {
        context: String,
        error: io::Error,
    },
    Config {
        path: PathBuf,
        message: String,
    },
    InvalidEndpoint(String),
    Spawn {
        program: PathBuf,
        error: io::Error,
    },
    Cancelled {
        host: String,
    },
    ConnectTimeout {
        host: String,
        timeout: Duration,
        stderr_tail: String,
    },
    Timeout {
        host: String,
        operation: &'static str,
        timeout: Duration,
        stderr_tail: String,
    },
    HostKeyUnknown {
        host: String,
        stderr_tail: String,
    },
    HostKeyChanged {
        host: String,
        stderr_tail: String,
    },
    AuthenticationFailed {
        host: String,
        stderr_tail: String,
    },
    RemoteCommandFailed {
        host: String,
        exit_code: Option<i32>,
        stderr_tail: String,
    },
    ConnectionFailed {
        host: String,
        exit_code: Option<i32>,
        stderr_tail: String,
    },
}

impl SshError {
    pub fn kind(&self) -> SshErrorKind {
        match self {
            Self::OpenSshNotFound { .. } => SshErrorKind::OpenSshNotFound,
            Self::Unsupported { .. } => SshErrorKind::Unsupported,
            Self::Io { .. } => SshErrorKind::Io,
            Self::Config { .. } => SshErrorKind::Config,
            Self::InvalidEndpoint(_) => SshErrorKind::InvalidEndpoint,
            Self::Spawn { .. } => SshErrorKind::Spawn,
            Self::Cancelled { .. } => SshErrorKind::Cancelled,
            Self::ConnectTimeout { .. } => SshErrorKind::ConnectTimeout,
            Self::Timeout { .. } => SshErrorKind::Timeout,
            Self::HostKeyUnknown { .. } => SshErrorKind::HostKeyUnknown,
            Self::HostKeyChanged { .. } => SshErrorKind::HostKeyChanged,
            Self::AuthenticationFailed { .. } => SshErrorKind::AuthenticationFailed,
            Self::RemoteCommandFailed { .. } => SshErrorKind::RemoteCommandFailed,
            Self::ConnectionFailed { .. } => SshErrorKind::ConnectionFailed,
        }
    }

    /// Captured stderr tail for diagnostics, when available.
    pub fn stderr_tail(&self) -> &str {
        match self {
            Self::ConnectTimeout { stderr_tail, .. }
            | Self::Timeout { stderr_tail, .. }
            | Self::HostKeyUnknown { stderr_tail, .. }
            | Self::HostKeyChanged { stderr_tail, .. }
            | Self::AuthenticationFailed { stderr_tail, .. }
            | Self::RemoteCommandFailed { stderr_tail, .. }
            | Self::ConnectionFailed { stderr_tail, .. } => stderr_tail,
            _ => "",
        }
    }

    pub fn io(context: impl Into<String>, error: io::Error) -> Self {
        Self::Io {
            context: context.into(),
            error,
        }
    }

    pub(crate) fn config(path: impl Into<PathBuf>, error: impl fmt::Display) -> Self {
        Self::Config {
            path: path.into(),
            message: error.to_string(),
        }
    }
}

impl fmt::Display for SshError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OpenSshNotFound { searched } => {
                let searched = searched
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                if searched.is_empty() {
                    formatter.write_str(
                        "Windows OpenSSH (ssh.exe) was not found in System32\\OpenSSH or PATH.",
                    )
                } else {
                    write!(
                        formatter,
                        "Windows OpenSSH (ssh.exe) was not found. Searched: {searched}."
                    )
                }
            }
            Self::Unsupported { operation } => {
                write!(formatter, "{operation} is only supported on Windows")
            }
            Self::Io { context, error } => write!(formatter, "{context}: {error}"),
            Self::Config { path, message } => {
                write!(formatter, "{}: {message}", path.display())
            }
            Self::InvalidEndpoint(message) => write!(formatter, "Invalid SSH endpoint: {message}"),
            Self::Spawn { program, error } => {
                write!(formatter, "Could not start {}: {error}", program.display())
            }
            Self::Cancelled { host } => write!(formatter, "Connection to {host} was cancelled."),
            Self::ConnectTimeout {
                host,
                timeout,
                stderr_tail,
            } => write_with_tail(
                formatter,
                &format!(
                    "Connection to {host} timed out after {:.1}s",
                    timeout.as_secs_f32()
                ),
                stderr_tail,
            ),
            Self::Timeout {
                host,
                operation,
                timeout,
                stderr_tail,
            } => write_with_tail(
                formatter,
                &format!(
                    "SSH {operation} to {host} timed out after {:.1}s",
                    timeout.as_secs_f32()
                ),
                stderr_tail,
            ),
            Self::HostKeyUnknown { host, stderr_tail } => write_with_tail(
                formatter,
                &format!("Host key for {host} is not in the pinned known_hosts files"),
                stderr_tail,
            ),
            Self::HostKeyChanged { host, stderr_tail } => write_with_tail(
                formatter,
                &format!("Host key for {host} changed and was rejected"),
                stderr_tail,
            ),
            Self::AuthenticationFailed { host, stderr_tail } => write_with_tail(
                formatter,
                &format!("SSH key authentication to {host} failed"),
                stderr_tail,
            ),
            Self::RemoteCommandFailed {
                host,
                exit_code,
                stderr_tail,
            } => write_with_tail(
                formatter,
                &format!("Remote command on {host} failed (exit code {exit_code:?})"),
                stderr_tail,
            ),
            Self::ConnectionFailed {
                host,
                exit_code,
                stderr_tail,
            } => write_with_tail(
                formatter,
                &format!("SSH connection to {host} failed (exit code {exit_code:?})"),
                stderr_tail,
            ),
        }
    }
}

fn write_with_tail(
    formatter: &mut fmt::Formatter<'_>,
    summary: &str,
    stderr_tail: &str,
) -> fmt::Result {
    formatter.write_str(summary)?;
    if stderr_tail.is_empty() {
        Ok(())
    } else {
        write!(formatter, ": {stderr_tail}")
    }
}

impl Error for SshError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { error, .. } | Self::Spawn { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// Retain the last at most `limit` bytes of diagnostics as trimmed UTF-8.
pub fn stderr_tail(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.trim().to_owned();
    }
    let mut start = text.len() - limit;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].trim().to_owned()
}

/// Classify an SSH stderr/message string into a structured [`SshError`].
pub fn classify_failure(
    host: &str,
    message: &str,
    exit_code: Option<i32>,
    connect_timeout: Duration,
) -> SshError {
    let tail = stderr_tail(message, STDERR_TAIL_LIMIT);
    let lower = message.to_ascii_lowercase();
    // Ordering matters: OpenSSH prints "Host key verification failed." for
    // both unknown and changed keys, preceded by a changed-key warning in the
    // changed-key case. The changed-key check must therefore run before the
    // unknown-key check so a changed key can never be misclassified as unknown.
    if lower.contains("remote host identification has changed")
        || lower.contains("host key has changed")
        || lower
            .lines()
            .any(|line| line.contains("host key for") && line.contains("has changed"))
    {
        return SshError::HostKeyChanged {
            host: host.to_owned(),
            stderr_tail: tail,
        };
    }
    if lower.contains("host key verification failed")
        || lower
            .lines()
            .any(|line| line.starts_with("no ") && line.contains("host key is known"))
        || lower.contains("host key not found")
        || lower.contains("does not match the host key")
    {
        return SshError::HostKeyUnknown {
            host: host.to_owned(),
            stderr_tail: tail,
        };
    }
    if lower.contains("permission denied")
        || lower.contains("no more authentication methods")
        || lower.contains("too many authentication failures")
        || lower.contains("authentication failed")
        || lower.contains("load key")
    {
        return SshError::AuthenticationFailed {
            host: host.to_owned(),
            stderr_tail: tail,
        };
    }
    if lower.contains("connection timed out")
        || lower.contains("operation timed out")
        || lower.contains("timed out during banner exchange")
        || lower.contains("timeout, server")
    {
        return SshError::ConnectTimeout {
            host: host.to_owned(),
            timeout: connect_timeout,
            stderr_tail: tail,
        };
    }
    match exit_code {
        Some(255) | None => SshError::ConnectionFailed {
            host: host.to_owned(),
            exit_code,
            stderr_tail: tail,
        },
        Some(code) => SshError::RemoteCommandFailed {
            host: host.to_owned(),
            exit_code: Some(code),
            stderr_tail: tail,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_host_key_auth_timeout_and_remote_failures() {
        let timeout = Duration::from_secs(3);
        let changed = classify_failure(
            "fixture",
            "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.",
            Some(255),
            timeout,
        );
        assert_eq!(changed.kind(), SshErrorKind::HostKeyChanged);
        assert!(!changed.stderr_tail().is_empty());

        let unknown = classify_failure(
            "fixture",
            "Host key verification failed.",
            Some(255),
            timeout,
        );
        assert_eq!(unknown.kind(), SshErrorKind::HostKeyUnknown);

        let auth = classify_failure(
            "fixture",
            "bridge@127.0.0.1: Permission denied (publickey).",
            Some(255),
            timeout,
        );
        assert_eq!(auth.kind(), SshErrorKind::AuthenticationFailed);

        let timed_out = classify_failure(
            "fixture",
            "ssh: connect to host 127.0.0.1 port 22: Connection timed out",
            Some(255),
            timeout,
        );
        assert_eq!(timed_out.kind(), SshErrorKind::ConnectTimeout);
        assert!(matches!(
            timed_out,
            SshError::ConnectTimeout { timeout: value, .. } if value == timeout
        ));

        let remote = classify_failure("fixture", "ls: cannot access", Some(2), timeout);
        assert_eq!(remote.kind(), SshErrorKind::RemoteCommandFailed);
        assert!(matches!(
            remote,
            SshError::RemoteCommandFailed {
                exit_code: Some(2),
                ..
            }
        ));

        let connection = classify_failure(
            "fixture",
            "ssh: connect to host 127.0.0.1 port 22: Connection refused",
            Some(255),
            timeout,
        );
        assert_eq!(connection.kind(), SshErrorKind::ConnectionFailed);
    }

    #[test]
    fn stderr_tail_is_bounded_on_character_boundaries_and_trimmed() {
        let text = format!("  {}  ", "é".repeat(20));
        let tail = stderr_tail(&text, 11);
        assert!(tail.len() <= 11);
        assert!(tail.is_char_boundary(0));
        assert_eq!(tail, "éééé");
        assert_eq!(stderr_tail(" short \n", 100), "short");
        assert_eq!(stderr_tail("anything", 0), "");
        assert_eq!(stderr_tail("éé", 1), "");
        assert_eq!(stderr_tail("éé", 2), "é");
    }

    #[test]
    fn errors_display_actionable_messages_without_leaking_missing_sources() {
        let missing = SshError::OpenSshNotFound {
            searched: vec![PathBuf::from(r"C:\Windows\System32\OpenSSH\ssh.exe")],
        };
        assert!(missing.to_string().contains("ssh.exe"));
        assert!(missing.to_string().contains("OpenSSH"));
        assert_eq!(missing.kind(), SshErrorKind::OpenSshNotFound);

        let cancelled = SshError::Cancelled {
            host: "studio".into(),
        };
        assert_eq!(cancelled.kind(), SshErrorKind::Cancelled);
        assert!(cancelled.to_string().contains("cancelled"));

        let io_error = SshError::io("reading config", io::Error::other("disk"));
        assert_eq!(io_error.kind(), SshErrorKind::Io);
        assert!(Error::source(&io_error).is_some());
    }
}
