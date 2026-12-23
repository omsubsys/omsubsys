mod common;

use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use common::*;
use omsubsys_vm_contract::Architecture;
use omsubsys_vm_image::{
    ActivationPolicy, BaseImageCache, CancelToken, HttpResponse, ImageError, Transport,
    TransportError,
};

const HASH_CANCEL_IMAGE_LEN: usize = 16 * 1024 * 1024 + 7;

fn base_for(image: &[u8]) -> omsubsys_vm_contract::BaseImageRef {
    base_ref(
        "2026.12.0",
        Architecture::X86_64,
        "https://images.example/image.vhdx",
        image,
    )
}

#[test]
fn cancel_after_final_chunk_before_verification_or_activation() {
    let temp = TempDir::new();
    let image = deterministic_bytes(180 * 1024 + 23, 101);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let ranges_server = ranges.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        ranges_server.lock().unwrap().push(request.range);
        serve_ranged(&request, &mut stream, &server_image);
    });
    let cancel = CancelToken::new();
    let cancel_callback = cancel.clone();
    let mut options = default_options();
    options.progress = Some(Arc::new(move |progress: omsubsys_vm_image::Progress| {
        if progress.total > 0 && progress.downloaded == progress.total {
            cancel_callback.cancel();
        }
    }));
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &options,
            &cancel,
        )
        .unwrap_err();
    assert_eq!(error, ImageError::Cancelled);
    let staging = cache.staging_path(&base.sha256).unwrap();
    assert_eq!(std::fs::read(&staging).unwrap(), image);
    assert_eq!(std::fs::metadata(&staging).unwrap().len(), base.size_bytes);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    assert!(cache.registry().unwrap().installed().is_empty());
    assert!(!cache.registry_path().exists());
    assert_eq!(ranges.lock().unwrap().len(), 1);

    // The completed partial is verified and activated without new network I/O.
    let mut resume_options = default_options();
    resume_options.progress = None;
    let outcome = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &resume_options,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(std::fs::read(&outcome.path).unwrap(), image);
    assert!(!staging.exists());
    assert_eq!(ranges.lock().unwrap().len(), 1);
}

struct CancelOnEofReader {
    data: Arc<Vec<u8>>,
    pos: usize,
    cancel: CancelToken,
    cancelled_at_eof: bool,
}

impl Read for CancelOnEofReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() {
            if !self.cancelled_at_eof {
                self.cancel.cancel();
                self.cancelled_at_eof = true;
            }
            return Ok(0);
        }
        let remaining = &self.data[self.pos..];
        let read = remaining.len().min(buf.len());
        buf[..read].copy_from_slice(&remaining[..read]);
        self.pos += read;
        Ok(read)
    }
}

struct CancelAtEofTransport {
    data: Arc<Vec<u8>>,
    cancel: CancelToken,
}

impl Transport for CancelAtEofTransport {
    fn get(&self, _url: &str, _range_start: Option<u64>) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse {
            status: 200,
            content_length: Some(self.data.len() as u64),
            content_range: None,
            body: Box::new(CancelOnEofReader {
                data: self.data.clone(),
                pos: 0,
                cancel: self.cancel.clone(),
                cancelled_at_eof: false,
            }),
        })
    }
}

#[test]
fn cancel_observed_after_final_read_returns_eof_not_complete() {
    let temp = TempDir::new();
    let image = deterministic_bytes(100 * 1024 + 5, 103);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let cancel = CancelToken::new();
    let transport = CancelAtEofTransport {
        data: Arc::new(image.clone()),
        cancel: cancel.clone(),
    };
    let error = cache
        .install(
            &base,
            &transport,
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &cancel,
        )
        .unwrap_err();
    assert_eq!(error, ImageError::Cancelled);
    let staging = cache.staging_path(&base.sha256).unwrap();
    assert_eq!(std::fs::read(&staging).unwrap(), image);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    assert!(cache.registry().unwrap().installed().is_empty());
    assert!(!cache.registry_path().exists());

    let outcome = cache
        .install(
            &base,
            &transport,
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(std::fs::read(&outcome.path).unwrap(), image);
    assert!(!staging.exists());
}

#[test]
fn cancel_during_full_partial_hashing_keeps_partial_and_no_activation() {
    let temp = TempDir::new();
    let image = deterministic_bytes(HASH_CANCEL_IMAGE_LEN, 107);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_path(&base.sha256).unwrap();
    std::fs::write(&staging, &image).unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_server = requests.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        requests_server.fetch_add(1, Ordering::SeqCst);
        serve_ranged(&request, &mut stream, &server_image);
    });
    let cancel = CancelToken::new();
    let cancel_thread = cancel.clone();
    let cache_thread = cache.clone();
    let base_thread = base.clone();
    let transport = server.transport();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        started_tx.send(()).unwrap();
        let space = FixedSpace::new(u64::MAX);
        cache_thread.install(
            &base_thread,
            &transport,
            &space,
            &default_options(),
            &cancel_thread,
        )
    });
    started_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(2));
    cancel.cancel();
    let result = handle.join().unwrap();
    assert_eq!(result.unwrap_err(), ImageError::Cancelled);
    assert!(staging.exists());
    assert_eq!(std::fs::metadata(&staging).unwrap().len(), base.size_bytes);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    assert!(cache.registry().unwrap().installed().is_empty());
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

