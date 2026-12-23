mod common;

use std::fs::{self, File};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use common::*;
use omsubsys_vm_contract::Architecture;
use omsubsys_vm_image::{
    ActivationPolicy, BaseImageCache, CancelToken, ImageError, ManifestPolicy, UpdateState,
    native_host_architecture, parse_verified_manifest,
};

#[test]
fn concurrent_callers_share_one_immutable_base_image() {
    let temp = TempDir::new();
    let image = deterministic_bytes(180 * 1024 + 13, 47);
    let sha = sha256_hex(&image);
    let base = base_ref(
        "2026.12.0",
        Architecture::X86_64,
        "https://images.example/image.vhdx",
        &image,
    );
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_server = requests.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        requests_server.fetch_add(1, Ordering::SeqCst);
        serve_ranged(&request, &mut stream, &server_image);
    });
    let cache = Arc::new(BaseImageCache::open(temp.cache_root()).unwrap());
    let threads = 4;
    let barrier = Arc::new(Barrier::new(threads));
    let transport = server.transport();
    let mut handles = Vec::new();
    for _ in 0..threads {
        let cache = cache.clone();
        let barrier = barrier.clone();
        let base = base.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            let space = FixedSpace::new(u64::MAX);
            cache
                .install(
                    &base,
                    &transport,
                    &space,
                    &default_options(),
                    &CancelToken::new(),
                )
                .unwrap()
        }));
    }
    let outcomes: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    for outcome in &outcomes {
        assert_eq!(outcome.path, cache.base_path(&sha).unwrap());
        assert_eq!(outcome.base.sha256, sha);
    }
    let downloaded = outcomes.iter().filter(|outcome| !outcome.reused).count();
    let reused = outcomes.iter().filter(|outcome| outcome.reused).count();
    assert_eq!(downloaded, 1, "exactly one caller downloads the base");
    assert_eq!(reused, threads - 1, "other callers reuse verified base");
    assert_eq!(requests.load(Ordering::SeqCst), 1);

    let base_dir = cache.base_dir();
    let entries: Vec<_> = fs::read_dir(&base_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1);
    let expected_file_name = format!("{sha}.vhdx");
    assert_eq!(entries[0].to_string_lossy(), expected_file_name);
    assert_eq!(fs::read(cache.base_path(&sha).unwrap()).unwrap(), image);
    assert_eq!(
        cache.verify_base(&base).unwrap(),
        cache.base_path(&sha).unwrap()
    );
    assert_eq!(fs::read_dir(cache.staging_dir()).unwrap().count(), 0);

    // Registry contains a single installed record for this digest.
    let registry = cache.registry().unwrap();
    assert_eq!(registry.installed().len(), 1);
    assert_eq!(registry.installed()[0].sha256, sha);
}

