// Dosya Yolu: REPO_ROOT/rust/crates/package-engine/src/shortcut_receipt.rs
// Amac: Signed Windows kisayol kayitlarini release ve manifest action ile baglamak
// Modul - Rust Package Evidence
// Version: 0.1.0
// Aciklama: Bounded JSON ve salt okunur mevcut durum siniflandirmasi
// Bagimli Oldugu Katman: Service | Security

use std::{collections::HashSet, error::Error, fmt};

use serde::{Deserialize, Serialize};
use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest,
    integrations::{WindowsIntegrationPolicy, WindowsShortcutIntegration, WindowsShortcutLocation},
    package_id::PackageId,
    semantic_version::SemanticVersion,
};

const FORMAT_VERSION: u32 = 1;
const MAX_RECEIPT_BYTES: usize = 128 * 1024;
const MAX_LINK_BYTES: u64 = 1024 * 1024;

#[derive(Debug)]
pub enum ShortcutReceiptError {
    Json(serde_json::Error),
    Invalid(&'static str),
}

impl fmt::Display for ShortcutReceiptError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(error) => write!(formatter, "Shortcut receipt JSON is invalid: {error}"),
            Self::Invalid(message) => write!(formatter, "Shortcut receipt is invalid: {message}"),
        }
    }
}

