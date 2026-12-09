// Dosya Yolu: REPO_ROOT/rust/crates/deployment-activation/src/retention.rs
// Amac: Surum dizinlerini silmeden saklama rolleriyle siniflandirmak
// Modul - Rust Library
// Version: 0.1.6
// Aciklama: Aktif ve rollback dizinleri korunur; diger girdiler dogrulanmamis sayilir
// Bagimli Oldugu Katman: Service | Infrastructure

use std::{
    fs,
    path::{Path, PathBuf},
};

use turkuaz_installer_domain::{package_id::PackageId, semantic_version::SemanticVersion};

use super::{
    DeploymentActivationError, VersionedDeploymentStore, ensure_existing_directory,
    integrity::{AuditedRetentionFile, AuditedRetentionPublication},
    validate_deployment_key,
};

const MAX_RETENTION_ENTRIES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionRole {
    Active,
    Rollback,
    InactiveUnverified,
    Unknown,
}

impl RetentionRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Rollback => "rollback",
            Self::InactiveUnverified => "inactive-unverified",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionEntry {
    pub directory: PathBuf,
    pub role: RetentionRole,
}

fn same_path(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn real_directory(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT: never descend into a junction.
        const REPARSE_POINT: u32 = 0x400;
        metadata.is_dir() && metadata.file_attributes() & REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_dir()
    }
}

impl VersionedDeploymentStore {
    /// @dev-id TIZ-DEPLOY-RETENTION-011
    /// @contract Audit exactly one inactive direct entry; never authorizes deletion.
    pub fn audit_inactive_publication(
        &self,
        package_id: &PackageId,
        directory_key: &str,
        version: &SemanticVersion,
    ) -> Result<usize, DeploymentActivationError> {
        Ok(self
            .audit_inactive(package_id, directory_key, version, None)?
            .files
            .len())
    }

    /// @dev-id TIZ-DEPLOY-RETENTION-012
    /// Compare against an independently verified package stage as well as local inventory.
    /// A matching file set is not an authorization to delete files.
    pub fn audit_inactive_signed_publication(
        &self,
        directory_key: &str,
        stage: &turkuaz_installer_package_engine::PackageStage,
    ) -> Result<usize, DeploymentActivationError> {
        Ok(self
            .audit_inactive_signed_files(directory_key, stage)?
            .len())
    }

    /// Return exact independently audited file evidence for a read-only plan.
    pub fn audit_inactive_signed_files(
        &self,
        directory_key: &str,
        stage: &turkuaz_installer_package_engine::PackageStage,
    ) -> Result<Vec<AuditedRetentionFile>, DeploymentActivationError> {
        Ok(self
            .audit_inactive_signed_pinned(directory_key, stage)?
            .files)
    }

    /// Keep the verified Windows guard live through caller-side plan validation.
    pub fn audit_inactive_signed_pinned(
        &self,
        directory_key: &str,
        stage: &turkuaz_installer_package_engine::PackageStage,
    ) -> Result<AuditedRetentionPublication, DeploymentActivationError> {
        self.audit_inactive(
            stage.package_id(),
            directory_key,
            stage.version(),
            Some(stage.payload_directory()),
        )
    }

    fn audit_inactive(
        &self,
        package_id: &PackageId,
        directory_key: &str,
        version: &SemanticVersion,
        signed_payload: Option<&Path>,
    ) -> Result<AuditedRetentionPublication, DeploymentActivationError> {
        let key = validate_deployment_key(directory_key.to_owned())?;
        let entry = self
            .retention_plan(package_id)?
            .into_iter()
            .find(|entry| {
                entry
                    .directory
                    .file_name()
                    .is_some_and(|name| name == key.as_str())
            })
            .ok_or(DeploymentActivationError::InvalidLayout(
                "retention audit entry is missing",
            ))?;
        if entry.role != RetentionRole::InactiveUnverified {
            return Err(DeploymentActivationError::InvalidLayout(
                "retention audit requires an inactive unverified directory",
            ));
        }
        self.audit_directory_usage(package_id, version, &entry.directory, signed_payload)
    }

    /// @dev-id TIZ-DEPLOY-RETENTION-010
    /// @contract Caller holds package lock. Read-only classification; never authorizes deletion.
    pub fn retention_plan(
        &self,
        package_id: &PackageId,
    ) -> Result<Vec<RetentionEntry>, DeploymentActivationError> {
        if self.has_uninstall_quarantine(package_id)? {
            return Err(DeploymentActivationError::InvalidLayout(
                "uninstall quarantine requires recovery before retention planning",
            ));
        }
        let active = self
            .current(package_id)?
            .ok_or(DeploymentActivationError::InvalidLayout(
                "active deployment is missing",
            ))?;
        let versions = self.package_root(package_id).join("versions");
        ensure_existing_directory(&versions)?;
        let metadata = fs::symlink_metadata(&versions).map_err(DeploymentActivationError::Io)?;
        if !real_directory(&metadata) {
            return Err(DeploymentActivationError::InvalidLayout(
                "versions root is not a real directory",
            ));
        }

        let mut entries = Vec::new();
        for item in fs::read_dir(&versions).map_err(DeploymentActivationError::Io)? {
            if entries.len() >= MAX_RETENTION_ENTRIES {
                return Err(DeploymentActivationError::InvalidLayout(
                    "retention scan exceeds the 1024-entry limit",
                ));
            }
            let path = item.map_err(DeploymentActivationError::Io)?.path();
            let metadata = fs::symlink_metadata(&path).map_err(DeploymentActivationError::Io)?;
            let role = if same_path(&path, active.directory()) {
                if !real_directory(&metadata) {
                    return Err(DeploymentActivationError::InvalidLayout(
                        "active retention entry is not a real directory",
                    ));
                }
                RetentionRole::Active
            } else if active
                .previous_directory()
                .is_some_and(|previous| same_path(&path, previous))
            {
                if !real_directory(&metadata) {
                    return Err(DeploymentActivationError::InvalidLayout(
                        "rollback retention entry is not a real directory",
                    ));
                }
                RetentionRole::Rollback
            } else if real_directory(&metadata) {
                RetentionRole::InactiveUnverified
            } else {
                RetentionRole::Unknown
            };
            entries.push(RetentionEntry {
                directory: path,
                role,
            });
        }
        if !entries
            .iter()
            .any(|entry| entry.role == RetentionRole::Active)
            || (active.previous_directory().is_some()
                && !entries
                    .iter()
                    .any(|entry| entry.role == RetentionRole::Rollback))
        {
            return Err(DeploymentActivationError::InvalidLayout(
                "protected deployment is missing from retention scan",
            ));
        }
        entries.sort_by(|left, right| left.directory.cmp(&right.directory));
        Ok(entries)
    }
}