#[test]
fn registry_tracks_installed_version_update_state_and_keeps_old_bases() {
    let temp = TempDir::new();
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let image_v1 = deterministic_bytes(70 * 1024 + 1, 53);
    let image_v2 = deterministic_bytes(90 * 1024 + 3, 59);
    let manifest_v1_json = manifest_json(
        "2026.12.0",
        image_v1.len() as u64,
        &sha256_hex(&image_v1),
        "https://images.example/v1",
    );
    let manifest_v2_json = manifest_json(
        "2026.13.0",
        image_v2.len() as u64,
        &sha256_hex(&image_v2),
        "https://images.example/v2",
    );
    let trusted = test_trusted_keys();
    let policy = ManifestPolicy::default();
    let verified_v1 = parse_verified_manifest(&manifest_v1_json, &trusted, &policy).unwrap();
    let verified_v2 = parse_verified_manifest(&manifest_v2_json, &trusted, &policy).unwrap();
    let base_v1 = verified_v1.select_image(Architecture::X86_64).unwrap();
    let base_v2 = verified_v2.select_image(Architecture::X86_64).unwrap();

    let registry = cache.registry().unwrap();
    assert_eq!(
        registry
            .update_state(verified_v1.manifest(), Architecture::X86_64)
            .unwrap(),
        UpdateState::NotInstalled
    );

    let image_v1_server = image_v1.clone();
    let image_v2_server = image_v2.clone();
    let server = LocalServer::start(move |request, mut stream| {
        if request.path.contains("/v2/") {
            serve_ranged(&request, &mut stream, &image_v2_server);
        } else {
            serve_ranged(&request, &mut stream, &image_v1_server);
        }
    });

    let outcome_v1 = cache
        .install(
            &base_v1,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(outcome_v1.path, cache.base_path(&base_v1.sha256).unwrap());

    let registry = cache.registry().unwrap();
    let installed = registry
        .current_for(Architecture::X86_64)
        .expect("x86_64 image installed");
    assert_eq!(installed.image_version, "2026.12.0");
    assert_eq!(installed.architecture, Architecture::X86_64);
    assert_eq!(installed.sha256, base_v1.sha256);
    assert_eq!(installed.size_bytes, base_v1.size_bytes);
    assert_eq!(installed.path, outcome_v1.path.to_string_lossy());
    assert!(installed.installed_at_unix_secs > 0);
    assert!(registry.current_for(Architecture::Aarch64).is_none());
    assert_eq!(
        registry
            .update_state(verified_v1.manifest(), Architecture::X86_64)
            .unwrap(),
        UpdateState::UpToDate {
            image_version: "2026.12.0".into(),
            sha256: base_v1.sha256.clone(),
        }
    );
    assert_eq!(
        registry
            .update_state(verified_v2.manifest(), Architecture::X86_64)
            .unwrap(),
        UpdateState::UpdateAvailable {
            installed_version: "2026.12.0".into(),
            installed_sha256: base_v1.sha256.clone(),
            available_version: "2026.13.0".into(),
            available_sha256: base_v2.sha256.clone(),
        }
    );
    assert_eq!(
        registry
            .update_state(verified_v2.manifest(), Architecture::Aarch64)
            .unwrap(),
        UpdateState::NotInstalled
    );

    let outcome_v2 = cache
        .install(
            &base_v2,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &default_options(),
            &CancelToken::new(),
        )
        .unwrap();
    assert!(!outcome_v2.reused);
    // Old immutable base remains on disk for existing differencing disks.
    assert!(cache.base_path(&base_v1.sha256).unwrap().exists());
    assert!(cache.base_path(&base_v2.sha256).unwrap().exists());
    assert_eq!(cache.verify_base(&base_v1).unwrap(), outcome_v1.path);
    assert_eq!(cache.verify_base(&base_v2).unwrap(), outcome_v2.path);
    assert_eq!(fs::read_dir(cache.base_dir()).unwrap().count(), 2);

    let registry = cache.registry().unwrap();
    let current = registry.current_for(Architecture::X86_64).unwrap();
    assert_eq!(current.image_version, "2026.13.0");
    assert_eq!(current.sha256, base_v2.sha256);
    assert_eq!(
        registry
            .update_state(verified_v2.manifest(), Architecture::X86_64)
            .unwrap(),
        UpdateState::UpToDate {
            image_version: "2026.13.0".into(),
            sha256: base_v2.sha256.clone(),
        }
    );
    assert_eq!(
        registry
            .update_state(verified_v1.manifest(), Architecture::X86_64)
            .unwrap(),
        UpdateState::InstalledNewer {
            installed_version: "2026.13.0".into(),
            available_version: "2026.12.0".into(),
        }
    );
    assert_eq!(
        cache
            .installed_image(Architecture::X86_64)
            .unwrap()
            .unwrap()
            .image_version,
        "2026.13.0"
    );
}

#[test]
fn cleanup_removes_only_abandoned_partials_and_reclaims_space() {
    let temp = TempDir::new();
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_dir();
    let old = SystemTime::now() - Duration::from_secs(3600);

    let abandoned_sha = "1".repeat(64);
    let abandoned = cache.staging_path(&abandoned_sha).unwrap();
    fs::write(&abandoned, vec![0x11; 100]).unwrap();
    File::options()
        .write(true)
        .open(&abandoned)
        .unwrap()
        .set_modified(old)
        .unwrap();

    let recent_sha = "2".repeat(64);
    let recent = cache.staging_path(&recent_sha).unwrap();
    fs::write(&recent, vec![0x22; 50]).unwrap();

    let active_sha = "3".repeat(64);
    let active = cache.staging_path(&active_sha).unwrap();
    fs::write(&active, vec![0x33; 200]).unwrap();
    File::options()
        .write(true)
        .open(&active)
        .unwrap()
        .set_modified(old)
        .unwrap();

    let odd_old = staging.join("not-a-sha.part");
    fs::write(&odd_old, b"keep").unwrap();
    File::options()
        .write(true)
        .open(&odd_old)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let notes = staging.join("notes.txt");
    fs::write(&notes, b"keep").unwrap();

    // A base file must never be touched by cleanup.
    let base_sha = "4".repeat(64);
    let base_path = cache.base_path(&base_sha).unwrap();
    fs::write(&base_path, b"immutable base").unwrap();

    // Hold the digest lock from another thread to simulate an active download.
    let cache_for_cleanup = cache.clone();
    let held_lock = Arc::new(Mutex::new(Some(
        cache.acquire_digest_lock(&active_sha).unwrap(),
    )));
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let lock_holder = thread::spawn(move || {
        let lock = held_lock.lock().unwrap().take();
        locked_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        drop(lock);
    });
    locked_rx.recv().unwrap();
    let report = cache_for_cleanup
        .cleanup_stale_partials(Duration::from_secs(60))
        .unwrap();
    release_tx.send(()).unwrap();
    lock_holder.join().unwrap();

    assert_eq!(report.removed, vec![abandoned.clone()]);
    assert_eq!(report.bytes_reclaimed, 100);
    assert_eq!(
        report.kept, 4,
        "recent, active, malformed and non-.part kept"
    );
    assert!(!abandoned.exists());
    assert!(recent.exists());
    assert!(active.exists());
    assert!(odd_old.exists());
    assert!(notes.exists());
    assert!(base_path.exists());

    // With the lock released and max_age zero, abandoned active/recent partials
    // can be removed, but malformed/non-.part entries and the base remain.
    let report = cache
        .cleanup_stale_partials(Duration::from_secs(0))
        .unwrap();
    let mut expected = vec![recent.clone(), active.clone()];
    expected.sort();
    assert_eq!(report.removed, expected);
    assert_eq!(report.bytes_reclaimed, 250);
    assert!(!recent.exists());
    assert!(!active.exists());
    assert!(odd_old.exists());
    assert!(notes.exists());
    assert_eq!(fs::read(&base_path).unwrap(), b"immutable base");
}

#[test]
fn strict_activation_and_corrupt_cache_handling_never_overwrite_base() {
    let temp = TempDir::new();
    let image = deterministic_bytes(32 * 1024 + 1, 61);
    let base = base_ref(
        "2026.12.0",
        Architecture::X86_64,
        "https://images.example/image.vhdx",
        &image,
    );
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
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
    let path = outcome.path.clone();
    assert_eq!(
        cache
            .activate_verified(&base, ActivationPolicy::RejectExisting)
            .unwrap_err(),
        ImageError::AlreadyActivated(path.clone())
    );
    let reused = cache
        .activate_verified(&base, ActivationPolicy::ReuseExisting)
        .unwrap();
    assert_eq!(
        reused,
        omsubsys_vm_image::Activation {
            path: path.clone(),
            already_activated: true,
        }
    );

    // Corrupt the activated base out-of-band. Verification and installation
    // must fail without overwriting the existing immutable path in place.
    fs::write(&path, b"tampered base contents").unwrap();
    assert!(matches!(
        cache.verify_base(&base).unwrap_err(),
        ImageError::CachedImageCorrupt { .. }
    ));
    assert!(matches!(
        cache
            .activate_verified(&base, ActivationPolicy::ReuseExisting)
            .unwrap_err(),
        ImageError::CachedImageCorrupt { .. }
    ));
    assert!(matches!(
        cache
            .install(
                &base,
                &server.transport(),
                &FixedSpace::new(u64::MAX),
                &default_options(),
                &CancelToken::new(),
            )
            .unwrap_err(),
        ImageError::CachedImageCorrupt { .. }
    ));
    assert_eq!(fs::read(&path).unwrap(), b"tampered base contents");
}

#[test]
fn activate_verified_rejects_corrupt_staging_file() {
    let temp = TempDir::new();
    let image = deterministic_bytes(4096, 67);
    let base = base_ref(
        "2026.12.0",
        Architecture::Aarch64,
        "https://images.example/image-arm.vhdx",
        &image,
    );
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let staging = cache.staging_path(&base.sha256).unwrap();
    let mut corrupt = image.clone();
    corrupt[0] ^= 0x01;
    fs::write(&staging, &corrupt).unwrap();
    let error = cache
        .activate_verified(&base, ActivationPolicy::ReuseExisting)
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
    assert!(matches!(
        cache.verify_base(&base).unwrap_err(),
        ImageError::NotActivated(_)
    ));

    // Staging with the wrong size is also rejected and removed.
    fs::write(&staging, b"short").unwrap();
    let error = cache
        .activate_verified(&base, ActivationPolicy::ReuseExisting)
        .unwrap_err();
    assert_eq!(
        error,
        ImageError::SizeMismatch {
            expected: base.size_bytes,
            actual: 5,
        }
    );
    assert!(!staging.exists());
    assert!(!cache.base_path(&base.sha256).unwrap().exists());
}

#[test]
fn concurrent_installs_of_different_digests_both_persist_registry_entries() {
    let temp = TempDir::new();
    let cache = Arc::new(BaseImageCache::open(temp.cache_root()).unwrap());
    let image_a = deterministic_bytes(40 * 1024 + 1, 71);
    let image_b = deterministic_bytes(50 * 1024 + 3, 73);
    let base_a = base_ref(
        "2026.12.0",
        Architecture::X86_64,
        "https://images.example/a.vhdx",
        &image_a,
    );
    let base_b = base_ref(
        "2026.12.0",
        Architecture::Aarch64,
        "https://images.example/b.vhdx",
        &image_b,
    );
    let server_a = image_a.clone();
    let server_b = image_b.clone();
    let server = LocalServer::start(move |request, mut stream| {
        if request.path.contains("/a.") {
            serve_ranged(&request, &mut stream, &server_a);
        } else {
            serve_ranged(&request, &mut stream, &server_b);
        }
    });
    let transport = server.transport();
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for base in [base_a.clone(), base_b.clone()] {
        let cache = cache.clone();
        let barrier = barrier.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            cache
                .install(
                    &base,
                    &transport,
                    &FixedSpace::new(u64::MAX),
                    &default_options(),
                    &CancelToken::new(),
                )
                .unwrap()
        }));
    }
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    assert_eq!(results.len(), 2);
    let registry = cache.registry().unwrap();
    assert_eq!(
        registry.current_for(Architecture::X86_64).unwrap().sha256,
        base_a.sha256
    );
    assert_eq!(
        registry.current_for(Architecture::Aarch64).unwrap().sha256,
        base_b.sha256
    );
    assert_eq!(cache.verify_base(&base_a).unwrap(), results[0].path);
    assert_eq!(cache.verify_base(&base_b).unwrap(), results[1].path);
}

