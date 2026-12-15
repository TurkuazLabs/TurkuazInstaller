// Dosya Yolu: REPO_ROOT/rust/crates/operation-journal/src/retention.rs
// Amac: Eski surum temizligi icin kalici niyet ve monoton dosya ilerlemesi
// Modul - Rust Repository Contract
// Version: 0.1.7
// Aciklama: Imzali kaynak kimligi ve korunan surumleri tek journal kaydina baglar
// Bagimli Oldugu Katman: Repo | Security

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest, operation::InstallerOperationPhase,
};

use super::JournalError;

const MAX_FILES: usize = 1024;
const MAX_PATH_BYTES: usize = 1024;
const MAX_TOTAL_BYTES: u64 = 32 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct RetentionIdentity {
    pub directory_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_root_identity: Option<String>,
    pub active_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_active_identity: Option<String>,
    pub rollback_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_rollback_identity: Option<String>,
    pub artifact_sha256: String,
    pub trust_policy_sha256: String,
    pub inventory_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct RetentionFile {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows_file_identity: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct RetentionCleanupPlan {
    identity: RetentionIdentity,
    files: Vec<RetentionFile>,
    confirmed_prefix: usize,
    disposition_pending: bool,
}

fn invalid(message: &'static str) -> JournalError {
    JournalError::InvalidEntry(message)
}

fn valid_digest(value: &str) -> bool {
    ArtifactDigest::parse_sha256(value).is_ok_and(|digest| digest.as_str() == value)
}

fn valid_windows_identity(value: &str) -> bool {
    let Some((volume, file)) = value.split_once(':') else {
        return false;
    };
    let canonical_hex = |part: &str, length| {
        part.len() == length
            && part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    };
    canonical_hex(volume, 16) && canonical_hex(file, 32) && file.bytes().any(|byte| byte != b'0')
}

pub(super) fn safe_segment(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 255
        || value.ends_with('.')
        || value.ends_with(' ')
        || value == "."
        || value == ".."
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        || value.bytes().any(|byte| b"\\/:<>|\"?*".contains(&byte))
    {
        return false;
    }
    let stem = value
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(suffix, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
            })
        })
}

pub(super) fn safe_key(value: &str) -> bool {
    safe_segment(value)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
}

