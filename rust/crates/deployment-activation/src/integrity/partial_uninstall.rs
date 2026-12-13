// Dosya Yolu: REPO_ROOT/rust/crates/deployment-activation/src/integrity/partial_uninstall.rs
// Amac: Kismi quarantine icin signed envanter ve monoton dosya prefix denetimi
// Modul - Rust Windows Library
// Version: 0.1.3
// Aciklama: Kalan nesneleri pinler; kayitsiz eksik ve yabanci nesneleri reddeder
// Bagimli Oldugu Katman: Service | Security | Infrastructure

use std::{
    collections::HashSet,
    fs, io,
    io::Read,
    path::Path,
};

use sha2::{Digest, Sha256};

use turkuaz_installer_package_engine::{
    PackageStage, PinnedWindowsRetention, pin_verified_windows_retention,
    refuse_running_binary_resources, running_resource,
};

use super::{
    AuditedRetentionFile, DeploymentActivationError, InventoryEntry, MAXIMUM_INVENTORY_BYTES,
    MAXIMUM_INVENTORY_ENTRIES, VersionedDeploymentStore, collect_inventory, inventory_path,
    is_reparse_point, read_inventory, relative_path_string, verify_uninstall_layout,
};

const MAX_SCOPE_FILES: usize = 1024;

/// Initial object evidence must be bound to the caller's durable plan.
/// The signed stage must be freshly reconstructed, not derived from this list.
pub struct PartialPublicationEvidence<'a> {
    pub stage: &'a PackageStage,
    pub directory_key: &'a str,
    pub root_identity: &'a str,
    pub files: &'a [AuditedRetentionFile],
}

/// Holds remaining publication and metadata guards. Only a present pending
/// payload file may be disposed after durable intent. Metadata evidence is
/// observable but cannot be disposed through this audit.
pub struct PartialQuarantineAudit {
    remaining_files: usize,
    pending_file_present: bool,
    pending_identity: Option<(bool, String)>,
    current: PinnedWindowsRetention,
    previous: PinnedWindowsRetention,
    metadata: Vec<AuditedRetentionFile>,
    metadata_guard: PinnedWindowsRetention,
    cleanup_directories: Option<Vec<(String, String)>>,
}

impl PartialQuarantineAudit {
    pub fn remaining_files(&self) -> usize {
        self.remaining_files
    }

    pub fn pending_file_present(&self) -> bool {
        self.pending_file_present
    }

    /// Candidate cleanup evidence, available only when no payload remains.
    /// The metadata guard is still live; this is not a cleanup authorization.
    pub fn empty_payload_metadata(&self) -> Option<(&str, &[AuditedRetentionFile])> {
        if self.remaining_files != 0 || self.pending_file_present {
            return None;
        }
        Some((self.metadata_guard.root_identity(), &self.metadata))
    }

    pub fn empty_payload_directories(&self) -> Option<&[(String, String)]> {
        self.cleanup_directories.as_deref()
    }

    /// Caller has durably recorded intent for this exact prefix.
    /// No new path-based handle is opened. All other pins remain live until
    /// the caller drops this audit and independently checks the postcondition.
    pub fn dispose_pending_file(&mut self) -> Result<(), DeploymentActivationError> {
        let (current, identity) = self
            .pending_identity
            .take()
            .ok_or(DeploymentActivationError::IntegrityMismatch)?;
        let guard = if current {
            &mut self.current
        } else {
            &mut self.previous
        };
        guard
            .dispose_verified_file(&identity)
            .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
        self.pending_file_present = false;
        self.remaining_files -= 1;
        Ok(())
    }
}

