//! Per-opened-app taskbar identity and window metadata model.
//!
//! Every remote app gets a deterministic AppUserModelID derived from the
//! machine identity and desktop app id. All windows of one viewer (one opened
//! app) share that id, while different apps and the launcher use distinct ids,
//! so the Windows taskbar and Alt-Tab treat each opened remote app as its own
//! application group. The Windows host applies these values to the process and
//! to each window's property store; this module is platform-neutral and unit
//! tested on the development host.

use crate::icon::{IconCache, MAX_ICON_BYTES};
use std::fmt;

/// AppUserModelID reserved for the omsubsys launcher (never used by viewers).
pub const LAUNCHER_AUMID: &str = "Omsubsys.Launcher";

const AUMID_MAX_LEN: usize = 128;
const MAX_IDENTITY_BYTES: usize = 512;
const MAX_DISPLAY_NAME_CHARS: usize = 120;

/// Identity of one opened remote application: the machine it belongs to and
/// the desktop entry id on that machine.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ViewerIdentity {
    pub machine_identity: String,
    pub app_id: String,
    pub app_name: Option<String>,
}

impl ViewerIdentity {
    /// Builds and validates an identity.
    pub fn new(
        machine_identity: impl Into<String>,
        app_id: impl Into<String>,
        app_name: Option<String>,
    ) -> Result<Self, String> {
        let identity = Self {
            machine_identity: machine_identity.into(),
            app_id: app_id.into(),
            app_name,
        };
        identity.validate()?;
        Ok(identity)
    }

    /// Validates machine and app fields plus optional display name.
    pub fn validate(&self) -> Result<(), String> {
        validate_identity_fields(&self.machine_identity, &self.app_id)?;
        if let Some(name) = &self.app_name {
            validate_display_name(name)?;
        }
        Ok(())
    }

    /// Safe storage key for this app on this machine (32 lowercase hex chars).
    pub fn key(&self) -> String {
        app_key(&self.machine_identity, &self.app_id)
    }

    /// Stable AppUserModelID for all viewer windows of this app.
    pub fn aumid(&self) -> String {
        derive_aumid(&self.machine_identity, &self.app_id)
    }

    /// Sanitized display name, falling back to the desktop app id.
    pub fn display_name(&self) -> String {
        self.app_name
            .as_deref()
            .map(sanitize_display_name)
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| sanitize_display_name(&self.app_id))
    }

    /// Whether a launch/reopen request addressed to this identity matches.
    pub fn matches(&self, machine_identity: &str, app_id: &str) -> bool {
        self.machine_identity == machine_identity && self.app_id == app_id
    }
}

/// Validates the machine identity and desktop app id used in keys, AUMIDs and
/// control-channel metadata.
pub fn validate_identity_fields(machine_identity: &str, app_id: &str) -> Result<(), String> {
    for (label, value) in [("machine identity", machine_identity), ("app id", app_id)] {
        if value.is_empty() {
            return Err(format!("{label} cannot be empty"));
        }
        if value.len() > MAX_IDENTITY_BYTES {
            return Err(format!("{label} exceeds {MAX_IDENTITY_BYTES} bytes"));
        }
        if value
            .chars()
            .any(|character| character.is_control() || character == '\0')
        {
            return Err(format!("{label} contains control characters"));
        }
        if value == "." || value == ".." || value.contains(['/', '\\']) {
            return Err(format!("{label} contains path separators or dot segments"));
        }
    }
    Ok(())
}

pub(crate) fn validate_display_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_IDENTITY_BYTES {
        return Err("app name must be 1-512 bytes".into());
    }
    if name
        .chars()
        .any(|character| character.is_control() || character == '\0')
    {
        return Err("app name contains control characters".into());
    }
    Ok(())
}

fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn labelled_hash(seed: u64, label: &[u8], value: &[u8]) -> u64 {
    let mut hash = fnv1a_update(seed, label);
    hash = fnv1a_update(hash, &(value.len() as u64).to_le_bytes());
    fnv1a_update(hash, value)
}

