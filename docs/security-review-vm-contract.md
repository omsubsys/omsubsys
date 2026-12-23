# Security review: VM image manifest and first-boot seed contract

Scope: `crates/omsubsys-vm-contract` (signed image manifest, trusted key set,
base/differencing disk identity, first-boot seed, host key pinning and
completion/error signals) and the Windows host / Hyper-V / guest first-boot
handling it constrains. Contract references:
[vm-image-manifest.md](contracts/vm-image-manifest.md),
[first-boot-seed.md](contracts/first-boot-seed.md).

This is a design-level review of the credential and trust boundaries; it
does not replace implementation review of OMS-22 (image delivery), OMS-23
(Hyper-V backend) and OMS-24 (seeding).

## Assets and trust boundaries

| Asset | Where it lives | Protection required |
| --- | --- | --- |
| Manifest signing private key | Release signing environment (offline/HSM or protected CI secret), never on end-user hosts | Ed25519 signature authenticity |
| Production trusted public keys | Shipped/configured in the app release | Cannot be replaced by local attacker or fixtures |
| Factory VHDX base image | Download cache, immutable `<sha256>.vhdx` | Integrity + freshness before use |
| Per-VM differencing disk | VM workspace | Parent fixed to immutable base; never mutates base |
| Guest/sudo plaintext credential | Windows DPAPI-protected store; transiently process memory | Confidentiality; never seed/args/logs |
| Seed media (`seed.json` + `ssh_host_ed25519_key`) | Local VM media boundary, mode 0600 root files | One-use, short-lived, destroyed after use |
| Guest SSH host private key | DPAPI staging on Windows before seeding; guest `/etc/ssh/ssh_host_ed25519_key` mode 0600 | Confidentiality + host pinning |
| Guest host public key / fingerprint | Seed, host pin file, completion signal | Authentic pin before first connection |
| Provisioning id | Seed + signals | Unique per run; no stale signal replay |

Trust boundaries: (1) release signing environment → host app trust store;
(2) HTTPS image origin/CDN → host download/verification; (3) local Windows
user/process → seed media → guest; (4) guest first-boot → host completion
signal and SSH endpoint. A local administrator on the Windows host is inside
the platform trust boundary, but other local users, network attackers,
malicious/tampered downloads and stale media are not trusted.

## Credential handling

### DPAPI storage of generated guest/sudo credentials

* When the host generates a guest/sudo credential (or accepts a user-supplied
  one), the plaintext password exists only in process memory and in
  DPAPI-protected storage (`CryptProtectData`, current-user scope, per-VM
  record with restrictive ACL and optional app entropy). It is never written
  as plaintext to the seed, a config file, a temporary file or the registry.
* The seed carries only the SHA-512 crypt hash (`sudo.password_hash`,
  scheme `sha512-crypt`) with a validated `$6$...` format. The contract
  rejects unknown/plaintext fields (`#[serde(deny_unknown_fields)]`) and
  never accepts a plaintext password field.
* Prefer a host-generated high-entropy random credential for unattended VMs;
  a user-supplied weak password remains a user-visible risk to the guest
  login/sudo credential even though SSH password authentication is disabled.
* Apply the hash in the guest with `chpasswd --encrypted`; keep `root` locked
  (`!`). Do not put the password in command lines or shell history.
* Zeroize transient buffers where the implementation language allows and
  avoid cloning secrets into logging/error types. The contract's errors and
  signals never include password material, private keys or signature bytes.

### No secrets in process arguments or logs

* Never pass passwords, the seed private key, the client SSH private key or
  the manifest signing key via process arguments, environment variables that
  are logged, or shell interpolation. Use in-memory APIs, inherited
  stdin/pipe or ACL-restricted temporary files that are deleted promptly.
* Do not log seed JSON contents, private key material, client authorized key
  comments, password hashes, DPAPI blobs or full SSH commands containing key
  paths/secrets. Windows event logs, panic messages and telemetry must redact
  the same fields. The error-signal `message` is a single-line log-safe
  diagnostic, not a secret carrier.
* CLI tools invoked for SSH should use `-F <dedicated config>` or
  `-o IdentityAgent=none -o IdentitiesOnly=yes -i <key file>` rather than
  embedding key material; pin options are not secrets but the known_hosts
  path is per-VM state.

### Seed media one-use and cleanup

* Seed media contains the generated guest host private key and the password
  hash; treat it as secret local media. Restrict access to the current user,
  write files with mode 0600 / restrictive Windows ACLs, and never leave it
  mounted after provisioning.
