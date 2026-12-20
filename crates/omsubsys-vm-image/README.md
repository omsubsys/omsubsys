# omsubsys-vm-image

Resumable, signed and verified delivery of the Omarchy VM base image (VHDX).

This crate turns the signed manifest contract in `omsubsys-vm-contract` into a
concrete Windows-safe delivery pipeline:

1. Fetch a signed manifest over HTTPS, verify its Ed25519 signature and
   contract validation with `omsubsys-vm-contract`, apply local policy
   (anti-rollback floor, revoked versions/hashes, size cap), and select the
   entry matching the Windows host architecture.
2. Download into a resumable staging `.part` file with HTTP Range resume,
   retry/backoff, progress callbacks, cooperative cancellation, and free-disk
   checks before and during the transfer.
3. Verify exact byte size and SHA-256 against the manifest. Tampered,
   truncated or mismatched downloads never become a base image and report a
   specific error.
4. Atomically activate the verified file at the immutable content-addressed
   path `<cache>/base/<sha256>.vhdx`, shared by concurrent VMs/threads/processes
   through a per-digest lock and a registry of installed versions/update state.
5. Remove abandoned staging partials by age while preserving active and recent
   downloads.

The core logic is platform-neutral; Windows-specific code is limited to
`GetDiskFreeSpaceExW` for disk-space probing and native host architecture
detection (`PROCESSOR_ARCHITEW6432` / `PROCESSOR_ARCHITECTURE`) for x64
emulation on Windows ARM64. Unit and integration tests run on the macOS host
against a local `TcpListener` HTTP server (no real internet) and the crate
cross-checks for `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`.

## Modules

| Module | Responsibility |
| --- | --- |
| `manifest` | `VerifiedManifest`, `ManifestPolicy`, `fetch_verified_manifest`, `parse_verified_manifest`, `select_image`, `select_image_for_host`, `select_host_image`, `native_host_architecture`. |
| `transport` | `Transport` trait, `HttpResponse`, `TransportError`, `parse_content_range`, and production `HttpTransport` (ureq pinned to `=2.12.1`, `native-tls` feature: SChannel on Windows, Security.framework on macOS, HTTPS-only, no gzip decoding, connect/response/read timeouts, no total-transfer timeout). |
| `cache` | `BaseImageCache` layout/locks, `install`, `activate_verified`, `verify_base`, `cleanup_stale_partials`, `DownloadOptions`, `Progress`, `CancelToken`, `SpaceProbe`. |
| `registry` | `ImageRegistry`, `InstalledImage`, `UpdateState`, atomic persistence of installed version/SHA-256/path metadata. |
| `space` | `SpaceProbe` trait, `SystemSpaceProbe` (`statvfs` on Unix, `GetDiskFreeSpaceExW` on Windows). |
| `retry` | `RetryPolicy`, bounded exponential backoff, transient HTTP status classification, cancellation-aware sleep. |
| `cancel` | `CancelToken` cloneable cancellation flag. |
| `version` | Deterministic `compare_versions` for contract `image_version` strings. |
| `error` | `ImageError` structured error taxonomy. |

## Quick use

```rust
use omsubsys_vm_contract::{Architecture, TrustedKeys};
use omsubsys_vm_image::{
    BaseImageCache, CancelToken, DownloadOptions, HttpTransport, ManifestPolicy,
    RetryPolicy, SystemSpaceProbe, fetch_verified_manifest,
};

let trusted = TrustedKeys::from_json(trusted_keys_json)?;
let policy = ManifestPolicy {
    minimum_image_version: Some("2026.12.0".into()),
    ..ManifestPolicy::default()
};
let verified = fetch_verified_manifest(
    &HttpTransport::new(),
    "https://images.example/omarchy/manifest.json",
    &trusted,
    &policy,
    &RetryPolicy::default(),
    &CancelToken::new(),
)?;

// Rejects architecture != native Windows host architecture.
let base = verified.select_for_host(Architecture::X86_64)?;

let cache = BaseImageCache::open(app_data_root.join("vm-image"))?;
let cancel = CancelToken::new();
let outcome = cache.install(
    &base,
    &HttpTransport::new(),
    &SystemSpaceProbe,
    &DownloadOptions::default(),
    &cancel,
)?;
println!("active base: {}", outcome.path.display());
# Ok::<(), Box<dyn std::error::Error>>(())
```

