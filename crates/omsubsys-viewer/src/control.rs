//! Launcher/viewer control channel protocol, handshake and state model.
//!
//! The transport is a current-user-only named pipe (implemented in the
//! Windows platform module with `omsubsys-windows`). This module owns the
//! platform-neutral pieces so they can be unit tested on the development host:
//! a versioned length-prefixed JSON framing layer, an authenticated token
//! handshake, endpoint metadata records, single-instance attach decisions and
//! launcher/viewer lifecycle state.
//!
//! Every pipe connection starts with a `Hello` carrying the per-run token.
//! The server verifies the peer is the current user inside `PipeServer::accept`
//! and then verifies the token in constant time before accepting requests.
//! Secrets are never placed in arguments, logs or `Debug` output.

use crate::taskbar::{ViewerIdentity, validate_identity_fields};
use omsubsys_windows::SecretString;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{self, Read, Write};
use zeroize::Zeroize;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 64 * 1024;
pub const MAX_ERROR_MESSAGE_BYTES: usize = 1024;
pub const MAX_ERROR_STAGE_BYTES: usize = 128;
const PIPE_PREFIX: &str = r"\\.\pipe\";

/// Wire token wrapper that zeroizes on drop and never prints in `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WireToken(String);

impl WireToken {
    fn from_secret(secret: &SecretString) -> Self {
        Self(secret.expose_secret().to_owned())
    }

    fn matches(&self, expected: &SecretString) -> bool {
        constant_time_eq(&self.0, expected.expose_secret())
    }
}

impl fmt::Debug for WireToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("WireToken(<redacted>)")
    }
}

impl Drop for WireToken {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Constant-time string comparison used for per-run tokens.
pub fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut difference = left.len() ^ right.len();
    let length = left.len().max(right.len());
    for index in 0..length {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= usize::from(a ^ b);
    }
    difference == 0
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    Eof,
    TooLarge(usize),
    Malformed(String),
    VersionMismatch { expected: u32, actual: u32 },
    Io(String),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eof => formatter.write_str("control connection closed"),
            Self::TooLarge(size) => write!(formatter, "control frame too large: {size} bytes"),
            Self::Malformed(reason) => write!(formatter, "malformed control frame: {reason}"),
            Self::VersionMismatch { expected, actual } => {
                write!(
                    formatter,
                    "control protocol version mismatch: expected {expected}, got {actual}"
                )
            }
            Self::Io(reason) => write!(formatter, "control channel I/O error: {reason}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

fn io_protocol_error(error: io::Error) -> ProtocolError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        ProtocolError::Eof
    } else {
        ProtocolError::Io(error.to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    ProtocolMismatch,
    AuthenticationFailed,
    InvalidHello,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    Unauthenticated,
    Unsupported,
    LaunchFailed,
    NotFound,
    AlreadyRunning,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewerStatus {
    pub viewer_pid: u32,
    pub machine_identity: String,
    pub app_id: String,
    pub windows: u32,
    pub streams: u32,
    pub errors: u32,
    pub close_detaches: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorReport {
    pub stage: String,
    pub message: String,
}

impl ErrorReport {
    /// Builds a report that is safe to send over the control channel and show
    /// in launcher UI, replacing control characters/newlines and truncating on
    /// UTF-8 boundaries to the protocol limits.
    pub fn sanitized(stage: &str, message: &str) -> Self {
        fn clean(text: &str, limit: usize, fallback: &str) -> String {
            let mut cleaned = String::new();
            for character in text.chars() {
                let character = if character.is_control() && character != '\t' {
                    ' '
                } else {
                    character
                };
                if cleaned.len() + character.len_utf8() > limit {
                    break;
                }
                cleaned.push(character);
            }
            let trimmed = cleaned.trim();
            if trimmed.is_empty() {
                fallback.to_owned()
            } else {
                trimmed.to_owned()
            }
        }
        Self {
            stage: clean(stage, MAX_ERROR_STAGE_BYTES, "launch"),
            message: clean(
                message,
                MAX_ERROR_MESSAGE_BYTES,
                "Remote application failed.",
            ),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.stage.is_empty() || self.stage.len() > MAX_ERROR_STAGE_BYTES {
            return Err(format!(
                "error stage must be 1-{MAX_ERROR_STAGE_BYTES} bytes"
            ));
        }
        if self.message.is_empty() || self.message.len() > MAX_ERROR_MESSAGE_BYTES {
            return Err(format!(
                "error message must be 1-{MAX_ERROR_MESSAGE_BYTES} bytes"
            ));
        }
        if [self.stage.as_str(), self.message.as_str()]
            .iter()
            .any(|text| {
                text.chars()
                    .any(|character| character.is_control() && character != '\t')
            })
        {
            return Err("error report contains control characters".into());
        }
        Ok(())
    }
}

/// Versioned control frame body. Requests and responses share one tagged enum
/// so each connection is a small authenticated message channel.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Hello {
        protocol: u32,
        token: WireToken,
        client_pid: u32,
    },
    HelloAccepted {
        protocol: u32,
        viewer_pid: u32,
        machine_identity: String,
        app_id: String,
    },
    HelloRejected {
        reason: RejectReason,
    },
    Launch {
        machine_identity: String,
        app_id: String,
        app_name: Option<String>,
    },
    LaunchAccepted {
        viewer_pid: u32,
        duplicate: bool,
        windows: u32,
    },
    Reopen {
        window: Option<u64>,
    },
    Reopened {
        windows: u32,
        restored: bool,
    },
    CloseDetach {
        window: Option<u64>,
    },
    CloseDetached {
        window: Option<u64>,
    },
    ReportError {
        stage: String,
        message: String,
    },
    ErrorReported,
    Ping,
    Status {
        status: ViewerStatus,
    },
    Subscribe,
    Subscribed {
        viewer_pid: u32,
    },
    ViewerExited {
        exit_code: Option<u32>,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub version: u32,
    pub message: Message,
}

impl Envelope {
    pub fn new(message: Message) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            message,
        }
    }
}

/// Writes one length-prefixed JSON control frame (4-byte big-endian length).
pub fn write_envelope<W: Write>(writer: &mut W, message: &Message) -> Result<(), ProtocolError> {
    let envelope = Envelope::new(message.clone());
    let mut payload = serde_json::to_vec(&envelope)
        .map_err(|error| ProtocolError::Malformed(error.to_string()))?;
    let result = (|| {
        if payload.len() > MAX_FRAME_BYTES {
            return Err(ProtocolError::TooLarge(payload.len()));
        }
        let length =
            u32::try_from(payload.len()).map_err(|_| ProtocolError::TooLarge(payload.len()))?;
        writer
            .write_all(&length.to_be_bytes())
            .and_then(|()| writer.write_all(&payload))
            .and_then(|()| writer.flush())
            .map_err(io_protocol_error)
    })();
    payload.zeroize();
    result
}

/// Reads one length-prefixed JSON control frame, rejecting oversized or
/// malformed payloads before allocating unbounded memory.
pub fn read_envelope<R: Read>(reader: &mut R) -> Result<Envelope, ProtocolError> {
    let mut length_bytes = [0u8; 4];
    reader
        .read_exact(&mut length_bytes)
        .map_err(io_protocol_error)?;
    let length = u32::from_be_bytes(length_bytes) as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err(ProtocolError::TooLarge(length));
    }
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload).map_err(io_protocol_error)?;
    let result = serde_json::from_slice(&payload)
        .map_err(|error| ProtocolError::Malformed(error.to_string()));
    payload.zeroize();
    result
}