* The guest consumes the seed once: validate schema/version/provisioning id
  and refuse to provision an already-provisioned disk; import the host key,
  remove the seed copy of the private key and delete the seed files in both
  success and failure paths before/when writing the signal.
* On `complete.json` or `error.json` the host destroys the seed media (detach
  and delete) and deletes staging copies of the private key/password hash. The
  host records the provisioning id as consumed and rejects reuse of a seed
  with the same id; signals from a different id are rejected by
  `parse_seed_signal_for`. Destruction on writable storage is best-effort
  erasure; prefer a disposable seed VHD/FAT image or host-managed media that
  can be deleted, and keep the seed lifetime short.
* The host must not trust a user-supplied replacement seed media: generate
  the seed itself, keep its public host key/fingerprint (and optionally the
  seed digest) in DPAPI-protected state, and compare before attaching/using.

## Host key pinning

Flow: Windows generates the guest Ed25519 host keypair; writes the public key
to `seed.json` (`guest_host_key.public_key`) and private key to
`ssh_host_ed25519_key`; the guest imports the private key to
`/etc/ssh/ssh_host_ed25519_key` (0600) and starts sshd. Before connecting,
the host computes `HostKeyPin::from_seed` and writes the OpenSSH
`known_hosts` line (`[127.0.0.1]:PORT ssh-ed25519 <base64>` or `127.0.0.1` for
port 22) to a per-VM known_hosts file, then connects with
`StrictHostKeyChecking=yes`, `UserKnownHostsFile=<per-vm file>`,
`GlobalKnownHostsFile` disabled, `HostKeyAlgorithms=ssh-ed25519`,
`UpdateHostKeys=no`, `BatchMode=yes`, `IdentityAgent=none`,
`IdentitiesOnly=yes` and `ConnectTimeout`. Result: no TOFU/first-connection
trust prompt; a wrong or missing host key fails closed.

* Public keys are validated as real 51-byte OpenSSH `ssh-ed25519` wire
  payloads (not only base64 text), canonicalized, and pinned without comment.
  Host patterns reject wildcards/lists so the pin names one endpoint.
* The fixture test runs `ssh-keygen -lf` and `ssh-keygen -F '[127.0.0.1]:2222'`
  against the generated pin file, proving OpenSSH syntax/pattern acceptance
  and fingerprint agreement.
* The completion signal's `ssh_host_key_fingerprint_sha256` must match the
  seed's host key; mismatch rejects the signal. The host should also compare
  it with its own DPAPI-protected record of the generated public key, not only
  the seed media.
* Use a fresh host key per VM/seed; never reuse a guest host key across VMs.
  Mismatch handling is fail-closed: stop provisioning and surface an error,
  never delete the pin and accept a new key automatically.

## Manifest signature trust, rotation and revocation

* Schema version 1 uses only Ed25519 (`SignatureAlgorithm::Ed25519`).
  Verification uses `verify_strict` against the 32-byte public key, checks
  the signature is exactly 128 lowercase hex characters, and signs the exact
  canonical manifest bytes (compact sorted-key JSON; whitespace/key-order
  changes in the file do not change the payload). Any byte change in the
  signed manifest fails `SignatureVerificationFailed`.
* Trust is key-id based: `TrustedKeys` rejects duplicate ids, malformed hex,
  invalid points and weak small-order public keys. An unknown `key_id` fails
  closed (`UnknownSigningKey`); there is no fallback to untrusted keys, the
  network or the file itself.
* **Fixture keys are not production trust anchors.** The fixture signing key
  is a fixed public seed (`0x11` × 32) with key id
  `fixture-test-only-manifest-key`, documented in
  `crates/omsubsys-vm-contract/fixtures/README.md`. Production trust stores
  must be shipped/configured with release keys only; CI/tests should assert
  the fixture key id is never present in a production trust store.
* Key rotation: release tooling signs with a new `key_id` and the app trust
  store ships both old and new public keys during an overlap window. Clients
  accept any trusted, non-revoked key id. Retire/revoke an old key by removing
  it from the trusted store in a signed app update; high-risk compromise can
  also ship a deny list/minimum accepted `image_version` to block rollback.
* Revocation/anti-rollback: manifests are not self-expiring in schema v1;
  the app release/trust store is the root of revocation. To prevent replay of
  an older validly signed manifest with a vulnerable image, the host should
  enforce a minimum image version/build per channel or a store-side deny list
  of revoked image hashes/versions. A breaking contract change bumps
  `schema_version` (or envelope schema) and old clients fail closed on an
  unknown version.