/// Deterministic, collision-resistant-enough storage key for machine+app.
///
/// Uses two independent FNV-1a passes with length-prefixed fields so
/// `("ab", "c")` and `("a", "bc")` cannot alias.
pub fn app_key(machine_identity: &str, app_id: &str) -> String {
    let first = labelled_hash(
        0xcbf2_9ce4_8422_2325,
        b"omsubsys-app-key-1",
        machine_identity.as_bytes(),
    );
    let first = labelled_hash(first, b"app", app_id.as_bytes());
    let second = labelled_hash(
        0x8422_2325_cbf2_9ce4,
        b"omsubsys-app-key-2",
        machine_identity.as_bytes(),
    );
    let second = labelled_hash(second, b"app", app_id.as_bytes());
    format!("{first:016x}{second:016x}")
}

/// Deterministic safe cache directory component for a machine identity.
pub fn machine_key(machine_identity: &str) -> String {
    let first = labelled_hash(
        0x9e37_79b9_7f4a_7c15,
        b"omsubsys-machine-1",
        machine_identity.as_bytes(),
    );
    let second = labelled_hash(
        0x517c_c1b7_2722_0a95,
        b"omsubsys-machine-2",
        machine_identity.as_bytes(),
    );
    format!("{first:016x}{second:016x}")
}

/// Derives the per-app AppUserModelID. Different machines or apps produce
/// distinct ids; every id is distinct from [`LAUNCHER_AUMID`].
pub fn derive_aumid(machine_identity: &str, app_id: &str) -> String {
    let machine = labelled_hash(
        0xcbf2_9ce4_8422_2325,
        b"omsubsys-aumid-machine",
        machine_identity.as_bytes(),
    );
    let app = app_key(machine_identity, app_id);
    let aumid = format!("Omsubsys.Viewer.{machine:016x}.{app}");
    debug_assert!(aumid.len() <= AUMID_MAX_LEN);
    aumid
}

/// Cleans a display name for taskbar/Alt-Tab surfaces: controls and line
/// breaks become spaces, whitespace collapses, and the length is bounded.
pub fn sanitize_display_name(raw: &str) -> String {
    let mut cleaned = String::new();
    let mut pending_space = false;
    let mut length = 0;
    for character in raw.chars() {
        if character.is_control() || character.is_whitespace() {
            pending_space = !cleaned.is_empty();
            continue;
        }
        let added = 1 + usize::from(pending_space);
        if length + added > MAX_DISPLAY_NAME_CHARS {
            break;
        }
        if pending_space {
            cleaned.push(' ');
            pending_space = false;
        }
        cleaned.push(character);
        length += added;
    }
    cleaned
}

/// Chooses the taskbar/window title: the remote window title when present,
/// otherwise the app display name.
pub fn window_title(window_title: &str, app_display_name: &str) -> String {
    let cleaned = sanitize_display_name(window_title);
    if cleaned.is_empty() {
        let fallback = sanitize_display_name(app_display_name);
        if fallback.is_empty() {
            "omsubsys-viewer".into()
        } else {
            fallback
        }
    } else {
        cleaned
    }
}

/// Quotes one command-line argument following Windows backslash/quote rules.
///
/// This is Win32 `CommandLineToArgvW`/`CreateProcessW` quoting, not shell
/// escaping. Arguments that look like options are quoted so they stay visually
/// attached to their value position.
fn quote_argument(argument: &str) -> String {
    if !argument.is_empty()
        && !argument.starts_with('-')
        && !argument
            .chars()
            .any(|character| matches!(character, ' ' | '\t' | '"'))
    {
        return argument.to_owned();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0usize;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    quoted.push('\\');
                }
                quoted.push('"');
                backslashes = 0;
            }
            other => {
                for _ in 0..backslashes {
                    quoted.push('\\');
                }
                backslashes = 0;
                quoted.push(other);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        quoted.push('\\');
    }
    quoted.push('"');
    quoted
}

