//! Guest completion and error signal files.
//!
//! The guest first-boot process writes exactly one of these files atomically
//! (write a temporary file in the same directory, `fsync`, rename) after it
//! has finished or failed:
//!
//! * `/var/lib/omsubsys/first-boot/complete.json`
//! * `/var/lib/omsubsys/first-boot/error.json`
//!
//! Both carry the seed's `provisioning_id` so a stale or reused seed's result
//! cannot be mistaken for the current provisioning run. The host validates
//! the signal against the seed it issued (and, for completion, the pinned
//! guest host key fingerprint).

use serde::{Deserialize, Serialize};

use crate::error::ContractError;
use crate::seed::FirstBootSeed;
use crate::ssh::{is_valid_sha256_fingerprint, parse_ssh_ed25519_public_key};
use crate::text::{
    is_clean_message, is_rfc3339_utc, is_valid_signal_token, validate_provisioning_id,
};

pub const SIGNAL_SCHEMA_VERSION: u32 = 1;
pub const COMPLETION_SIGNAL_PATH: &str = "/var/lib/omsubsys/first-boot/complete.json";
pub const ERROR_SIGNAL_PATH: &str = "/var/lib/omsubsys/first-boot/error.json";

/// Status value of a completion signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompletionStatus {
    #[serde(rename = "complete")]
    Complete,
}

/// Status value of an error signal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorStatus {
    #[serde(rename = "error")]
    Error,
}

/// Guest success signal written to [`COMPLETION_SIGNAL_PATH`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionSignal {
    pub schema_version: u32,
    pub provisioning_id: String,
    pub status: CompletionStatus,
    /// OpenSSH SHA-256 fingerprint of the imported guest host key.
    pub ssh_host_key_fingerprint_sha256: String,
    /// UTC RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub completed_at: String,
}

impl CompletionSignal {
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.schema_version != SIGNAL_SCHEMA_VERSION {
            return Err(ContractError::UnsupportedSchemaVersion {
                found: self.schema_version,
                expected: SIGNAL_SCHEMA_VERSION,
            });
        }
        validate_provisioning_id(&self.provisioning_id)?;
        let _ = self.status;
        if !is_valid_sha256_fingerprint(&self.ssh_host_key_fingerprint_sha256) {
            return Err(ContractError::InvalidSignal(
                "ssh_host_key_fingerprint_sha256 must be `SHA256:<43 unpadded base64 characters>`"
                    .into(),
            ));
        }
        validate_timestamp("completed_at", &self.completed_at)?;
        Ok(())
    }

    /// Validate this completion signal against the seed that started the run.
    pub fn validate_against_seed(&self, seed: &FirstBootSeed) -> Result<(), ContractError> {
        self.validate()?;
        seed.validate()?;
        if self.provisioning_id != seed.provisioning_id {
            return Err(ContractError::InvalidSignal(format!(
                "completion provisioning_id `{}` does not match seed `{}`",
                self.provisioning_id, seed.provisioning_id
            )));
        }
        let key = parse_ssh_ed25519_public_key(
            "guest_host_key.public_key",
            &seed.guest_host_key.public_key,
        )?;
        if self.ssh_host_key_fingerprint_sha256 != key.fingerprint_sha256 {
            return Err(ContractError::InvalidSignal(format!(
                "completion host key fingerprint does not match the seed host key ({})",
                key.fingerprint_sha256
            )));
        }
        Ok(())
    }
}

/// Guest failure signal written to [`ERROR_SIGNAL_PATH`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorSignal {
    pub schema_version: u32,
    pub provisioning_id: String,
    pub status: ErrorStatus,
    /// Lowercase kebab-case provisioning stage, e.g. `import-host-key`.
    pub stage: String,
    /// Lowercase kebab-case machine-readable error code.
    pub code: String,
    /// Single-line human-readable message without control characters.
    pub message: String,
    /// UTC RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
    pub failed_at: String,
}

impl ErrorSignal {
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.schema_version != SIGNAL_SCHEMA_VERSION {
            return Err(ContractError::UnsupportedSchemaVersion {
                found: self.schema_version,
                expected: SIGNAL_SCHEMA_VERSION,
            });
        }
        validate_provisioning_id(&self.provisioning_id)?;
        let _ = self.status;
        if !is_valid_signal_token(&self.stage) {
            return Err(ContractError::InvalidSignal(
                "stage must be 1-64 lowercase kebab-case characters".into(),
            ));
        }
        if !is_valid_signal_token(&self.code) {
            return Err(ContractError::InvalidSignal(
                "code must be 1-64 lowercase kebab-case characters".into(),
            ));
        }
        if !is_clean_message(&self.message, 1024) {
            return Err(ContractError::InvalidSignal(
                "message must be 1-1024 bytes without control characters".into(),
            ));
        }
        validate_timestamp("failed_at", &self.failed_at)?;
        Ok(())
    }
}

