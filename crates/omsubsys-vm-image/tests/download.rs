mod common;

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use common::*;
use omsubsys_vm_contract::Architecture;
use omsubsys_vm_image::{
    BaseImageCache, CancelToken, DownloadOptions, ImageError, Progress, SpaceProbe,
    SystemSpaceProbe,
};

fn base_for(image: &[u8]) -> omsubsys_vm_contract::BaseImageRef {
    base_ref(
        "2026.12.0",
        Architecture::X86_64,
        "https://images.example/image.vhdx",
        image,
    )
}

#[test]
fn interrupted_download_resumes_with_range_without_corruption() {
    let temp = TempDir::new();
    let image = deterministic_bytes(200 * 1024 + 123, 7);
    let base = base_for(&image);
    let server_image = image.clone();
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let requests = Arc::new(AtomicUsize::new(0));
    let ranges_server = ranges.clone();
    let requests_server = requests.clone();
    let server = LocalServer::start(move |request, mut stream| {
        let index = requests_server.fetch_add(1, Ordering::SeqCst);
        ranges_server.lock().unwrap().push(request.range);
        if index == 0 {
            let half = server_image.len() / 2;
            write_head(&mut stream, 200, Some(server_image.len() as u64), None);
            stream.write_all(&server_image[..half]).unwrap();
            stream.flush().unwrap();
        } else {
            serve_ranged(&request, &mut stream, &server_image);
        }
    });
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let outcome = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap();
    assert!(!outcome.reused);
    let expected_path = cache.base_path(&base.sha256).unwrap();
    assert_eq!(outcome.path, expected_path);
    assert_eq!(std::fs::read(&expected_path).unwrap(), image);
    assert!(!cache.staging_path(&base.sha256).unwrap().exists());
    assert_eq!(cache.verify_base(&base).unwrap(), expected_path);

    let ranges = ranges.lock().unwrap();
    assert_eq!(ranges.len(), 2, "expected interrupted attempt plus resume");
    assert_eq!(ranges[0], None);
    let resumed_from = ranges[1].expect("second request must send a Range offset");
    assert!(resumed_from > 0 && resumed_from < base.size_bytes);
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

#[test]
fn server_ignoring_range_restarts_from_zero() {
    let temp = TempDir::new();
    let image = deterministic_bytes(160 * 1024 + 17, 9);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_path(&base.sha256).unwrap();
    std::fs::write(&staging, vec![0xAA; image.len() / 2]).unwrap();
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let ranges_server = ranges.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        ranges_server.lock().unwrap().push(request.range);
        serve_ignoring_range(&request, &mut stream, &server_image);
    });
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
    assert!(!staging.exists());
    assert_eq!(ranges.lock().unwrap()[0], Some(image.len() as u64 / 2));
}

#[test]
fn oversized_garbage_partial_is_discarded_and_redownloaded() {
    let temp = TempDir::new();
    let image = deterministic_bytes(96 * 1024 + 5, 11);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_path(&base.sha256).unwrap();
    std::fs::write(&staging, vec![0x55; image.len() + 4096]).unwrap();
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let ranges_server = ranges.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        ranges_server.lock().unwrap().push(request.range);
        serve_ranged(&request, &mut stream, &server_image);
    });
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
    assert!(!staging.exists());
    assert_eq!(ranges.lock().unwrap()[0], None);
}

#[test]
fn checksum_mismatch_deletes_corrupt_partial_and_does_not_activate() {
    let temp = TempDir::new();
    let image = deterministic_bytes(150 * 1024 + 9, 13);
    let mut corrupt = image.clone();
    corrupt[1000] ^= 0xFF;
    let base = base_for(&image);
    let server_image = corrupt.clone();
    let server = LocalServer::start(move |request, mut stream| {
        serve_ranged(&request, &mut stream, &server_image);
    });
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(
        error,
        ImageError::ChecksumMismatch {
            expected: base.sha256.clone(),
            actual: sha256_hex(&corrupt),
        }
    );
    assert!(!cache.staging_path(&base.sha256).unwrap().exists());
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    assert!(matches!(
        cache.verify_base(&base).unwrap_err(),
        ImageError::NotActivated(_)
    ));
}