* Signing private key handling is out of scope for this crate but must be
  protected: prefer offline/HSM signing or a hardened CI secret with least
  privilege, never embed it in the app, never reuse the fixture seed, and
  document an incident procedure (rotate key id, revoke old, publish new
  manifest/app).

## Image download and immutable base handling

* Download only over HTTPS from the manifest URL, enforce a maximum byte
  limit, stream to a staging path, verify exact `size_bytes` and SHA-256
  before moving atomically to `<base cache>/base/<sha256>.vhdx`, and never
  execute or boot a partial/unverified file. Oversized/undersized/wrong-hash
  downloads are discarded and retried from scratch.
* Signature verification and manifest validation must happen before reading
  URLs or downloading. A tampered manifest fails signature/validation; a
  tampered or stale CDN object fails size/SHA-256 verification even with
  valid TLS. Re-verify the cached base size/hash before every VM creation and
  use read-only/ACL-protected storage; never overwrite an existing base file
  in place.
* `DifferencingDiskSpec::validate_against` binds the child to the verified
  base SHA-256/size/file name, rejects child == parent and rejects the child
  taking the immutable base file name. Per-VM differencing disks prevent one
  guest from modifying another guest's or the factory base's state.

## Threat model summary

| Threat | Mitigation in contract | Residual risk / owner |
| --- | --- | --- |
| Tampered image download (malicious CDN/MITM/stale cache) | HTTPS URL rules, signed manifest SHA-256 + exact size, verify before promote, immutable content-addressed cache, re-verify base before use | TLS/CDN compromise still caught by hash; downloader must enforce max size/staging/atomicity (OMS-22) |
| Tampered manifest or signature | Canonical Ed25519 signature, strict verify, unknown key fail-closed, schema/field/duplicate/overflow/URL validation, trusted key store validation | Compromise of trusted release key; app must ship genuine trust store and never fixture key |
| Key compromise / rotation / revoked manifest | Multiple trusted key ids for overlap, remove revoked key in app update, deny list/minimum image version, schema version fail-closed | Old valid manifest replay if host does not implement anti-rollback (OMS-22) |
| Seed media disclosure before first boot | Seed is one-use/short-lived, restrictive ACL/mode 0600, only password hash not plaintext, unique per-VM host key, host destroys media/staging after signal | Attacker with local pre-boot access can read seed private host key + hash; password hash offline cracking depends on credential entropy; use generated random credential and destroy seed promptly |
| Seed tampering (local attacker swaps seed) | Seed validation, fixed file layout, host-generated seed, host should verify seed's host public key against DPAPI record before attaching; guest key-only/root-locked requirements | Seed is not cryptographically signed in v1; local tampering before attachment could swap authorized key/hash if host does not compare against its own retained record or lock media ACLs (OMS-24) |
| MITM / host key substitution on SSH | Guest host keypair generated on Windows, host pins `known_hosts` before first connection, `StrictHostKeyChecking=yes`, no TOFU prompt, Ed25519-only, `UpdateHostKeys=no`, completion fingerprint matches pin | Host must not bypass pin options or fall back to accepting changed keys; local VM configuration/Hyper-V switch trust remains host responsibility |
| Stale/tampered download or wrong architecture | Manifest requires both arch entries with independent URL/size/hash; host selects its architecture; unknown/missing arch rejected; size overflow/zero rejected; hash verified | Host must select matching architecture and enforce minimum image version/revocation |
| Credential leakage via args/logs/seed | DPAPI for plaintext generated credential, seed hash only, no secrets in args/logs, log-safe single-line error signals, zeroize/staging cleanup | Implementation must follow guidance in OMS-24; user-supplied weak password risk remains visible |
| Replay of old completion/error signal | Signals echo seed's unique UUID v4 provisioning id; host parses with expected id and validates completion fingerprint | Host must generate fresh UUID v4 per run and destroy/ignore stale signal storage |
| Fixture key accidentally trusted | Key id `fixture-test-only-manifest-key`, fixture README warning, tests pin fixture key behavior | Release config review/CI check must ensure fixture key never appears in production trust store |

## Open decisions for follow-up issues

* OMS-22: enforce minimum image version/channel anti-rollback and trusted key
  distribution/update policy; decide production signing backend and key
  rotation runbook.
* OMS-23: ensure seed media and base VHDX files have host ACLs/read-only
  attributes, verify base hash/size before differencing disk creation, and
  surface host key mismatch as a hard failure.
* OMS-24: define exact Windows DPAPI record schema/lifetime, seed media
  format/attachment method, and whether the host checks the seed's
  `guest_host_key.public_key` against its DPAPI-recorded public key (strongly
  recommended) or adds seed signing in a future schema version.
