mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::*;
use omsubsys_vm_contract::Architecture;
use omsubsys_vm_image::{
    CancelToken, ImageError, MAX_MANIFEST_BYTES, ManifestPolicy, RetryPolicy,
    fetch_verified_manifest, native_host_architecture, parse_verified_manifest,
    select_image_for_host,
};

fn fast_retry(max_attempts: u32) -> RetryPolicy {
    RetryPolicy {
        max_attempts,
        initial_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(5),
    }
}

#[test]
fn fixture_signed_manifest_verifies_and_selects_matching_architecture() {
    let trusted = fixture_trusted_keys();
    let verified = parse_verified_manifest(
        include_bytes!("../../omsubsys-vm-contract/fixtures/manifest/signed.json"),
        &trusted,
        &ManifestPolicy::default(),
    )
    .unwrap();
    assert_eq!(verified.image_version(), "2026.12.0");
    assert_eq!(verified.signing_key_id(), "fixture-test-only-manifest-key");

    let x86 = verified.select_image(Architecture::X86_64).unwrap();
    let arm = verified.select_image(Architecture::Aarch64).unwrap();
    assert_eq!(x86.architecture, Architecture::X86_64);
    assert_eq!(arm.architecture, Architecture::Aarch64);
    assert_eq!(x86.size_bytes, 4_294_967_296);
    assert_eq!(arm.size_bytes, 3_758_096_384);
    assert!(x86.download_url.ends_with("omarchy-2026.12.0-x86_64.vhdx"));
    assert!(arm.download_url.ends_with("omarchy-2026.12.0-aarch64.vhdx"));
    assert_ne!(x86.sha256, arm.sha256);

    let host = native_host_architecture().unwrap();
    assert_eq!(verified.select_host_image().unwrap().architecture, host);
    verified.select_for_host(host).unwrap();
    let mismatched = Architecture::ALL
        .into_iter()
        .find(|architecture| *architecture != host)
        .unwrap();
    assert_eq!(
        verified.select_for_host(mismatched).unwrap_err(),
        ImageError::WrongArchitecture {
            requested: mismatched,
            host
        }
    );
    assert_eq!(
        select_image_for_host(verified.manifest(), mismatched).unwrap_err(),
        ImageError::WrongArchitecture {
            requested: mismatched,
            host
        }
    );
}

#[test]
fn tampered_unknown_key_and_malformed_manifests_report_specific_errors() {
    let trusted = fixture_trusted_keys();
    let policy = ManifestPolicy::default();

    let tampered =
        include_bytes!("../../omsubsys-vm-contract/fixtures/manifest/tampered-image-sha256.json");
    assert_eq!(
        parse_verified_manifest(tampered, &trusted, &policy).unwrap_err(),
        ImageError::InvalidSignature
    );

    let tampered_notes =
        include_bytes!("../../omsubsys-vm-contract/fixtures/manifest/tampered-release-notes.json");
    assert_eq!(
        parse_verified_manifest(tampered_notes, &trusted, &policy).unwrap_err(),
        ImageError::InvalidSignature
    );

    let unknown_key =
        include_bytes!("../../omsubsys-vm-contract/fixtures/manifest/unknown-key.json");
    match parse_verified_manifest(unknown_key, &trusted, &policy).unwrap_err() {
        ImageError::UnknownKey(key_id) => assert!(!key_id.is_empty()),
        other => panic!("expected UnknownKey, got {other:?}"),
    }

    let duplicate =
        include_bytes!("../../omsubsys-vm-contract/fixtures/manifest/duplicate-architecture.json");
    assert!(matches!(
        parse_verified_manifest(duplicate, &trusted, &policy).unwrap_err(),
        ImageError::InvalidManifest(_)
    ));
    let bad_url = include_bytes!("../../omsubsys-vm-contract/fixtures/manifest/bad-url.json");
    assert!(matches!(
        parse_verified_manifest(bad_url, &trusted, &policy).unwrap_err(),
        ImageError::InvalidManifest(_)
    ));
    assert!(matches!(
        parse_verified_manifest(b"not json", &trusted, &policy).unwrap_err(),
        ImageError::InvalidManifest(_)
    ));

    // A manifest signed with a key id that is not in the supplied trust store
    // fails closed as UnknownKey.
    let own = manifest_json(
        "2026.12.0",
        1024,
        &"a".repeat(64),
        "https://images.omsubsys.example",
    );
    match parse_verified_manifest(&own, &trusted, &policy).unwrap_err() {
        ImageError::UnknownKey(key_id) => assert_eq!(key_id, TEST_KEY_ID),
        other => panic!("expected UnknownKey, got {other:?}"),
    }
}

