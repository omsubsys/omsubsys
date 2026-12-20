# omsubsys-vm-contract

Typed, platform-neutral contracts between the Windows client, the Hyper-V
backend and the Omarchy guest image for omsubsys local VMs.

The crate is pure Rust (no Win32 or macOS dependencies) so the same validation
and fixtures run on macOS, Linux and Windows, and can be reused by image
delivery (OMS-22), the Hyper-V backend (OMS-23) and first-boot seeding
(OMS-24).

## Modules

| Module | Responsibility |
| --- | --- |
| `manifest` | Versioned manifest, per-architecture image entries, compatibility requirements, canonical JSON and Ed25519 signature verification against a trusted key set. |
| `disk` | Immutable base VHDX identity and per-VM differencing disk specification/validation. |
| `seed` | One-use first-boot seed schema and validation: guest account, authorized client key, Windows-generated guest host key, initial sudo credential hash, sshd enablement and provisioning id. |
| `known_hosts` | Host-side pinning helper turning the seed's guest host key into an OpenSSH `known_hosts` line before first connection. |
| `signal` | Guest completion and error signal file paths/formats, provisioned-id matching and host-key fingerprint check. |
| `ssh` | Strict OpenSSH Ed25519 public key parsing/encoding and SHA-256 fingerprints. |
| `canonical` | Deterministic compact sorted-key JSON used as the signing payload. |

## Documentation

* [VM image manifest and disk contract](../../docs/contracts/vm-image-manifest.md)
* [First-boot seed contract](../../docs/contracts/first-boot-seed.md)
* [Credential handling and security review](../../docs/security-review-vm-contract.md)
* [Fixture notes](./fixtures/README.md)

## Quick use

```rust
use omsubsys_vm_contract::{TrustedKeys, parse_and_verify_manifest, Architecture, BaseImageRef};

let trusted = TrustedKeys::from_json(trusted_keys_json)?;
let manifest = parse_and_verify_manifest(signed_manifest_json, &trusted)?;
let (arch, image) = manifest.image_for_host()?;
let base = BaseImageRef::from_manifest(&manifest, Architecture::X86_64)?;
# Ok::<(), omsubsys_vm_contract::ContractError>(())
```

```rust
use omsubsys_vm_contract::{FirstBootSeed, HostKeyPin};

let seed = FirstBootSeed::parse(seed_json)?;
let pin = HostKeyPin::from_seed(&seed, "127.0.0.1", 2222)?;
std::fs::write(known_hosts_path, pin.known_hosts_file())?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Fixture keys are not production trust anchors

Fixtures under `fixtures/` are signed/generated with fixed, public, test-only
keys committed in `fixtures/README.md`. They exist only for validation tests
and examples. Production trusted key sets must be shipped/configured by the
application release process; never add the fixture key id
(`fixture-test-only-manifest-key`) to a production trust store.

## Checks

```sh
cargo test -p omsubsys-vm-contract
cargo check -p omsubsys-vm-contract --target x86_64-pc-windows-msvc
cargo check -p omsubsys-vm-contract --target aarch64-pc-windows-msvc
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```