/// Checks the envelope protocol version.
pub fn check_version(envelope: &Envelope) -> Result<(), ProtocolError> {
    if envelope.version != PROTOCOL_VERSION {
        return Err(ProtocolError::VersionMismatch {
            expected: PROTOCOL_VERSION,
            actual: envelope.version,
        });
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandshakeError {
    Protocol(ProtocolError),
    AuthenticationFailed,
    Rejected(RejectReason),
    InvalidResponse(String),
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(error) => write!(formatter, "handshake protocol error: {error}"),
            Self::AuthenticationFailed => formatter.write_str("control token was rejected"),
            Self::Rejected(reason) => write!(formatter, "handshake rejected: {reason:?}"),
            Self::InvalidResponse(reason) => {
                write!(formatter, "invalid handshake response: {reason}")
            }
        }
    }
}

impl std::error::Error for HandshakeError {}

impl From<ProtocolError> for HandshakeError {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

fn send_hello_rejection<S: Read + Write>(stream: &mut S, reason: RejectReason) {
    let _ = write_envelope(stream, &Message::HelloRejected { reason });
}

/// Server side of the authenticated handshake. Returns the client's PID on
/// success. Wrong tokens and protocol mismatches are answered with
/// `HelloRejected` and fail closed; the caller must close the connection.
pub fn server_handshake<S: Read + Write>(
    stream: &mut S,
    expected_token: &SecretString,
    identity: &ViewerIdentity,
    viewer_pid: u32,
) -> Result<u32, HandshakeError> {
    if viewer_pid == 0 {
        return Err(HandshakeError::InvalidResponse(
            "viewer pid must be nonzero".into(),
        ));
    }
    let envelope = match read_envelope(stream) {
        Ok(envelope) => envelope,
        Err(ProtocolError::Eof) => return Err(HandshakeError::Protocol(ProtocolError::Eof)),
        Err(error) => {
            let _ = error;
            return Err(HandshakeError::Protocol(ProtocolError::Malformed(
                "unreadable hello".into(),
            )));
        }
    };
    if envelope.version != PROTOCOL_VERSION {
        send_hello_rejection(stream, RejectReason::ProtocolMismatch);
        return Err(HandshakeError::Protocol(ProtocolError::VersionMismatch {
            expected: PROTOCOL_VERSION,
            actual: envelope.version,
        }));
    }
    let Message::Hello {
        protocol,
        token,
        client_pid,
    } = envelope.message
    else {
        send_hello_rejection(stream, RejectReason::InvalidHello);
        return Err(HandshakeError::Rejected(RejectReason::InvalidHello));
    };
    if protocol != PROTOCOL_VERSION {
        send_hello_rejection(stream, RejectReason::ProtocolMismatch);
        return Err(HandshakeError::Protocol(ProtocolError::VersionMismatch {
            expected: PROTOCOL_VERSION,
            actual: protocol,
        }));
    }
    if !token.matches(expected_token) {
        send_hello_rejection(stream, RejectReason::AuthenticationFailed);
        return Err(HandshakeError::AuthenticationFailed);
    }
    write_envelope(
        stream,
        &Message::HelloAccepted {
            protocol: PROTOCOL_VERSION,
            viewer_pid,
            machine_identity: identity.machine_identity.clone(),
            app_id: identity.app_id.clone(),
        },
    )?;
    Ok(client_pid)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelloInfo {
    pub viewer_pid: u32,
    pub machine_identity: String,
    pub app_id: String,
}

/// Client side of the authenticated handshake. When `expected` is supplied,
/// the server's accepted identity must match it.
pub fn client_handshake<S: Read + Write>(
    stream: &mut S,
    token: &SecretString,
    client_pid: u32,
    expected: Option<&ViewerIdentity>,
) -> Result<HelloInfo, HandshakeError> {
    write_envelope(
        stream,
        &Message::Hello {
            protocol: PROTOCOL_VERSION,
            token: WireToken::from_secret(token),
            client_pid,
        },
    )?;
    let envelope = read_envelope(stream)?;
    if envelope.version != PROTOCOL_VERSION {
        return Err(HandshakeError::Protocol(ProtocolError::VersionMismatch {
            expected: PROTOCOL_VERSION,
            actual: envelope.version,
        }));
    }
    match envelope.message {
        Message::HelloAccepted {
            protocol,
            viewer_pid,
            machine_identity,
            app_id,
        } => {
            if protocol != PROTOCOL_VERSION {
                return Err(HandshakeError::Protocol(ProtocolError::VersionMismatch {
                    expected: PROTOCOL_VERSION,
                    actual: protocol,
                }));
            }
            if viewer_pid == 0 {
                return Err(HandshakeError::InvalidResponse(
                    "viewer pid must be nonzero".into(),
                ));
            }
            if let Some(expected) = expected
                && !expected.matches(&machine_identity, &app_id)
            {
                return Err(HandshakeError::InvalidResponse(
                    "viewer identity does not match endpoint".into(),
                ));
            }
            Ok(HelloInfo {
                viewer_pid,
                machine_identity,
                app_id,
            })
        }
        Message::HelloRejected { reason } => match reason {
            RejectReason::AuthenticationFailed => Err(HandshakeError::AuthenticationFailed),
            other => Err(HandshakeError::Rejected(other)),
        },
        other => Err(HandshakeError::InvalidResponse(format!(
            "unexpected message: {}",
            message_kind(&other)
        ))),
    }
}

fn message_kind(message: &Message) -> &'static str {
    match message {
        Message::Hello { .. } => "hello",
        Message::HelloAccepted { .. } => "hello_accepted",
        Message::HelloRejected { .. } => "hello_rejected",
        Message::Launch { .. } => "launch",
        Message::LaunchAccepted { .. } => "launch_accepted",
        Message::Reopen { .. } => "reopen",
        Message::Reopened { .. } => "reopened",
        Message::CloseDetach { .. } => "close_detach",
        Message::CloseDetached { .. } => "close_detached",
        Message::ReportError { .. } => "report_error",
        Message::ErrorReported => "error_reported",
        Message::Ping => "ping",
        Message::Status { .. } => "status",
        Message::Subscribe => "subscribe",
        Message::Subscribed { .. } => "subscribed",
        Message::ViewerExited { .. } => "viewer_exited",
        Message::Error { .. } => "error",
    }
}

/// Typed client request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Launch {
        machine_identity: String,
        app_id: String,
        app_name: Option<String>,
    },
    Reopen {
        window: Option<u64>,
    },
    CloseDetach {
        window: Option<u64>,
    },
    ReportError(ErrorReport),
    Ping,
    Subscribe,
}

