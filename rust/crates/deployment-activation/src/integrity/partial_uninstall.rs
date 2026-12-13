// Dosya Yolu: REPO_ROOT/rust/crates/deployment-activation/src/integrity/partial_uninstall.rs
// Amac: Kismi quarantine icin signed envanter ve monoton dosya prefix denetimi
// Modul - Rust Windows Library
// Version: 0.1.1
// Aciklama: Kalan nesneleri pinler; kayitsiz eksik ve yabanci nesneleri reddeder
// Bagimli Oldugu Katman: Service | Security | Infrastructure

use std::{collections::HashSet, fs, io, path::Path};

use turkuaz_installer_package_engine::{
    PackageStage, PinnedWindowsRetention, pin_verified_windows_retention,
    refuse_running_binary_resources, running_resource,
};

use super::{
    AuditedRetentionFile, DeploymentActivationError, InventoryEntry,
    MAXIMUM_INVENTORY_ENTRIES, VersionedDeploymentStore, collect_inventory, is_reparse_point,
    read_inventory, verify_uninstall_layout,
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

/// Holds both remaining publication guards. This is read-only evidence, not
/// permission to dispose metadata. Only a present pending file can be disposed
/// explicitly after its caller persists intent. Reaudit after any disposition.
pub struct PartialQuarantineAudit {
    remaining_files: usize,
    pending_file_present: bool,
    pending_identity: Option<(bool, String)>,
    current: PinnedWindowsRetention,
    previous: PinnedWindowsRetention,
}

impl PartialQuarantineAudit {
    pub fn remaining_files(&self) -> usize {
        self.remaining_files
    }

    pub fn pending_file_present(&self) -> bool {
        self.pending_file_present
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
    /// Does not authorize deletion or pin metadata file objects.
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
        verify_uninstall_layout(&root, &directories)?;
        // Recheck both sets while both guards live. A pin does not prevent
        // insertion of a new child in a managed directory.
        for (directory, publication, offset) in [
            (directories[0], &current, 0),
            (directories[1], &previous, current_count),
        ] {
            verify_remaining(directory, publication, offset, confirmed, pending)?;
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
        Ok(PartialQuarantineAudit {
            remaining_files: current_remaining + previous_remaining,
            pending_file_present: current_pending || previous_pending,
            pending_identity,
            current: current_guard,
            previous: previous_guard,
        })
    }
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