#[test]
fn wrong_content_length_and_oversized_body_are_rejected() {
    let temp = TempDir::new();
    let image = deterministic_bytes(80 * 1024 + 3, 17);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();

    // Content-Length larger than the manifest size.
    let server = LocalServer::start({
        let image = image.clone();
        move |_request, mut stream| {
            write_head(&mut stream, 200, Some(image.len() as u64 + 100), None);
            let _ = stream.write_all(&image);
        }
    });
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(
        error,
        ImageError::SizeMismatch {
            expected: base.size_bytes,
            actual: base.size_bytes + 100,
        }
    );
    assert!(!cache.base_path(&base.sha256).unwrap().exists());

    // Content-Length smaller than the manifest size.
    let server = LocalServer::start({
        let image = image.clone();
        move |_request, mut stream| {
            write_head(&mut stream, 200, Some(image.len() as u64 - 100), None);
            let _ = stream.write_all(&image[..image.len() - 100]);
        }
    });
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(
        error,
        ImageError::SizeMismatch {
            expected: base.size_bytes,
            actual: base.size_bytes - 100,
        }
    );
    assert!(!cache.base_path(&base.sha256).unwrap().exists());

    // Close-delimited body longer than expected without Content-Length.
    let server = LocalServer::start({
        let image = image.clone();
        move |_request, mut stream| {
            write_head(&mut stream, 200, None, None);
            let _ = stream.write_all(&image);
            let _ = stream.write_all(&[0xEE; 32]);
            let _ = stream.flush();
        }
    });
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap_err();
    match error {
        ImageError::SizeMismatch { expected, actual } => {
            assert_eq!(expected, base.size_bytes);
            assert!(actual > expected);
        }
        other => panic!("expected SizeMismatch, got {other:?}"),
    }
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    assert!(!cache.staging_path(&base.sha256).unwrap().exists());
}

#[test]
fn truncated_body_is_retried_and_exhaustion_leaves_resumable_partial() {
    let temp = TempDir::new();
    let image = deterministic_bytes(120 * 1024 + 7, 19);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let truncating = Arc::new(AtomicBool::new(true));
    let truncating_server = truncating.clone();
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let ranges_server = ranges.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        ranges_server.lock().unwrap().push(request.range);
        if truncating_server.load(Ordering::SeqCst) {
            let half = server_image.len() / 2;
            write_head(&mut stream, 200, Some(server_image.len() as u64), None);
            let _ = stream.write_all(&server_image[..half]);
            let _ = stream.flush();
        } else {
            serve_ranged(&request, &mut stream, &server_image);
        }
    });

    let mut options = default_options();
    options.retry.max_attempts = 2;
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &options,
            &CancelToken::new(),
        )
        .unwrap_err();
    match error {
        ImageError::RetryExhausted { attempts, last } => {
            assert_eq!(attempts, 2);
            assert!(last.contains("connection closed"), "{last}");
        }
        other => panic!("expected RetryExhausted, got {other:?}"),
    }
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    let staging = cache.staging_path(&base.sha256).unwrap();
    let partial = std::fs::read(&staging).unwrap();
    assert!(!partial.is_empty());
    assert!(partial.len() < image.len());
    assert_eq!(partial, image[..partial.len()]);

    // Recoverable: once the server honors Range, a fresh install resumes and
    // activates the verified image.
    truncating.store(false, Ordering::SeqCst);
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
    assert!(!staging.exists());
    let ranges = ranges.lock().unwrap();
    assert!(ranges.last().unwrap().is_some_and(|offset| offset > 0));
}

#[test]
fn network_loss_after_partial_data_leaves_recoverable_state() {
    let temp = TempDir::new();
    let image = deterministic_bytes(140 * 1024 + 11, 23);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let failing = Arc::new(AtomicBool::new(true));
    let failing_server = failing.clone();
    let first_response = Arc::new(AtomicBool::new(true));
    let first_server = first_response.clone();
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let ranges_server = ranges.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        ranges_server.lock().unwrap().push(request.range);
        if first_server.swap(false, Ordering::SeqCst) {
            let half = server_image.len() / 2;
            write_head(&mut stream, 200, Some(server_image.len() as u64), None);
            let _ = stream.write_all(&server_image[..half]);
            let _ = stream.flush();
        } else if failing_server.load(Ordering::SeqCst) {
            write_head(&mut stream, 503, Some(0), None);
        } else {
            serve_ranged(&request, &mut stream, &server_image);
        }
    });
    let mut options = default_options();
    options.retry.max_attempts = 2;
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &options,
            &CancelToken::new(),
        )
        .unwrap_err();
    match error {
        ImageError::RetryExhausted { attempts, last } => {
            assert_eq!(attempts, 2);
            assert!(last.contains("503"), "{last}");
        }
        other => panic!("expected RetryExhausted, got {other:?}"),
    }
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    let staging = cache.staging_path(&base.sha256).unwrap();
    let partial = std::fs::read(&staging).unwrap();
    assert!(!partial.is_empty() && partial.len() < image.len());
    assert_eq!(partial, image[..partial.len()]);

    failing.store(false, Ordering::SeqCst);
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
    assert_eq!(
        ranges.lock().unwrap().last().unwrap().unwrap(),
        partial.len() as u64
    );
}

