#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use omsubsys_vm_contract::{
    Architecture, ArchitectureImage, ArchitectureImages, BaseImageRef, SignedManifest, SigningKey,
    TrustedKeys, parse_and_verify_manifest, sign_manifest, verifying_key_hex,
};
use omsubsys_vm_image::{HttpResponse, SpaceProbe, Transport, TransportError};

pub const TEST_KEY_ID: &str = "test-release-key";

pub fn test_signing_key() -> SigningKey {
    SigningKey::from_bytes(&[0x11u8; 32])
}

pub fn test_trusted_keys() -> TrustedKeys {
    let mut keys = TrustedKeys::new();
    keys.insert(TEST_KEY_ID, &verifying_key_hex(&test_signing_key()))
        .unwrap();
    keys
}

pub fn fixture_signed_manifest() -> SignedManifest {
    SignedManifest::parse(include_bytes!(
        "../../../omsubsys-vm-contract/fixtures/manifest/signed.json"
    ))
    .unwrap()
}

pub fn fixture_trusted_keys() -> TrustedKeys {
    TrustedKeys::from_json(include_bytes!(
        "../../../omsubsys-vm-contract/fixtures/manifest/trusted-keys.json"
    ))
    .unwrap()
}

pub fn parse_fixture_manifest() -> omsubsys_vm_contract::Manifest {
    parse_and_verify_manifest(
        include_bytes!("../../../omsubsys-vm-contract/fixtures/manifest/signed.json"),
        &fixture_trusted_keys(),
    )
    .unwrap()
}