/// Relaunch command stored in the window property store so Windows shell
/// features can reopen the app. Contains only non-secret identity values.
///
/// The returned string is a Win32 command line intended for
/// `CreateProcessW`/`ShellExecute` relaunch parsing (or the viewer CLI's
/// parser, which consumes the token after each flag as its value even when it
/// begins with `--`). It is **not** shell-escaped: callers must never pass it
/// through `cmd.exe /c`, PowerShell, or another shell. Guest-controlled values
/// are quoted with Win32 backslash/quote rules; option-like values are quoted
/// as well so they remain unambiguously values of `--machine-id`, `--app-id`
/// and `--app-name`.
pub fn relaunch_command(executable: &str, identity: &ViewerIdentity) -> String {
    let mut parts = vec![
        quote_argument(executable),
        "--machine-id".into(),
        quote_argument(&identity.machine_identity),
        "--app-id".into(),
        quote_argument(&identity.app_id),
    ];
    if let Some(name) = &identity.app_name {
        parts.push("--app-name".into());
        parts.push(quote_argument(name));
    }
    parts.join(" ")
}

/// Window/process taskbar properties derived for one opened app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskbarApplication {
    pub aumid: String,
    pub display_name: String,
    pub relaunch_command: String,
    pub app_key: String,
    pub icon_seed: String,
}

impl TaskbarApplication {
    pub fn from_identity(identity: &ViewerIdentity, executable: &str) -> Self {
        let display_name = identity.display_name();
        let app_key = identity.key();
        Self {
            aumid: identity.aumid(),
            relaunch_command: relaunch_command(executable, identity),
            icon_seed: app_key.clone(),
            app_key,
            display_name,
        }
    }

    /// Title for a new or renamed host window.
    pub fn title_for(&self, remote_title: &str) -> String {
        window_title(remote_title, &self.display_name)
    }

    /// Loads the cached remote icon for this app, if present and valid.
    pub fn cached_icon(&self, cache: &IconCache, identity: &ViewerIdentity) -> Option<Vec<u8>> {
        cache
            .load(&identity.machine_identity, &identity.app_id)
            .filter(|bytes| bytes.len() <= MAX_ICON_BYTES)
    }
}

impl fmt::Display for TaskbarApplication {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.aumid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(machine: &str, app: &str) -> ViewerIdentity {
        ViewerIdentity::new(machine, app, Some(format!("{app} name"))).expect("valid identity")
    }