#[test]
fn manifest_policy_enforces_anti_rollback_revocation_and_size_cap() {
    let trusted = test_trusted_keys();
    let sha = sha256_hex(b"image bytes");
    let json = manifest_json("2026.12.0", 4096, &sha, "https://images.omsubsys.example");

    let strict_min = ManifestPolicy {
        minimum_image_version: Some("2027.1.0".into()),
        ..ManifestPolicy::default()
    };
    assert!(matches!(
        parse_verified_manifest(&json, &trusted, &strict_min).unwrap_err(),
        ImageError::ManifestPolicyViolation(_)
    ));

    let allowed_min = ManifestPolicy {
        minimum_image_version: Some("2026.12.0".into()),
        ..ManifestPolicy::default()
    };
    parse_verified_manifest(&json, &trusted, &allowed_min).unwrap();

    let revoked_version = ManifestPolicy {
        revoked_image_versions: vec!["2026.12.0".into()],
        ..ManifestPolicy::default()
    };
    assert!(matches!(
        parse_verified_manifest(&json, &trusted, &revoked_version).unwrap_err(),
        ImageError::ManifestPolicyViolation(_)
    ));

    let revoked_hash = ManifestPolicy {
        revoked_sha256: vec![sha],
        ..ManifestPolicy::default()
    };
    assert!(matches!(
        parse_verified_manifest(&json, &trusted, &revoked_hash).unwrap_err(),
        ImageError::ManifestPolicyViolation(_)
    ));

    let too_small = ManifestPolicy {
        max_image_bytes: Some(1024),
        ..ManifestPolicy::default()
    };
    assert!(matches!(
        parse_verified_manifest(&json, &trusted, &too_small).unwrap_err(),
        ImageError::ManifestPolicyViolation(_)
    ));
}

#[test]
fn fetch_manifest_retries_transient_status_and_validates_signature() {
    let trusted = test_trusted_keys();
    let policy = ManifestPolicy::default();
    let json = manifest_json(
        "2026.12.0",
        2048,
        &"b".repeat(64),
        "https://images.omsubsys.example",
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_server = calls.clone();
    let body = json.clone();
    let server = LocalServer::start(move |_request, mut stream| {
        let call = calls_server.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            write_head(&mut stream, 503, Some(0), None);
        } else {
            serve_full(&mut stream, &body);
        }
    });
    let verified = fetch_verified_manifest(
        &server.transport(),
        "https://images.example/manifest.json",
        &trusted,
        &policy,
        &fast_retry(3),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(verified.image_version(), "2026.12.0");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Non-transient status is reported without retry.
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_server = calls.clone();
    let server = LocalServer::start(move |_request, mut stream| {
        calls_server.fetch_add(1, Ordering::SeqCst);
        write_head(&mut stream, 404, Some(0), None);
    });
    let error = fetch_verified_manifest(
        &server.transport(),
        "https://images.example/manifest.json",
        &trusted,
        &policy,
        &fast_retry(3),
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

    // Persistent transient failure exhausts retries.
    let server = LocalServer::start(|_request, mut stream| {
        write_head(&mut stream, 500, Some(0), None);
    });
    let error = fetch_verified_manifest(
        &server.transport(),
        "https://images.example/manifest.json",
        &trusted,
        &policy,
        &fast_retry(3),
        &CancelToken::new(),
    )
    .unwrap_err();
    match error {
        ImageError::RetryExhausted { attempts, last } => {
            assert_eq!(attempts, 3);
            assert!(last.contains("500"), "{last}");
        }
        other => panic!("expected RetryExhausted, got {other:?}"),
    }

    // Tampered bytes served over the transport fail signature verification.
    let tampered =
        include_bytes!("../../omsubsys-vm-contract/fixtures/manifest/tampered-image-sha256.json")
            .to_vec();
    let server = LocalServer::start(move |_request, mut stream| {
        serve_full(&mut stream, &tampered);
    });
    let error = fetch_verified_manifest(
        &server.transport(),
        "https://images.example/manifest.json",
        &fixture_trusted_keys(),
        &policy,
        &fast_retry(1),
        &CancelToken::new(),
    )
    .unwrap_err();
    assert_eq!(error, ImageError::InvalidSignature);
}

#[test]
fn fetch_manifest_cancel_and_size_limit_are_enforced() {
    let trusted = test_trusted_keys();
    let policy = ManifestPolicy::default();
    let json = manifest_json(
        "2026.12.0",
        2048,
        &"c".repeat(64),
        "https://images.omsubsys.example",
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_server = calls.clone();
    let body = json.clone();
    let server = LocalServer::start(move |_request, mut stream| {
        calls_server.fetch_add(1, Ordering::SeqCst);
        serve_full(&mut stream, &body);
    });
    let cancel = CancelToken::new();
    cancel.cancel();
    let error = fetch_verified_manifest(
        &server.transport(),
        "https://images.example/manifest.json",
        &trusted,
        &policy,
        &fast_retry(3),
        &cancel,
    )
    .unwrap_err();
    assert_eq!(error, ImageError::Cancelled);
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let oversized = vec![b' '; MAX_MANIFEST_BYTES + 1];
    let server = LocalServer::start(move |_request, mut stream| {
        serve_full(&mut stream, &oversized);
    });
    let error = fetch_verified_manifest(
        &server.transport(),
        "https://images.example/manifest.json",
        &trusted,
        &policy,
        &fast_retry(1),
        &CancelToken::new(),
    )
    .unwrap_err();
    assert!(matches!(error, ImageError::InvalidManifest(_)));
}
