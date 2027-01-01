# First-boot seed and host key pinning contract

This contract defines the one-use seed media consumed by the Omarchy guest
and the host-side pinning of the guest SSH host key before the first SSH
connection. Parsing, validation and the pin are implemented in
`src/vmcontract` (`seed.blood`, `ssh.blood`, `known_hosts.blood`,
`signal.blood`); they are for the Windows provisioning/seeding path (OMS-24)
and the Hyper-V backend (OMS-23).

Related documents:

* [VM image manifest and disk contract](vm-image-manifest.md)
* [Credential handling and security review](../security-review-vm-contract.md)
* [Test fixtures](../../src/vmcontract/fixtures/README.md)

## Seed media layout

The seed media root contains exactly two contract files:

```text
<seed media root>/
  seed.json                    # FirstBootSeed manifest (schema_version 1)
  ssh_host_ed25519_key         # unencrypted OpenSSH openssh-key-v1 Ed25519
                               # private key generated on Windows, mode 0600
```

Constants in the package:

| Constant | Value |
| --- | --- |
| `SEED_MANIFEST_FILE` | `seed.json` |
| `SEED_HOST_PRIVATE_KEY_FILE` | `ssh_host_ed25519_key` |
| `GUEST_HOST_KEY_PATH` | `/etc/ssh/ssh_host_ed25519_key` |
| `COMPLETION_SIGNAL_PATH` | `/var/lib/omsubsys/first-boot/complete.json` |
| `ERROR_SIGNAL_PATH` | `/var/lib/omsubsys/first-boot/error.json` |

