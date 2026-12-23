use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use omsubsys_vm_contract::disk::{BaseImageRef, DifferencingDiskSpec};
use omsubsys_vm_contract::manifest::{
    Architecture, ArchitectureImage, CompatibilityRequirements, Compositor, Firmware,
    MAX_IMAGE_SIZE_BYTES, Manifest, SessionMode, SessionRequirements, SignedManifest,
    TrustedKeyEntry, TrustedKeysFile,
};
use omsubsys_vm_contract::seed::FirstBootSeed;
use omsubsys_vm_contract::signal::{
    COMPLETION_SIGNAL_PATH, ERROR_SIGNAL_PATH, SeedSignal, parse_seed_signal, parse_seed_signal_for,
};
use omsubsys_vm_contract::{
    ContractError, HostKeyPin, SigningKey, TrustedKeys, WindowsEdition, canonical_manifest_bytes,
    encode_ssh_ed25519_public_key, known_hosts_line_for_seed, parse_and_verify_manifest,
    parse_ssh_ed25519_public_key, sign_manifest, verifying_key_hex,
};

const TRUSTED_KEYS: &[u8] = include_bytes!("../fixtures/manifest/trusted-keys.json");
const SIGNED_MANIFEST: &[u8] = include_bytes!("../fixtures/manifest/signed.json");
const SEED_FIXTURE: &[u8] = include_bytes!("../fixtures/seed/seed.json");
const COMPLETE_SIGNAL: &[u8] = include_bytes!("../fixtures/signal/complete.json");
const ERROR_SIGNAL: &[u8] = include_bytes!("../fixtures/signal/error.json");
const DISK_FIXTURE: &[u8] = include_bytes!("../fixtures/disk/differencing-disk.json");

const FIXTURE_KEY_ID: &str = "fixture-test-only-manifest-key";

fn trusted() -> TrustedKeys {
    TrustedKeys::from_json(TRUSTED_KEYS).expect("fixture trusted keys parse")
}

fn fixture_manifest() -> Manifest {
    parse_and_verify_manifest(SIGNED_MANIFEST, &trusted()).expect("fixture manifest verifies")
}

fn fixture_seed() -> FirstBootSeed {
    FirstBootSeed::parse(SEED_FIXTURE).expect("fixture seed parses and validates")
}

fn fixture_path(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(relative)
}

#[test]
fn valid_signed_manifest_verifies_with_architecture_specific_fields() {
    let keys = trusted();
    assert_eq!(keys.key_ids().collect::<Vec<_>>(), vec![FIXTURE_KEY_ID]);
    let signed = SignedManifest::parse(SIGNED_MANIFEST).expect("parse");
    signed.verify(&keys).expect("verifies fixture signature");
    let manifest = parse_and_verify_manifest(SIGNED_MANIFEST, &keys).expect("verified");

    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.image_version, "2026.12.0");
    assert!(manifest.release_notes.contains("Generation-2 UEFI"));
    let mut architectures = manifest.architectures.keys().collect::<Vec<_>>();
    architectures.sort();
    assert_eq!(
        architectures,
        vec![Architecture::X86_64, Architecture::Aarch64]
    );

    let x86 = manifest.image_for(Architecture::X86_64).unwrap();
    let arm = manifest.image_for(Architecture::Aarch64).unwrap();
    assert_ne!(x86.download_url, arm.download_url);
    assert_ne!(x86.size_bytes, arm.size_bytes);
    assert_ne!(x86.sha256, arm.sha256);
    assert!(x86.download_url.contains("x86_64"));
    assert!(arm.download_url.contains("aarch64"));
    assert_eq!(x86.sha256.len(), 64);
    assert_eq!(arm.sha256.len(), 64);
    assert!(x86.size_bytes > 0 && arm.size_bytes > 0);

    for image in [x86, arm] {
        let compat = &image.compatibility;
        assert_eq!(compat.hyperv_generation, 2);
        assert_eq!(compat.firmware, Firmware::Uefi);
        assert_eq!(compat.min_windows_build, 22631);
        assert_eq!(
            compat.windows_editions,
            vec![
                WindowsEdition::Professional,
                WindowsEdition::Enterprise,
                WindowsEdition::Education
            ]
        );
        assert!(compat.integration_services);
        assert_eq!(compat.session.mode, SessionMode::Headless);
        assert_eq!(compat.session.compositor, Compositor::Hyprland);
        assert!(compat.session.xwayland);
        assert!(compat.session.software_rendering);
    }

    let (host_arch, host_image) = manifest.image_for_host().unwrap();
    assert_eq!(host_arch, Architecture::host().unwrap());
    assert_eq!(host_image, manifest.image_for(host_arch).unwrap());
}