#[test]
fn cancellation_preserves_partial_and_progress_events_and_resumes() {
    let temp = TempDir::new();
    let image = deterministic_bytes(256 * 1024 + 19, 29);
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
    let events = Arc::new(Mutex::new(Vec::<Progress>::new()));
    let events_callback = events.clone();
    let cancel_callback = cancel.clone();
    let mut options = default_options();
    options.progress = Some(Arc::new(move |progress: Progress| {
        events_callback.lock().unwrap().push(progress.clone());
        if progress.downloaded > 0 {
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
    let partial = std::fs::read(&staging).unwrap();
    assert!(!partial.is_empty() && partial.len() < image.len());
    assert_eq!(partial, image[..partial.len()]);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    let events = events.lock().unwrap();
    assert!(!events.is_empty());
    assert!(events.iter().all(|event| event.total == base.size_bytes));
    assert!(
        events
            .windows(2)
            .all(|pair| pair[0].downloaded <= pair[1].downloaded)
    );
    drop(events);

    // Resume with a fresh token and no cancellation.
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
    assert_eq!(
        ranges.lock().unwrap().last().unwrap().unwrap(),
        partial.len() as u64
    );
}

#[test]
fn insufficient_disk_space_is_reported_before_and_during_download() {
    let temp = TempDir::new();
    let image = deterministic_bytes(100 * 1024 + 3, 31);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();

    let requests = Arc::new(AtomicUsize::new(0));
    let requests_server = requests.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        requests_server.fetch_add(1, Ordering::SeqCst);
        serve_ranged(&request, &mut stream, &server_image);
    });

    let space = FixedSpace::new(500);
    let options = default_options();
    let error = cache
        .install(
            &base,
            &server.transport(),
            &space,
            &options,
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(
        error,
        ImageError::InsufficientDiskSpace {
            required: base.size_bytes,
            available: 500,
        }
    );
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    assert_eq!(space.calls.load(Ordering::SeqCst), 1);
    assert!(!cache.staging_path(&base.sha256).unwrap().exists());
    assert!(!cache.base_path(&base.sha256).unwrap().exists());

    // Plenty at start, too little during the download: partial is left intact
    // (recoverable) and nothing is activated.
    let needs_more_than_one_probe = ScriptedSpace::new([u64::MAX], 10);
    let mut options = default_options();
    options.disk_headroom_bytes = 0;
    options.space_check_interval_bytes = 1;
    let error = cache
        .install(
            &base,
            &server.transport(),
            &needs_more_than_one_probe,
            &options,
            &CancelToken::new(),
        )
        .unwrap_err();
    match error {
        ImageError::InsufficientDiskSpace {
            required,
            available,
        } => {
            assert!(required > 10);
            assert_eq!(available, 10);
        }
        other => panic!("expected InsufficientDiskSpace, got {other:?}"),
    }
    assert!(needs_more_than_one_probe.calls.load(Ordering::SeqCst) >= 2);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    assert!(cache.staging_path(&base.sha256).unwrap().exists());

    // Recovering with enough space completes the download.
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
}

#[test]
fn transient_503_is_retried_and_non_transient_status_is_reported() {
    let temp = TempDir::new();
    let image = deterministic_bytes(64 * 1024 + 1, 37);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_server = calls.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        let call = calls_server.fetch_add(1, Ordering::SeqCst);
        if call < 2 {
            write_head(&mut stream, 503, Some(0), None);
        } else {
            serve_ranged(&request, &mut stream, &server_image);
        }
    });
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
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    let temp = TempDir::new();
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_server = calls.clone();
    let server = LocalServer::start(move |_request, mut stream| {
        calls_server.fetch_add(1, Ordering::SeqCst);
        write_head(&mut stream, 404, Some(0), None);
    });
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        ImageError::Http {
            status: Some(404),
            ..
        }
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
}

#[test]
fn max_download_cap_rejects_before_network_access() {
    let temp = TempDir::new();
    let image = deterministic_bytes(4096, 41);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_server = calls.clone();
    let server = LocalServer::start(move |request, mut stream| {
        calls_server.fetch_add(1, Ordering::SeqCst);
        serve_ranged(&request, &mut stream, &image);
    });
    let mut options = default_options();
    options.max_download_bytes = 1024;
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &options,
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(
        error,
        ImageError::ExceedsMaximumSize {
            size_bytes: base.size_bytes,
            max_bytes: 1024,
        }
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!cache.staging_path(&base.sha256).unwrap().exists());
}

#[test]
fn pre_cancelled_install_does_not_touch_network_or_activate() {
    let temp = TempDir::new();
    let image = deterministic_bytes(8192, 43);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_server = calls.clone();
    let server = LocalServer::start(move |request, mut stream| {
        calls_server.fetch_add(1, Ordering::SeqCst);
        serve_ranged(&request, &mut stream, &image);
    });
    let cancel = CancelToken::new();
    cancel.cancel();
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &DownloadOptions::default(),
            &cancel,
        )
        .unwrap_err();
    assert_eq!(error, ImageError::Cancelled);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
}

