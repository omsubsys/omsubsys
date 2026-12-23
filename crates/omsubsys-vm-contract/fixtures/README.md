# omsubsys-vm-contract fixtures

> **Fixture keys are test-only and are not production trust anchors.**
> Every key and credential value in this directory is public test data from
> fixed seeds. Never ship or trust any of them in production.

## Test-only keys

| Purpose | Fixture material | Key id / comment |
| --- | --- | --- |
| Manifest signing key | Ed25519 seed bytes `0x11` repeated 32 times (`1111...11`), public key hex `d04ab232742bb4ab3a1368bd4615e4e6d0224ab71a016baf8520a332c9778737` | `fixture-test-only-manifest-key` |
| Authorized client SSH key | Ed25519 seed bytes `0x22` repeated 32 times (`2222...22`) | comment `omsubsys-fixture-client` |
| Generated guest SSH host key | Ed25519 seed bytes `0x33` repeated 32 times (`3333...33`) | comment `omsubsys-fixture-guest-host` |

The manifest fixture `fixtures/manifest/signed.json` is signed with the fixture
manifest key over the canonical manifest bytes. `trusted-keys.json` contains
only that fixture key so tests can verify the signature; production trust
stores must not include it.

The seed fixture password hash in `fixtures/seed/seed.json` is a syntactically
valid placeholder, not a real credential. No SSH private key file is committed.

## Fixtures

* `manifest/signed.json` — valid signed manifest with `x86_64` and `aarch64`
  entries, generation-2 UEFI Hyper-V compatibility requirements and headless
  Hyprland/Xwayland software rendering.
* `manifest/trusted-keys.json` — fixture-only trusted key set.
* `manifest/tampered-release-notes.json`, `tampered-image-sha256.json` —
  valid manifest content changed after signing; verification returns
  `SignatureVerificationFailed`.
* `manifest/unknown-key.json` — signature names an untrusted key id; returns
  `UnknownSigningKey`.
* `manifest/duplicate-architecture.json` — two `x86_64` entries under
  `architectures`; parsing rejects the duplicate architecture key.
* `manifest/missing-architecture.json` — no `aarch64` entry; validation and
  architecture lookup return `MissingArchitecture`.
* `manifest/unknown-architecture.json` — unsupported `arm64` architecture
  key; parsing rejects the unknown architecture variant.
* `manifest/duplicate-envelope-field.json` — duplicate top-level `signature`
  field; parsing rejects the duplicate envelope field.
* `manifest/bad-url.json` — non-HTTPS download URL; returns
  `InvalidDownloadUrl`.
* `manifest/bad-sha256.json` — uppercase SHA-256; returns `InvalidSha256`.
* `manifest/compatibility-violation.json` — generation 1 / software rendering
  disabled; returns `InvalidCompatibility`.
* `manifest/size-overflow.json` — `size_bytes` larger than `u64`; parsing
  rejects the out-of-range JSON number.
* `seed/seed.json` — valid first-boot seed.
* `seed/invalid-password-authentication.json`, `invalid-sshd-disabled.json`,
  `invalid-private-key-path.json`, `invalid-provisioning-id.json`,
  `invalid-plaintext-sudo.json` — malformed/insecure seed fixtures.
* `signal/complete.json`, `signal/error.json`,
  `signal/error-wrong-provisioning-id.json` — completion/error signal fixtures.
* `disk/differencing-disk.json` — per-VM differencing disk pointing at the
  x86_64 fixture base image.