## On-disk layout

All paths are under a caller-provided cache root. On Windows, OMS-25 should
place that root below the owner-only `omsubsys` AppData directory resolved by
`omsubsys-windows` (`AppData::open("omsubsys")`), so the cache inherits the
per-user protected DACL.

```text
<cache>/base/<sha256>.vhdx      immutable activated base image (shared by all VMs)
<cache>/staging/<sha256>.part   resumable download staging file
<cache>/locks/<sha256>.lock     per-digest exclusive lock (threads and processes)
<cache>/locks/registry.lock     installed-registry lock
<cache>/state/installed.json    atomically written installed-image registry
```

The base file name is `<sha256>.vhdx` from `BaseImageRef::file_name()` /
`base_image_file_name()` in the contract crate. The base directory contains
only fully verified, content-addressed files.

### Registry and update state

`state/installed.json` (`ImageRegistry`, schema version 1) records each
installed `InstalledImage`: `image_version`, `architecture`, `sha256`,
`size_bytes`, absolute `path` and `installed_at_unix_secs`. Updates read the
registry under `locks/registry.lock`, modify it, write a unique temp sibling,
`sync_all()`, rename over the destination and (on Unix) fsync the parent
directory. Different digests can download concurrently and both entries are
preserved.

- `cache.registry()?.current_for(architecture)` returns the highest installed
  version for that architecture (tie-broken by install time and hash).
- `registry.update_state(manifest, architecture)` returns `NotInstalled`,
  `UpToDate { image_version, sha256 }`,
  `UpdateAvailable { installed_version, installed_sha256, available_version, available_sha256 }`
  or `InstalledNewer { installed_version, available_version }`.
- `cache.installed_image(architecture)` is a convenience wrapper.
- Installing a newer image never deletes older immutable bases: existing
  per-VM differencing disks still reference the old parent VHDX. Cleanup only
  considers staging `.part` files.

## Resumable download, progress and cancellation

`BaseImageCache::install(base, transport, space, options, cancel)`:

1. Validates `BaseImageRef` and checks `base.size_bytes <=
   options.max_download_bytes` (default `MAX_IMAGE_SIZE_BYTES`, 512 GiB from
   the contract, failing with `ExceedsMaximumSize` before any network access).
2. Acquires the per-digest lock and checks whether the immutable destination
   already exists. If it does, its exact size and SHA-256 are re-verified and it
   is reused (`InstallOutcome { reused: true }`); a corrupt destination fails
   with `CachedImageCorrupt` and is never overwritten in place.
3. Inspects `<cache>/staging/<sha256>.part`. A partial larger than
   `size_bytes` is discarded/truncated before restarting. A full-length partial
   is verified immediately; a matching one is activated without network access,
   a mismatching one fails with `ChecksumMismatch` and is removed.
4. Checks free disk space before starting: required is
   `(size_bytes - existing_partial_len) + options.disk_headroom_bytes` (default
   headroom 64 MiB); failure returns `InsufficientDiskSpace { required,
   available }` without touching the network.
5. Sends `Range: bytes=<partial_len>-` when resuming:
   - `206 Partial Content` appends at the validated `Content-Range` start,
     rejecting mismatched starts, totals or lengths.
   - `200 OK` (server ignored Range) truncates the staging file and restarts
     from zero without corrupting the result.
   - `416` with a non-empty partial discards it and retries from zero.
   - Transient transport errors, timeouts and HTTP `408`/`425`/`429`/`5xx` are
     retried with bounded exponential backoff from the last durable byte.
   - Premature EOF is treated as an interruption; the partial is kept and the
     next attempt resumes. Exhausting `RetryPolicy::max_attempts` consecutive
     attempts without new progress returns `RetryExhausted` and leaves the
     recoverable `.part`.