/// Parsed completion or error signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedSignal {
    Complete(CompletionSignal),
    Error(ErrorSignal),
}

impl SeedSignal {
    pub fn provisioning_id(&self) -> &str {
        match self {
            Self::Complete(signal) => &signal.provisioning_id,
            Self::Error(signal) => &signal.provisioning_id,
        }
    }
}

/// Parse either signal file and apply its validation rules.
pub fn parse_seed_signal(json: &[u8]) -> Result<SeedSignal, ContractError> {
    #[derive(Deserialize)]
    struct StatusProbe {
        status: String,
    }

    let probe: StatusProbe = serde_json::from_slice(json)
        .map_err(|error| ContractError::InvalidSignal(format!("malformed JSON: {error}")))?;
    match probe.status.as_str() {
        "complete" => {
            let signal: CompletionSignal = serde_json::from_slice(json)
                .map_err(|error| ContractError::InvalidSignal(error.to_string()))?;
            signal.validate()?;
            Ok(SeedSignal::Complete(signal))
        }
        "error" => {
            let signal: ErrorSignal = serde_json::from_slice(json)
                .map_err(|error| ContractError::InvalidSignal(error.to_string()))?;
            signal.validate()?;
            Ok(SeedSignal::Error(signal))
        }
        other => Err(ContractError::InvalidSignal(format!(
            "unknown signal status `{other}`"
        ))),
    }
}

/// Parse a signal and require its `provisioning_id` to match the expected
/// seed run.
pub fn parse_seed_signal_for(
    json: &[u8],
    expected_provisioning_id: &str,
) -> Result<SeedSignal, ContractError> {
    validate_provisioning_id(expected_provisioning_id)?;
    let signal = parse_seed_signal(json)?;
    if signal.provisioning_id() != expected_provisioning_id {
        return Err(ContractError::InvalidSignal(format!(
            "signal provisioning_id `{}` does not match expected `{expected_provisioning_id}`",
            signal.provisioning_id()
        )));
    }
    Ok(signal)
}

fn validate_timestamp(field: &'static str, value: &str) -> Result<(), ContractError> {
    if !is_rfc3339_utc(value) {
        return Err(ContractError::InvalidSignal(format!(
            "{field} must be a UTC RFC 3339 timestamp `YYYY-MM-DDTHH:MM:SSZ`"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_validation_rejects_bad_shapes() {
        assert!(is_rfc3339_utc("2026-12-20T15:04:05Z"));
        for bad in [
            "2026-12-20 15:04:05Z",
            "2026-13-20T15:04:05Z",
            "2026-12-20T24:04:05Z",
            "2026-12-20T15:04:05+00:00",
            "2026-12-20",
            "",
        ] {
            assert!(!is_rfc3339_utc(bad), "expected rejection for {bad:?}");
        }
    }

    #[test]
    fn timestamp_validation_rejects_impossible_calendar_dates() {
        assert!(is_rfc3339_utc("2024-02-29T00:00:00Z"));
        assert!(is_rfc3339_utc("2000-02-29T23:59:59Z"));
        for bad in [
            "2026-02-29T12:00:00Z",
            "2026-02-31T12:00:00Z",
            "2025-02-29T12:00:00Z",
            "2100-02-29T12:00:00Z",
            "2026-04-31T12:00:00Z",
            "2026-06-31T12:00:00Z",
            "2026-09-31T12:00:00Z",
            "2026-11-31T12:00:00Z",
            "2026-00-10T12:00:00Z",
            "2026-01-00T12:00:00Z",
            "2026-01-32T12:00:00Z",
        ] {
            assert!(!is_rfc3339_utc(bad), "expected rejection for {bad:?}");
        }

        // Signal parsing uses the same calendar validation.
        let impossible = br#"{
            "schema_version": 1,
            "provisioning_id": "3f0c8a52-9b7e-4c21-8d64-1a2b3c4d5e6f",
            "status": "error",
            "stage": "import-host-key",
            "code": "host-key-import-failed",
            "message": "impossible date fixture",
            "failed_at": "2026-02-31T12:00:00Z"
        }"#;
        assert!(matches!(
            parse_seed_signal(impossible),
            Err(ContractError::InvalidSignal(_))
        ));
    }
}
