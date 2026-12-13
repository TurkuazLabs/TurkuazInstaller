// Dosya Yolu: REPO_ROOT/rust/crates/deployment-activation/src/integrity.rs
// Amac: Surumlu deployment dosyalarinin SHA-256 envanterini olusturmak ve denetlemek
// Modul - Rust Library
// Version: 0.1.21
// Aciklama: Etkin surumde ekleme, silme, boyut ve icerik degisikliklerini kayitli envanterle karsilastirir
// Bagimli Oldugu Katman: Service | Infrastructure

use std::{
    fmt::Write as _,
    fs, io,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use turkuaz_installer_domain::{package_id::PackageId, semantic_version::SemanticVersion};
use uuid::Uuid;

use super::{ActiveDeployment, DeploymentActivationError, VersionedDeploymentStore};

#[cfg(windows)]
mod cleanup_uninstall;
#[cfg(windows)]
pub use cleanup_uninstall::{CleanupTreeAudit, CleanupTreeEvidence};
#[cfg(windows)]
mod partial_uninstall;
#[cfg(windows)]
pub use partial_uninstall::{PartialPublicationEvidence, PartialQuarantineAudit};

const INVENTORY_DIRECTORY: &str = "integrity";
const INVENTORY_FORMAT_VERSION: u32 = 1;
const MAXIMUM_INVENTORY_BYTES: u64 = 64 * 1024 * 1024;
const MAXIMUM_INVENTORY_ENTRIES: usize = 250_000;
const MAXIMUM_INVENTORY_DIRECTORY_DEPTH: usize = 128;
const MAXIMUM_INVENTORY_TOTAL_BYTES: u64 = 32 * 1024 * 1024 * 1024;
const HASH_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentIntegrityReport {
    active: ActiveDeployment,
    verified_file_count: usize,
}

impl DeploymentIntegrityReport {
    pub fn active(&self) -> &ActiveDeployment {
        &self.active
    }

    pub const fn verified_file_count(&self) -> usize {
        self.verified_file_count
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeploymentInventory {
    format_version: u32,
    package_id: String,
    version: String,
    files: Vec<InventoryEntry>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InventoryEntry {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// Audited content and observed Windows file identity, separate from the
/// existing persistent content-only deployment inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditedRetentionFile {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub windows_file_identity: Option<String>,
}

/// Owns the live Windows guard until the audit result is dropped.
pub struct AuditedRetentionPublication {
    pub files: Vec<AuditedRetentionFile>,
    pub windows_root_identity: Option<String>,
    #[cfg(windows)]
    _guard: Option<turkuaz_installer_package_engine::PinnedWindowsRetention>,
}

impl AuditedRetentionPublication {
    /// Pin protected publication roots through the same live audit guard.
    /// Other platforms have no Windows object identity evidence.
    pub fn pin_protected_directory(
        &mut self,
        directory: &Path,
    ) -> Result<Option<String>, DeploymentActivationError> {
        #[cfg(windows)]
        {
            let guard = self
                ._guard
                .as_mut()
                .ok_or(DeploymentActivationError::InvalidLayout(
                    "signed retention guard is missing",
                ))?;
            guard
                .pin_protected_sibling(directory)
                .map(Some)
                .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))
        }
        #[cfg(not(windows))]
        {
            let _ = directory;
            Ok(None)
        }
    }
}

impl DeploymentInventory {
    fn new(package_id: &PackageId, version: &SemanticVersion, files: Vec<InventoryEntry>) -> Self {
        Self {
            format_version: INVENTORY_FORMAT_VERSION,
            package_id: package_id.to_string(),
            version: version.to_string(),
            files,
        }
    }
}

impl VersionedDeploymentStore {
    /// @dev-id TIZ-DEPLOY-015
    /// @purpose Verify every regular file in the active deployment against its recorded SHA-256 inventory.
    /// @reason Detect local file additions, removals, size changes, or content corruption after publication.
    /// @contract Requires an existing active deployment and a valid bounded inventory; rejects symlinks, special files, unsafe inventory metadata, and mismatched file sets or digests.
    /// @depends Active version pointer, deployment inventory, SHA-256, and bounded filesystem traversal.
    pub fn verify_current(
        &self,
        package_id: &PackageId,
    ) -> Result<Option<DeploymentIntegrityReport>, DeploymentActivationError> {
        let Some(active) = self.current(package_id)? else {
            return Ok(None);
        };
        let verified_file_count =
            self.verify_directory_inventory(package_id, active.version(), active.directory())?;
        Ok(Some(DeploymentIntegrityReport {
            active,
            verified_file_count,
        }))
    }

    /// @dev-id TIZ-DEPLOY-SIGNED-ACTIVE-010
    /// Compare the complete active publication against independently staged
    /// signed bytes, not merely its mutable local inventory. The caller
    /// holds the package lock. Keep the returned guard alive during use.
    pub fn pin_current_signed_publication(
        &self,
        stage: &turkuaz_installer_package_engine::PackageStage,
        expected: &ActiveDeployment,
    ) -> Result<AuditedRetentionPublication, DeploymentActivationError> {
        let package = stage.package_id();
        if expected.package_id() != package
            || expected.version() != stage.version()
            || expected.entry_point() != stage.entry_point()
            || self.has_uninstall_quarantine(package)?
            || self.current(package)?.as_ref() != Some(expected)
        {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        let audit = Self::audit_directory_usage_with_access(
            &self.package_root(package),
            package,
            stage.version(),
            expected.directory(),
            Some(stage.payload_directory()),
            true,
        )?;
        if self.verified_directory_files(package, stage.version(), expected.directory())?
            != collect_inventory(stage.payload_directory())?
            || self.current(package)?.as_ref() != Some(expected)
        {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        Ok(audit)
    }

    /// Read-only audit of a package that was already moved to quarantine.
    /// Reject a simultaneously present live package root. The caller must
    /// separately establish signed provenance and retained object identity.
    pub fn verify_uninstall_quarantine(
        &self,
        package_id: &PackageId,
    ) -> Result<Option<DeploymentIntegrityReport>, DeploymentActivationError> {
        match fs::symlink_metadata(self.package_root(package_id)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(DeploymentActivationError::Io(error)),
            Ok(_) => return Err(DeploymentActivationError::ActiveDeploymentMismatch),
        }
        let quarantine = self.uninstall_quarantine(package_id);
        let Some(active) = Self::read_active_at(package_id, &quarantine)? else {
            if self.has_uninstall_quarantine(package_id)? {
                return Err(DeploymentActivationError::InvalidLayout(
                    "quarantine has no active deployment record",
                ));
            }
            return Ok(None);
        };
        let verified_file_count = Self::verified_directory_files_at(
            &quarantine,
            package_id,
            active.version(),
            active.directory(),
        )?
        .len();
        Ok(Some(DeploymentIntegrityReport {
            active,
            verified_file_count,
        }))
    }

    /// @dev-id TIZ-DEPLOY-UNINSTALL-SCOPE-010
    /// Check the complete single-publication removal scope. Caller holds the
    /// package lock and separately validates the release and payload bytes.
    /// Reject unclassified root files, inactive publications and inventories.
    /// This is an observation, not a deletion authorization or a live pin.
    pub fn verify_single_publication_uninstall_layout(
        &self,
        active: &ActiveDeployment,
        quarantined: bool,
    ) -> Result<(), DeploymentActivationError> {
        let package = active.package_id();
        let root = if quarantined {
            self.uninstall_quarantine(package)
        } else {
            self.package_root(package)
        };
        if active.previous_version().is_some()
            || active.previous_directory().is_some()
            || Self::read_active_at(package, &root)?.as_ref() != Some(active)
        {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        verify_uninstall_layout(&root, &[active.directory()])
    }

    /// @dev-id TIZ-DEPLOY-UNINSTALL-SCOPE-020
    /// Read-only evidence for exactly the current and previous publications.
    /// Caller holds the package lock and independently verifies both signed
    /// release sources before staging. Never derive stages from local inventory.
    /// No deletion authorization or automatic recovery. Drops any live
    /// guards before returning the counts.
    pub fn verify_two_publication_uninstall_scope(
        &self,
        active_stage: &turkuaz_installer_package_engine::PackageStage,
        previous_stage: &turkuaz_installer_package_engine::PackageStage,
    ) -> Result<(usize, usize), DeploymentActivationError> {
        let (current, previous) =
            self.pin_two_publication_uninstall_scope(active_stage, previous_stage)?;
        Ok((current.files.len(), previous.files.len()))
    }

    /// @dev-id TIZ-DEPLOY-UNINSTALL-SCOPE-021
    /// Hold both independently audited publication guards through caller-side
    /// validation. Windows denies file mutation and ordinary directory rename
    /// while these guards live. Does not freeze directory membership, pin
    /// metadata records, authorize deletion, or establish recovery evidence.
    pub fn pin_two_publication_uninstall_scope(
        &self,
        active_stage: &turkuaz_installer_package_engine::PackageStage,
        previous_stage: &turkuaz_installer_package_engine::PackageStage,
    ) -> Result<(AuditedRetentionPublication, AuditedRetentionPublication), DeploymentActivationError>
    {
        self.pin_two_publication_scope_at(active_stage, previous_stage, false)
    }

    /// Independently audit an intact quarantined pair, never a partial deletion.
    pub fn pin_two_publication_uninstall_quarantine(
        &self,
        active_stage: &turkuaz_installer_package_engine::PackageStage,
        previous_stage: &turkuaz_installer_package_engine::PackageStage,
    ) -> Result<(AuditedRetentionPublication, AuditedRetentionPublication), DeploymentActivationError>
    {
        self.pin_two_publication_scope_at(active_stage, previous_stage, true)
    }

    fn pin_two_publication_scope_at(
        &self,
        active_stage: &turkuaz_installer_package_engine::PackageStage,
        previous_stage: &turkuaz_installer_package_engine::PackageStage,
        quarantined: bool,
    ) -> Result<(AuditedRetentionPublication, AuditedRetentionPublication), DeploymentActivationError>
    {
        let package = active_stage.package_id();
        if previous_stage.package_id() != package
            || self.has_uninstall_quarantine(package)? != quarantined
        {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        let root = if quarantined {
            let report = self
                .verify_uninstall_quarantine(package)?
                .ok_or(DeploymentActivationError::ActiveDeploymentMismatch)?;
            if report.active().version() != active_stage.version() {
                return Err(DeploymentActivationError::ActiveDeploymentMismatch);
            }
            self.uninstall_quarantine(package)
        } else {
            self.package_root(package)
        };
        let active = Self::read_active_at(package, &root)?
            .ok_or(DeploymentActivationError::ActiveDeploymentMismatch)?;
        let previous = active
            .previous_directory()
            .ok_or(DeploymentActivationError::ActiveDeploymentMismatch)?;
        if active.version() != active_stage.version()
            || active.previous_version() != Some(previous_stage.version())
            || active.entry_point() != active_stage.entry_point()
            || active.previous_entry_point() != previous_stage.entry_point()
            || active.directory() == previous
        {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        let directories = [active.directory(), previous];
        verify_uninstall_layout(&root, &directories)?;
        let current_audit = Self::audit_directory_usage_at(
            &root,
            package,
            active_stage.version(),
            active.directory(),
            Some(active_stage.payload_directory()),
        )?;
        let previous_audit = Self::audit_directory_usage_at(
            &root,
            package,
            previous_stage.version(),
            previous,
            Some(previous_stage.payload_directory()),
        )?;
        #[cfg(windows)]
        {
            let mut identities = std::collections::HashSet::new();
            for audit in [&current_audit, &previous_audit] {
                let root_id = audit.windows_root_identity.as_deref().ok_or(
                    DeploymentActivationError::InvalidLayout("uninstall root identity missing"),
                )?;
                if !identities.insert(root_id) {
                    return Err(DeploymentActivationError::IntegrityMismatch);
                }
                for file in &audit.files {
                    let file_id = file.windows_file_identity.as_deref().ok_or(
                        DeploymentActivationError::InvalidLayout("uninstall file identity missing"),
                    )?;
                    if !identities.insert(file_id) {
                        return Err(DeploymentActivationError::IntegrityMismatch);
                    }
                }
            }
        }
        verify_uninstall_layout(&root, &directories)?;
        // Directory handles deny rename but do not prevent adding a child.
        // Recheck complete payload sets while both guards remain alive.
        for (directory, stage) in directories.into_iter().zip([active_stage, previous_stage]) {
            let local =
                Self::verified_directory_files_at(&root, package, stage.version(), directory)?;
            if local != collect_inventory(stage.payload_directory())? {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
        }
        if Self::read_active_at(package, &root)?.as_ref() != Some(&active) {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        Ok((current_audit, previous_audit))
    }

    /// Verify a selected publication against its own local integrity inventory.
    /// The caller must resolve the directory inside the trusted package root.
    pub(super) fn verify_directory_inventory(
        &self,
        package_id: &PackageId,
        version: &SemanticVersion,
        directory: &Path,
    ) -> Result<usize, DeploymentActivationError> {
        Ok(self
            .verified_directory_files(package_id, version, directory)?
            .len())
    }

    fn verified_directory_files(
        &self,
        package_id: &PackageId,
        version: &SemanticVersion,
        directory: &Path,
    ) -> Result<Vec<InventoryEntry>, DeploymentActivationError> {
        Self::verified_directory_files_at(
            &self.package_root(package_id),
            package_id,
            version,
            directory,
        )
    }

    fn verified_directory_files_at(
        package_root: &Path,
        package_id: &PackageId,
        version: &SemanticVersion,
        directory: &Path,
    ) -> Result<Vec<InventoryEntry>, DeploymentActivationError> {
        let inventory = read_inventory(package_root, package_id, version, directory)?;
        let mut expected_files = inventory.files;
        expected_files.sort();

        if expected_files
            .windows(2)
            .any(|pair| pair[0].path == pair[1].path)
        {
            return Err(DeploymentActivationError::InvalidInventory(
                "inventory contains duplicate paths",
            ));
        }

        let actual_files = collect_inventory(directory)?;
        if actual_files != expected_files {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }

        Ok(actual_files)
    }

    pub(super) fn audit_directory_usage(
        &self,
        package_id: &PackageId,
        version: &SemanticVersion,
        directory: &Path,
        signed_payload: Option<&Path>,
    ) -> Result<AuditedRetentionPublication, DeploymentActivationError> {
        Self::audit_directory_usage_at(
            &self.package_root(package_id),
            package_id,
            version,
            directory,
            signed_payload,
        )
    }

    fn audit_directory_usage_at(
        package_root: &Path,
        package_id: &PackageId,
        version: &SemanticVersion,
        directory: &Path,
        signed_payload: Option<&Path>,
    ) -> Result<AuditedRetentionPublication, DeploymentActivationError> {
        Self::audit_directory_usage_with_access(
            package_root,
            package_id,
            version,
            directory,
            signed_payload,
            false,
        )
    }

    fn audit_directory_usage_with_access(
        package_root: &Path,
        package_id: &PackageId,
        version: &SemanticVersion,
        directory: &Path,
        signed_payload: Option<&Path>,
        _read_only: bool,
    ) -> Result<AuditedRetentionPublication, DeploymentActivationError> {
        let files =
            Self::verified_directory_files_at(package_root, package_id, version, directory)?;
        if let Some(payload) = signed_payload {
            if collect_inventory(payload)? != files {
                return Err(DeploymentActivationError::InvalidInventory(
                    "inactive publication differs from the verified signed package",
                ));
            }
        }
        #[cfg(windows)]
        let guard = {
            use turkuaz_installer_package_engine::{
                refuse_running_binary_resources, running_resource,
            };
            // Bounded Restart Manager query for the selected publication only.
            const MAX_RUNNING_RESOURCES: usize = 4096;
            let mut resources = Vec::new();
            for file in &files {
                let relative = Path::new(&file.path);
                if running_resource(relative) {
                    if resources.len() >= MAX_RUNNING_RESOURCES {
                        return Err(DeploymentActivationError::InvalidInventory(
                            "running resource audit exceeds the 4096-file limit",
                        ));
                    }
                    resources.push(directory.join(relative));
                }
            }
            refuse_running_binary_resources(&resources)
                .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
            if signed_payload.is_some() {
                use turkuaz_installer_package_engine::{
                    pin_verified_windows_read_only, pin_verified_windows_retention,
                };
                let entries = files
                    .iter()
                    .map(|file| (file.path.as_str(), file.size_bytes, file.sha256.as_str()));
                let pinned = if _read_only {
                    pin_verified_windows_read_only(directory, entries)
                } else {
                    pin_verified_windows_retention(directory, entries)
                };
                Some(pinned.map_err(|error| {
                    DeploymentActivationError::Io(io::Error::other(format!(
                        "Retention handle preflight failed: {error}"
                    )))
                })?)
            } else {
                None
            }
        };
        #[cfg(windows)]
        let identities = guard.as_ref().map_or(&[][..], |pin| pin.file_identities());
        #[cfg(not(windows))]
        let identities: &[String] = &[];
        #[cfg(windows)]
        let windows_root_identity = guard.as_ref().map(|pin| pin.root_identity().to_owned());
        #[cfg(not(windows))]
        let windows_root_identity = None;
        let files = files
            .into_iter()
            .enumerate()
            .map(|(index, file)| AuditedRetentionFile {
                path: file.path,
                size_bytes: file.size_bytes,
                sha256: file.sha256,
                windows_file_identity: identities.get(index).cloned(),
            })
            .collect();
        Ok(AuditedRetentionPublication {
            files,
            windows_root_identity,
            #[cfg(windows)]
            _guard: guard,
        })
    }
}

pub(super) fn write_inventory(
    package_root: &Path,
    package_id: &PackageId,
    version: &SemanticVersion,
    deployment_directory: &Path,
) -> Result<(), DeploymentActivationError> {
    let files = collect_inventory(deployment_directory)?;
    let inventory = DeploymentInventory::new(package_id, version, files);
    let bytes = serde_json::to_vec_pretty(&inventory).map_err(DeploymentActivationError::Json)?;
    if bytes.len() as u64 > MAXIMUM_INVENTORY_BYTES {
        return Err(DeploymentActivationError::InvalidInventory(
            "inventory exceeds the configured size limit",
        ));
    }

    let inventory_root = package_root.join(INVENTORY_DIRECTORY);
    ensure_real_directory(&inventory_root)?;
    let directory_key = deployment_directory
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(DeploymentActivationError::InvalidInventory(
            "deployment directory name is invalid",
        ))?;
    let destination = inventory_path(package_root, directory_key);
    let temporary = inventory_root.join(format!(".inventory-{}.tmp", Uuid::new_v4()));
    let write_result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(DeploymentActivationError::Io)?;
        file.write_all(&bytes)
            .map_err(DeploymentActivationError::Io)?;
        file.sync_all().map_err(DeploymentActivationError::Io)?;
        drop(file);
        fs::rename(&temporary, &destination).map_err(DeploymentActivationError::Io)
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result
}

fn read_inventory(
    package_root: &Path,
    package_id: &PackageId,
    version: &SemanticVersion,
    directory: &Path,
) -> Result<DeploymentInventory, DeploymentActivationError> {
    let inventory_root = package_root.join(INVENTORY_DIRECTORY);
    ensure_existing_real_directory(&inventory_root)?;
    let directory_key = directory.file_name().and_then(|name| name.to_str()).ok_or(
        DeploymentActivationError::InvalidInventory("deployment directory name is invalid"),
    )?;
    let path = inventory_path(package_root, directory_key);
    let metadata = fs::symlink_metadata(&path).map_err(DeploymentActivationError::Io)?;
    if is_reparse_point(&metadata)
        || !metadata.file_type().is_file()
        || metadata.len() > MAXIMUM_INVENTORY_BYTES
    {
        return Err(DeploymentActivationError::InvalidInventory(
            "inventory is not a bounded regular file",
        ));
    }

    let file = fs::File::open(&path).map_err(DeploymentActivationError::Io)?;
    let opened_metadata = file.metadata().map_err(DeploymentActivationError::Io)?;
    if !opened_metadata.is_file() || opened_metadata.len() != metadata.len() {
        return Err(DeploymentActivationError::InvalidInventory(
            "inventory changed while it was being opened",
        ));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAXIMUM_INVENTORY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(DeploymentActivationError::Io)?;
    if bytes.len() as u64 > MAXIMUM_INVENTORY_BYTES {
        return Err(DeploymentActivationError::InvalidInventory(
            "inventory exceeds the configured size limit",
        ));
    }

    let mut inventory: DeploymentInventory =
        serde_json::from_slice(&bytes).map_err(DeploymentActivationError::Json)?;
    let recorded_package = PackageId::parse(&inventory.package_id)
        .map_err(|_| DeploymentActivationError::InvalidInventory("package ID is invalid"))?;
    let recorded_version = SemanticVersion::parse(&inventory.version)
        .map_err(|_| DeploymentActivationError::InvalidInventory("version is invalid"))?;
    if inventory.format_version != INVENTORY_FORMAT_VERSION
        || &recorded_package != package_id
        || &recorded_version != version
    {
        return Err(DeploymentActivationError::InvalidInventory(
            "inventory identity does not match the active deployment",
        ));
    }
    if inventory.files.len() > MAXIMUM_INVENTORY_ENTRIES {
        return Err(DeploymentActivationError::InvalidInventory(
            "inventory exceeds the configured entry limit",
        ));
    }
    for entry in &inventory.files {
        validate_inventory_path(&entry.path)?;
        if entry.sha256.len() != 64 || !entry.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(DeploymentActivationError::InvalidInventory(
                "inventory contains an invalid SHA-256 digest",
            ));
        }
    }
    inventory.files.sort();
    Ok(inventory)
}

pub(super) fn inventory_path(package_root: &Path, directory_key: &str) -> PathBuf {
    package_root
        .join(INVENTORY_DIRECTORY)
        .join(format!("{directory_key}.json"))
}

pub(super) fn collect_inventory(
    deployment_directory: &Path,
) -> Result<Vec<InventoryEntry>, DeploymentActivationError> {
    ensure_existing_real_directory(deployment_directory)?;
    let mut files = Vec::new();
    let mut total_bytes = 0_u64;
    let mut total_entries = 0_usize;
    collect_directory(
        deployment_directory,
        deployment_directory,
        &mut files,
        &mut total_entries,
        0,
        &mut total_bytes,
    )?;
    files.sort();
    Ok(files)
}

fn collect_directory(
    root: &Path,
    directory: &Path,
    files: &mut Vec<InventoryEntry>,
    total_entries: &mut usize,
    depth: usize,
    total_bytes: &mut u64,
) -> Result<(), DeploymentActivationError> {
    if depth > MAXIMUM_INVENTORY_DIRECTORY_DEPTH {
        return Err(DeploymentActivationError::InvalidInventory(
            "deployment exceeds the inventory directory depth limit",
        ));
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(directory).map_err(DeploymentActivationError::Io)? {
        if children.len() >= MAXIMUM_INVENTORY_ENTRIES {
            return Err(DeploymentActivationError::InvalidInventory(
                "directory exceeds the inventory entry limit",
            ));
        }
        children.push(entry.map_err(DeploymentActivationError::Io)?.path());
    }
    children.sort();

    for path in children {
        let metadata = fs::symlink_metadata(&path).map_err(DeploymentActivationError::Io)?;
        *total_entries =
            total_entries
                .checked_add(1)
                .ok_or(DeploymentActivationError::InvalidInventory(
                    "deployment entry count overflowed",
                ))?;
        if *total_entries > MAXIMUM_INVENTORY_ENTRIES {
            return Err(DeploymentActivationError::InvalidInventory(
                "deployment exceeds the inventory entry limit",
            ));
        }
        if is_reparse_point(&metadata) {
            return Err(DeploymentActivationError::InvalidInventory(
                "deployment contains a reparse point",
            ));
        }
        if metadata.file_type().is_dir() {
            collect_directory(root, &path, files, total_entries, depth + 1, total_bytes)?;
            continue;
        }
        if !metadata.file_type().is_file() {
            return Err(DeploymentActivationError::InvalidInventory(
                "deployment contains a symlink or special file",
            ));
        }
        let relative_path = path.strip_prefix(root).map_err(|_| {
            DeploymentActivationError::InvalidInventory("deployment entry escaped its root")
        })?;
        let archive_path = relative_path_string(relative_path)?;
        validate_inventory_path(&archive_path)?;

        let mut file = fs::File::open(&path).map_err(DeploymentActivationError::Io)?;
        let opened_metadata = file.metadata().map_err(DeploymentActivationError::Io)?;
        if !opened_metadata.is_file() || opened_metadata.len() != metadata.len() {
            return Err(DeploymentActivationError::InvalidInventory(
                "deployment file changed while it was being opened",
            ));
        }

        let mut digest = Sha256::new();
        let mut buffer = [0_u8; HASH_BUFFER_BYTES];
        let mut file_bytes = 0_u64;
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(DeploymentActivationError::Io)?;
            if read == 0 {
                break;
            }
            file_bytes = file_bytes.checked_add(read as u64).ok_or(
                DeploymentActivationError::InvalidInventory("deployment file size overflowed"),
            )?;
            *total_bytes = total_bytes.checked_add(read as u64).ok_or(
                DeploymentActivationError::InvalidInventory("deployment size overflowed"),
            )?;
            if *total_bytes > MAXIMUM_INVENTORY_TOTAL_BYTES {
                return Err(DeploymentActivationError::InvalidInventory(
                    "deployment exceeds the inventory size limit",
                ));
            }
            digest.update(&buffer[..read]);
        }
        if file_bytes != metadata.len() {
            return Err(DeploymentActivationError::InvalidInventory(
                "deployment file changed while it was being hashed",
            ));
        }

        let mut sha256 = String::with_capacity(64);
        for byte in digest.finalize() {
            write!(&mut sha256, "{byte:02x}").map_err(|_| {
                DeploymentActivationError::InvalidInventory("SHA-256 encoding failed")
            })?;
        }
        files.push(InventoryEntry {
            path: archive_path,
            size_bytes: file_bytes,
            sha256,
        });
    }
    Ok(())
}

fn relative_path_string(path: &Path) -> Result<String, DeploymentActivationError> {
    let segments = path
        .components()
        .map(|component| match component {
            Component::Normal(segment) => {
                segment
                    .to_str()
                    .ok_or(DeploymentActivationError::InvalidInventory(
                        "deployment path is not valid Unicode",
                    ))
            }
            _ => Err(DeploymentActivationError::InvalidInventory(
                "deployment path is not relative",
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if segments.is_empty() {
        return Err(DeploymentActivationError::InvalidInventory(
            "deployment path is empty",
        ));
    }
    let path = segments.join("/");
    if path.len() > 32 * 1024 {
        return Err(DeploymentActivationError::InvalidInventory(
            "deployment path exceeds the inventory path limit",
        ));
    }
    Ok(path)
}

fn validate_inventory_path(path: &str) -> Result<(), DeploymentActivationError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path.contains('\0')
    {
        return Err(DeploymentActivationError::InvalidInventory(
            "inventory contains an unsafe path",
        ));
    }
    for segment in path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.ends_with('.')
            || segment.ends_with(' ')
            || segment.chars().any(|character| {
                character < ' ' || matches!(character, '<' | '>' | '"' | '|' | '?' | '*')
            })
        {
            return Err(DeploymentActivationError::InvalidInventory(
                "inventory contains an unsafe path segment",
            ));
        }
        let stem = segment
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|suffix| {
                    matches!(suffix, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
                })
            });
        if reserved {
            return Err(DeploymentActivationError::InvalidInventory(
                "inventory uses a reserved Windows device path",
            ));
        }
    }
    Ok(())
}

fn verify_uninstall_layout(
    root: &Path,
    directories: &[&Path],
) -> Result<(), DeploymentActivationError> {
    let versions = root.join("versions");
    let inventory = root.join(INVENTORY_DIRECTORY);
    let active_record = root.join(super::ACTIVE_FILE);
    require_exact_entries(root, &[&versions, &inventory, &active_record])?;
    require_exact_entries(&versions, directories)?;
    let mut inventories = Vec::with_capacity(directories.len());
    for directory in directories {
        ensure_existing_real_directory(directory)?;
        let key = directory.file_name().and_then(|name| name.to_str()).ok_or(
            DeploymentActivationError::InvalidLayout("invalid publication key"),
        )?;
        inventories.push(inventory_path(root, key));
    }
    let inventory_paths: Vec<_> = inventories.iter().map(PathBuf::as_path).collect();
    require_exact_entries(&inventory, &inventory_paths)?;
    for path in std::iter::once(active_record.as_path()).chain(inventory_paths) {
        let metadata = fs::symlink_metadata(path).map_err(DeploymentActivationError::Io)?;
        if !metadata.is_file() || is_reparse_point(&metadata) {
            return Err(DeploymentActivationError::InvalidLayout(
                "uninstall metadata is not a regular file",
            ));
        }
    }
    Ok(())
}

// Reject on the first unknown entry, without traversing its contents.
fn require_exact_entries(
    directory: &Path,
    expected: &[&Path],
) -> Result<(), DeploymentActivationError> {
    ensure_existing_real_directory(directory)?;
    let mut count = 0;
    for entry in fs::read_dir(directory).map_err(DeploymentActivationError::Io)? {
        let path = entry.map_err(DeploymentActivationError::Io)?.path();
        if !expected.contains(&path.as_path()) {
            return Err(DeploymentActivationError::InvalidLayout(
                "unclassified entry in uninstall scope",
            ));
        }
        count += 1;
    }
    if count != expected.len() {
        return Err(DeploymentActivationError::InvalidLayout(
            "incomplete uninstall scope",
        ));
    }
    Ok(())
}

pub(super) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub(super) fn ensure_existing_real_directory(path: &Path) -> Result<(), DeploymentActivationError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() && !is_reparse_point(&metadata) => Ok(()),
        Ok(_) => Err(DeploymentActivationError::InvalidInventory(
            "deployment path is not a real directory",
        )),
        Err(error) => Err(DeploymentActivationError::Io(error)),
    }
}

fn ensure_real_directory(path: &Path) -> Result<(), DeploymentActivationError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() && !is_reparse_point(&metadata) => Ok(()),
        Ok(_) => Err(DeploymentActivationError::InvalidInventory(
            "inventory path is not a real directory",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(DeploymentActivationError::Io)
        }
        Err(error) => Err(DeploymentActivationError::Io(error)),
    }
}

pub(super) fn remove_inventory(
    package_root: &Path,
    version: &SemanticVersion,
) -> Result<(), DeploymentActivationError> {
    remove_inventory_for_key(package_root, &version.to_string())
}

pub(super) fn remove_inventory_for_key(
    package_root: &Path,
    directory_key: &str,
) -> Result<(), DeploymentActivationError> {
    match fs::remove_file(inventory_path(package_root, directory_key)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(DeploymentActivationError::Io(error)),
    }
}