impl Request {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Launch {
                machine_identity,
                app_id,
                app_name,
            } => {
                validate_identity_fields(machine_identity, app_id)?;
                let identity = ViewerIdentity {
                    machine_identity: machine_identity.clone(),
                    app_id: app_id.clone(),
                    app_name: app_name.clone(),
                };
                identity.validate()
            }
            Self::ReportError(report) => report.validate(),
            Self::Reopen { .. } | Self::CloseDetach { .. } | Self::Ping | Self::Subscribe => Ok(()),
        }
    }

    pub fn into_message(self) -> Message {
        match self {
            Self::Launch {
                machine_identity,
                app_id,
                app_name,
            } => Message::Launch {
                machine_identity,
                app_id,
                app_name,
            },
            Self::Reopen { window } => Message::Reopen { window },
            Self::CloseDetach { window } => Message::CloseDetach { window },
            Self::ReportError(report) => Message::ReportError {
                stage: report.stage,
                message: report.message,
            },
            Self::Ping => Message::Ping,
            Self::Subscribe => Message::Subscribe,
        }
    }

    pub fn from_message(message: Message) -> Result<Self, String> {
        match message {
            Message::Launch {
                machine_identity,
                app_id,
                app_name,
            } => Ok(Self::Launch {
                machine_identity,
                app_id,
                app_name,
            }),
            Message::Reopen { window } => Ok(Self::Reopen { window }),
            Message::CloseDetach { window } => Ok(Self::CloseDetach { window }),
            Message::ReportError { stage, message } => {
                Ok(Self::ReportError(ErrorReport { stage, message }))
            }
            Message::Ping => Ok(Self::Ping),
            Message::Subscribe => Ok(Self::Subscribe),
            other => Err(format!(
                "message {} is not a control request",
                message_kind(&other)
            )),
        }
    }
}

/// Typed server response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    LaunchAccepted {
        viewer_pid: u32,
        duplicate: bool,
        windows: u32,
    },
    Reopened {
        windows: u32,
        restored: bool,
    },
    CloseDetached {
        window: Option<u64>,
    },
    ErrorReported,
    Status(ViewerStatus),
    Subscribed {
        viewer_pid: u32,
    },
}

impl Reply {
    pub fn into_message(self) -> Message {
        match self {
            Self::LaunchAccepted {
                viewer_pid,
                duplicate,
                windows,
            } => Message::LaunchAccepted {
                viewer_pid,
                duplicate,
                windows,
            },
            Self::Reopened { windows, restored } => Message::Reopened { windows, restored },
            Self::CloseDetached { window } => Message::CloseDetached { window },
            Self::ErrorReported => Message::ErrorReported,
            Self::Status(status) => Message::Status { status },
            Self::Subscribed { viewer_pid } => Message::Subscribed { viewer_pid },
        }
    }

