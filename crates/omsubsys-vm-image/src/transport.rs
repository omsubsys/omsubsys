//! HTTP transport abstraction and production ureq/native-tls implementation.
//!
//! The downloader and manifest fetcher only depend on the [`Transport`] trait,
//! so tests can drive a local `TcpListener` HTTP server while production uses
//! the HTTPS-only [`HttpTransport`] backed by `ureq` 2.12.1 with an explicitly
//! configured `native-tls` connector (SChannel on Windows,
//! Security.framework on macOS).

use std::fmt;
use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

use crate::error::ImageError;

/// A parsed HTTP `Content-Range` byte range (`bytes <start>-<end>/<total>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
    pub total: Option<u64>,
}

/// Parse a `Content-Range: bytes <start>-<end>/<total|*>` header value.
pub fn parse_content_range(value: &str) -> Option<ContentRange> {
    let value = value.trim();
    let rest = value.strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start = parse_decimal_u64(start)?;
    let end = parse_decimal_u64(end)?;
    let total = match total.trim() {
        "*" => None,
        other => Some(parse_decimal_u64(other)?),
    };
    if end < start {
        return None;
    }
    if let Some(total) = total
        && (end >= total || start >= total)
    {
        return None;
    }
    Some(ContentRange { start, end, total })
}

fn parse_decimal_u64(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// One HTTP GET response with its body stream.
pub struct HttpResponse {
    pub status: u16,
    /// Parsed `Content-Length` response header when present.
    pub content_length: Option<u64>,
    /// Raw `Content-Range` response header when present.
    pub content_range: Option<String>,
    pub body: Box<dyn Read + Send>,
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("content_length", &self.content_length)
            .field("content_range", &self.content_range)
            .field("body", &"<reader>")
            .finish()
    }
}

/// Failures below HTTP status handling (connection, TLS, protocol, URL).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// Socket/connection failure; may succeed when retried.
    Io(String),
    /// Connection or read timeout; may succeed when retried.
    Timeout,
    /// Malformed HTTP exchange or broken connection; may succeed when retried.
    Protocol(String),
    /// Invalid URL, TLS failure, redirect loop or other non-retryable error.
    Permanent(String),
}

impl TransportError {
    /// Whether retrying the request with backoff may succeed.
    pub fn is_transient(&self) -> bool {
        !matches!(self, Self::Permanent(_))
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(message) => write!(f, "connection error: {message}"),
            Self::Timeout => write!(f, "request timed out"),
            Self::Protocol(message) => write!(f, "HTTP protocol error: {message}"),
            Self::Permanent(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for TransportError {}

/// Minimal HTTP GET abstraction used by manifest fetch and image download.
pub trait Transport: Send + Sync {
    /// Fetch `url`. When `range_start` is `Some(offset)`, send
    /// `Range: bytes=<offset>-`; servers may answer 206 (append) or 200
    /// (restart from zero).
    fn get(&self, url: &str, range_start: Option<u64>) -> Result<HttpResponse, TransportError>;
}

/// HTTPS-only production transport backed by ureq with the operating system's
/// native TLS stack (SChannel on Windows, Security.framework on macOS).
///
/// `https_only(true)` is checked by ureq on every request and every redirect
/// target, so a redirect cannot downgrade to plain HTTP. TLS handshake,
/// certificate and hostname failures are reported as permanent
/// [`TransportError::Permanent`] errors and are not retried. Error messages
/// omit URL query strings so signed download/manifest URLs cannot leak query
/// secrets through logs or [`ImageError`] displays.
pub struct HttpTransport {
    agent: ureq::Agent,
}

impl fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpTransport").finish_non_exhaustive()
    }
}

impl Default for HttpTransport {
    fn default() -> Self {
        Self::new().expect("initializing the operating system TLS connector")
    }
}

impl HttpTransport {
    /// Build the production HTTPS-only transport.
    ///
    /// This explicitly constructs an operating-system `native-tls` connector
    /// (SChannel on Windows, Security.framework on macOS); ureq's `native-tls`
    /// feature is only an adapter and HTTPS fails at runtime unless a
    /// connector is installed. The agent enforces `https_only` for initial and
    /// redirected requests, uses a 15 s connect timeout and a 30 s per-read
    /// timeout, and has no total-transfer timeout so multi-GiB images can
    /// stream while a stalled server still fails.
    pub fn new() -> Result<Self, ImageError> {
        Self::build(true)
    }

