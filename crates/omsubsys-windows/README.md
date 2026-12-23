# omsubsys-windows

Shared Windows security primitives for the omsubsys launcher and viewer. The
crate keeps app-data ACLs, DPAPI, named pipes and isolated process creation in
one library so neither UI reimplements or weakens them.

## Public surface

- **App data (`appdata`)** — `AppData::open(product)` resolves
  `FOLDERID_LocalAppData` through `SHGetKnownFolderPath` and creates
  `%LOCALAPPDATA%\<product>` with an owner-only protected DACL. `ensure_dir`,
  `write_file` (atomic temp file + `MoveFileExW`), and `read_file` reject path
  traversal; directory creation, file creation and protection reject reparse
  points. Files and directories get the current user explicitly as owner and a
  protected DACL with explicit ACEs only for the current user and LOCAL SYSTEM
  (`O:<sid>D:P(A;...;FA;;;SY)(A;...;FA;;;<sid>)`); pre-existing objects are
  updated with `OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION |
  PROTECTED_DACL_SECURITY_INFORMATION`, failing closed if ownership/DACL
  replacement is denied. Inherited Users/Everyone/Authenticated Users access
  is removed. `write_private_file` requires the parent to already exist and
  should target an owner-only/AppData directory; it secures the temporary
  sibling and destination file but does not tighten the parent.
  `protect_ssh_private_key(path)` tightens an existing regular SSH key file to
  that same owner-only owner + DACL. `path_has_owner_only_acl(path)` inspects an
  existing object and returns `Ok(true)` only for a regular non-reparse file
  owned by the current user with a protected DACL containing explicit allow
  ACEs solely for the current user and LOCAL SYSTEM and no inherited ACEs
  (`Ok(false)` for policy mismatch, errors for missing/inspection failures);
  `verify_owner_only(path)` wraps it as `Ok(())`/`PermissionDenied`.
  `inspect_dacl` validates ACE/SID byte bounds with a portable pure parser
  before any `ACCESS_ALLOWED_ACE` cast or `IsValidSid`/`GetLengthSid` call
  (malformed/truncated ACLs fail closed), frees the descriptor on every error
  path after `GetNamedSecurityInfoW`, and rejects both inherited (0x10) and
  inherit-only (0x08) ACEs in the owner-only verifier.
- **Secrets (`secret`)** — `Secret` and `SecretString` redact `Debug` output and
  zeroize memory on drop. `protect_secret` / `unprotect_secret` use per-user
  DPAPI (`CryptProtectData` / `CryptUnprotectData`) with
  `CRYPTPROTECT_UI_FORBIDDEN` and no machine scope; DPAPI output buffers are
  zeroed before `LocalFree`. `write_protected_secret` /
  `read_protected_secret` combine DPAPI with owner-only atomic files, and
  `generate_secret` produces random VM/sudo secrets.
- **Randomness (`random`)** — `random_bytes` uses `BCryptGenRandom` with
  `BCRYPT_USE_SYSTEM_PREFERRED_RNG`; `random_token` returns a 256-bit token as
  64 lowercase hex characters in a redacted `SecretString`.