    pub fn from_message(message: Message) -> Result<Self, ControlError> {
        match message {
            Message::LaunchAccepted {
                viewer_pid,
                duplicate,
                windows,
            } => Ok(Self::LaunchAccepted {
                viewer_pid,
                duplicate,
                windows,
            }),
            Message::Reopened { windows, restored } => Ok(Self::Reopened { windows, restored }),
            Message::CloseDetached { window } => Ok(Self::CloseDetached { window }),
            Message::ErrorReported => Ok(Self::ErrorReported),
            Message::Status { status } => Ok(Self::Status(status)),
            Message::Subscribed { viewer_pid } => Ok(Self::Subscribed { viewer_pid }),
            Message::Error { code, message } => Err(ControlError::ServerError { code, message }),
            other => Err(ControlError::Protocol(format!(
                "unexpected response message: {}",
                message_kind(&other)
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlError {
    Protocol(String),
    AuthenticationFailed,
    Rejected(RejectReason),
    ServerError { code: ErrorCode, message: String },
    Io(String),
    Timeout,
    Unsupported,
    AlreadyRunning { pid: u32 },
}

impl fmt::Display for ControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Protocol(reason) => write!(formatter, "control protocol error: {reason}"),
            Self::AuthenticationFailed => formatter.write_str("control authentication failed"),
            Self::Rejected(reason) => write!(formatter, "control handshake rejected: {reason:?}"),
            Self::ServerError { code, message } => {
                write!(formatter, "viewer error {code:?}: {message}")
            }
            Self::Io(reason) => write!(formatter, "control I/O error: {reason}"),
            Self::Timeout => formatter.write_str("control request timed out"),
            Self::Unsupported => {
                formatter.write_str("control channel is only supported on Windows")
            }
            Self::AlreadyRunning { pid } => {
                write!(formatter, "viewer is already running (pid {pid})")
            }
        }
    }
}

impl std::error::Error for ControlError {}

impl From<ProtocolError> for ControlError {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error.to_string())
    }
}

impl From<HandshakeError> for ControlError {
    fn from(error: HandshakeError) -> Self {
        match error {
            HandshakeError::Protocol(ProtocolError::Io(reason)) => Self::Io(reason),
            HandshakeError::Protocol(ProtocolError::Eof) => Self::Io("connection closed".into()),
            HandshakeError::Protocol(error) => Self::Protocol(error.to_string()),
            HandshakeError::AuthenticationFailed => Self::AuthenticationFailed,
            HandshakeError::Rejected(reason) => Self::Rejected(reason),
            HandshakeError::InvalidResponse(reason) => Self::Protocol(reason),
        }
    }
}

/// Viewer-side request handler used by the pipe server. The Windows host
/// implementation forwards requests to the UI thread and waits for a reply.
pub trait ControlBackend: Send + Sync {
    fn handle_request(&self, request: Request) -> Result<Reply, ControlError>;
}

/// Unsolicited notifications sent to subscribed launcher connections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notification {
    CloseDetached { window: Option<u64> },
    ErrorReported { report: ErrorReport },
    ViewerExited { exit_code: Option<u32> },
}

impl Notification {
    pub fn into_message(self) -> Message {
        match self {
            Self::CloseDetached { window } => Message::CloseDetached { window },
            Self::ErrorReported { report } => Message::ReportError {
                stage: report.stage,
                message: report.message,
            },
            Self::ViewerExited { exit_code } => Message::ViewerExited { exit_code },
        }
    }
}

/// Portable metadata published by the viewer's single-instance endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointRecord {
    pub protocol: u32,
    pub pipe_name: String,
    pub pid: u32,
    pub machine_identity: String,
    pub app_id: String,
    pub app_name: Option<String>,
}

/// Duplicates the named-pipe name validation so metadata is checked before a
/// connect attempt.
pub fn validate_pipe_name(name: &str) -> Result<(), String> {
    let Some(suffix) = name.strip_prefix(PIPE_PREFIX) else {
        return Err("pipe name must start with \\\\.\\pipe\\".into());
    };
    let valid = !suffix.is_empty()
        && name.len() <= 200
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if !valid {
        return Err("pipe name contains invalid characters".into());
    }
    Ok(())
}

impl EndpointRecord {
    pub fn new(pipe_name: String, pid: u32, identity: &ViewerIdentity) -> Result<Self, String> {
        let record = Self {
            protocol: PROTOCOL_VERSION,
            pipe_name,
            pid,
            machine_identity: identity.machine_identity.clone(),
            app_id: identity.app_id.clone(),
            app_name: identity.app_name.clone(),
        };
        record.validate()?;
        Ok(record)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.protocol != PROTOCOL_VERSION {
            return Err(format!(
                "unsupported endpoint protocol version {}",
                self.protocol
            ));
        }
        validate_pipe_name(&self.pipe_name)?;
        if self.pid == 0 {
            return Err("endpoint pid must be nonzero".into());
        }
        validate_identity_fields(&self.machine_identity, &self.app_id)?;
        if let Some(name) = &self.app_name {
            let identity = ViewerIdentity {
                machine_identity: self.machine_identity.clone(),
                app_id: self.app_id.clone(),
                app_name: Some(name.clone()),
            };
            identity.validate()?;
        }
        Ok(())
    }