    fn build(https_only: bool) -> Result<Self, ImageError> {
        let tls_connector =
            ureq::native_tls::TlsConnector::new().map_err(|error| ImageError::Http {
                status: None,
                message: format!("initializing system TLS connector failed: {error}"),
            })?;
        let agent = ureq::AgentBuilder::new()
            .https_only(https_only)
            .tls_connector(Arc::new(tls_connector))
            .user_agent("omsubsys-vm-image/0.1")
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(30))
            .redirects(10)
            .build();
        Ok(Self { agent })
    }

    /// Plain-HTTP transport for localhost integration tests of the ureq
    /// binding itself. Never used for production manifest/image URLs.
    #[cfg(test)]
    pub(crate) fn for_local_tests() -> Result<Self, ImageError> {
        Self::build(false)
    }
}

impl Transport for HttpTransport {
    fn get(&self, url: &str, range_start: Option<u64>) -> Result<HttpResponse, TransportError> {
        let mut request = self.agent.get(url);
        if let Some(offset) = range_start {
            request = request.set("Range", &format!("bytes={offset}-"));
        }
        let response = match request.call() {
            Ok(response) => response,
            Err(ureq::Error::Status(_status, response)) => response,
            Err(ureq::Error::Transport(error)) => return Err(map_ureq_transport(error)),
        };
        let status = response.status();
        let content_length = response
            .header("content-length")
            .and_then(|value| value.trim().parse::<u64>().ok());
        let content_range = response.header("content-range").map(str::to_owned);
        let body = response.into_reader();
        Ok(HttpResponse {
            status,
            content_length,
            content_range,
            body,
        })
    }
}

fn map_ureq_transport(error: ureq::Transport) -> TransportError {
    use ureq::ErrorKind;

    let sources =
        || std::iter::successors(std::error::Error::source(&error), |cause| cause.source());
    let is_tls_failure = error
        .message()
        .is_some_and(|message| message.contains("native_tls"))
        || sources().any(|source| source.is::<ureq::native_tls::Error>());
    let description = || describe_transport(&error);

    match error.kind() {
        ErrorKind::InvalidUrl
        | ErrorKind::UnknownScheme
        | ErrorKind::InsecureRequestHttpsOnly
        | ErrorKind::TooManyRedirects
        | ErrorKind::InvalidProxyUrl
        | ErrorKind::ProxyUnauthorized => TransportError::Permanent(description()),
        // ureq reports both plain TCP connect failures and native-tls
        // handshake/certificate/hostname failures as ConnectionFailed; only
        // the TLS failures are permanent (a refused TCP connection or DNS
        // failure remains retryable).
        ErrorKind::ConnectionFailed if is_tls_failure => {
            TransportError::Permanent(format!("TLS handshake failed: {}", description()))
        }
        ErrorKind::BadStatus | ErrorKind::BadHeader => TransportError::Protocol(description()),
        ErrorKind::Io => {
            if sources()
                .filter_map(|source| source.downcast_ref::<io::Error>())
                .any(|error| {
                    matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    )
                })
            {
                return TransportError::Timeout;
            }
            TransportError::Io(description())
        }
        _ => TransportError::Io(description()),
    }
}

fn describe_transport(error: &ureq::Transport) -> String {
    let mut description = error.kind().to_string();
    if let Some(message) = error.message() {
        description.push_str(": ");
        description.push_str(message);
    }
    if let Some(source) = std::error::Error::source(error) {
        description.push_str(": ");
        description.push_str(&source.to_string());
    }
    // Deliberately omit `error.url()` and redact any URL query strings that
    // may appear in messages/sources (e.g. redirect locations) so signed URL
    // tokens never leak into errors.
    redact_url_queries(&description)
}