impl VersionedDeploymentStore {
    /// @dev-id TIZ-DEPLOY-SCOPED-PARTIAL-010
    /// Audit exactly two intact publication roots, even when some signed files
    /// have been disposed. Only the current pending file may be present or
    /// absent. Confirmed files must be absent, all later files must be present.
    /// Caller holds package lock, verifies both signed sources and journal.
    /// Metadata files are pinned but never authorized for disposition here.
    pub fn pin_partial_uninstall_quarantine(
        &self,
        evidence: [PartialPublicationEvidence<'_>; 2],
        confirmed: usize,
        pending: bool,
    ) -> Result<PartialQuarantineAudit, DeploymentActivationError> {
        let [current, previous] = evidence;
        let package = current.stage.package_id();
        let total = current.files.len().saturating_add(previous.files.len());
        if previous.stage.package_id() != package
            || current.files.is_empty()
            || previous.files.is_empty()
            || total > MAX_SCOPE_FILES
            || confirmed > total
            || (pending && confirmed == total)
            || !self.has_uninstall_quarantine(package)?
        {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        match fs::symlink_metadata(self.package_root(package)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(DeploymentActivationError::Io(error)),
            Ok(_) => return Err(DeploymentActivationError::ActiveDeploymentMismatch),
        }
        let root = self.uninstall_quarantine(package);
        let active = Self::read_active_at(package, &root)?
            .ok_or(DeploymentActivationError::ActiveDeploymentMismatch)?;
        let previous_directory = active
            .previous_directory()
            .ok_or(DeploymentActivationError::ActiveDeploymentMismatch)?;
        if active.version() != current.stage.version()
            || active.previous_version() != Some(previous.stage.version())
            || active.entry_point() != current.stage.entry_point()
            || active.previous_entry_point() != previous.stage.entry_point()
            || active.directory() == previous_directory
        {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        let directories = [active.directory(), previous_directory];
        verify_uninstall_layout(&root, &directories)?;
        // Reject aliases across the original roots and every original file,
        // including already disposed files.
        let mut identities = HashSet::new();
        for publication in [&current, &previous] {
            if !identities.insert(publication.root_identity) {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            for file in publication.files {
                let id = file
                    .windows_file_identity
                    .as_deref()
                    .ok_or(DeploymentActivationError::IntegrityMismatch)?;
                if !identities.insert(id) {
                    return Err(DeploymentActivationError::IntegrityMismatch);
                }
            }
        }
        let current_count = current.files.len();
        let (current_guard, current_remaining, current_pending) =
            pin_remaining(&root, directories[0], &current, 0, confirmed, pending)?;
        let (previous_guard, previous_remaining, previous_pending) = pin_remaining(
            &root,
            directories[1],
            &previous,
            current_count,
            confirmed,
            pending,
        )?;
        let (mut metadata_guard, metadata) = pin_cleanup_metadata(&root, &directories)?;
        if !identities.insert(metadata_guard.root_identity()) {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        for file in &metadata {
            let id = file
                .windows_file_identity
                .as_deref()
                .ok_or(DeploymentActivationError::IntegrityMismatch)?;
            if !identities.insert(id) {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
        }
        verify_uninstall_layout(&root, &directories)?;
        // Recheck both sets and both local inventories while every guard lives.
        // A directory pin does not prevent insertion of a new child.
        for (directory, publication, offset, remaining_count, pending_present) in [
            (
                directories[0],
                &current,
                0,
                current_remaining,
                current_pending,
            ),
            (
                directories[1],
                &previous,
                current_count,
                previous_remaining,
                previous_pending,
            ),
        ] {
            let (remaining, present) =
                verify_remaining(directory, publication, offset, confirmed, pending)?;
            if remaining.len() != remaining_count || present != pending_present {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            let local = read_inventory(
                &root,
                publication.stage.package_id(),
                publication.stage.version(),
                directory,
            )?;
            if local.files != expected_inventory(publication) {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
        }
        if Self::read_active_at(package, &root)?.as_ref() != Some(&active) {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        let pending_identity = if current_pending || previous_pending {
            let file = if current_pending {
                current.files.get(confirmed)
            } else {
                previous.files.get(confirmed - current_count)
            }
            .ok_or(DeploymentActivationError::IntegrityMismatch)?;
            Some((
                current_pending,
                file.windows_file_identity
                    .clone()
                    .ok_or(DeploymentActivationError::IntegrityMismatch)?,
            ))
        } else {
            None
        };
        let cleanup_directories = if confirmed == total && !pending {
            let mut paths = vec![root.join("integrity"), root.join("versions")];
            for (directory, publication) in
                [(directories[0], &current), (directories[1], &previous)]
            {
                paths.push(directory.to_path_buf());
                for file in publication.files {
                    for (index, _) in file.path.match_indices('/') {
                        let path = directory.join(&file.path[..index]);
                        match fs::symlink_metadata(&path) {
                            Ok(metadata) if metadata.is_dir() && !is_reparse_point(&metadata) => {
                                paths.push(path);
                            }
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                            Err(error) => return Err(DeploymentActivationError::Io(error)),
                            Ok(_) => return Err(DeploymentActivationError::IntegrityMismatch),
                        }
                    }
                }
            }
            paths.sort();
            paths.dedup();
            if paths.len() > MAX_SCOPE_FILES {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            let mut observed = Vec::with_capacity(paths.len());
            for path in paths {
                let id = metadata_guard
                    .pin_cleanup_directory(&path)
                    .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
                let relative = path
                    .strip_prefix(&root)
                    .map_err(|_| DeploymentActivationError::IntegrityMismatch)?;
                observed.push((relative_path_string(relative)?, id));
            }
            observed.sort();
            // Recheck the complete empty payload and exact root membership
            // after the cleanup directory handles are acquired.
            verify_uninstall_layout(&root, &directories)?;
            verify_remaining(directories[0], &current, 0, confirmed, false)?;
            verify_remaining(directories[1], &previous, current_count, confirmed, false)?;
            Some(observed)
        } else {
            None
        };
        Ok(PartialQuarantineAudit {
            remaining_files: current_remaining + previous_remaining,
            pending_file_present: current_pending || previous_pending,
            pending_identity,
            current: current_guard,
            previous: previous_guard,
            metadata,
            metadata_guard,
            cleanup_directories,
        })
    }
}

/// Capture and pin exactly the active record and two integrity inventories.
fn pin_cleanup_metadata(
    root: &Path,
    directories: &[&Path; 2],
) -> Result<(PinnedWindowsRetention, Vec<AuditedRetentionFile>), DeploymentActivationError> {
    let mut paths = vec![(
        root.join(super::super::ACTIVE_FILE),
        super::super::MAXIMUM_ACTIVE_FILE_BYTES,
    )];
    for directory in directories {
        let key = directory
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(DeploymentActivationError::IntegrityMismatch)?;
        paths.push((inventory_path(root, key), MAXIMUM_INVENTORY_BYTES));
    }
    let mut files = Vec::with_capacity(paths.len());
    for (path, limit) in paths {
        let metadata = fs::symlink_metadata(&path).map_err(DeploymentActivationError::Io)?;
        if !metadata.is_file() || is_reparse_point(&metadata) || metadata.len() > limit {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        let file = fs::File::open(&path).map_err(DeploymentActivationError::Io)?;
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(DeploymentActivationError::Io)?;
        if bytes.len() as u64 != metadata.len() {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| DeploymentActivationError::IntegrityMismatch)?;
        files.push(AuditedRetentionFile {
            path: relative_path_string(relative)?,
            size_bytes: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            windows_file_identity: None,
        });
    }
    let guard = pin_verified_windows_retention(
        root,
        files
            .iter()
            .map(|file| (file.path.as_str(), file.size_bytes, file.sha256.as_str())),
    )
    .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
    if guard.file_identities().len() != files.len() {
        return Err(DeploymentActivationError::IntegrityMismatch);
    }
    for (file, identity) in files.iter_mut().zip(guard.file_identities()) {
        file.windows_file_identity = Some(identity.clone());
    }
    Ok((guard, files))
}

fn pin_remaining(
    root: &Path,
    directory: &Path,
    evidence: &PartialPublicationEvidence<'_>,
    offset: usize,
    confirmed: usize,
    pending: bool,
) -> Result<(PinnedWindowsRetention, usize, bool), DeploymentActivationError> {
    let expected = expected_inventory(evidence);
    let signed = collect_inventory(evidence.stage.payload_directory())?;
    let local = read_inventory(
        root,
        evidence.stage.package_id(),
        evidence.stage.version(),
        directory,
    )?;
    if directory.file_name().and_then(|name| name.to_str()) != Some(evidence.directory_key)
        || expected != signed
        || expected != local.files
    {
        return Err(DeploymentActivationError::IntegrityMismatch);
    }
    let (remaining, pending_present) =
        verify_remaining(directory, evidence, offset, confirmed, pending)?;
    let resources: Vec<_> = remaining
        .iter()
        .map(|file| directory.join(&file.path))
        .filter(|path| running_resource(path))
        .collect();
    refuse_running_binary_resources(&resources)
        .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
    let guard = pin_verified_windows_retention(
        directory,
        remaining
            .iter()
            .map(|file| (file.path.as_str(), file.size_bytes, file.sha256.as_str())),
    )
    .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
    if guard.root_identity() != evidence.root_identity
        || guard.file_identities().len() != remaining.len()
        || guard
            .file_identities()
            .iter()
            .zip(&remaining)
            .any(|(id, file)| file.windows_file_identity.as_deref() != Some(id.as_str()))
    {
        return Err(DeploymentActivationError::IntegrityMismatch);
    }
    let (rechecked, rechecked_pending) =
        verify_remaining(directory, evidence, offset, confirmed, pending)?;
    if rechecked != remaining || rechecked_pending != pending_present {
        return Err(DeploymentActivationError::IntegrityMismatch);
    }
    Ok((guard, remaining.len(), pending_present))
}

fn expected_inventory(evidence: &PartialPublicationEvidence<'_>) -> Vec<InventoryEntry> {
    evidence
        .files
        .iter()
        .map(|file| InventoryEntry {
            path: file.path.clone(),
            size_bytes: file.size_bytes,
            sha256: file.sha256.clone(),
        })
        .collect()
}

fn verify_remaining<'a>(
    directory: &Path,
    evidence: &'a PartialPublicationEvidence<'_>,
    offset: usize,
    confirmed: usize,
    pending: bool,
) -> Result<(Vec<&'a AuditedRetentionFile>, bool), DeploymentActivationError> {
    let actual = collect_inventory(directory)?;
    let mut remaining = Vec::new();
    let mut pending_present = false;
    let mut observed = actual.iter();
    let mut next = observed.next();
    for (index, file) in evidence.files.iter().enumerate() {
        let position = offset + index;
        let present = next.is_some_and(|entry| entry.path == file.path);
        if position < confirmed {
            if present {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
        } else if present {
            let entry = next.ok_or(DeploymentActivationError::IntegrityMismatch)?;
            if entry.size_bytes != file.size_bytes || entry.sha256 != file.sha256 {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            remaining.push(file);
            pending_present |= pending && position == confirmed;
            next = observed.next();
        } else if !pending || position != confirmed {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
    }
    if next.is_some() {
        return Err(DeploymentActivationError::IntegrityMismatch);
    }
    verify_directory_membership(directory, evidence)?;
    Ok((remaining, pending_present))
}

// Only original payload file ancestors may remain, even when empty. An
// unrelated empty directory is not silently classified as package-owned.
fn verify_directory_membership(
    root: &Path,
    evidence: &PartialPublicationEvidence<'_>,
) -> Result<(), DeploymentActivationError> {
    let mut allowed = HashSet::new();
    for file in evidence.files {
        for (index, _) in file.path.match_indices('/') {
            allowed.insert(root.join(&file.path[..index]));
        }
    }
    let mut stack = vec![root.to_path_buf()];
    let mut count = 0;
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(directory).map_err(DeploymentActivationError::Io)? {
            let path = entry.map_err(DeploymentActivationError::Io)?.path();
            count += 1;
            if count > MAXIMUM_INVENTORY_ENTRIES {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            let metadata = fs::symlink_metadata(&path).map_err(DeploymentActivationError::Io)?;
            if is_reparse_point(&metadata) {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            if metadata.is_dir() {
                if !allowed.contains(&path) {
                    return Err(DeploymentActivationError::IntegrityMismatch);
                }
                stack.push(path);
            } else if !metadata.is_file() {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
        }
    }
    Ok(())
}
