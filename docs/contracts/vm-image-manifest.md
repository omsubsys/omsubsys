# VM image manifest and disk contract

This contract is the stable boundary between the Windows client / Hyper-V
backend and the Omarchy guest image. It is implemented in
`crates/omsubsys-vm-contract` and is intended for reuse by image delivery
(OMS-22), the Hyper-V backend (OMS-23) and first-boot seeding (OMS-24).

Related documents:

* [First-boot seed contract](first-boot-seed.md)
* [Credential handling and security review](../security-review-vm-contract.md)
* [Crate README](../../crates/omsubsys-vm-contract/README.md)

## Signed manifest envelope

A manifest file is a JSON object with exactly two fields and no unknown
fields:

```json
{
  "manifest": { "...": "signed document" },
  "signature": {
    "algorithm": "ed25519",
    "key_id": "release-key-2026",
    "signature_hex": "<128 lowercase hex characters>"
  }
}
```

`manifest` is the signed document. `signature.signature_hex` is the 64-byte
Ed25519 signature over the exact canonical bytes of `manifest` (see
[Canonical serialization and signature](#canonical-serialization-and-signature)).
`signature.algorithm` is `ed25519` (schema version 1 defines no other
algorithm). `key_id` is 1–64 ASCII characters from `[A-Za-z0-9._-]` starting
alphanumeric and selects a key from the host's trusted key set.

### Manifest fields

| Field | Type | Rules |
| --- | --- | --- |
| `schema_version` | integer | Must be `1` (`MANIFEST_SCHEMA_VERSION`). Unknown versions are rejected. |
| `image_version` | string | 1–64 ASCII characters from `[A-Za-z0-9.+_-]`, starting alphanumeric. Identity of the guest image release, e.g. `2026.12.0`. |
| `release_notes` | string | Non-empty, at most 16 KiB, no control characters except newline/tab. Shown to the user/recorded with the release. |
| `architectures` | object | Map keyed by supported architecture, `x86_64` and `aarch64`. Both entries are required; duplicate keys, unknown architecture names and missing entries are rejected. |

### Architecture-specific image entries

Each entry under `architectures` has these fields:

| Field | Type | Rules |
| --- | --- | --- |
| `download_url` | string | `https://` only, ASCII printable, no userinfo, no fragment, no whitespace/backslash, valid DNS/IPv4/bracketed-IPv6 host and optional port (1–65535), non-root path without empty/`.`/`..` segments, optional non-empty query, at most 2048 bytes. |
| `size_bytes` | integer | Positive and at most 512 GiB (`MAX_IMAGE_SIZE_BYTES = 549755813888`). JSON numbers larger than `u64` are rejected during parsing. |
| `sha256` | string | Exactly 64 lowercase hexadecimal characters. SHA-256 of the downloaded VHDX bytes. |
| `compatibility` | object | Host/guest requirements below. |

`x86_64` and `aarch64` carry independent URLs, sizes and hashes so one signed
manifest covers both Windows host architectures. Callers select the entry with
`manifest.image_for(Architecture::X86_64 | Architecture::Aarch64)` or
`manifest.image_for_host()`; requesting an architecture not present in the
manifest returns `MissingArchitecture`.

### Compatibility requirements

`compatibility` is required on every architecture entry:

| Field | Required value / rule |
| --- | --- |
| `hyperv_generation` | Must be `2` (generation-2 Hyper-V VM). |
| `firmware` | Must be `uefi` (generation-2 UEFI boot, no BIOS/legacy boot). |
| `min_windows_build` | Must be at least `19041` (Windows 10 2004 baseline); fixture uses `22631`. Host Windows build must be greater than or equal to this value. |
| `windows_editions` | Non-empty, duplicate-free subset of `professional`, `enterprise`, `education` (Hyper-V capable editions; `home` is not accepted). |
| `integration_services` | Must be `true`. Hyper-V integration services are required in the guest (heartbeat, KVP, graceful shutdown, time sync). |
| `session.mode` | Must be `headless`. |
| `session.compositor` | Must be `hyprland`. |
| `session.xwayland` | Must be `true`. |
| `session.software_rendering` | Must be `true` (software-rendered headless Hyprland/Xwayland guest; no GPU passthrough requirement). |

The Hyper-V backend must reject launching a VM when the host does not meet
these requirements or when the VM is not created as generation 2 with UEFI
firmware and integration services enabled.

## Canonical serialization and signature

Signing and verification never depend on whitespace or JSON key order in the
file. `canonical_manifest_bytes(&manifest)` serializes the typed `manifest`
value to JSON and applies the canonical encoder
(`crates/omsubsys-vm-contract/src/canonical.rs`):

1. UTF-8, compact JSON with no insignificant whitespace.
2. Object keys sorted by Unicode code point (Rust `BTreeMap<String, _>`
   ordering); nested objects are sorted recursively.
3. Arrays keep their order.
4. Strings use standard JSON escaping as emitted by `serde_json`.
5. Numbers use their canonical decimal representation; only integer
   manifest fields exist in schema version 1.

The `signature` envelope is excluded from the payload. Verification:

1. Parse the envelope rejecting unknown fields, duplicate architecture keys and
   out-of-range numbers (`SignedManifest::parse`).
2. Validate every manifest field and compatibility rule (`Manifest::validate`).
3. Validate `key_id` and that `signature_hex` is 128 lowercase hex characters.
4. Look up `key_id` in `TrustedKeys`; an unknown key id fails closed with
   `UnknownSigningKey`.
5. Verify the Ed25519 signature with `verify_strict` over the exact canonical
   manifest bytes; any byte change fails with
   `SignatureVerificationFailed`.

`parse_and_verify_manifest(bytes, &trusted_keys)` performs all steps and
returns the verified `Manifest`. `sign_manifest(&manifest, key_id, &signing_key)`
validates the manifest first and produces the envelope for release tooling.

### Trusted keys

`TrustedKeys` maps `key_id -> Ed25519 public key`:

```json
{
  "schema_version": 1,
  "keys": [
    {
      "key_id": "release-key-2026",
      "algorithm": "ed25519",
      "public_key_hex": "<64 lowercase hex characters>"
    }
  ]
}
```

The store rejects schema versions other than 1, duplicate key ids, malformed
hex/public keys and weak small-order points. `TrustedKeys::from_json` parses
this file; `TrustedKeys::insert` builds a store programmatically.

> **Fixture keys are not production trust anchors.** `fixtures/manifest/trusted-keys.json`
> contains only the public fixture key `fixture-test-only-manifest-key`.
> Production trust stores are shipped/configured by the app release process and
> must never include the fixture key. See
> [fixtures/README.md](../../crates/omsubsys-vm-contract/fixtures/README.md).

## Sample signed manifest

`crates/omsubsys-vm-contract/fixtures/manifest/signed.json` (signed with the
fixture-only test key; pretty-printed here, canonical bytes are compact):

```json
{
  "manifest": {
    "schema_version": 1,
    "image_version": "2026.12.0",
    "release_notes": "Omarchy factory image for omsubsys local VMs.\n\n- Generation-2 UEFI Hyper-V guest with integration services.\n- Headless Hyprland session with Xwayland and software rendering.\n- First-boot seed support for unattended owner provisioning.",
    "architectures": {
      "x86_64": {
        "download_url": "https://images.omsubsys.example/omarchy-2026.12.0-x86_64.vhdx",
        "size_bytes": 4294967296,
        "sha256": "afeb1c1c4ddae889d9c0636a165f82ad333a991ca9872aa7963c8d14add22597",
        "compatibility": {
          "hyperv_generation": 2,
          "firmware": "uefi",
          "min_windows_build": 22631,
          "windows_editions": [
            "professional",
            "enterprise",
            "education"
          ],
          "integration_services": true,
          "session": {
            "mode": "headless",
            "compositor": "hyprland",
            "xwayland": true,
            "software_rendering": true
          }
        }
      },
      "aarch64": {
        "download_url": "https://images.omsubsys.example/omarchy-2026.12.0-aarch64.vhdx",
        "size_bytes": 3758096384,
        "sha256": "0c4f990b437f06986909eb7ce8829feeec334ca22f328bf16b7c91d95d03e9c2",
        "compatibility": {
          "hyperv_generation": 2,
          "firmware": "uefi",
          "min_windows_build": 22631,
          "windows_editions": [
            "professional",
            "enterprise",
            "education"
          ],
          "integration_services": true,
          "session": {
            "mode": "headless",
            "compositor": "hyprland",
            "xwayland": true,
            "software_rendering": true
          }
        }
      }
    }
  },
  "signature": {
    "algorithm": "ed25519",
    "key_id": "fixture-test-only-manifest-key",
    "signature_hex": "3bcbeb8ed764ff4551a76147b0423ea634f2c9a8bbd47e20becfeb2f3fd78d6cf5a06068acb5877e73fa45677374f0602972d611e204c4a70c476561d859f305"
  }
}
```

## Immutable base VHDX and per-VM differencing disk

Delivery (OMS-22) downloads the VHDX for the host architecture, verifies its
exact byte size and SHA-256 from the verified manifest, and stores it once
under a content-addressed immutable name:

```text
<base cache>/base/<sha256>.vhdx
```

`base_image_file_name(sha256)` returns `<sha256>.vhdx`; `BaseImageRef` pins
the base identity (`image_version`, `architecture`, `download_url`,
`size_bytes`, `sha256`) and is built with
`BaseImageRef::from_manifest(&manifest, architecture)`. The base file is
read-only input: it must never be modified, mounted read-write, truncated,
renamed in place or used directly as a VM disk. Re-verify size and SHA-256
before creating a differencing disk.

Each VM gets its own differencing VHDX described by `DifferencingDiskSpec`:

| Field | Rules |
| --- | --- |
| `vm_id` | 1–64 ASCII characters from `[A-Za-z0-9._-]`, starting alphanumeric. |
| `child_path` | Absolute Windows or POSIX path, no `.`/`..` segments, ends in `.vhdx`, must not equal `parent_path`, must not reuse the immutable base file name. |
| `parent_path` | Absolute path whose file name is exactly `<parent_sha256>.vhdx` (e.g. `<cache>/base/<sha256>.vhdx`). |
| `parent_sha256` | Must equal the pinned base `sha256`. |
| `parent_size_bytes` | Must equal the pinned base `size_bytes`. |

`spec.validate_against(&base)` enforces all of the above, including rejecting
a child path equal to the parent (case/separator-insensitive lexical compare)
and rejecting any mismatch with the verified base identity. The Hyper-V
backend creates the child with the base as parent, opens the parent read-only
where the platform allows it, and never writes to the base.

Sample fixture `crates/omsubsys-vm-contract/fixtures/disk/differencing-disk.json`:

```json
{
  "vm_id": "workspace-001",
  "child_path": "C:\\Users\\scott\\AppData\\Local\\omsubsys\\vms\\workspace-001\\disk.vhdx",
  "parent_path": "C:\\Users\\scott\\AppData\\Local\\omsubsys\\base\\afeb1c1c4ddae889d9c0636a165f82ad333a991ca9872aa7963c8d14add22597.vhdx",
  "parent_sha256": "afeb1c1c4ddae889d9c0636a165f82ad333a991ca9872aa7963c8d14add22597",
  "parent_size_bytes": 4294967296
}
```

## Validation test coverage

`cargo test -p omsubsys-vm-contract` runs fixture tests for:

* valid signed manifest verification and both architecture entries with
  architecture-specific URL/size/SHA-256;
* deterministic fixture signature reproduction with the documented fixture
  key;
* canonical bytes (sorted keys, compact, independent of input formatting);
* tampered release notes / tampered SHA-256, unknown key id, duplicate
  architecture key, missing/wrong architecture, bad URL, bad SHA-256,
  compatibility violation and `size_bytes` overflow fixtures;
* trusted key store schema/duplicate/weak-key rejection;
* base/differencing disk fixture and parent/hash/size/child-as-base rejection.