impl Error for ShortcutReceiptError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Json(error) => Some(error),
            Self::Invalid(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum ShortcutLocation {
    Desktop,
    StartMenu,
}

impl From<WindowsShortcutLocation> for ShortcutLocation {
    fn from(value: WindowsShortcutLocation) -> Self {
        match value {
            WindowsShortcutLocation::Desktop => Self::Desktop,
            WindowsShortcutLocation::StartMenu => Self::StartMenu,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct RecordedShortcut {
    action_id: String,
    name: String,
    location: ShortcutLocation,
    executable_relative_path: String,
    target_sha256: String,
    link_sha256: String,
    link_size_bytes: u64,
}

impl RecordedShortcut {
    pub fn new(
        action: &WindowsShortcutIntegration,
        target_digest: &ArtifactDigest,
        link: &ShortcutObservation,
    ) -> Result<Self, ShortcutReceiptError> {
        if !link.valid() {
            return Err(ShortcutReceiptError::Invalid(
                "invalid shortcut observation",
            ));
        }
        Ok(Self {
            action_id: action.id().to_owned(),
            name: action.name().to_owned(),
            location: action.location().into(),
            executable_relative_path: action.executable_relative_path().to_owned(),
            target_sha256: target_digest.to_string(),
            link_sha256: link.sha256.clone(),
            link_size_bytes: link.size_bytes,
        })
    }

    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    fn matches_action(&self, action: &WindowsShortcutIntegration) -> bool {
        self.action_id == action.id()
            && self.name == action.name()
            && self.location == ShortcutLocation::from(action.location())
            && self.executable_relative_path == action.executable_relative_path()
            && canonical_digest(&self.target_sha256)
            && canonical_digest(&self.link_sha256)
            && (1..=MAX_LINK_BYTES).contains(&self.link_size_bytes)
    }
}

fn canonical_digest(value: &str) -> bool {
    ArtifactDigest::parse_sha256(value).is_ok_and(|digest| digest.as_str() == value)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutReceipt {
    format_version: u32,
    package_id: String,
    version: String,
    artifact_sha256: String,
    shortcuts: Vec<RecordedShortcut>,
}

impl ShortcutReceipt {
    pub fn new(
        package: &PackageId,
        version: &SemanticVersion,
        artifact: &ArtifactDigest,
        policy: &WindowsIntegrationPolicy,
        shortcuts: Vec<RecordedShortcut>,
    ) -> Result<Self, ShortcutReceiptError> {
        let receipt = Self {
            format_version: FORMAT_VERSION,
            package_id: package.to_string(),
            version: version.to_string(),
            artifact_sha256: artifact.to_string(),
            shortcuts,
        };
        receipt.validate_for(package, version, artifact, policy)?;
        Ok(receipt)
    }

    /// Decode only against an independently verified release and its policy.
    /// The local record remains unauthenticated; matching bytes are not consent.
    pub fn decode(
        bytes: &[u8],
        package: &PackageId,
        version: &SemanticVersion,
        artifact: &ArtifactDigest,
        policy: &WindowsIntegrationPolicy,
    ) -> Result<Self, ShortcutReceiptError> {
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(ShortcutReceiptError::Invalid("receipt exceeds size limit"));
        }
        let receipt: Self = serde_json::from_slice(bytes).map_err(ShortcutReceiptError::Json)?;
        receipt.validate_for(package, version, artifact, policy)?;
        Ok(receipt)
    }

    pub fn encode(&self) -> Result<Vec<u8>, ShortcutReceiptError> {
        let bytes = serde_json::to_vec(self).map_err(ShortcutReceiptError::Json)?;
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(ShortcutReceiptError::Invalid("receipt exceeds size limit"));
        }
        Ok(bytes)
    }

    pub fn entry(&self, action_id: &str) -> Option<&RecordedShortcut> {
        self.shortcuts
            .iter()
            .find(|item| item.action_id == action_id)
    }

    fn validate_for(
        &self,
        package: &PackageId,
        version: &SemanticVersion,
        artifact: &ArtifactDigest,
        policy: &WindowsIntegrationPolicy,
    ) -> Result<(), ShortcutReceiptError> {
        if self.format_version != FORMAT_VERSION
            || self.package_id != package.as_str()
            || self.version != version.to_string()
            || self.artifact_sha256 != artifact.as_str()
            || self.shortcuts.len() != policy.shortcuts().len()
        {
            return Err(ShortcutReceiptError::Invalid(
                "release identity or action count mismatch",
            ));
        }
        let mut seen = HashSet::new();
        for entry in &self.shortcuts {
            if !seen.insert(entry.action_id.as_str())
                || !policy
                    .shortcuts()
                    .iter()
                    .any(|action| entry.matches_action(action))
            {
                return Err(ShortcutReceiptError::Invalid(
                    "unknown, duplicate or changed action",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutObservation {
    pub size_bytes: u64,
    pub sha256: String,
}

impl ShortcutObservation {
    fn valid(&self) -> bool {
        (1..=MAX_LINK_BYTES).contains(&self.size_bytes) && canonical_digest(&self.sha256)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutStatus {
    Vacant,
    Foreign,
    RecordedMissing,
    RecordedBytesMatch,
    RecordedChanged,
    InvalidObservation,
}

/// A read-only comparison, never permission to overwrite or remove.
/// The caller must establish actual path/object identity and provenance.
pub fn classify_shortcut(
    recorded: Option<&RecordedShortcut>,
    observed: Option<&ShortcutObservation>,
) -> ShortcutStatus {
    match (recorded, observed) {
        (_, Some(value)) if !value.valid() => ShortcutStatus::InvalidObservation,
        (None, None) => ShortcutStatus::Vacant,
        (None, Some(_)) => ShortcutStatus::Foreign,
        (Some(_), None) => ShortcutStatus::RecordedMissing,
        (Some(entry), Some(value))
            if entry.link_size_bytes == value.size_bytes && entry.link_sha256 == value.sha256 =>
        {
            ShortcutStatus::RecordedBytesMatch
        }
        (Some(_), Some(_)) => ShortcutStatus::RecordedChanged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(byte: char) -> ShortcutObservation {
        ShortcutObservation {
            size_bytes: 100,
            sha256: byte.to_string().repeat(64),
        }
    }

    #[test]
    fn receipt_is_bound_to_release_and_exact_manifest_actions() {
        let package = PackageId::parse("qa.shortcuts").unwrap();
        let version = SemanticVersion::parse("1.0.0").unwrap();
        let artifact = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "bin/app.exe",
        )
        .unwrap();
        let policy = WindowsIntegrationPolicy::new(vec![action.clone()], vec![]).unwrap();
        let entry = RecordedShortcut::new(&action, &artifact, &observation('b')).unwrap();
        let receipt =
            ShortcutReceipt::new(&package, &version, &artifact, &policy, vec![entry]).unwrap();
        let bytes = receipt.encode().unwrap();
        assert_eq!(
            ShortcutReceipt::decode(&bytes, &package, &version, &artifact, &policy).unwrap(),
            receipt
        );
        let other_version = SemanticVersion::parse("2.0.0").unwrap();
        assert!(
            ShortcutReceipt::decode(&bytes, &package, &other_version, &artifact, &policy).is_err()
        );
        let mut tampered: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        tampered["Shortcuts"][0]["ExecutableRelativePath"] = serde_json::json!("other.exe");
        assert!(
            ShortcutReceipt::decode(
                &serde_json::to_vec(&tampered).unwrap(),
                &package,
                &version,
                &artifact,
                &policy,
            )
            .is_err()
        );
        tampered["Shortcuts"][0]["Path"] = serde_json::json!("C:/foreign.lnk");
        assert!(
            ShortcutReceipt::decode(
                &serde_json::to_vec(&tampered).unwrap(),
                &package,
                &version,
                &artifact,
                &policy,
            )
            .is_err()
        );
    }

    #[test]
    fn shortcut_comparison_distinguishes_foreign_missing_and_changed_bytes() {
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "app.exe",
        )
        .unwrap();
        let digest = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        let recorded = RecordedShortcut::new(&action, &digest, &observation('b')).unwrap();
        assert_eq!(classify_shortcut(None, None), ShortcutStatus::Vacant);
        assert_eq!(
            classify_shortcut(None, Some(&observation('b'))),
            ShortcutStatus::Foreign
        );
        assert_eq!(
            classify_shortcut(Some(&recorded), None),
            ShortcutStatus::RecordedMissing
        );
        assert_eq!(
            classify_shortcut(Some(&recorded), Some(&observation('b'))),
            ShortcutStatus::RecordedBytesMatch
        );
        assert_eq!(
            classify_shortcut(Some(&recorded), Some(&observation('c'))),
            ShortcutStatus::RecordedChanged
        );
        assert_eq!(
            classify_shortcut(Some(&recorded), Some(&observation('z'))),
            ShortcutStatus::InvalidObservation
        );
    }
}