#[test]
fn cancel_during_existing_base_verification_returns_cancelled_without_record() {
    let temp = TempDir::new();
    let image = deterministic_bytes(HASH_CANCEL_IMAGE_LEN, 109);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let base_path = cache.base_path(&base.sha256).unwrap();
    std::fs::write(&base_path, &image).unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_server = requests.clone();
    let server = LocalServer::start(move |request, mut stream| {
        requests_server.fetch_add(1, Ordering::SeqCst);
        serve_ranged(&request, &mut stream, &image);
    });
    let cancel = CancelToken::new();
    let cancel_thread = cancel.clone();
    let cache_thread = cache.clone();
    let base_thread = base.clone();
    let transport = server.transport();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        started_tx.send(()).unwrap();
        let space = FixedSpace::new(u64::MAX);
        cache_thread.install(
            &base_thread,
            &transport,
            &space,
            &default_options(),
            &cancel_thread,
        )
    });
    started_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(2));
    cancel.cancel();
    let result = handle.join().unwrap();
    assert_eq!(result.unwrap_err(), ImageError::Cancelled);
    assert!(base_path.exists());
    assert_eq!(
        std::fs::metadata(&base_path).unwrap().len(),
        base.size_bytes
    );
    assert!(!cache.registry_path().exists());
    assert!(cache.registry().unwrap().installed().is_empty());
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

#[test]
fn cancel_while_waiting_for_digest_lock_returns_promptly_without_activation() {
    let temp = TempDir::new();
    let image = deterministic_bytes(64 * 1024 + 9, 113);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_server = requests.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        requests_server.fetch_add(1, Ordering::SeqCst);
        serve_ranged(&request, &mut stream, &server_image);
    });
    let held_lock = cache.acquire_digest_lock(&base.sha256).unwrap();
    let cancel = CancelToken::new();
    let cancel_thread = cancel.clone();
    let cache_thread = cache.clone();
    let base_thread = base.clone();
    let transport = server.transport();
    let handle = thread::spawn(move || {
        let space = FixedSpace::new(u64::MAX);
        cache_thread.install(
            &base_thread,
            &transport,
            &space,
            &default_options(),
            &cancel_thread,
        )
    });
    thread::sleep(Duration::from_millis(50));
    cancel.cancel();
    let result = handle.join().unwrap();
    assert_eq!(result.unwrap_err(), ImageError::Cancelled);
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    assert!(!cache.staging_path(&base.sha256).unwrap().exists());
    drop(held_lock);

    let outcome = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(std::fs::read(&outcome.path).unwrap(), image);
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[test]
fn cancelled_activate_verified_leaves_staging_and_never_links_base() {
    let temp = TempDir::new();
    let image = deterministic_bytes(48 * 1024 + 1, 127);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_path(&base.sha256).unwrap();
    std::fs::write(&staging, &image).unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    let error = cache
        .activate_verified_cancellable(&base, ActivationPolicy::ReuseExisting, &cancel)
        .unwrap_err();
    assert_eq!(error, ImageError::Cancelled);
    assert_eq!(std::fs::read(&staging).unwrap(), image);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    assert!(cache.registry().unwrap().installed().is_empty());

    let activation = cache
        .activate_verified(&base, ActivationPolicy::ReuseExisting)
        .unwrap();
    assert!(!activation.already_activated);
    assert_eq!(std::fs::read(&activation.path).unwrap(), image);
    assert!(!staging.exists());
}

#[test]
fn cancel_during_activate_verified_hashing_keeps_staging_and_no_base() {
    let temp = TempDir::new();
    let image = deterministic_bytes(HASH_CANCEL_IMAGE_LEN, 131);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_path(&base.sha256).unwrap();
    std::fs::write(&staging, &image).unwrap();
    let cancel = CancelToken::new();
    let cancel_thread = cancel.clone();
    let cache_thread = cache.clone();
    let base_thread = base.clone();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        started_tx.send(()).unwrap();
        cache_thread.activate_verified_cancellable(
            &base_thread,
            ActivationPolicy::ReuseExisting,
            &cancel_thread,
        )
    });
    started_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(2));
    cancel.cancel();
    let result = handle.join().unwrap();
    assert_eq!(result.unwrap_err(), ImageError::Cancelled);
    assert!(staging.exists());
    assert_eq!(std::fs::metadata(&staging).unwrap().len(), base.size_bytes);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
}