6. During download, free space is re-probed every
   `options.space_check_interval_bytes` received bytes (default 16 MiB; `0`
   checks before every chunk). `SpaceProbe` is injectable for tests; the
   production `SystemSpaceProbe` uses `statvfs` on Unix and
   `GetDiskFreeSpaceExW` on Windows. `DownloadOptions::disk_headroom_bytes` is
   always kept free.
7. Cancellation is checked before requests, before/after reads and during
   retry backoff via `CancelToken` (`cancel()` / `is_cancelled()`). A cancelled
   install returns `Cancelled`, keeps the durable `.part` for resume and never
   activates an image. Cancellation is cooperative: a thread blocked inside a
   socket read returns when the read completes, errors or hits the 30 s read
   timeout.
8. After the body reaches exactly `size_bytes`, the staging file is synced,
   its size and SHA-256 are verified streaming, and corrupt/oversized data is
   removed before returning `SizeMismatch` or `ChecksumMismatch`.

`DownloadOptions::progress: Option<ProgressCallback>` receives `Progress {
downloaded, total, resumed_from, rate_bytes_per_sec }` at the start of each
HTTP attempt and after every written chunk. `rate_bytes_per_sec` is bytes
fetched during this `install` call divided by elapsed time.

## Verification and atomic activation

`activate_verified(base, policy)` / `install` verify exact size and SHA-256
before activation. Activation creates the immutable destination atomically
with a same-filesystem `hard_link(staging, destination)` (which fails with
`AlreadyExists` instead of replacing an existing file) followed by removing
the staging name. The destination appears fully written and verified in one
step; a partial is never visible under `base/`, and a concurrent creator is
re-verified and either reused (`ActivationPolicy::ReuseExisting`) or reported
as `AlreadyActivated` (`ActivationPolicy::RejectExisting`) with the existing
file left untouched. If activation fails after the file is linked, removing the
staging name is best-effort and stale cleanup handles a leftover name later.

`cache.verify_base(base)` re-verifies the activated immutable base (exact size
and SHA-256) and returns `NotActivated` or `CachedImageCorrupt` on failure.
OMS-23 should call this before creating a per-VM differencing disk. The base is
never opened for writing by this crate.

## Concurrency and locking model

- `<cache>/locks/<sha256>.lock` is opened and locked exclusively with
  `std::fs::File::lock()` for the whole check/trim/disk-check/download/verify/
  activate/record sequence. Rust's file locks work across threads and processes
  (flock on Unix, `LockFileEx` on Windows), so concurrent VMs sharing one base
  digest serialize: one caller downloads and records, the others wait, verify
  and reuse the active base. Different digests proceed concurrently.
- The registry uses a separate `locks/registry.lock` held only for the short
  read-modify-write atomic save; install holds the digest lock then the
  registry lock (consistent order, no deadlock).
- `cleanup_stale_partials(max_age)` scans only valid `<64-hex>.part` regular
  files under `staging/`, removes those whose mtime is at least `max_age` old,
  and takes a non-blocking `try_lock` on the digest lock first. A partial held
  by an active download is skipped (`WouldBlock`) even if old; recent files and
  malformed/non-`.part` entries are kept; base images and lock files are never
  touched. `CleanupReport` reports removed paths, kept count and bytes
  reclaimed.
- Lock files are deliberately left in place; they contain no state.

## Error taxonomy

All failures surface as `ImageError` (implements `Display` + `Error`):