#[test]
fn invalid_signature_and_wrong_architecture_prevent_activation() {
    let temp = TempDir::new();
    let cache = BaseImageCache::open(temp.cache_root()).unwrap();
    let image = deterministic_bytes(32 * 1024 + 7, 79);
    let trusted = test_trusted_keys();
    let policy = ManifestPolicy::default();
    let manifest_json_bytes = manifest_json(
        "2026.12.0",
        image.len() as u64,
        &sha256_hex(&image),
        "https://images.example",
    );

    // Invalid signature fails before a manifest can be selected.
    let tampered =
        include_bytes!("../../omsubsys-vm-contract/fixtures/manifest/tampered-image-sha256.json");
    assert_eq!(
        parse_verified_manifest(tampered, &fixture_trusted_keys(), &policy).unwrap_err(),
        ImageError::InvalidSignature
    );

    // Wrong architecture fails selection for the host with a specific error.
    let verified = parse_verified_manifest(&manifest_json_bytes, &trusted, &policy).unwrap();
    let host = native_host_architecture().unwrap();
    let mismatched = Architecture::ALL
        .into_iter()
        .find(|architecture| *architecture != host)
        .unwrap();
    assert_eq!(
        verified.select_for_host(mismatched).unwrap_err(),
        ImageError::WrongArchitecture {
            requested: mismatched,
            host,
        }
    );

    let requests = Arc::new(AtomicUsize::new(0));
    let requests_server = requests.clone();
    let server_image = image.clone();
    let server = LocalServer::start(move |request, mut stream| {
        requests_server.fetch_add(1, Ordering::SeqCst);
        serve_ranged(&request, &mut stream, &server_image);
    });
    let wrong_base = verified.select_image(mismatched).unwrap();
    let mut enforce_options = default_options();
    enforce_options.require_host_architecture = true;
    assert_eq!(
        cache
            .install(
                &wrong_base,
                &server.transport(),
                &FixedSpace::new(u64::MAX),
                &enforce_options,
                &CancelToken::new(),
            )
            .unwrap_err(),
        ImageError::WrongArchitecture {
            requested: mismatched,
            host,
        }
    );
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    assert_eq!(fs::read_dir(cache.base_dir()).unwrap().count(), 0);
    assert_eq!(fs::read_dir(cache.staging_dir()).unwrap().count(), 0);
    assert!(cache.registry().unwrap().installed().is_empty());
    assert!(!cache.registry_path().exists());

    // The matching host architecture is accepted with enforcement enabled.
    let host_base = verified.select_image(host).unwrap();
    let outcome = cache
        .install(
            &host_base,
            &server.transport(),
            &FixedSpace::new(u64::MAX),
            &enforce_options,
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(&outcome.path).unwrap(), image);
}