- **Named pipes (`pipe`)** — `PipeServer::new(prefix)` creates a single-instance
  pipe named `\\.\pipe\<prefix>-<random token>` with
  `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, and a protected
  current-user-only DACL. The unguessable random name prevents guessing and
  squatting, while the DACL plus peer identity check is the authorization
  boundary. `accept` waits for a client, impersonates the connected client with
  `ImpersonateNamedPipeClient`, reads the impersonation thread token's user SID
  via `OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, TRUE, ...)`, compares
  it to the current user, and always calls `RevertToSelf` before returning
  (including failures); any failure or mismatch disconnects and rejects with
  `PermissionDenied` (fail closed). `PipeClient::connect` opens the client end
  with `SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION` so the server can
  verify identity without gaining full impersonation rights. `PipeEndpoint::new_shared`
  describes one random multi-client pipe name and peer-SID expectation; the
  accept loop calls `bind_first` once, blocks in `PipeServer::accept`, and only
  after it returns binds the next single pending listening instance with
  `bind_next` (retrying transient failures with backoff). Every instance applies
  the same current-user DACL and peer identity check. `PipeClient::wait_for_available`
  wraps `WaitNamedPipeW` for bounded `ERROR_PIPE_BUSY` retries. The optional
  `test-support` feature exposes `PipeServer::new_with_expected_sid_for_test`
  for integration tests that need to exercise the peer-identity rejection path.
- **Named mutex (`lock`)** — `NamedMutex::acquire(name, timeout)` opens/creates
  a `Local\...` mutex with a current-user-only protected DACL and waits with a
  bounded timeout (`TimedOut` on expiry). Dropping the guard calls
  `ReleaseMutex`; the kernel releases ownership automatically if the process
  exits, so there are no stale lock files. Used by the viewer control channel to
  serialize single-instance probe, publish and cleanup across processes.
- **Process launch (`process`)** — `ProcessSpec` starts with
  `Environment::sanitized()`, an allowlist that drops credential variables
  (`*_TOKEN`, `*_SECRET`, `AWS_*`, `SSH_AUTH_SOCK`, passwords, etc.).
  `spawn` calls `CreateProcessW` with `CREATE_NO_WINDOW`,
  `CREATE_UNICODE_ENVIRONMENT`, `bInheritHandles = FALSE`, a suspended start
  followed by assignment to a kill-on-close Job Object, then resume. Secrets
  must not be passed as arguments; arguments are visible in the process command
  line and `ProcessSpec` `Debug` prints program/arguments (environment `Debug`
  prints key names only, omitting values), while `Secret`/`SecretString`
  `Debug` is redacted. Use DPAPI-protected owner-only files for credentials and
  pass only non-secret parameters such as pipe names as arguments.

  `spawn_supervised_command(&mut std::process::Command)` is the piped-stdio
  counterpart used by the Windows SSH transport (`omsubsys-windows-ssh`):
  callers configure their own explicit environment (for example from
  `Environment::sanitized()`), and the function applies `CREATE_NO_WINDOW` and
  `CREATE_SUSPENDED`, spawns with piped stdin/stdout/stderr, assigns the child
  to a kill-on-close Job Object, resumes its primary thread (found by pid in a
  Toolhelp snapshot because the standard library hides the thread handle), and
  returns the pipe handles plus a thread-safe `SupervisedProcess` with
  `try_wait`/`terminate`/`id` and explicit terminate-on-drop. Its environment
  is never inherited implicitly; no extra handles are made inheritable beyond
  the standard library's own child pipe ends. The Job Object is created before
  spawning; because `std::process::Command` cannot pass the `STARTUPINFOEX`
  job-list attribute, the suspended child is assigned immediately after spawn
  and every assignment failure terminates that suspended child. A parent crash
  in the narrow spawn-to-assignment window can leave only a suspended process
  that has never executed user code.

## Security properties and threat boundaries

- **Defends against:** other local users reading app data, SSH keys, DPAPI
  blobs or named pipes; pipe squatting; unauthenticated remote pipe clients;
  another local user connecting to a pipe; parent credential environment
  leaking into helper/viewer children; leaking handles into children; process
  trees outliving the launcher; accidental path traversal under LocalAppData;
  accidental secret exposure through `Debug` output or arguments.
- **Does not defend against:** a compromised process running as the same user
  (it can read that user's DPAPI blobs and same-user pipes by design), malware
  with administrator/SYSTEM rights, malicious code injected into the launcher
  or viewer, or plaintext already present in caller-owned buffers. DPAPI is
  per-user/per-machine; losing the user profile or resetting credentials can
  make blobs unrecoverable. `Environment::sanitized` intentionally keeps
  non-secret system variables such as `PATH` and `SystemRoot`.
- **Non-goals:** app-level message authentication inside the pipe protocol,
  sandboxing the child into a lower-privilege token/AppContainer, antivirus or
  code-integrity policy.

## Verification status

Host tests (macOS) cover portable logic: path/product validation, environment
allowlist and encoding, Windows command-line quoting and NUL rejection, `Debug`
redaction, and off-Windows `Unsupported` errors. Both
`x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` targets are
compile-checked (including clippy and test code); their Windows-gated tests are
not executed on the macOS authoring host.

The Windows-gated tests in this crate are **compile-verified but not
runtime-verified on the authoring host**. They cover `FOLDERID_LocalAppData`
resolution and ACL inspection, atomic private file writes, SSH key ACL
tightening, owner-only ACL verifier acceptance of private files and rejection
of permissive/inherited files and directories, DPAPI round-trip/tamper
rejection, token uniqueness, named pipe current-user round-trip and
mismatched-identity rejection, and sanitized child environment launch. They must
run on Windows CI/hardware before relying on runtime behavior.

Still pending Windows runtime coverage:

- `ImpersonateNamedPipeClient` + `OpenThreadToken(TOKEN_QUERY, OpenAsSelf=TRUE)`
  succeeding against a client opened with `SECURITY_IDENTIFICATION`, and
  `RevertToSelf` restoring the server thread on both success and failure paths.
- Owner-in-SDDL creation (`CreateDirectoryW`/`CreateFileW`/`CreateNamedPipeW`)
  and `SetNamedSecurityInfoW(OWNER_SECURITY_INFORMATION | ...)` behavior on
  Windows CI accounts, including the fail-closed path when ownership cannot be
  changed.
- A real second Windows user connecting to a pipe (requires a second local
  account; the test suite covers the identity-mismatch rejection path with an
  injected expected SID).
- Job Object kill-on-close behavior on abnormal launcher termination.
- Windows integration wiring in the actual launcher/viewer binaries, which are
  being built separately; both roles must import these primitives rather than
  reimplementing ACLs, DPAPI, pipes or process setup.