    #[test]
    fn aumids_are_deterministic_distinct_and_well_formed() {
        let firefox_a = derive_aumid("studio", "firefox.desktop");
        let firefox_b = derive_aumid("studio", "firefox.desktop");
        assert_eq!(firefox_a, firefox_b);
        assert_eq!(firefox_a, identity("studio", "firefox.desktop").aumid());
        assert_ne!(firefox_a, derive_aumid("studio", "paint.desktop"));
        assert_ne!(firefox_a, derive_aumid("laptop", "firefox.desktop"));
        assert_ne!(firefox_a, LAUNCHER_AUMID);

        for aumid in [
            firefox_a,
            derive_aumid("studio", "paint.desktop"),
            derive_aumid(&"m".repeat(512), &"a".repeat(512)),
        ] {
            assert!(aumid.len() <= AUMID_MAX_LEN);
            assert!(aumid.starts_with("Omsubsys.Viewer."));
            assert!(aumid.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
            }));
            assert!(!aumid.contains(' '));
            assert_ne!(aumid, LAUNCHER_AUMID);
        }
    }

    #[test]
    fn app_keys_cannot_alias_across_field_boundaries() {
        assert_eq!(
            app_key("studio", "firefox.desktop"),
            app_key("studio", "firefox.desktop")
        );
        assert_ne!(
            app_key("studio", "a.desktop"),
            app_key("studio2", "a.desktop")
        );
        assert_ne!(app_key("ab", "c"), app_key("a", "bc"));
        assert_ne!(
            app_key("studio", "firefox.desktop"),
            app_key("laptop", "firefox.desktop")
        );
        let key = app_key("studio", "firefox.desktop");
        assert_eq!(key.len(), 32);
        assert!(
            key.bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        assert_eq!(machine_key("studio").len(), 32);
        assert_ne!(machine_key("studio"), machine_key("laptop"));
    }

    #[test]
    fn identity_validation_rejects_unsafe_values() {
        assert!(ViewerIdentity::new("studio", "firefox.desktop", None).is_ok());
        assert!(ViewerIdentity::new("", "app", None).is_err());
        assert!(ViewerIdentity::new("studio", "", None).is_err());
        assert!(ViewerIdentity::new("studio", "bad\napp", None).is_err());
        assert!(ViewerIdentity::new("../", "app", None).is_err());
        assert!(ViewerIdentity::new("studio", "..\\app", None).is_err());
        assert!(ViewerIdentity::new("studio", "app", Some("bad\u{0}name".into())).is_err());
        assert!(ViewerIdentity::new("x".repeat(MAX_IDENTITY_BYTES + 1), "app", None).is_err());
        assert!(ViewerIdentity::new("studio", "app", Some(String::new())).is_err());
        let identity = identity("studio", "firefox.desktop");
        assert!(identity.matches("studio", "firefox.desktop"));
        assert!(!identity.matches("studio", "paint.desktop"));
        assert!(!identity.matches("laptop", "firefox.desktop"));
    }

    #[test]
    fn display_names_and_titles_are_cleaned_and_fall_back_to_app() {
        assert_eq!(
            sanitize_display_name("  Paint\t\u{7}\n Studio  "),
            "Paint Studio"
        );
        assert_eq!(sanitize_display_name("\n\t"), "");
        let long = "x".repeat(400);
        assert_eq!(
            sanitize_display_name(&long).chars().count(),
            MAX_DISPLAY_NAME_CHARS
        );

        assert_eq!(
            window_title("Untitled - Paint", "Paint"),
            "Untitled - Paint"
        );
        assert_eq!(window_title("   ", "Paint"), "Paint");
        assert_eq!(window_title("", "  "), "omsubsys-viewer");

        let unnamed = ViewerIdentity::new("studio", "paint.desktop", None).expect("valid");
        assert_eq!(unnamed.display_name(), "paint.desktop");
        assert_eq!(
            identity("studio", "paint.desktop").display_name(),
            "paint.desktop name"
        );
    }

    #[test]
    fn relaunch_commands_quote_paths_and_never_include_secrets() {
        let id = identity("user@studio", "firefox.desktop");
        let command = relaunch_command(r"C:\Program Files\omsubsys\omsubsys-viewer.exe", &id);
        assert!(command.starts_with(r#""C:\Program Files\omsubsys\omsubsys-viewer.exe" --machine-id user@studio --app-id firefox.desktop --app-name "firefox.desktop name""#));
        assert!(!command.contains("token"));
        let command = relaunch_command("viewer.exe", &identity("studio", "app with space"));
        assert!(command.contains(r#"--app-id "app with space""#));
        // Option-like display names stay quoted and remain the value token
        // immediately after --app-name.
        let option_like =
            ViewerIdentity::new("studio", "paint.desktop", Some("--app-id".into())).unwrap();
        let command = relaunch_command("viewer.exe", &option_like);
        assert!(command.ends_with(r#"--app-name "--app-id""#));

        let app = TaskbarApplication::from_identity(&id, "C:\\omsubsys\\viewer.exe");
        assert_eq!(app.aumid, id.aumid());
        assert_eq!(app.display_name, "firefox.desktop name");
        assert_eq!(app.title_for("Inbox - Firefox"), "Inbox - Firefox");
        assert_eq!(app.title_for(""), "firefox.desktop name");
        assert_eq!(app.to_string(), app.aumid);
        assert_eq!(app.app_key, id.key());
    }
}
