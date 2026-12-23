//! Host destinations and endpoint validation shared by all clients.
use std::{fs, path::Path};

/// Existing on-disk target filename kept for profile upgrades.
pub const TARGET_FILE: &str = "omarchy-launchpad.local";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Host {
    Ssh(String),
    LocalVm {
        target: String,
        user: String,
        port: u16,
    },
}

impl Host {
    /// Parse a connectable target. A VM destination must name the guest user.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let target = raw.trim();
        if let Some(address) = target.strip_prefix("vm://") {
            let (user, port) = address.rsplit_once(':').ok_or("Expected vm://user:port")?;
            let port: u16 = port.parse().map_err(|_| "Invalid VM SSH port")?;
            if port == 0
                || !user
                    .as_bytes()
                    .first()
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                || !valid_ssh_component(user, b"_-.")
            {
                return Err("Invalid VM account or port".into());
            }
            return Ok(Self::LocalVm {
                target: target.into(),
                user: user.into(),
                port,
            });
        }
        let (user, host) = target.split_once('@').unwrap_or(("local", target));
        if !valid_ssh_component(user, b"._-:") || !valid_ssh_component(host, b"._-:") {
            return Err(format!(
                "Enter one SSH alias, user@host or vm://user:port in {TARGET_FILE}."
            ));
        }
        Ok(Self::Ssh(target.into()))
    }

    pub fn load_from(path: &Path) -> Result<Self, String> {
        let value = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if value.trim().is_empty() {
            return Err("No machine selected.".into());
        }
        Self::parse(&value)
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Ssh(name) => name,
            Self::LocalVm { target, .. } => target,
        }
    }
}

fn valid_ssh_component(value: &str, punctuation: &[u8]) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || punctuation.contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_is_one_ssh_operand() {
        for good in ["studio\n", "user@box", "user@fd00::1"] {
            assert!(Host::parse(good).is_ok());
        }
        for bad in ["", "-F", "user@", "@host", "two\nlines", "a@b@c", "ssh box"] {
            assert!(Host::parse(bad).is_err());
        }
    }

    #[test]
    fn vm_and_ssh_destinations_keep_their_own_syntax_and_diagnostics() {
        let vm = Host::parse(" vm://guest_1-a:02222\n").unwrap();
        assert!(matches!(
            vm,
            Host::LocalVm { target, user, port }
                if target == "vm://guest_1-a:02222" && user == "guest_1-a" && port == 2222
        ));
        let ssh = Host::parse(" .guest_1-a@fd00::1\n").unwrap();
        assert_eq!(ssh.name(), ".guest_1-a@fd00::1");
        for (raw, error) in [
            ("vm://guest", "Expected vm://user:port"),
            ("vm://guest:abc", "Invalid VM SSH port"),
            ("vm://guest:0", "Invalid VM account or port"),
            ("vm://guest:extra:22", "Invalid VM account or port"),
            (
                "guest@-host",
                "Enter one SSH alias, user@host or vm://user:port in omarchy-launchpad.local.",
            ),
        ] {
            assert_eq!(Host::parse(raw).unwrap_err(), error, "{raw}");
        }
    }

    #[test]
    fn vm_destinations_reject_invalid_accounts_and_ports() {
        let host = Host::parse("vm://guest:2222\n").unwrap();
        assert_eq!(host.name(), "vm://guest:2222");
        for invalid in [
            "vm://",
            "vm://:22",
            "vm://-bad:22",
            "vm://.bad:22",
            "vm://a@elsewhere:22",
            "vm://guest:0",
            "vm://guest:65536",
            "vm://guest:22\n-oProxyCommand",
        ] {
            assert!(Host::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn load_from_trims_target_and_rejects_empty_or_missing_files() {
        let root = std::env::temp_dir().join(format!("omsubsys-host-test-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("target.local");
        fs::write(&path, " studio \n").unwrap();
        assert_eq!(Host::load_from(&path).unwrap().name(), "studio");
        fs::write(&path, " \n").unwrap();
        assert_eq!(Host::load_from(&path).unwrap_err(), "No machine selected.");
        assert!(Host::load_from(&root.join("missing")).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