The seed media is **one-use**: the guest consumes it during first boot and
deletes the seed files; the host destroys or removes the seed media after a
completion or error signal and rejects reuse of the same seed/provisioning
id. See the [security review](../security-review-vm-contract.md#seed-media-one-use-and-cleanup).

## `seed.json` contents

All fields are required; unknown and repeated fields are rejected.

| Field | Type | Validation rules |
| --- | --- | --- |
| `schema_version` | integer | Must be `1` (`SEED_SCHEMA_VERSION`). |
| `provisioning_id` | string | Canonical lowercase UUID v4 (`8-4-4-4-12`, version nibble `4`, RFC 4122 variant `[89ab]`). Unique per seed/VM provisioning run; signals must echo it. |
| `guest.username` | string | 1–31 lowercase ASCII characters from `[a-z0-9_-]`, starting `[a-z_]`, not `root`. |
| `guest.hostname` | string | 1–63 lowercase ASCII letters/digits/hyphens, not starting or ending with `-`. |
| `guest.authorized_ssh_public_key` | string | One OpenSSH `ssh-ed25519 <base64> [comment]` line, no leading/trailing whitespace or control characters, valid 51-byte wire payload, canonical base64, optional comment ≤256 printable bytes. Only Ed25519 keys are accepted. The guest writes the canonical `ssh-ed25519 <base64>` form into the account's `authorized_keys`. |
| `sudo.scheme` | string | Must be `sha512-crypt`. |
| `sudo.password_hash` | string | glibc SHA-512 crypt hash: starts `$6$`, optional `rounds=N` with `1000 <= N <= 999999999`, salt 1–16 chars from `[./0-9A-Za-z]`, digest exactly 86 chars from `[./0-9A-Za-z]`, at most 256 bytes, no control characters. Plaintext password fields are rejected. |
| `sshd.enabled` | boolean | Must be `true`. |
| `sshd.password_authentication` | boolean | Must be `false`; SSH login is key-only. |
| `sshd.permit_root_login` | boolean | Must be `false`. |
| `guest_host_key.algorithm` | string | Must be `ssh-ed25519`. |
| `guest_host_key.public_key` | string | Public half of the Windows-generated guest host key, same strict OpenSSH Ed25519 line rules as the client key. Host pins this before connecting. |
| `guest_host_key.private_key_file` | string | Must be exactly `ssh_host_ed25519_key` (fixed seed media file name; path traversal/other names are rejected). |

`parse_seed(bytes)` parses JSON and applies all rules;
`FirstBootSeed.validate()` validates a constructed value.

### Guest account and sshd enablement

The guest creates the owner account and applies the initial credential hash
with `chpasswd --encrypted`, keeping `root` locked (`!`). sshd is enabled and
configured with public-key authentication only:

```text
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
PubkeyAuthentication yes
```

The seed contract rejects `sshd.enabled=false`, password authentication and
root login, so an insecure seed cannot validate even if the caller forgets a
check.

### Initial sudo credential handling

The seed never contains a plaintext password. The Windows host either
generates a high-entropy random guest/sudo credential or accepts a
user-supplied one, stores the plaintext only in DPAPI-protected storage for
the current Windows user (see the [security review](../security-review-vm-contract.md#credential-handling)),
computes a SHA-512 crypt hash, and places only `$6$...` in
`sudo.password_hash`. The guest applies the hash to the owner account and
locks root. The host must not pass credentials on process command lines or
write them to logs.

### Generated guest SSH host key

The Windows host generates the guest's Ed25519 host keypair before the seed is
written:

1. Windows generates an Ed25519 host keypair (e.g. OpenSSH `ssh-keygen -t
   ed25519 -N ''` or an equivalent CNG implementation) with a unique
   per-VM/seed key. The public line is produced with
   `encode_ssh_ed25519_public_key(&verifying_key, Some("omsubsys-guest-host"))`.
2. Windows writes the public key into `guest_host_key.public_key` in
   `seed.json` and writes the matching unencrypted OpenSSH `openssh-key-v1`
   Ed25519 private key as `<seed root>/ssh_host_ed25519_key` with mode `0600`.
   The private key file is never placed in `seed.json`, logs or command-line
   arguments.
3. The guest validates the seed, moves/installs the private key to
   `/etc/ssh/ssh_host_ed25519_key` (owner `root`, mode `0600`), removes the
   seed copy, and starts/enables sshd.
4. Before any SSH connection, Windows derives the `known_hosts` pin from the
   generated host public key/seed using `pin_from_seed(seed,
   "127.0.0.1", port)` and writes `known_hosts_file()` to a dedicated
   per-VM `known_hosts` file. The pin exists before the first connection, so
   OpenSSH never shows a first-connection trust prompt.

The private key is only ever in the DPAPI-protected host staging area, the
seed media root (mode 0600), and the guest's `/etc/ssh/ssh_host_ed25519_key`.
The host keeps the public key/fingerprint for verification; it does not need
the private key after writing the seed.

## Host-side `known_hosts` pinning

`pin_from_seed(seed, host, port)` parses the seed's
`guest_host_key.public_key` strictly, builds the OpenSSH host pattern, and
exposes:

* `host_pattern` — `host` for port 22, `[host]:port` otherwise (for example
  `[127.0.0.1]:2222` or `[::1]:2222`); wildcards, host lists, brackets in
  input and non-concrete hosts are rejected.
* `public_key_base64` — canonical base64 OpenSSH wire blob.
* `fingerprint_sha256` — `SHA256:<43 unpadded base64 chars>` matching
  `ssh-keygen -lf`.

`known_hosts_line()` returns one line without a comment:

```text
[127.0.0.1]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBfLefsrQSDysexl5BmNbgiyjoE/6wHkpACDm4XhgIDO
```

`known_hosts_file()` returns that line followed by `\n`. For port 22 the
pattern is `127.0.0.1` (or bare `::1` for IPv6).

The example above comes from the fixture seed. Its fingerprint
`SHA256:58W2hV7EVrRFr45qq6uJ3RtwLFI092Rek+4H+ojHPN8` matches the completion
signal fixture. The test "ssh-keygen reads the pinned known_hosts entry" in
`src/vmcontract/contract_tests.blood` (macOS) writes the pin to a temporary
`known_hosts` file and runs:

* `ssh-keygen -lf known_hosts` — proves OpenSSH accepts the file syntax and
  reports the same Ed25519 fingerprint;
* `ssh-keygen -F '[127.0.0.1]:2222' -f known_hosts` — proves the exact
  `[host]:port` pattern matches and returns the pinned public key.

### Connecting without a first-connection prompt

The host connects only after the pin file is written, with strict options
that forbid any trust prompt or silent key change:

```text
ssh -F /dev/null -p <port> \
  -o StrictHostKeyChecking=yes \
  -o UserKnownHostsFile=<per-vm known_hosts path> \
  -o GlobalKnownHostsFile=/dev/null \
  -o HostKeyAlgorithms=ssh-ed25519 \
  -o UpdateHostKeys=no \
  -o IdentityAgent=none \
  -o IdentitiesOnly=yes \
  -o BatchMode=yes \
  -o ConnectTimeout=8 \
  -i <client private key> <user>@<host> <command>
```

On Windows use `NUL` for `/dev/null` or a dedicated OpenSSH config file.
`StrictHostKeyChecking=yes` plus `BatchMode=yes` means a missing or mismatched
pin fails closed; OpenSSH never prompts to trust an unknown host key. During
first boot the private host key is transported only from the host's
DPAPI-protected staging area through the local one-use seed media into the
guest; after import and seed cleanup, the guest's private host key never
leaves the guest. A man-in-the-middle on the endpoint therefore cannot present
a different key without failing verification. `UpdateHostKeys=no` prevents the
server from adding/replacing pinned keys.

The host should also compare the pin's `fingerprint_sha256` against the
completion signal's `ssh_host_key_fingerprint_sha256` and against its own
DPAPI-protected record of the generated public key before trusting the seed
read (see the security review for the seed-authenticity residual risk).

## Sample seed fixture

`src/vmcontract/fixtures/seed/seed.json`:

```json
{
  "schema_version": 1,
  "provisioning_id": "3f0c8a52-9b7e-4c21-8d64-1a2b3c4d5e6f",
  "guest": {
    "username": "dev",
    "hostname": "omarchy",
    "authorized_ssh_public_key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIKCapfR6Z1mAL/lV+NwtKhSlyZ0jvpf4ZBJ/+Tg0VaTw omsubsys-fixture-client"
  },
  "sudo": {
    "scheme": "sha512-crypt",
    "password_hash": "$6$rounds=656000$fixtureSalt12345$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
  },
  "sshd": {
    "enabled": true,
    "password_authentication": false,
    "permit_root_login": false
  },
  "guest_host_key": {
    "algorithm": "ssh-ed25519",
    "public_key": "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBfLefsrQSDysexl5BmNbgiyjoE/6wHkpACDm4XhgIDO omsubsys-fixture-guest-host",
    "private_key_file": "ssh_host_ed25519_key"
  }
}
```

Fixture keys and the placeholder hash are test-only, public values; see
[fixtures/README.md](../../src/vmcontract/fixtures/README.md).
Invalid fixtures cover password-authentication enabled, sshd disabled,
private-key path traversal, an invalid provisioning id (version 1) and a
plaintext sudo credential (`seed/invalid-*.json`).

## Completion and error signals

The guest writes exactly one signal file atomically (write temporary file in
the same directory, `fsync`, rename) after provisioning finishes or fails.
Both files carry the seed's `provisioning_id`; the host must parse with
`parse_seed_signal_for(json, &seed.provisioning_id)` so a stale or reused
seed's signal cannot satisfy a new provisioning run.

### Completion signal — `/var/lib/omsubsys/first-boot/complete.json`

```json
{
  "schema_version": 1,
  "provisioning_id": "3f0c8a52-9b7e-4c21-8d64-1a2b3c4d5e6f",
  "status": "complete",
  "ssh_host_key_fingerprint_sha256": "SHA256:58W2hV7EVrRFr45qq6uJ3RtwLFI092Rek+4H+ojHPN8",
  "completed_at": "2026-12-20T12:34:56Z"
}
```

* `status` must be `complete`.
* `ssh_host_key_fingerprint_sha256` must be `SHA256:<43 chars>` and equal
  the fingerprint of the seed's pinned guest host key; use
  `CompletionSignal.validate_against_seed(seed)`.
* `completed_at` is UTC RFC 3339 `YYYY-MM-DDTHH:MM:SSZ` (valid UTC ranges).
* Unknown fields are rejected.

### Error signal — `/var/lib/omsubsys/first-boot/error.json`

```json
{
  "schema_version": 1,
  "provisioning_id": "3f0c8a52-9b7e-4c21-8d64-1a2b3c4d5e6f",
  "status": "error",
  "stage": "import-host-key",
  "code": "host-key-import-failed",
  "message": "sshd host key file could not be installed",
  "failed_at": "2026-12-20T12:34:56Z"
}
```

* `status` must be `error`.
* `stage` and `code` are 1–64 lowercase kebab-case characters
  (`[a-z0-9][a-z0-9-]*`). Recommended stages include `validate-seed`,
  `create-account`, `authorized-key`, `sudo-credential`, `import-host-key`,
  `configure-sshd`, `enable-sshd`.
* `message` is 1–1024 bytes, non-empty and free of control characters
  (single-line log-safe diagnostic).
* `failed_at` is UTC RFC 3339 `YYYY-MM-DDTHH:MM:SSZ`.
* Unknown fields are rejected.

The package validates the seed's provisioning id is well formed and that the
signal's id equals the expected id; a wrong-id fixture
(`fixtures/signal/error-wrong-provisioning-id.json`) is rejected by
`parse_seed_signal_for`. Completion signals additionally fail if their
fingerprint does not match the seed's host key.

## Guest first-boot sequence (normative outline)

1. Read `seed.json` from the seed media, parse with schema version 1 and
   validate all rules. Refuse to proceed if the disk is already provisioned
   or a prior completion/error marker exists for another provisioning id.
2. Import `ssh_host_ed25519_key` to `/etc/ssh/ssh_host_ed25519_key` (root
   owned, mode 0600), remove the seed copy, and verify the public key matches
   `guest_host_key.public_key`.
3. Create the guest owner account from `guest.username` / `guest.hostname`,
   install the canonical authorized key for that account, apply
   `sudo.password_hash` via encrypted `chpasswd`, and keep `root` locked.
4. Enable sshd with the secure settings above; ensure the Hyprland headless
   session and Hyper-V integration services remain enabled per the image
   manifest requirements.
5. Delete the seed files from the seed media before/while writing
   `complete.json`; on any failure write `error.json` with the stage/code and
   still remove usable seed secret material.
6. On completion or error, the host destroys the seed media, deletes staging
   private key material, and records the provisioning id as consumed.

---

## PROPOSAL for Scott to approve: seed disk, retry and error reporting (OMS-24)

**Not approved.** Nothing above is changed by this section. It records what the
Windows client (`src/vmseed`, `src/winlocalvm/provision.blood`) does where the
contract is silent, one addition the guest would need, and the places where this
disagrees with the text above or with the security review.

### The OMSSEED disk

| Property | Proposed value |
| --- | --- |
| Container | `seed.vhdx` in the VM's folder: VHDX version 1, dynamic, no parent, 8 MiB virtual, 1 MiB blocks (all present), 512-byte logical and 4096-byte physical sectors, empty log. About 12 MiB on disk. |
| Partitioning | MBR, one partition, type `0x0E`, from sector 2048, 14336 sectors. |
| Filesystem | FAT16, one sector per cluster, two FATs, 512 root entries. Label `OMSSEED` in the boot sector and the root directory. |
| Files | `seed.json` and `ssh_host_ed25519_key` in the root, with long names, dated 1980-01-01, not read-only (the guest overwrites and deletes them). Nothing else. |
| Attachment | A second virtual hard disk on the SCSI controller, attached while the VM is off. Detached and deleted by the host once the completion signal is verified (which can be while the VM runs), or once a run ends with the VM off. |
| Host protection | Created with an owner-only DACL (current user and SYSTEM). Hyper-V is expected to add the VM's own SID when it attaches the disk; that is unverified. |

**File modes.** FAT stores none, so "mode 0600" cannot be a property of the file
on the media. The guest gets the same effect by mounting with `umask=077`, which
makes both files readable by root only. The installed host key is still 0600.

The host writes the bytes itself. That needs no elevation, no mounting and no
outside tool, the file is owner-only from the moment it exists, and the same
identity always gives the same bytes. The alternatives (`New-VHD` or
`diskpart` and then mounting) need administrator rights and write the secrets
through a mounted volume.

### Identity, retry and cleanup

* A VM has one identity (provisioning id, client key, host key, sudo
  credential) for its whole life, sealed with DPAPI in `provision.dpapi`.
* The host keeps the guest's private host key in that record **until the
  completion signal is verified**, so that every retry can attach the very same
  seed. It is then erased from the record.
* The client SSH key is written to an owner-only file only while `ssh` needs it.
* The guest (`docs/vm-image-x64.md`, "Interruption and retry"; compared with
  `guest/first-boot` at commit `ef3b0f3` on `oms-4`) resumes, from the same
  seed, a boot that was cut off and a boot that ended in one of the retryable
  cases in the table below, and refuses another seed. Only the other failures
  are final.
* The guest tries once per start. A retry that finds the VM on and unfinished
  reports that it must be turned off, and cuts its power only when the caller
  confirms it.
* The seed disk does not outlive a VM that is off: it is destroyed when a run
  ends with the VM off, by the client's stop operations, and by `reconcile`. An
  explicit retry writes the same bytes again. While the VM is still on after a
  timeout it stays attached, and the host says so. A VM started by other means
  in that state boots without the seed, which the guest treats as not final
  (`seed-missing`).
* A guest that finished while the host was not watching needs no seed: the host
  connects with the pinned key, reads `complete.json` and carries on.

### Learning about a failed first boot

sshd stays off until `complete.json` exists and `error.json` is inside the
guest, so the host only sees a timeout: a failure and a boot still in progress
look the same.

| | Hyper-V KVP exchange | Status file on the seed disk |
| --- | --- | --- |
| Read by the host | While the VM runs, through WMI, with the rights it already has | Only after detaching, by parsing a VHDX the guest wrote (log replay) or mounting it as administrator |
| Guest work | One small record in a file | Keep the disk mounted and unread by the host until the end |
| Fits "destroy the seed" | Independent of it | The channel is the thing to be destroyed |
| Testable under QEMU | No | Yes |

**Proposed: KVP**, with one small fixed record and no free text. The kernel
passes at most 1022 UTF-16 units of a value to the host, so the contract's JSON
signals could arrive cut short.

The value is one ASCII line of at most 200 characters, seven fields separated by
`;`:

| Field | Value |
| --- | --- |
| version | `1` |
| `provisioning_id` | The seed's. |
| boot id | `/proc/sys/kernel/random/boot_id`. |
| attempt | Decimal, counted up by the guest at every boot that runs first boot, and kept on its disk. |
| stage | `validate-seed`, `create-account`, `authorized-key`, `sudo-credential`, `import-host-key`, `configure-sshd`, `enable-sshd`, or `first-boot` (the guest's name for an unexpected error; not one of the contract's recommended stage names). |
| code | One of a fixed list of codes, at most 40 characters. |
| outcome | `retryable` or `final`, from what the guest did (below), not from the code alone. |

A failure is `retryable` when the disk still waits for its seed:

| Code | When it is retryable | Otherwise |
| --- | --- | --- |
| `seed-missing` | always (only written for a part-provisioned disk) | |
| `other-seed-in-progress` | always | |
| `firewall-failed` | always | |
| `sshd-start-failed` | always | |
| `invalid-seed` | part-provisioned disk, and the seed cannot be read or parsed | final |
| `internal-error` | part-provisioned disk, and the error came from reading the seed | final, including any failed step |
| `seed-media-unsupported` | part-provisioned disk | final |

Every other code is final: `host-key-import-failed`, `host-key-mismatch`,
`username-taken`, `account-setup-failed`, `account-missing`,
`authorized-key-failed`, `credential-failed`, `root-not-locked`,
`power-rule-failed`, `sshd-config-failed` and `seed-cleanup-failed`.

`error.json` does not carry the outcome, so the guest would have to set it where
it decides: `final` only where it gives up on the disk, `retryable` everywhere
it keeps its marker. When in doubt it writes `retryable`, as a wrong `final`
could cost a VM that would have resumed.

The guest would keep it in `/var/lib/hyperv/.kvp_pool_1` (the guest-to-host
pool: a 512-byte NUL-padded key `omsubsys.first-boot`, a 2048-byte NUL-padded
value), taking the `fcntl` write lock `hv_kvp_daemon` takes. It **removes the
record before anything else in each attempt**, and writes it only for a failure.
Nothing secret goes in it.

The host would read it from `GuestExchangeItems` of the VM's
`Msvm_KvpExchangeComponent` while it waits, and treat it as untrusted text from
the guest:

* Anything that does not match the fields above is ignored, except that an
  unknown code or outcome is read as `retryable`.
* So is a record with another `provisioning_id`, or from an earlier boot. The
  host saves the last boot id and attempt it saw in `provision.dpapi`, so that
  this holds after it restarts, and ignores a record with that boot id or an
  attempt no higher.
* The host shows its own wording for a code, never text from the guest.
* A record can only end a wait early and say why. It never proves success: only
  the SSH connection with the pinned key does.
* `retryable` keeps the VM and its identity: the next start with the same seed
  carries on.
* `final` lets the host destroy the seed disk and suggest removing the VM and
  creating it again. The host never removes a VM because of a record, and treats
  a code or outcome it does not know as retryable.

Neither side is implemented.

### Conflicts with the existing rules

1. "mode 0600" for the key on the seed media (above, and in the security
   review's trust table) cannot be stored on FAT.
2. "The host keeps the public key/fingerprint for verification; it does not need
   the private key after writing the seed." The host keeps it, sealed, until
   completion, so that a retry can attach the same seed.
3. Guest sequence steps 2 and 3: removing the seed's key copy at import prevents
   resuming. The files stay until every step is done.
4. Guest sequence step 5, "on any failure write `error.json` with the stage/code
   and still remove usable seed secret material": a boot that is cut off writes
   nothing and removes nothing, and after a retryable failure (the table above)
   the original seed stays usable and on its media.
5. Guest sequence step 6 and the security review, "Seed media one-use and
   cleanup" ("delete the seed files in both success and failure paths", "On
   `complete.json` or `error.json` the host destroys the seed media"): the host
   cannot receive an error signal until something like the above exists, so on
   the failure path it destroys the media when the VM is off or removed, not on
   the signal.
6. The same section and the trust tables call the media "one-use" and
   "short-lived". One seed is written again for each retry, and it lives as long
   as the attempt: over an interrupted boot, and while a timed-out VM stays on.
7. The pin example uses `[127.0.0.1]:port` from `pin_from_seed`. Hyper-V VMs
   are pinned as `omsubsys-<vm id>` with `HostKeyAlias`, as the lifecycle
   backend already does, because their address changes.