| Variant | Meaning |
| --- | --- |
| `InvalidManifest(String)` | Manifest JSON/schema/field/URL/compatibility validation failure. |
| `InvalidSignature` | Ed25519 signature over canonical manifest bytes did not verify (tampered manifest). |
| `UnknownKey(String)` | Manifest `key_id` is not in the trusted key set (fail closed). |
| `WrongArchitecture { requested, host }` | Requested image architecture differs from the native Windows host architecture; selection fails before any download/activation. |
| `UnsupportedArchitecture(String)` | Host architecture is not one of the contract values. |
| `ManifestPolicyViolation(String)` | Validly signed manifest rejected by anti-rollback minimum version, revoked version/hash or policy size cap. |
| `InvalidBaseImage(String)` | `BaseImageRef` or SHA-256 path input failed contract validation. |
| `Http { status, message }` | Unexpected HTTP status (`Some`) or non-retryable transport error (`None`). |
| `Io(String)` | Local filesystem or space-probe I/O failure. |
| `ChecksumMismatch { expected, actual }` | Downloaded bytes have the wrong SHA-256; corrupt staging file removed, nothing activated. |
| `SizeMismatch { expected, actual }` | Content-Length/body/partial size disagrees with the manifest; nothing activated. |
| `ExceedsMaximumSize { size_bytes, max_bytes }` | Image exceeds the configured download size cap. |
| `InsufficientDiskSpace { required, available }` | Not enough free space for remaining bytes plus headroom (before or during download); partial stays resumable. |
| `Cancelled` | Caller cancelled; partial remains resumable, no activation. |
| `RetryExhausted { attempts, last }` | Transient network failures exhausted retries without progress; partial remains resumable. |
| `AlreadyActivated(PathBuf)` | Strict `RejectExisting` activation found a valid existing immutable base; left untouched. |
| `NotActivated(PathBuf)` | `verify_base` / activation found no activated base at the expected path. |
| `CachedImageCorrupt { path, reason }` | Existing content-addressed base failed verification; never overwritten in place. |
| `InvalidRegistry(String)` | Persisted registry JSON/schema is malformed. |

## Manifest policy, revocation and key rotation

`ManifestPolicy` is applied only after signature and contract validation:

- `minimum_image_version`: rejects manifests whose `image_version` sorts below
  the floor. `compare_versions` tokenizes on non-alphanumeric separators,
  compares numeric tokens numerically and other tokens ASCII bytewise, and
  sorts longer token lists after equal prefixes. `InstalledNewer` exposes
  stale/rolled-back manifests to callers; combine the floor with the policy to
  block downgrade installs.
- `revoked_image_versions`: exact-match deny list of releases.
- `revoked_sha256`: blocks all architecture entries whose SHA-256 is listed.
- `max_image_bytes`: local cap (clamped to contract `MAX_IMAGE_SIZE_BYTES`
  512 GiB when `None`).

`DownloadOptions::max_download_bytes` is a second cap enforced before network
access and defaults to `MAX_IMAGE_SIZE_BYTES`.

**Trusted key distribution and rotation.** `TrustedKeys` from the contract
crate is the root of trust. Production trust stores are shipped/updated with
the signed app release, never fetched at runtime and never derived from the
manifest. Ship both old and new public keys under distinct `key_id`s during a
rotation overlap window; `VerifiedManifest::signing_key_id()` reports which key
signed. Revoke a compromised key by removing it from the trust store in an app
update (or releasing a newer client), revoke affected images via
`ManifestPolicy` and publish a new manifest signed with the new key. Manifests
are not self-expiring in schema v1. **Fixture keys
(`fixture-test-only-manifest-key`) are public test data and must never appear
in a production trust store.**

## How OMS-23/24/25 consume this crate