/// Replace URL query strings in an error description with `?<redacted>`.
pub(crate) fn redact_url_queries(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|chunk| {
            let body_len = chunk.trim_end().len();
            let (body, whitespace) = chunk.split_at(body_len);
            if !body.contains("://") {
                return chunk.to_owned();
            }
            let Some(query_start) = body.find('?') else {
                return chunk.to_owned();
            };
            let (prefix, rest) = body.split_at(query_start);
            let trailing: String = rest
                .chars()
                .rev()
                .take_while(|ch| matches!(ch, '"' | '\'' | ')' | ']' | '>' | ','))
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            format!("{prefix}?<redacted>{trailing}{whitespace}")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn content_range_parsing_is_strict() {
        assert_eq!(
            parse_content_range("bytes 10-19/100"),
            Some(ContentRange {
                start: 10,
                end: 19,
                total: Some(100)
            })
        );
        assert_eq!(
            parse_content_range("bytes 0-4/*"),
            Some(ContentRange {
                start: 0,
                end: 4,
                total: None
            })
        );
        for bad in [
            "",
            "items 0-1/10",
            "bytes 5-4/10",
            "bytes 0-10/10",
            "bytes -1-2/10",
            "bytes 0-1/x",
            "bytes 0-1",
        ] {
            assert_eq!(parse_content_range(bad), None, "{bad}");
        }
    }

    #[test]
    fn ureq_transport_reads_status_headers_and_range_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while !request.ends_with(b"\r\n\r\n") {
                    let read = stream.read(&mut byte).unwrap();
                    if read == 0 {
                        break;
                    }
                    request.push(byte[0]);
                }
                let request_text = String::from_utf8_lossy(&request);
                if request_text
                    .to_ascii_lowercase()
                    .contains("range: bytes=4-")
                {
                    stream
                        .write_all(
                            b"HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\nContent-Range: bytes 4-7/8\r\nConnection: close\r\n\r\ncdef",
                        )
                        .unwrap();
                } else {
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nabcdefgh",
                        )
                        .unwrap();
                }
            }
        });

        let transport = HttpTransport::for_local_tests().unwrap();
        let url = format!("http://{addr}/image");
        let mut response = transport.get(&url, None).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.content_length, Some(8));
        let mut body = Vec::new();
        response.body.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"abcdefgh");

        let mut response = transport.get(&url, Some(4)).unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(response.content_range.as_deref(), Some("bytes 4-7/8"));
        let mut body = Vec::new();
        response.body.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"cdef");
        server.join().unwrap();

        let error = HttpTransport::new()
            .unwrap()
            .get(&format!("http://{addr}/image"), None)
            .unwrap_err();
        assert!(matches!(error, TransportError::Permanent(_)));
        assert!(!error.is_transient());
    }

    #[test]
    fn https_transport_attempts_tls_handshake_and_reports_failure_permanently() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(5)))
                            .unwrap();
                        let mut hello = [0u8; 16];
                        let read = stream.read(&mut hello).unwrap_or(0);
                        let prefix = hello[..read.min(2)].to_vec();
                        // Drop the connection without completing the TLS handshake.
                        return (read, prefix);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if std::time::Instant::now() >= deadline {
                            return (0, Vec::new());
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => return (0, Vec::new()),
                }
            }
        });
        let transport = HttpTransport::new().unwrap();
        let error = transport
            .get(&format!("https://{addr}/image?token=top-secret"), None)
            .unwrap_err();
        let (read, prefix) = server.join().unwrap();
        assert!(
            read > 0,
            "client must send a TLS ClientHello to the server; error: {error:?}"
        );
        assert_eq!(prefix.first(), Some(&0x16), "TLS handshake record byte");
        match error {
            TransportError::Permanent(message) => {
                assert!(message.contains("TLS"), "unexpected message: {message}");
                assert!(!message.contains("top-secret"), "query leaked: {message}");
                assert!(
                    !message.contains("no TLS backend"),
                    "TLS backend missing: {message}"
                );
            }
            other => panic!("expected permanent TLS failure, got {other:?}"),
        }
    }

    #[test]
    fn url_query_secrets_are_redacted_from_error_text() {
        let redacted = redact_url_queries(
            "bad redirect: https://cdn.example/path/file.vhdx?token=secret&expires=1, retry",
        );
        assert_eq!(
            redacted,
            "bad redirect: https://cdn.example/path/file.vhdx?<redacted>, retry"
        );
        assert_eq!(redact_url_queries("plain message"), "plain message");
    }
}