/// Build a signed manifest JSON document with the test key. Both architecture
/// entries use an https URL derived from `base_url` and share the provided
/// image size/hash unless an architecture-specific override is given.
pub fn manifest_json(version: &str, size_bytes: u64, sha256: &str, base_url: &str) -> Vec<u8> {
    let template = fixture_signed_manifest().manifest;
    let mut manifest = template.clone();
    manifest.image_version = version.to_owned();
    let mut architectures = ArchitectureImages::new();
    for (architecture, existing) in template.architectures.iter() {
        let suffix = match architecture {
            Architecture::X86_64 => "x86_64",
            Architecture::Aarch64 => "aarch64",
        };
        let image = ArchitectureImage {
            download_url: format!("{base_url}/omarchy-{version}-{suffix}.vhdx"),
            size_bytes,
            sha256: sha256.to_owned(),
            compatibility: existing.compatibility.clone(),
        };
        architectures.insert(architecture, image).unwrap();
    }
    manifest.architectures = architectures;
    let signed = sign_manifest(&manifest, TEST_KEY_ID, &test_signing_key()).unwrap();
    serde_json::to_vec(&signed).unwrap()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(64);
    for byte in digest {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

pub fn deterministic_bytes(length: usize, seed: u8) -> Vec<u8> {
    let mut state = u64::from(seed).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut bytes = Vec::with_capacity(length);
    while bytes.len() < length {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bytes.extend_from_slice(&state.to_le_bytes());
    }
    bytes.truncate(length);
    bytes
}

pub fn base_ref(
    version: &str,
    architecture: Architecture,
    url: &str,
    bytes: &[u8],
) -> BaseImageRef {
    BaseImageRef {
        image_version: version.to_owned(),
        architecture,
        download_url: url.to_owned(),
        size_bytes: bytes.len() as u64,
        sha256: sha256_hex(bytes),
    }
}

pub fn default_options() -> omsubsys_vm_image::DownloadOptions {
    omsubsys_vm_image::DownloadOptions {
        retry: omsubsys_vm_image::RetryPolicy {
            max_attempts: 3,
            initial_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(5),
        },
        disk_headroom_bytes: 0,
        space_check_interval_bytes: 1,
        require_host_architecture: false,
        ..omsubsys_vm_image::DownloadOptions::default()
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "omsubsys-vm-image-test-{}-{nonce}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn cache_root(&self) -> PathBuf {
        self.path.join("cache")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub struct FixedSpace {
    pub available: u64,
    pub calls: Arc<AtomicUsize>,
}

impl FixedSpace {
    pub fn new(available: u64) -> Self {
        Self {
            available,
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl SpaceProbe for FixedSpace {
    fn available_bytes(
        &self,
        _path: &std::path::Path,
    ) -> Result<u64, omsubsys_vm_image::ImageError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.available)
    }
}

pub struct ScriptedSpace {
    values: Mutex<VecDeque<u64>>,
    default: u64,
    pub calls: Arc<AtomicUsize>,
}

impl ScriptedSpace {
    pub fn new(values: impl IntoIterator<Item = u64>, default: u64) -> Self {
        Self {
            values: Mutex::new(values.into_iter().collect()),
            default,
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl SpaceProbe for ScriptedSpace {
    fn available_bytes(
        &self,
        _path: &std::path::Path,
    ) -> Result<u64, omsubsys_vm_image::ImageError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut values = self.values.lock().unwrap();
        Ok(values.pop_front().unwrap_or(self.default))
    }
}

pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub range: Option<u64>,
}

pub type Handler = Arc<dyn Fn(HttpRequest, TcpStream) + Send + Sync>;

pub struct LocalServer {
    pub addr: SocketAddr,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl LocalServer {
    pub fn start(handler: impl Fn(HttpRequest, TcpStream) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handler: Handler = Arc::new(handler);
        let join = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let handler = handler.clone();
                        thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                            if let Some(request) = read_request(&mut stream) {
                                handler(request, stream);
                            }
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            join: Some(join),
        }
    }

    pub fn transport(&self) -> ServerTransport {
        ServerTransport { addr: self.addr }
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[derive(Clone, Copy)]
pub struct ServerTransport {
    pub addr: SocketAddr,
}

pub fn url_path(url: &str) -> String {
    let after_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    match after_scheme.find('/') {
        Some(index) => after_scheme[index..].to_owned(),
        None => "/".to_owned(),
    }
}

impl Transport for ServerTransport {
    fn get(&self, url: &str, range_start: Option<u64>) -> Result<HttpResponse, TransportError> {
        let path = url_path(url);
        let mut stream =
            TcpStream::connect(self.addr).map_err(|error| TransportError::Io(error.to_string()))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|error| TransportError::Io(error.to_string()))?;
        let mut request =
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
        if let Some(offset) = range_start {
            request.push_str(&format!("Range: bytes={offset}-\r\n"));
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .map_err(|error| TransportError::Io(error.to_string()))?;
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match stream.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    head.push(byte[0]);
                    if head.ends_with(b"\r\n\r\n") {
                        break;
                    }
                    if head.len() > 64 * 1024 {
                        return Err(TransportError::Protocol(
                            "response headers too large".into(),
                        ));
                    }
                }
                Err(error) => return Err(TransportError::Io(error.to_string())),
            }
        }
        if head.is_empty() {
            return Err(TransportError::Io(
                "connection closed before response".into(),
            ));
        }
        let head_text = String::from_utf8_lossy(&head);
        let mut lines = head_text.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse::<u16>().ok())
            .ok_or_else(|| TransportError::Protocol(format!("bad status line `{status_line}`")))?;
        let mut content_length = None;
        let mut content_range = None;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                match name.trim().to_ascii_lowercase().as_str() {
                    "content-length" => content_length = value.trim().parse::<u64>().ok(),
                    "content-range" => content_range = Some(value.trim().to_owned()),
                    _ => {}
                }
            }
        }
        Ok(HttpResponse {
            status,
            content_length,
            content_range,
            body: Box::new(stream),
        })
    }
}

fn read_request(stream: &mut TcpStream) -> Option<HttpRequest> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                head.push(byte[0]);
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
                if head.len() > 64 * 1024 {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    let text = String::from_utf8_lossy(&head);
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split_whitespace();
    let method = first.next()?.to_owned();
    let path = first.next()?.to_owned();
    let mut range = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("range")
        {
            let value = value.trim();
            if let Some(rest) = value.strip_prefix("bytes=")
                && let Some(start) = rest.strip_suffix('-')
            {
                range = start.parse::<u64>().ok();
            }
        }
    }
    Some(HttpRequest {
        method,
        path,
        range,
    })
}

pub fn write_head(
    stream: &mut TcpStream,
    status: u16,
    content_length: Option<u64>,
    content_range: Option<&str>,
) {
    let reason = match status {
        200 => "OK",
        206 => "Partial Content",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\n");
    if let Some(length) = content_length {
        head.push_str(&format!("Content-Length: {length}\r\n"));
    }
    if let Some(range) = content_range {
        head.push_str(&format!("Content-Range: {range}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.flush();
}

/// Serve the full image body with the given 200 status and Content-Length.
pub fn serve_full(stream: &mut TcpStream, body: &[u8]) {
    write_head(stream, 200, Some(body.len() as u64), None);
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// Serve honoring a Range request: 206 for `bytes=N-` (416 when out of range)
/// and 200 otherwise.
pub fn serve_ranged(request: &HttpRequest, stream: &mut TcpStream, body: &[u8]) {
    let len = body.len() as u64;
    if let Some(offset) = request.range {
        if offset >= len {
            write_head(stream, 416, Some(0), None);
            return;
        }
        write_head(
            stream,
            206,
            Some(len - offset),
            Some(&format!("bytes {offset}-{}/{}", len - 1, len)),
        );
        let _ = stream.write_all(&body[offset as usize..]);
        let _ = stream.flush();
    } else {
        serve_full(stream, body);
    }
}

/// Serve ignoring Range (always full 200 response).
pub fn serve_ignoring_range(request: &HttpRequest, stream: &mut TcpStream, body: &[u8]) {
    let _ = request;
    serve_full(stream, body);
}

pub fn manifest_preview(json: &[u8], trusted: &TrustedKeys) -> omsubsys_vm_contract::Manifest {
    parse_and_verify_manifest(json, trusted).unwrap()
}