    pub fn identity(&self) -> Result<ViewerIdentity, String> {
        self.validate()?;
        Ok(ViewerIdentity {
            machine_identity: self.machine_identity.clone(),
            app_id: self.app_id.clone(),
            app_name: self.app_name.clone(),
        })
    }

    pub fn encode_json(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        serde_json::to_vec(self)
            .map_err(|error| format!("failed to encode endpoint metadata: {error}"))
    }

    pub fn decode_json(bytes: &[u8]) -> Result<Self, String> {
        let record: Self = serde_json::from_slice(bytes)
            .map_err(|error| format!("invalid endpoint metadata: {error}"))?;
        record.validate()?;
        Ok(record)
    }
}

/// Relative AppData path for the single atomically published, DPAPI-protected
/// endpoint payload (metadata + per-run token).
pub fn endpoint_relative_path(identity: &ViewerIdentity) -> String {
    let key = identity.key();
    format!("control/{key}.endpoint")
}

/// Result of a completed reopen request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReopenResult {
    pub windows: u32,
    pub restored: bool,
}

/// Outcome of one attempt to attach to an existing viewer endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachAttempt {
    NoEndpoint,
    InvalidMetadata,
    ProcessGone,
    ConnectFailed { not_found: bool },
    HandshakeFailed(HandshakeError),
    ReopenFailed(ControlError),
    Reopened(ReopenResult),
}

/// Single-instance decision after probing an existing endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExistingDecision {
    /// No live owner exists: stale metadata must be removed and the caller
    /// may spawn a new viewer.
    Spawn,
    /// An existing viewer handled the request: do not spawn a process.
    Reopened(ReopenResult),
    /// Keep the metadata and report the error rather than risk a duplicate
    /// owner process.
    ReportError(ControlError),
}

/// Applies the single-instance policy for a probe result.
pub fn decide_existing(attempt: AttachAttempt) -> ExistingDecision {
    match attempt {
        AttachAttempt::NoEndpoint
        | AttachAttempt::InvalidMetadata
        | AttachAttempt::ProcessGone
        | AttachAttempt::ConnectFailed { not_found: true } => ExistingDecision::Spawn,
        AttachAttempt::Reopened(result) => ExistingDecision::Reopened(result),
        AttachAttempt::HandshakeFailed(error) => ExistingDecision::ReportError(error.into()),
        AttachAttempt::ConnectFailed { not_found: false } => ExistingDecision::ReportError(
            ControlError::Io("existing viewer pipe did not accept a connection".into()),
        ),
        AttachAttempt::ReopenFailed(error) => ExistingDecision::ReportError(error),
    }
}

/// Chooses which window a reopen request should restore: an explicit window id
/// when present, otherwise the first window in stable order.
pub fn select_reopen_target(requested: Option<u64>, available: &[u64]) -> Option<u64> {
    match requested {
        Some(window) if available.contains(&window) => Some(window),
        Some(_) => None,
        None => available.first().copied(),
    }
}

/// Launcher-side lifecycle events tracked for diagnostics and UI state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleEvent {
    LaunchRequested { viewer_pid: Option<u32> },
    Opened { viewer_pid: u32 },
    Reopened { windows: u32, restored: bool },
    CloseDetached { window: Option<u64> },
    ErrorReported(ErrorReport),
    ViewerExited { exit_code: Option<u32> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewerLifecycleState {
    #[default]
    Idle,
    Starting,
    Running {
        viewer_pid: u32,
    },
    Exited {
        exit_code: Option<u32>,
    },
}

/// State model for launcher/viewer lifecycle events and reported errors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlState {
    lifecycle: ViewerLifecycleState,
    last_error: Option<ErrorReport>,
    error_count: u32,
    close_detach_count: u32,
    reopen_count: u32,
    last_reopen: Option<ReopenResult>,
    launch_duplicates: u32,
}