- **OMS-23 (Hyper-V backend):** receives a verified `BaseImageRef` and the
  cache root. Before creating each VM's `DifferencingDiskSpec`, call
  `cache.verify_base(&base)` to re-verify exact size/SHA-256 and reject
  `NotActivated`/`CachedImageCorrupt`; construct `parent_path` as
  `<cache>/base/<sha256>.vhdx` and pass it through the contract's
  `spec.validate_against(&base)`. Open the parent read-only where Windows
  permits, never write/truncate/rename the base. Multiple VMs may point at the
  same immutable base; an update leaves old bases in place until VMs are
  recreated. Cache directories should be created below the owner-only AppData
  root and base files protected with the host ACL/read-only attributes.
- **OMS-25 (client/UI):** owns the manifest URL, trusted key store,
  `ManifestPolicy`, API base URL selection and progress/cancel UI. Call
  `fetch_verified_manifest` (or `parse_verified_manifest` for a cached
  manifest), select with `select_for_host(Architecture::X86_64 | Aarch64)`,
  run `cache.install` on a worker thread, forward `Progress` to the UI and wire
  the cancel button to `CancelToken::cancel()`. Show
  `registry.current_for(arch)` for the installed version/path and
  `registry.update_state(manifest, arch)` for update availability. Run
  `cleanup_stale_partials(Duration::from_secs(24 * 60 * 60))` (or similar)
  opportunistically at startup; cancellation intentionally keeps the partial
  for resume. Store the cache below
  `AppData::open("omsubsys")?.root().join("vm-image")` on Windows.
- **OMS-24 (first-boot seeding):** does not consume image bytes directly; it
  can rely on the base file being immutable and verified before OMS-23 attaches
  seed media.

## Windows-specific notes and pending hardware validation

Hosted Windows CI (`x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc`) runs
the portable tests and cross-checks this crate. Still pending on real Windows
hardware (`windows-hardware.yml`, self-hosted Windows 11 Pro with Hyper-V):

- Real HTTPS CDN download through SChannel/native-tls (including certificate
  failures, proxy behaviour and redirect limits) and multi-GiB transfer/rate
  behaviour with the ureq timeouts.
- `GetDiskFreeSpaceExW` on the actual AppData volume and correct headroom
  behaviour near a full volume; UNC/network paths are not a supported cache
  location.
- Cross-process NTFS lock contention (`LockFileEx`) between concurrent client
  processes, and `hard_link` + unlink activation on the target volume.
- Windows file ACL/read-only hardening for cache directories and activated
  base VHDX files (OMS-23/25), plus cleanup of read-only files if the host
  marks bases read-only.
- Native ARM64 vs x64-emulated host detection (`PROCESSOR_ARCHITEW6432`) on
  Windows 11 ARM64 and selection of the ARM64 image.
- End-to-end Hyper-V generation-2 boot of an activated base and differencing
  disks created from it.

## Checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo check -p omsubsys-vm-image --all-targets --locked --target x86_64-pc-windows-msvc
cargo check -p omsubsys-vm-image --all-targets --locked --target aarch64-pc-windows-msvc
cargo clippy -p omsubsys-vm-image --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings
cargo clippy -p omsubsys-vm-image --all-targets --locked --target aarch64-pc-windows-msvc -- -D warnings
```

Integration tests (`tests/manifest.rs`, `tests/download.rs`, `tests/cache.rs`)
spin up a local `TcpListener` HTTP server with no internet access and cover:
fixture manifest signature/architecture selection; tampered/unknown-key/malformed
manifests; policy anti-rollback/revocation/size cap; manifest fetch retries,
cancellation, size limit and invalid signature; resume across mid-response
drops; servers ignoring Range; oversized garbage partials; checksum mismatch;
wrong Content-Length and oversized bodies; truncated bodies and retry
exhaustion; network loss leaving a recoverable partial; cancellation with
progress events and resume; insufficient disk space before and during download;
transient/non-transient HTTP statuses; maximum download size; corrupt cache and
strict activation; corrupt staged files; concurrent callers sharing one base;
concurrent different-digest registry updates; installed version/update state
and retention of old bases; and age/lock-aware stale partial cleanup.