impl RetentionCleanupPlan {
    /// Digest of the ordered, compact JSON file list. Progress is not included.
    pub fn inventory_sha256(files: &[RetentionFile]) -> Result<String, JournalError> {
        let bytes = serde_json::to_vec(files).map_err(JournalError::Json)?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    /// @dev-id TIZ-RETENTION-PLAN-010
    /// Construct a bounded plan. No filesystem ownership is inferred here.
    pub fn new(
        identity: RetentionIdentity,
        files: Vec<RetentionFile>,
    ) -> Result<Self, JournalError> {
        let plan = Self {
            identity,
            files,
            confirmed_prefix: 0,
            disposition_pending: false,
        };
        plan.validate()?;
        Ok(plan)
    }

    pub fn identity(&self) -> &RetentionIdentity {
        &self.identity
    }

    pub fn files(&self) -> &[RetentionFile] {
        &self.files
    }

    pub fn confirmed_prefix(&self) -> usize {
        self.confirmed_prefix
    }

    pub fn disposition_pending(&self) -> bool {
        self.disposition_pending
    }

    /// Record intent before disposition. A pending intent is ambiguous on restart.
    pub fn begin_next(&mut self) -> Result<(), JournalError> {
        if self.disposition_pending || self.confirmed_prefix >= self.files.len() {
            return Err(invalid("retention disposition cannot begin"));
        }
        self.disposition_pending = true;
        Ok(())
    }

    /// Caller must independently verify the exact file disposition outcome first.
    pub fn confirm_next(&mut self) -> Result<(), JournalError> {
        if !self.disposition_pending || self.confirmed_prefix >= self.files.len() {
            return Err(invalid("retention disposition cannot be confirmed"));
        }
        self.confirmed_prefix += 1;
        self.disposition_pending = false;
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), JournalError> {
        let identity = &self.identity;
        if !safe_key(&identity.directory_key)
            || !safe_key(&identity.active_key)
            || identity
                .directory_key
                .eq_ignore_ascii_case(&identity.active_key)
            || identity.rollback_key.as_ref().is_some_and(|key| {
                !safe_key(key) || key.eq_ignore_ascii_case(&identity.directory_key)
            })
            || !valid_digest(&identity.artifact_sha256)
            || !valid_digest(&identity.trust_policy_sha256)
            || !valid_digest(&identity.inventory_sha256)
        {
            return Err(invalid("retention identity is invalid or protected"));
        }
        if self.files.is_empty()
            || self.files.len() > MAX_FILES
            || self.confirmed_prefix > self.files.len()
            || (self.disposition_pending && self.confirmed_prefix == self.files.len())
        {
            return Err(invalid("retention file count or progress is invalid"));
        }
        let mut seen = HashSet::new();
        let mut identities = HashSet::new();
        let has_identity = self.files[0].windows_file_identity.is_some();
        let root = identity.windows_root_identity.as_deref();
        if root.is_some() != has_identity || root.is_some_and(|id| !valid_windows_identity(id)) {
            return Err(invalid("retention root identity is missing or invalid"));
        }
        let active = identity.windows_active_identity.as_deref();
        let rollback = identity.windows_rollback_identity.as_deref();
        if active.is_some() != has_identity
            || rollback.is_some() != (has_identity && identity.rollback_key.is_some())
        {
            return Err(invalid("protected retention directory identity is missing"));
        }
        for directory in [root, active, rollback].into_iter().flatten() {
            if !valid_windows_identity(directory)
                || root.is_some_and(|root| root[..16] != directory[..16])
                || !identities.insert(directory)
            {
                return Err(invalid("protected retention directory identity is invalid"));
            }
        }
        let mut total = 0_u64;
        for file in &self.files {
            if file.path.len() > MAX_PATH_BYTES
                || !file.path.split('/').all(safe_segment)
                || !valid_digest(&file.sha256)
                || !seen.insert(file.path.to_ascii_lowercase())
            {
                return Err(invalid("retention file path or digest is invalid"));
            }
            if file.windows_file_identity.is_some() != has_identity
                || file
                    .windows_file_identity
                    .as_deref()
                    .is_some_and(|identity| {
                        !valid_windows_identity(identity)
                            || root.is_some_and(|root| {
                                root == identity || root[..16] != identity[..16]
                            })
                            || !identities.insert(identity)
                    })
            {
                return Err(invalid(
                    "retention Windows file identity is invalid or duplicate",
                ));
            }
            total = total
                .checked_add(file.size_bytes)
                .ok_or(invalid("retention file sizes overflow"))?;
            if total > MAX_TOTAL_BYTES {
                return Err(invalid("retention total size exceeds limit"));
            }
        }
        for path in &seen {
            for (index, _) in path.match_indices('/') {
                if seen.contains(&path[..index]) {
                    return Err(invalid("retention file paths collide with a parent"));
                }
            }
        }
        if Self::inventory_sha256(&self.files)? != identity.inventory_sha256 {
            return Err(invalid(
                "retention inventory digest does not match its file list",
            ));
        }
        Ok(())
    }

    pub(super) fn validate_phase(
        &self,
        phase: InstallerOperationPhase,
    ) -> Result<(), JournalError> {
        self.validate()?;
        if self
            .files
            .iter()
            .any(|file| file.windows_file_identity.is_none())
        {
            return Err(invalid(
                "durable retention checkpoints require Windows file identities",
            ));
        }
        match phase {
            InstallerOperationPhase::Started
                if self.confirmed_prefix == 0 && !self.disposition_pending =>
            {
                Ok(())
            }
            InstallerOperationPhase::Applying | InstallerOperationPhase::Failed => Ok(()),
            InstallerOperationPhase::Completed
                if self.confirmed_prefix == self.files.len() && !self.disposition_pending =>
            {
                Ok(())
            }
            _ => Err(invalid("retention phase does not match its progress")),
        }
    }

    pub(super) fn follows(&self, previous: &Self) -> bool {
        if self.identity != previous.identity || self.files != previous.files {
            return false;
        }
        self == previous
            || (!previous.disposition_pending
                && self.disposition_pending
                && self.confirmed_prefix == previous.confirmed_prefix)
            || (previous.disposition_pending
                && !self.disposition_pending
                && self.confirmed_prefix == previous.confirmed_prefix + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (RetentionIdentity, Vec<RetentionFile>) {
        let files = vec![RetentionFile {
            path: "bin/app.exe".to_owned(),
            size_bytes: 42,
            sha256: "a".repeat(64),
            windows_file_identity: Some(format!("{}:{}", "1".repeat(16), "2".repeat(32))),
        }];
        let identity = RetentionIdentity {
            directory_key: "1.0.0".to_owned(),
            windows_root_identity: Some(format!("{}:{}", "1".repeat(16), "4".repeat(32))),
            active_key: "2.0.0".to_owned(),
            windows_active_identity: Some(format!("{}:{}", "1".repeat(16), "6".repeat(32))),
            rollback_key: None,
            windows_rollback_identity: None,
            artifact_sha256: "b".repeat(64),
            trust_policy_sha256: "c".repeat(64),
            inventory_sha256: RetentionCleanupPlan::inventory_sha256(&files).unwrap(),
        };
        (identity, files)
    }

    #[test]
    fn protected_directory_identities_cannot_alias_candidate_or_each_other() {
        let (identity, files) = fixture();
        let mut changed = identity.clone();
        changed.windows_active_identity = changed.windows_root_identity.clone();
        assert!(RetentionCleanupPlan::new(changed, files.clone()).is_err());
        let mut changed = identity.clone();
        changed.rollback_key = Some("1.5.0".to_owned());
        assert!(RetentionCleanupPlan::new(changed.clone(), files.clone()).is_err());
        changed.windows_rollback_identity = changed.windows_active_identity.clone();
        assert!(RetentionCleanupPlan::new(changed, files.clone()).is_err());
        let original = RetentionCleanupPlan::new(identity.clone(), files.clone()).unwrap();
        let mut changed = identity;
        changed.windows_active_identity = Some(format!("{}:{}", "1".repeat(16), "7".repeat(32)));
        let replacement = RetentionCleanupPlan::new(changed, files).unwrap();
        assert!(!replacement.follows(&original));
    }

    #[test]
    fn root_identity_must_be_distinct_and_on_the_same_volume() {
        let (identity, files) = fixture();
        let mut changed = identity.clone();
        changed.windows_root_identity = files[0].windows_file_identity.clone();
        assert!(RetentionCleanupPlan::new(changed, files.clone()).is_err());

        let mut changed = identity.clone();
        changed.windows_root_identity = Some(format!("{}:{}", "5".repeat(16), "4".repeat(32)));
        assert!(RetentionCleanupPlan::new(changed, files.clone()).is_err());

        let mut changed = identity.clone();
        changed.windows_root_identity = None;
        assert!(RetentionCleanupPlan::new(changed, files.clone()).is_err());

        let original = RetentionCleanupPlan::new(identity.clone(), files.clone()).unwrap();
        let mut changed = identity;
        changed.windows_root_identity = Some(format!("{}:{}", "1".repeat(16), "5".repeat(32)));
        let replacement = RetentionCleanupPlan::new(changed, files).unwrap();
        assert_ne!(
            serde_json::to_vec(&original).unwrap(),
            serde_json::to_vec(&replacement).unwrap()
        );
        assert!(!replacement.follows(&original));
    }

    #[test]
    fn windows_object_identity_changes_inventory_digest() {
        let (mut identity, mut files) = fixture();
        let first = identity.inventory_sha256.clone();
        files[0].windows_file_identity = Some(format!("{}:{}", "1".repeat(16), "3".repeat(32)));
        assert!(RetentionCleanupPlan::new(identity.clone(), files.clone()).is_err());
        identity.inventory_sha256 = RetentionCleanupPlan::inventory_sha256(&files).unwrap();
        assert_ne!(identity.inventory_sha256, first);
        assert!(RetentionCleanupPlan::new(identity, files).is_ok());
    }

    #[test]
    fn missing_or_duplicate_identity_cannot_authorize_durable_checkpoint() {
        let (mut identity, mut files) = fixture();
        let mut second = files[0].clone();
        second.path = "bin/second.exe".to_owned();
        files.push(second);
        identity.inventory_sha256 = RetentionCleanupPlan::inventory_sha256(&files).unwrap();
        assert!(RetentionCleanupPlan::new(identity.clone(), files.clone()).is_err());
        files.pop();
        files[0].windows_file_identity = None;
        identity.windows_root_identity = None;
        identity.windows_active_identity = None;
        identity.inventory_sha256 = RetentionCleanupPlan::inventory_sha256(&files).unwrap();
        let preview = RetentionCleanupPlan::new(identity, files).unwrap();
        assert!(
            preview
                .validate_phase(InstallerOperationPhase::Started)
                .is_err()
        );
    }
}