impl ControlState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, event: LifecycleEvent) {
        match event {
            LifecycleEvent::LaunchRequested { viewer_pid } => {
                self.lifecycle = match viewer_pid {
                    Some(pid) => ViewerLifecycleState::Running { viewer_pid: pid },
                    None => ViewerLifecycleState::Starting,
                };
            }
            LifecycleEvent::Opened { viewer_pid } => {
                self.lifecycle = ViewerLifecycleState::Running { viewer_pid };
            }
            LifecycleEvent::Reopened { windows, restored } => {
                self.reopen_count = self.reopen_count.saturating_add(1);
                self.last_reopen = Some(ReopenResult { windows, restored });
            }
            LifecycleEvent::CloseDetached { window: _ } => {
                self.close_detach_count = self.close_detach_count.saturating_add(1);
            }
            LifecycleEvent::ErrorReported(report) => {
                self.error_count = self.error_count.saturating_add(1);
                self.last_error = Some(report);
            }
            LifecycleEvent::ViewerExited { exit_code } => {
                self.lifecycle = ViewerLifecycleState::Exited { exit_code };
            }
        }
    }

    pub fn lifecycle(&self) -> ViewerLifecycleState {
        self.lifecycle
    }

    pub fn last_error(&self) -> Option<&ErrorReport> {
        self.last_error.as_ref()
    }

    pub fn error_count(&self) -> u32 {
        self.error_count
    }

    pub fn close_detach_count(&self) -> u32 {
        self.close_detach_count
    }

    pub fn reopen_count(&self) -> u32 {
        self.reopen_count
    }

    pub fn last_reopen(&self) -> Option<&ReopenResult> {
        self.last_reopen.as_ref()
    }

    pub fn launch_duplicates(&self) -> u32 {
        self.launch_duplicates
    }

    pub fn record_duplicate_launch(&mut self) {
        self.launch_duplicates = self.launch_duplicates.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct MockDuplex {
        inbound: Cursor<Vec<u8>>,
        outbound: Vec<u8>,
    }

    impl MockDuplex {
        fn new(inbound: Vec<u8>) -> Self {
            Self {
                inbound: Cursor::new(inbound),
                outbound: Vec::new(),
            }
        }

        fn outbound_envelopes(&self) -> Vec<Envelope> {
            let mut reader = Cursor::new(self.outbound.clone());
            let mut envelopes = Vec::new();
            while let Ok(envelope) = read_envelope(&mut reader) {
                envelopes.push(envelope);
            }
            envelopes
        }
    }

    impl Read for MockDuplex {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.inbound.read(buffer)
        }
    }

    impl Write for MockDuplex {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.outbound.extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn framed(message: &Message) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_envelope(&mut bytes, message).expect("encode frame");
        bytes
    }

    fn token(value: &str) -> SecretString {
        SecretString::new(value)
    }

    fn identity() -> ViewerIdentity {
        ViewerIdentity::new("studio", "firefox.desktop", Some("Firefox".into())).expect("identity")
    }

    #[test]
    fn frames_round_trip_and_debug_redacts_tokens() {
        let message = Message::Hello {
            protocol: PROTOCOL_VERSION,
            token: WireToken::from_secret(&token("super-secret-token")),
            client_pid: 42,
        };
        let encoded = framed(&message);
        let mut reader = Cursor::new(encoded);
        let envelope = read_envelope(&mut reader).expect("decode");
        assert_eq!(envelope.version, PROTOCOL_VERSION);
        assert!(matches!(
            envelope.message,
            Message::Hello { protocol, client_pid: 42, .. } if protocol == PROTOCOL_VERSION
        ));
        let debug = format!("{envelope:?}");
        assert!(!debug.contains("super-secret-token"));
        assert!(debug.contains("WireToken(<redacted>)"));

        // Every request/reply variant round trips through the envelope.
        for message in [
            Message::Launch {
                machine_identity: "studio".into(),
                app_id: "firefox.desktop".into(),
                app_name: Some("Firefox".into()),
            },
            Message::Reopen { window: Some(7) },
            Message::CloseDetach { window: None },
            Message::CloseDetached { window: Some(7) },
            Message::ReportError {
                stage: "launch".into(),
                message: "ssh failed".into(),
            },
            Message::ErrorReported,
            Message::Ping,
            Message::Status {
                status: ViewerStatus {
                    viewer_pid: 1,
                    machine_identity: "studio".into(),
                    app_id: "firefox.desktop".into(),
                    windows: 2,
                    streams: 1,
                    errors: 0,
                    close_detaches: 0,
                },
            },
            Message::Subscribe,
            Message::Subscribed { viewer_pid: 1 },
            Message::ViewerExited { exit_code: Some(0) },
            Message::Error {
                code: ErrorCode::LaunchFailed,
                message: "failed".into(),
            },
        ] {
            let bytes = framed(&message);
            let decoded = read_envelope(&mut Cursor::new(bytes)).expect("round trip");
            assert_eq!(decoded.message, message);
        }
    }

    #[test]
    fn framing_rejects_oversized_malformed_and_truncated_frames() {
        let mut writer = Vec::new();
        writer.extend_from_slice(&(MAX_FRAME_BYTES as u32 + 1).to_be_bytes());
        assert!(matches!(
            read_envelope(&mut Cursor::new(writer)),
            Err(ProtocolError::TooLarge(_))
        ));

        let zero = 0u32.to_be_bytes();
        assert!(matches!(
            read_envelope(&mut Cursor::new(zero)),
            Err(ProtocolError::TooLarge(0))
        ));

        let mut malformed = 4u32.to_be_bytes().to_vec();
        malformed.extend_from_slice(b"nope");
        assert!(matches!(
            read_envelope(&mut Cursor::new(malformed)),
            Err(ProtocolError::Malformed(_))
        ));

        assert_eq!(
            read_envelope(&mut Cursor::new(Vec::<u8>::new())),
            Err(ProtocolError::Eof)
        );
        let mut truncated = framed(&Message::Ping);
        truncated.truncate(truncated.len() - 2);
        assert!(read_envelope(&mut Cursor::new(truncated)).is_err());

        let bad_version = Envelope {
            version: 99,
            message: Message::Ping,
        };
        assert!(matches!(
            check_version(&bad_version),
            Err(ProtocolError::VersionMismatch {
                expected: 1,
                actual: 99
            })
        ));
        let oversized = Message::ReportError {
            stage: "x".repeat(MAX_FRAME_BYTES),
            message: "y".into(),
        };
        let mut sink = Vec::new();
        assert!(matches!(
            write_envelope(&mut sink, &oversized),
            Err(ProtocolError::TooLarge(_))
        ));
    }

    #[test]
    fn server_handshake_accepts_matching_token_and_rejects_others() {
        let expected = token("correct-token");
        let hello = framed(&Message::Hello {
            protocol: PROTOCOL_VERSION,
            token: WireToken::from_secret(&expected),
            client_pid: 1234,
        });
        let mut stream = MockDuplex::new(hello);
        let pid = server_handshake(&mut stream, &expected, &identity(), 555).expect("accepted");
        assert_eq!(pid, 1234);
        let responses = stream.outbound_envelopes();
        assert!(matches!(
            &responses[0].message,
            Message::HelloAccepted { protocol, viewer_pid: 555, machine_identity, app_id }
                if *protocol == PROTOCOL_VERSION
                    && machine_identity == "studio"
                    && app_id == "firefox.desktop"
        ));

        // Wrong token: rejected with HelloRejected(AuthenticationFailed) and
        // an authentication failure error.
        let wrong = framed(&Message::Hello {
            protocol: PROTOCOL_VERSION,
            token: WireToken::from_secret(&token("wrong-token")),
            client_pid: 1234,
        });
        let mut stream = MockDuplex::new(wrong);
        let error =
            server_handshake(&mut stream, &expected, &identity(), 555).expect_err("must reject");
        assert_eq!(error, HandshakeError::AuthenticationFailed);
        let responses = stream.outbound_envelopes();
        assert!(matches!(
            responses[0].message,
            Message::HelloRejected {
                reason: RejectReason::AuthenticationFailed
            }
        ));

        // Protocol mismatch and non-hello messages also fail closed.
        let wrong_protocol = framed(&Message::Hello {
            protocol: 99,
            token: WireToken::from_secret(&expected),
            client_pid: 1,
        });
        let mut stream = MockDuplex::new(wrong_protocol);
        assert!(server_handshake(&mut stream, &expected, &identity(), 555).is_err());
        assert!(matches!(
            stream.outbound_envelopes()[0].message,
            Message::HelloRejected {
                reason: RejectReason::ProtocolMismatch
            }
        ));

        let not_hello = framed(&Message::Ping);
        let mut stream = MockDuplex::new(not_hello);
        let error =
            server_handshake(&mut stream, &expected, &identity(), 555).expect_err("must reject");
        assert_eq!(error, HandshakeError::Rejected(RejectReason::InvalidHello));
        assert!(matches!(
            stream.outbound_envelopes()[0].message,
            Message::HelloRejected {
                reason: RejectReason::InvalidHello
            }
        ));
    }

    #[test]
    fn client_handshake_validates_response_identity_and_rejection() {
        let accepted = framed(&Message::HelloAccepted {
            protocol: PROTOCOL_VERSION,
            viewer_pid: 777,
            machine_identity: "studio".into(),
            app_id: "firefox.desktop".into(),
        });
        let mut stream = MockDuplex::new(accepted);
        let info =
            client_handshake(&mut stream, &token("tok"), 10, Some(&identity())).expect("accepted");
        assert_eq!(info.viewer_pid, 777);
        assert_eq!(info.app_id, "firefox.desktop");
        // Client sent Hello with the supplied token (redacted in Debug).
        let sent = stream.outbound_envelopes();
        assert!(matches!(
            sent[0].message,
            Message::Hello { client_pid: 10, .. }
        ));

        let rejected = framed(&Message::HelloRejected {
            reason: RejectReason::AuthenticationFailed,
        });
        let mut stream = MockDuplex::new(rejected);
        assert_eq!(
            client_handshake(&mut stream, &token("bad"), 10, None).expect_err("rejected"),
            HandshakeError::AuthenticationFailed
        );

        let wrong_identity = framed(&Message::HelloAccepted {
            protocol: PROTOCOL_VERSION,
            viewer_pid: 777,
            machine_identity: "laptop".into(),
            app_id: "firefox.desktop".into(),
        });
        let mut stream = MockDuplex::new(wrong_identity);
        assert!(matches!(
            client_handshake(&mut stream, &token("tok"), 10, Some(&identity())),
            Err(HandshakeError::InvalidResponse(_))
        ));

        let wrong_protocol = framed(&Message::HelloAccepted {
            protocol: 2,
            viewer_pid: 777,
            machine_identity: "studio".into(),
            app_id: "firefox.desktop".into(),
        });
        let mut stream = MockDuplex::new(wrong_protocol);
        assert!(client_handshake(&mut stream, &token("tok"), 10, None).is_err());
    }

    #[test]
    fn request_and_reply_messages_round_trip_and_validate() {
        let request = Request::Launch {
            machine_identity: "studio".into(),
            app_id: "paint.desktop".into(),
            app_name: Some("Paint".into()),
        };
        assert!(request.validate().is_ok());
        let message = request.clone().into_message();
        assert_eq!(Request::from_message(message).expect("request"), request);

        let reply = Reply::Reopened {
            windows: 2,
            restored: true,
        };
        let message = reply.clone().into_message();
        assert_eq!(Reply::from_message(message).expect("reply"), reply);
        let error_reply = Message::Error {
            code: ErrorCode::NotFound,
            message: "no window".into(),
        };
        assert_eq!(
            Reply::from_message(error_reply),
            Err(ControlError::ServerError {
                code: ErrorCode::NotFound,
                message: "no window".into()
            })
        );
        let non_request = Message::HelloRejected {
            reason: RejectReason::Unsupported,
        };
        assert!(Request::from_message(non_request).is_err());

        assert!(
            Request::Launch {
                machine_identity: "".into(),
                app_id: "app".into(),
                app_name: None
            }
            .validate()
            .is_err()
        );
        for (stage, message, valid) in [
            ("launch", "ssh failed", true),
            ("", "message", false),
            ("launch", "", false),
            ("launch", "bad\nline", false),
            (&"s".repeat(MAX_ERROR_STAGE_BYTES + 1), "message", false),
            ("launch", &"m".repeat(MAX_ERROR_MESSAGE_BYTES + 1), false),
        ] {
            assert_eq!(
                Request::ReportError(ErrorReport {
                    stage: stage.into(),
                    message: message.into()
                })
                .validate()
                .is_ok(),
                valid,
                "{stage:?} {message:?}"
            );
        }
    }

    #[test]
    fn endpoint_metadata_validates_and_rejects_tampering() {
        let id = identity();
        assert_eq!(
            endpoint_relative_path(&id),
            format!("control/{}.endpoint", id.key())
        );
        let pipe_name = format!(r"\\.\pipe\omsubsys-ctl-{}", "a".repeat(64));
        let record = EndpointRecord::new(pipe_name.clone(), 1234, &id).expect("record");
        let encoded = record.encode_json().expect("encode");
        let decoded = EndpointRecord::decode_json(&encoded).expect("decode");
        assert_eq!(decoded, record);
        assert_eq!(decoded.identity().expect("identity"), id);

        for bad_pipe in [
            "",
            "omsubsys-ctl",
            r"\\.\pipe\",
            r"\\.\pipe\bad name",
            r"\\.\pipe\bad/name",
        ] {
            assert!(validate_pipe_name(bad_pipe).is_err(), "{bad_pipe}");
            let mut tampered = record.clone();
            tampered.pipe_name = bad_pipe.into();
            assert!(tampered.validate().is_err());
        }
        let mut tampered = record.clone();
        tampered.protocol = 99;
        assert!(tampered.validate().is_err());
        let mut tampered = record.clone();
        tampered.pid = 0;
        assert!(tampered.validate().is_err());
        let mut tampered = record.clone();
        tampered.app_id.clear();
        assert!(tampered.validate().is_err());
        assert!(EndpointRecord::decode_json(b"not json").is_err());
        assert!(EndpointRecord::decode_json(br#"{"protocol":1}"#).is_err());
    }

    #[test]
    fn existing_endpoint_decision_cleans_stale_metadata_without_duplicate_spawn() {
        let reopened = ReopenResult {
            windows: 2,
            restored: true,
        };
        assert_eq!(
            decide_existing(AttachAttempt::NoEndpoint),
            ExistingDecision::Spawn
        );
        assert_eq!(
            decide_existing(AttachAttempt::InvalidMetadata),
            ExistingDecision::Spawn
        );
        assert_eq!(
            decide_existing(AttachAttempt::ProcessGone),
            ExistingDecision::Spawn
        );
        assert_eq!(
            decide_existing(AttachAttempt::ConnectFailed { not_found: true }),
            ExistingDecision::Spawn
        );
        assert!(matches!(
            decide_existing(AttachAttempt::HandshakeFailed(
                HandshakeError::AuthenticationFailed
            )),
            ExistingDecision::ReportError(ControlError::AuthenticationFailed)
        ));
        assert!(matches!(
            decide_existing(AttachAttempt::HandshakeFailed(HandshakeError::Rejected(
                RejectReason::ProtocolMismatch
            ))),
            ExistingDecision::ReportError(ControlError::Rejected(_))
        ));
        assert_eq!(
            decide_existing(AttachAttempt::Reopened(reopened.clone())),
            ExistingDecision::Reopened(reopened)
        );
        assert!(matches!(
            decide_existing(AttachAttempt::ReopenFailed(ControlError::Timeout)),
            ExistingDecision::ReportError(ControlError::Timeout)
        ));
        assert!(matches!(
            decide_existing(AttachAttempt::ConnectFailed { not_found: false }),
            ExistingDecision::ReportError(_)
        ));

        assert_eq!(select_reopen_target(None, &[10, 20]), Some(10));
        assert_eq!(select_reopen_target(Some(20), &[10, 20]), Some(20));
        assert_eq!(select_reopen_target(Some(30), &[10, 20]), None);
        assert_eq!(select_reopen_target(None, &[]), None);
    }

    #[test]
    fn control_state_tracks_lifecycle_errors_and_notifications() {
        let mut state = ControlState::new();
        assert_eq!(state.lifecycle(), ViewerLifecycleState::Idle);
        state.apply(LifecycleEvent::LaunchRequested { viewer_pid: None });
        assert_eq!(state.lifecycle(), ViewerLifecycleState::Starting);
        state.record_duplicate_launch();
        assert_eq!(state.launch_duplicates(), 1);
        state.apply(LifecycleEvent::Opened { viewer_pid: 42 });
        assert_eq!(
            state.lifecycle(),
            ViewerLifecycleState::Running { viewer_pid: 42 }
        );
        state.apply(LifecycleEvent::Reopened {
            windows: 2,
            restored: true,
        });
        assert_eq!(state.reopen_count(), 1);
        assert_eq!(
            state.last_reopen(),
            Some(&ReopenResult {
                windows: 2,
                restored: true
            })
        );
        state.apply(LifecycleEvent::CloseDetached { window: Some(7) });
        assert_eq!(state.close_detach_count(), 1);
        let report = ErrorReport {
            stage: "launch".into(),
            message: "bridge exited".into(),
        };
        state.apply(LifecycleEvent::ErrorReported(report.clone()));
        assert_eq!(state.error_count(), 1);
        assert_eq!(state.last_error(), Some(&report));
        state.apply(LifecycleEvent::ViewerExited { exit_code: Some(0) });
        assert_eq!(
            state.lifecycle(),
            ViewerLifecycleState::Exited { exit_code: Some(0) }
        );
    }

    #[test]
    fn token_comparison_is_exact() {
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "ab"));
        assert!(!constant_time_eq("", "a"));
        assert!(constant_time_eq("", ""));
        assert!(matches!(
            HandshakeError::Protocol(ProtocolError::Eof)
                .to_string()
                .as_str(),
            "handshake protocol error: control connection closed"
        ));
        let error: ControlError =
            HandshakeError::Protocol(ProtocolError::Io("broken".into())).into();
        assert_eq!(error, ControlError::Io("broken".into()));
    }
}