#[test]
fn fixture_manifest_was_signed_with_documented_fixture_only_key() {
    // The seed 0x11 repeated 32 times is a fixed test-only key. It is not a
    // production trust anchor and must never be shipped as trusted config.
    let signing_key = SigningKey::from_bytes(&[0x11; 32]);
    assert_eq!(
        verifying_key_hex(&signing_key),
        "d04ab232742bb4ab3a1368bd4615e4e6d0224ab71a016baf8520a332c9778737"
    );
    let signed = SignedManifest::parse(SIGNED_MANIFEST).unwrap();
    let resigned = sign_manifest(&signed.manifest, FIXTURE_KEY_ID, &signing_key).unwrap();
    assert_eq!(resigned, signed, "fixture signature must be reproducible");
    assert_eq!(
        signed.signature.key_id, FIXTURE_KEY_ID,
        "fixture key id must stay clearly test-only"
    );
}

#[test]
fn canonical_bytes_are_sorted_compact_and_independent_of_json_formatting() {
    let manifest = fixture_manifest();
    let canonical = canonical_manifest_bytes(&manifest).unwrap();
    let text = String::from_utf8(canonical.clone()).unwrap();
    assert!(!text.contains('\n'));
    assert!(text.starts_with(r#"{"architectures":"#));
    assert!(text.contains(r#","image_version":"2026.12.0","release_notes":"#));
    assert!(text.ends_with(r#"","schema_version":1}"#));

    // Re-indent and reorder the envelope's manifest object keys in the input
    // JSON; the canonical signing payload must stay byte-identical.
    let mut envelope: serde_json::Value = serde_json::from_slice(SIGNED_MANIFEST).unwrap();
    let manifest_value = envelope.get_mut("manifest").unwrap();
    let mut reordered = serde_json::Map::new();
    let object = manifest_value.as_object().unwrap().clone();
    for key in [
        "schema_version",
        "release_notes",
        "architectures",
        "image_version",
    ] {
        reordered.insert(key.to_owned(), object.get(key).unwrap().clone());
    }
    *manifest_value = serde_json::Value::Object(reordered);
    let reformatted = serde_json::to_vec_pretty(&envelope).unwrap();
    let reformatted_manifest =
        parse_and_verify_manifest(&reformatted, &trusted()).expect("reformatted envelope verifies");
    assert_eq!(
        canonical_manifest_bytes(&reformatted_manifest).unwrap(),
        canonical
    );
}

#[test]
fn rejects_tampered_malformed_and_untrusted_manifest_fixtures() {
    let keys = trusted();

    let tampered = fs::read(fixture_path("manifest/tampered-release-notes.json")).unwrap();
    assert_eq!(
        parse_and_verify_manifest(&tampered, &keys),
        Err(ContractError::SignatureVerificationFailed)
    );

    let tampered_hash = fs::read(fixture_path("manifest/tampered-image-sha256.json")).unwrap();
    assert_eq!(
        parse_and_verify_manifest(&tampered_hash, &keys),
        Err(ContractError::SignatureVerificationFailed)
    );

    let unknown_key = fs::read(fixture_path("manifest/unknown-key.json")).unwrap();
    assert_eq!(
        parse_and_verify_manifest(&unknown_key, &keys),
        Err(ContractError::UnknownSigningKey(
            "retired-untrusted-key".into()
        ))
    );

    let duplicate = fs::read(fixture_path("manifest/duplicate-architecture.json")).unwrap();
    match parse_and_verify_manifest(&duplicate, &keys) {
        Err(ContractError::MalformedJson(message)) => {
            assert!(
                message.contains("duplicate architecture key `x86_64`"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected duplicate architecture parse error, got {other:?}"),
    }

    let missing = fs::read(fixture_path("manifest/missing-architecture.json")).unwrap();
    assert_eq!(
        parse_and_verify_manifest(&missing, &keys),
        Err(ContractError::MissingArchitecture("aarch64".into()))
    );

    let unknown_architecture =
        fs::read(fixture_path("manifest/unknown-architecture.json")).unwrap();
    match parse_and_verify_manifest(&unknown_architecture, &keys) {
        Err(ContractError::MalformedJson(message)) => {
            assert!(
                message.contains("unknown variant") && message.contains("arm64"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected unknown architecture parse error, got {other:?}"),
    }

    let duplicate_envelope =
        fs::read(fixture_path("manifest/duplicate-envelope-field.json")).unwrap();
    match parse_and_verify_manifest(&duplicate_envelope, &keys) {
        Err(ContractError::MalformedJson(message)) => {
            assert!(
                message.contains("duplicate field") && message.contains("signature"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected duplicate envelope field parse error, got {other:?}"),
    }

    let bad_url = fs::read(fixture_path("manifest/bad-url.json")).unwrap();
    assert!(matches!(
        parse_and_verify_manifest(&bad_url, &keys),
        Err(ContractError::InvalidDownloadUrl(_))
    ));

    let bad_sha = fs::read(fixture_path("manifest/bad-sha256.json")).unwrap();
    assert!(matches!(
        parse_and_verify_manifest(&bad_sha, &keys),
        Err(ContractError::InvalidSha256(_))
    ));

    let compat = fs::read(fixture_path("manifest/compatibility-violation.json")).unwrap();
    assert!(matches!(
        parse_and_verify_manifest(&compat, &keys),
        Err(ContractError::InvalidCompatibility(_))
    ));

    let overflow = fs::read(fixture_path("manifest/size-overflow.json")).unwrap();
    assert!(matches!(
        parse_and_verify_manifest(&overflow, &keys),
        Err(ContractError::MalformedJson(_))
    ));
}

#[test]
fn rejects_wrong_architecture_and_size_limits() {
    let keys = trusted();
    let missing = fs::read(fixture_path("manifest/missing-architecture.json")).unwrap();
    let unverified = SignedManifest::parse(&missing).expect("parses before validation");
    assert_eq!(
        unverified
            .manifest
            .image_for(Architecture::Aarch64)
            .unwrap_err(),
        ContractError::MissingArchitecture("aarch64".into())
    );
    assert!(matches!(
        unverified.verify(&keys),
        Err(ContractError::MissingArchitecture(_))
    ));

    let mut manifest = fixture_manifest();
    let image = manifest
        .architectures
        .get(Architecture::X86_64)
        .unwrap()
        .clone();
    let mut zero = image.clone();
    zero.size_bytes = 0;
    assert!(matches!(
        zero.validate(Architecture::X86_64),
        Err(ContractError::InvalidImageSize(_))
    ));
    let mut huge = image.clone();
    huge.size_bytes = MAX_IMAGE_SIZE_BYTES + 1;
    assert!(matches!(
        huge.validate(Architecture::X86_64),
        Err(ContractError::InvalidImageSize(_))
    ));

    // Programmatic duplicate architecture insertion is rejected.
    assert!(matches!(
        manifest
            .architectures
            .insert(Architecture::X86_64, image.clone()),
        Err(ContractError::DuplicateArchitecture(_))
    ));

    let mut bad_sig = SignedManifest::parse(SIGNED_MANIFEST).unwrap();
    bad_sig.signature.signature_hex = "00".into();
    assert!(matches!(
        bad_sig.verify(&keys),
        Err(ContractError::InvalidField {
            field: "signature.signature_hex",
            ..
        })
    ));
}

#[test]
fn trusted_key_store_rejects_bad_schema_duplicates_and_weak_keys() {
    let fixture: TrustedKeysFile = serde_json::from_slice(TRUSTED_KEYS).unwrap();
    let entry = fixture.keys[0].clone();
    assert_eq!(
        entry.algorithm,
        omsubsys_vm_contract::SignatureAlgorithm::Ed25519
    );

    let wrong_schema = serde_json::json!({
        "schema_version": 2,
        "keys": [entry]
    });
    assert!(matches!(
        TrustedKeys::from_json(&serde_json::to_vec(&wrong_schema).unwrap()),
        Err(ContractError::UnsupportedSchemaVersion { found: 2, .. })
    ));

    let duplicate = TrustedKeysFile {
        schema_version: 1,
        keys: vec![entry.clone(), entry.clone()],
    };
    assert!(matches!(
        TrustedKeys::from_json(&serde_json::to_vec(&duplicate).unwrap()),
        Err(ContractError::InvalidTrustedKey(_))
    ));

    let mut keys = TrustedKeys::new();
    keys.insert(&entry.key_id, &entry.public_key_hex).unwrap();
    assert!(keys.contains(&entry.key_id));
    assert!(keys.insert(&entry.key_id, &entry.public_key_hex).is_err());
    assert!(keys.insert("another-key", &"0".repeat(64)).is_err());
    assert!(keys.insert("short-key", "abcd").is_err());

    let bad_hex = TrustedKeyEntry {
        key_id: "uppercase-key".into(),
        algorithm: omsubsys_vm_contract::SignatureAlgorithm::Ed25519,
        public_key_hex: entry.public_key_hex.to_uppercase(),
    };
    assert!(matches!(
        TrustedKeys::from_json(
            &serde_json::to_vec(&TrustedKeysFile {
                schema_version: 1,
                keys: vec![bad_hex],
            })
            .unwrap()
        ),
        Err(ContractError::InvalidTrustedKey(_))
    ));
}

#[test]
fn valid_seed_fixture_has_required_contents_and_security_settings() {
    let seed = fixture_seed();
    assert_eq!(seed.schema_version, 1);
    assert_eq!(seed.provisioning_id, "3f0c8a52-9b7e-4c21-8d64-1a2b3c4d5e6f");
    assert_eq!(seed.guest.username, "scott");
    assert_eq!(seed.guest.hostname, "omarchy");
    let client =
        parse_ssh_ed25519_public_key("client", &seed.guest.authorized_ssh_public_key).unwrap();
    assert_eq!(client.comment.as_deref(), Some("omsubsys-fixture-client"));
    assert_eq!(client.canonical_line().split(' ').count(), 2);
    assert!(seed.sudo.password_hash.starts_with("$6$rounds="));
    assert!(seed.sshd.enabled);
    assert!(!seed.sshd.password_authentication);
    assert!(!seed.sshd.permit_root_login);
    assert_eq!(
        seed.guest_host_key.private_key_file,
        omsubsys_vm_contract::SEED_HOST_PRIVATE_KEY_FILE
    );
    assert_eq!(
        omsubsys_vm_contract::GUEST_HOST_KEY_PATH,
        "/etc/ssh/ssh_host_ed25519_key"
    );
    assert_eq!(omsubsys_vm_contract::SEED_MANIFEST_FILE, "seed.json");
    assert_eq!(
        COMPLETION_SIGNAL_PATH,
        "/var/lib/omsubsys/first-boot/complete.json"
    );
    assert_eq!(ERROR_SIGNAL_PATH, "/var/lib/omsubsys/first-boot/error.json");

    // Round-trip through JSON stays valid.
    let json = seed.to_json_pretty().unwrap();
    assert_eq!(FirstBootSeed::parse(json.as_bytes()).unwrap(), seed);
}

#[test]
fn rejects_invalid_seed_fixtures_and_mutations() {
    let cases = [
        (
            "seed/invalid-password-authentication.json",
            "sshd.password_authentication",
        ),
        ("seed/invalid-sshd-disabled.json", "sshd.enabled"),
        (
            "seed/invalid-private-key-path.json",
            "guest_host_key.private_key_file",
        ),
    ];
    for (path, field) in cases {
        let json = fs::read(fixture_path(path)).unwrap();
        match FirstBootSeed::parse(&json) {
            Err(ContractError::InvalidField { field: found, .. }) => {
                assert_eq!(found, field, "unexpected field for {path}");
            }
            other => panic!("expected invalid field `{field}` for {path}, got {other:?}"),
        }
    }

    let plaintext = fs::read(fixture_path("seed/invalid-plaintext-sudo.json")).unwrap();
    assert!(matches!(
        FirstBootSeed::parse(&plaintext),
        Err(ContractError::MalformedJson(_))
    ));

    let bad_id = fs::read(fixture_path("seed/invalid-provisioning-id.json")).unwrap();
    assert!(matches!(
        FirstBootSeed::parse(&bad_id),
        Err(ContractError::InvalidProvisioningId(_))
    ));

    let seed = fixture_seed();
    let mut mutated = seed.clone();
    mutated.guest.username = "root".into();
    assert!(matches!(
        mutated.validate(),
        Err(ContractError::InvalidField {
            field: "guest.username",
            ..
        })
    ));

    let mut mutated = seed.clone();
    mutated.guest.hostname = "-bad".into();
    assert!(mutated.validate().is_err());

    let mut mutated = seed.clone();
    mutated.guest.authorized_ssh_public_key = "ssh-rsa AAAA".into();
    assert!(matches!(
        mutated.validate(),
        Err(ContractError::InvalidSshKey { .. })
    ));

    let mut mutated = seed.clone();
    mutated.guest_host_key.public_key = "ssh-ed25519 not-base64".into();
    assert!(matches!(
        mutated.validate(),
        Err(ContractError::InvalidSshKey { .. })
    ));

    let mut mutated = seed.clone();
    mutated.sudo.password_hash = "plaintext-password".into();
    assert!(matches!(
        mutated.validate(),
        Err(ContractError::InvalidField {
            field: "sudo.password_hash",
            ..
        })
    ));

    let mut mutated = seed.clone();
    mutated.schema_version = 2;
    assert!(matches!(
        mutated.validate(),
        Err(ContractError::UnsupportedSchemaVersion { found: 2, .. })
    ));

    let mut mutated = seed;
    mutated.provisioning_id = mutated.provisioning_id.to_uppercase();
    assert!(matches!(
        mutated.validate(),
        Err(ContractError::InvalidProvisioningId(_))
    ));
}

#[test]
fn host_pins_windows_generated_guest_host_key_from_seed() {
    let seed = fixture_seed();
    let pin = HostKeyPin::from_seed(&seed, "127.0.0.1", 2222).expect("pins seed host key");
    assert_eq!(pin.host_pattern, "[127.0.0.1]:2222");
    assert!(pin.fingerprint_sha256.starts_with("SHA256:"));
    assert!(pin.public_key_base64.starts_with("AAAAC3NzaC1lZDI1NTE5"));
    let line = pin.known_hosts_line();
    assert_eq!(
        line,
        format!("[127.0.0.1]:2222 ssh-ed25519 {}", pin.public_key_base64)
    );
    assert!(!line.contains("omsubsys-fixture-guest-host"));
    assert!(!line.contains('\n'));
    assert_eq!(
        line,
        known_hosts_line_for_seed(&seed, "127.0.0.1", 2222).unwrap()
    );
    assert_eq!(pin.known_hosts_file(), format!("{line}\n"));

    let default_port = HostKeyPin::from_seed(&seed, "127.0.0.1", 22).unwrap();
    assert_eq!(default_port.host_pattern, "127.0.0.1");
    assert_eq!(
        default_port.known_hosts_line(),
        format!("127.0.0.1 ssh-ed25519 {}", pin.public_key_base64)
    );
    let ipv6 = HostKeyPin::from_seed(&seed, "::1", 2222).unwrap();
    assert_eq!(ipv6.host_pattern, "[::1]:2222");

    // The fixture's host public key was generated from the documented
    // fixture seed and matches the seed's public line.
    let host_signing = SigningKey::from_bytes(&[0x33; 32]);
    let regenerated = encode_ssh_ed25519_public_key(
        &host_signing.verifying_key(),
        Some("omsubsys-fixture-guest-host"),
    )
    .unwrap();
    assert_eq!(seed.guest_host_key.public_key, regenerated);
    let regenerated_pin =
        HostKeyPin::from_public_key_line("127.0.0.1", 2222, &regenerated).unwrap();
    assert_eq!(regenerated_pin, pin);

    // Pin builder rejects wildcard/bad hosts and bad keys.
    assert!(HostKeyPin::from_seed(&seed, "*.example.test", 2222).is_err());
    assert!(HostKeyPin::from_seed(&seed, "[127.0.0.1]", 2222).is_err());
    assert!(HostKeyPin::from_public_key_line("127.0.0.1", 2222, "ssh-rsa AAAA").is_err());
}

#[test]
fn openssh_accepts_pinned_known_hosts_entry_with_matching_fingerprint() {
    let seed = fixture_seed();
    let pin = HostKeyPin::from_seed(&seed, "127.0.0.1", 2222).unwrap();
    let temp_dir = unique_temp_dir("known-hosts-pin");
    fs::create_dir_all(&temp_dir).unwrap();
    let known_hosts = temp_dir.join("known_hosts");
    fs::write(&known_hosts, pin.known_hosts_file()).unwrap();
    let target = "[127.0.0.1]:2222";

    let fingerprint = Command::new("ssh-keygen")
        .args(["-lf"])
        .arg(&known_hosts)
        .output();
    let fingerprint = match fingerprint {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let _ = fs::remove_dir_all(&temp_dir);
            return;
        }
        Err(error) => panic!("failed to run ssh-keygen: {error}"),
    };
    assert!(
        fingerprint.status.success(),
        "ssh-keygen -lf rejected known_hosts: {}",
        String::from_utf8_lossy(&fingerprint.stderr)
    );
    let fingerprint_stdout = String::from_utf8_lossy(&fingerprint.stdout);
    assert!(
        fingerprint_stdout.contains(&pin.fingerprint_sha256),
        "OpenSSH fingerprint {fingerprint_stdout:?} did not match {}",
        pin.fingerprint_sha256
    );
    assert!(fingerprint_stdout.contains("(ED25519)"));

    let lookup = Command::new("ssh-keygen")
        .args(["-F", target, "-f"])
        .arg(&known_hosts)
        .output()
        .expect("run ssh-keygen -F");
    assert!(
        lookup.status.success(),
        "ssh-keygen -F did not find pinned entry: {}",
        String::from_utf8_lossy(&lookup.stderr)
    );
    let lookup_stdout = String::from_utf8_lossy(&lookup.stdout);
    assert!(lookup_stdout.contains(target));
    assert!(lookup_stdout.contains(&pin.public_key_base64));

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn signals_validate_against_seed_and_provisioning_id() {
    let seed = fixture_seed();

    let complete = parse_seed_signal(COMPLETE_SIGNAL).expect("complete signal parses");
    match &complete {
        SeedSignal::Complete(signal) => {
            signal.validate_against_seed(&seed).unwrap();
        }
        other => panic!("expected complete signal, got {other:?}"),
    }
    assert_eq!(complete.provisioning_id(), seed.provisioning_id);
    assert!(matches!(
        parse_seed_signal_for(COMPLETE_SIGNAL, &seed.provisioning_id).unwrap(),
        SeedSignal::Complete(_)
    ));
    assert_eq!(
        parse_seed_signal_for(COMPLETE_SIGNAL, "8a3f0c52-9b7e-4c21-8d64-1a2b3c4d5e6f"),
        Err(ContractError::InvalidSignal(
            "signal provisioning_id `3f0c8a52-9b7e-4c21-8d64-1a2b3c4d5e6f` does not match expected `8a3f0c52-9b7e-4c21-8d64-1a2b3c4d5e6f`"
                .into()
        ))
    );

    let error = parse_seed_signal(ERROR_SIGNAL).expect("error signal parses");
    let SeedSignal::Error(error_signal) = &error else {
        panic!("expected error signal");
    };
    assert_eq!(error_signal.stage, "import-host-key");
    assert_eq!(error_signal.code, "host-key-import-failed");
    assert_eq!(
        parse_seed_signal_for(ERROR_SIGNAL, &seed.provisioning_id).unwrap(),
        error
    );

    let wrong_id = fs::read(fixture_path("signal/error-wrong-provisioning-id.json")).unwrap();
    parse_seed_signal(&wrong_id).expect("standalone signal is well formed");
    assert!(matches!(
        parse_seed_signal_for(&wrong_id, &seed.provisioning_id),
        Err(ContractError::InvalidSignal(_))
    ));

    // Completion fingerprint must match the seed's pinned host key.
    let other_key =
        encode_ssh_ed25519_public_key(&SigningKey::from_bytes(&[0x44; 32]).verifying_key(), None)
            .unwrap();
    let other_fingerprint = parse_ssh_ed25519_public_key("other", &other_key)
        .unwrap()
        .fingerprint_sha256;
    let mut tampered: serde_json::Value = serde_json::from_slice(COMPLETE_SIGNAL).unwrap();
    assert_ne!(
        tampered["ssh_host_key_fingerprint_sha256"],
        other_fingerprint.as_str()
    );
    tampered["ssh_host_key_fingerprint_sha256"] = other_fingerprint.into();
    let tampered_bytes = serde_json::to_vec(&tampered).unwrap();
    let SeedSignal::Complete(signal) = parse_seed_signal(&tampered_bytes).unwrap() else {
        panic!("expected complete signal");
    };
    assert!(matches!(
        signal.validate_against_seed(&seed),
        Err(ContractError::InvalidSignal(_))
    ));

    // Unknown status and extra fields are rejected.
    assert!(matches!(
        parse_seed_signal(br#"{"status":"pending"}"#),
        Err(ContractError::InvalidSignal(_))
    ));
    let mut extra: serde_json::Value = serde_json::from_slice(ERROR_SIGNAL).unwrap();
    extra["extra"] = true.into();
    assert!(matches!(
        parse_seed_signal(&serde_json::to_vec(&extra).unwrap()),
        Err(ContractError::InvalidSignal(_))
    ));

    // A wrong provisioning-id format is rejected by parse_seed_signal_for.
    assert!(matches!(
        parse_seed_signal_for(ERROR_SIGNAL, "not-a-uuid"),
        Err(ContractError::InvalidProvisioningId(_))
    ));
}

#[test]
fn disk_fixture_pins_immutable_base_and_per_vm_differencing_disk() {
    let manifest = fixture_manifest();
    let base = BaseImageRef::from_manifest(&manifest, Architecture::X86_64).unwrap();
    base.validate().unwrap();
    assert_eq!(base.image_version, manifest.image_version);
    assert_eq!(base.architecture, Architecture::X86_64);
    assert_eq!(base.sha256.len(), 64);
    assert_eq!(base.file_name().unwrap(), format!("{}.vhdx", base.sha256));

    let spec: DifferencingDiskSpec = serde_json::from_slice(DISK_FIXTURE).unwrap();
    spec.validate_against(&base).unwrap();
    assert!(spec.parent_path.ends_with(&base.file_name().unwrap()));
    assert_ne!(spec.parent_path, spec.child_path);
    assert_eq!(spec.parent_sha256, base.sha256);
    assert_eq!(spec.parent_size_bytes, base.size_bytes);

    let mut wrong_base = base.clone();
    wrong_base.sha256 = "f".repeat(64);
    assert!(matches!(
        spec.validate_against(&wrong_base),
        Err(ContractError::InvalidDiskSpec(_))
    ));

    let mut child_as_base = spec.clone();
    child_as_base.child_path = child_as_base.parent_path.clone();
    assert!(matches!(
        child_as_base.validate_against(&base),
        Err(ContractError::InvalidDiskSpec(_))
    ));

    let mut custom = manifest;
    custom.architectures = omsubsys_vm_contract::ArchitectureImages::new();
    custom
        .architectures
        .insert(
            Architecture::X86_64,
            ArchitectureImage {
                download_url: "https://images.omsubsys.example/omarchy-2026.12.0-x86_64.vhdx"
                    .into(),
                size_bytes: 4_294_967_296,
                sha256: "a".repeat(64),
                compatibility: CompatibilityRequirements {
                    hyperv_generation: 2,
                    firmware: Firmware::Uefi,
                    min_windows_build: 22631,
                    windows_editions: vec![WindowsEdition::Professional],
                    integration_services: true,
                    session: SessionRequirements {
                        mode: SessionMode::Headless,
                        compositor: Compositor::Hyprland,
                        xwayland: true,
                        software_rendering: true,
                    },
                },
            },
        )
        .unwrap();
    assert_eq!(
        BaseImageRef::from_manifest(&custom, Architecture::Aarch64).unwrap_err(),
        ContractError::MissingArchitecture("aarch64".into())
    );
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "omsubsys-vm-contract-{prefix}-{}-{}-{nanos}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}