#[test]
fn system_space_probe_reports_free_space_for_cache_root() {
    let temp = TempDir::new();
    let available = SystemSpaceProbe.available_bytes(temp.path()).unwrap();
    assert!(available > 0);
}

#[test]
fn malformed_and_mismatched_content_range_responses_are_rejected() {
    #[derive(Clone, Copy, Debug)]
    enum BadRange {
        Missing,
        Malformed,
        StartMismatch,
        TotalMismatch,
    }

    let temp = TempDir::new();
    let image = deterministic_bytes(64 * 1024 + 33, 83);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_path(&base.sha256).unwrap();
    let half = image.len() / 2;
    std::fs::write(&staging, &image[..half]).unwrap();
    let len = image.len() as u64;
    let half_u = half as u64;
    let last = len - 1;

    for bad in [
        BadRange::Missing,
        BadRange::Malformed,
        BadRange::StartMismatch,
        BadRange::TotalMismatch,
    ] {
        let server = LocalServer::start(move |request, mut stream| {
            assert_eq!(request.range, Some(half_u), "case {bad:?}");
            match bad {
                BadRange::Missing => {
                    write_head(&mut stream, 206, Some(len - half_u), None);
                }
                BadRange::Malformed => {
                    write_head(&mut stream, 206, None, Some("bytes nope/xyz"));
                }
                BadRange::StartMismatch => {
                    let header = format!("bytes 0-{last}/{len}");
                    write_head(&mut stream, 206, None, Some(&header));
                }
                BadRange::TotalMismatch => {
                    let header = format!("bytes {half_u}-{last}/{}", len + 1);
                    write_head(&mut stream, 206, None, Some(&header));
                }
            }
        });
        let error = cache
            .install(
                &base,
                &server.transport(),
                &FixedSpace::new(u64::MAX),
                &default_options(),
                &CancelToken::new(),
            )
            .unwrap_err();
        match bad {
            BadRange::TotalMismatch => assert_eq!(
                error,
                ImageError::SizeMismatch {
                    expected: base.size_bytes,
                    actual: base.size_bytes + 1,
                },
                "case {bad:?}"
            ),
            _ => assert!(
                matches!(
                    error,
                    ImageError::Http {
                        status: Some(206),
                        ..
                    }
                ),
                "case {bad:?}: {error:?}"
            ),
        }
        assert_eq!(std::fs::read(&staging).unwrap(), image[..half]);
        assert!(!cache.base_path(&base.sha256).unwrap().exists());
    }
}

#[test]
fn http_416_discards_partial_and_restarts_with_reset_retry_budget() {
    let temp = TempDir::new();
    let image = deterministic_bytes(80 * 1024 + 15, 89);
    let base = base_for(&image);
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_path(&base.sha256).unwrap();
    let half = image.len() / 2;
    std::fs::write(&staging, vec![0xAB; half]).unwrap();
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let ranges_server = ranges.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        ranges_server.lock().unwrap().push(request.range);
        if request.range.is_some() {
            write_head(&mut stream, 416, Some(0), None);
        } else {
            serve_ranged(&request, &mut stream, &server_image);
        }
    });
    let mut options = default_options();
    // With only one attempt allowed, the 416 restart must reset the retry
    // budget instead of immediately exhausting retries.
    options.retry.max_attempts = 1;
    let outcome = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &options,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(std::fs::read(&outcome.path).unwrap(), image);
    assert!(!staging.exists());
    assert_eq!(
        *ranges.lock().unwrap(),
        vec![Some(half as u64), None],
        "range request followed by restart from zero"
    );
}

#[test]
fn full_length_partial_is_verified_and_activated_without_network() {
    let temp = TempDir::new();
    let image = deterministic_bytes(48 * 1024 + 7, 97);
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
    let outcome = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap();
    assert!(!outcome.reused);
    assert_eq!(std::fs::read(&outcome.path).unwrap(), image);
    assert!(!staging.exists());
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    assert_eq!(cache.verify_base(&base).unwrap(), outcome.path);

    let temp = TempDir::new();
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_path(&base.sha256).unwrap();
    let mut corrupt = image.clone();
    corrupt[10] ^= 0xFF;
    std::fs::write(&staging, &corrupt).unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_server = requests.clone();
    let server = LocalServer::start(move |request, mut stream| {
        requests_server.fetch_add(1, Ordering::SeqCst);
        serve_ranged(&request, &mut stream, &image);
    });
    let error = cache
        .install(
            &base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap_err();
    assert_eq!(
        error,
        ImageError::ChecksumMismatch {
            expected: base.sha256.clone(),
            actual: sha256_hex(&corrupt),
        }
    );
    assert!(!staging.exists());
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}
