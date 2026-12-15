// Dosya Yolu: REPO_ROOT/rust/crates/deployment-activation/src/integrity/cleanup_uninstall.rs
// Amac: Kismi cleanup agacini immutable kanit ve journal prefix ile dogrulamak
// Modul - Rust Windows Library
// Version: 0.1.1
// Aciklama: Active record silinse bile kalan nesne seti ve identity denetlenir
// Bagimli Oldugu Katman: Service | Security | Infrastructure

use std::{collections::HashMap, fs, io, path::Path};

use turkuaz_installer_package_engine::{
    PinnedWindowsRetention, PreparedWindowsCleanupDirectory, pin_verified_windows_retention,
    prepare_verified_windows_cleanup_directory,
};

use super::{
    AuditedRetentionFile, DeploymentActivationError, InventoryEntry, PartialPublicationEvidence,
    VersionedDeploymentStore, collect_inventory, is_reparse_point, relative_path_string,
    validate_inventory_path,
};

/// Evidence is reconstructed from an already validated, anchor-bound journal.
/// Publication stages must originate from independently verified artifacts.
pub struct CleanupTreeEvidence<'a> {
    pub root_id: &'a str,
    pub metadata: &'a [AuditedRetentionFile],
    pub directories: &'a [(String, String)],
}

pub struct CleanupTreeAudit {
    guard: Option<PinnedWindowsRetention>,
    pending_metadata_id: Option<String>,
    pending_directory: Option<PreparedWindowsCleanupDirectory>,
    pending_present: bool,
}

impl CleanupTreeAudit {
    pub fn pending_present(&self) -> bool {
        self.pending_present
    }

    /// Only the selected object may be disposed here.
    /// Caller persists the matching intent while these guards are live.
    pub fn dispose_pending_object(&mut self) -> Result<(), DeploymentActivationError> {
        if let Some(directory) = self.pending_directory.take() {
            directory
                .remove()
                .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
            self.pending_present = false;
            return Ok(());
        }
        self.dispose_pending_metadata()
    }

    fn dispose_pending_metadata(&mut self) -> Result<(), DeploymentActivationError> {
        let identity = self
            .pending_metadata_id
            .take()
            .ok_or(DeploymentActivationError::IntegrityMismatch)?;
        self.guard
            .as_mut()
            .ok_or(DeploymentActivationError::IntegrityMismatch)?
            .dispose_verified_file(&identity)
            .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
        self.pending_present = false;
        Ok(())
    }
}

fn verify_stage(
    publication: &PartialPublicationEvidence<'_>,
) -> Result<(), DeploymentActivationError> {
    let expected: Vec<_> = publication
        .files
        .iter()
        .map(|file| InventoryEntry {
            path: file.path.clone(),
            size_bytes: file.size_bytes,
            sha256: file.sha256.clone(),
        })
        .collect();
    if expected != collect_inventory(publication.stage.payload_directory())? {
        return Err(DeploymentActivationError::IntegrityMismatch);
    }
    Ok(())
}

fn observe_tree(
    root: &Path,
    expected: &HashMap<&str, (usize, bool)>,
    confirmed: usize,
    pending: bool,
) -> Result<Vec<String>, DeploymentActivationError> {
    let mut observed = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(directory).map_err(DeploymentActivationError::Io)? {
            let path = entry.map_err(DeploymentActivationError::Io)?.path();
            let relative = relative_path_string(
                path.strip_prefix(root)
                    .map_err(|_| DeploymentActivationError::IntegrityMismatch)?,
            )?;
            let (index, is_dir) = expected
                .get(relative.as_str())
                .ok_or(DeploymentActivationError::IntegrityMismatch)?;
            let metadata = fs::symlink_metadata(&path).map_err(DeploymentActivationError::Io)?;
            if *index < confirmed
                || is_reparse_point(&metadata)
                || (*is_dir && !metadata.is_dir())
                || (!*is_dir && !metadata.is_file())
            {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            if *is_dir {
                stack.push(path);
            }
            observed.push(relative);
            if observed.len() > expected.len() {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
        }
    }
    observed.sort();
    for (path, (index, _)) in expected {
        if *index >= confirmed
            && !(pending && *index == confirmed)
            && observed
                .binary_search_by(|name| name.as_str().cmp(path))
                .is_err()
        {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
    }
    Ok(observed)
}

impl VersionedDeploymentStore {
    /// @dev-id TIZ-DEPLOY-SCOPED-CLEANUP-020
    /// Audit a partial cleanup without trusting the disappearing active record.
    /// The root is resolved internally; the caller must hold the package lock
    /// and independently bind the journal to the retained installed-state anchor.
    /// A pending empty directory is pinned for disposition; all other
    /// observed objects remain protected. No recursive deletion is used.
    pub fn pin_scoped_cleanup_tree(
        &self,
        publications: [PartialPublicationEvidence<'_>; 2],
        evidence: CleanupTreeEvidence<'_>,
        confirmed: usize,
        pending: bool,
    ) -> Result<CleanupTreeAudit, DeploymentActivationError> {
        let [current, previous] = publications;
        let package = current.stage.package_id();
        if previous.stage.package_id() != package
            || evidence.metadata.len() != 3
            || evidence.directories.len() > 1024
            || evidence.directories.len() < 4
        {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        verify_stage(&current)?;
        verify_stage(&previous)?;
        let metadata_paths = [
            "active.json".to_owned(),
            format!("integrity/{}.json", current.directory_key),
            format!("integrity/{}.json", previous.directory_key),
        ];
        let mut allowed_dirs = std::collections::HashSet::new();
        allowed_dirs.insert("versions".to_owned());
        allowed_dirs.insert("integrity".to_owned());
        for publication in [&current, &previous] {
            let base = format!("versions/{}", publication.directory_key);
            allowed_dirs.insert(base.clone());
            for file in publication.files {
                for (index, _) in file.path.match_indices('/') {
                    allowed_dirs.insert(format!("{base}/{}", &file.path[..index]));
                }
            }
        }
        let mut expected = HashMap::new();
        for (index, (file, path)) in evidence.metadata.iter().zip(metadata_paths).enumerate() {
            validate_inventory_path(&file.path)?;
            if file.path != path
                || expected
                    .insert(file.path.as_str(), (index, false))
                    .is_some()
            {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
        }
        let mut last: Option<&str> = None;
        for (index, (path, _)) in evidence.directories.iter().rev().enumerate() {
            validate_inventory_path(path)?;
            if !allowed_dirs.contains(path)
                || last.is_some_and(|previous| previous <= path.as_str())
                || expected.insert(path.as_str(), (index + 3, true)).is_some()
            {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            last = Some(path);
        }
        for path in [
            "versions".to_owned(),
            "integrity".to_owned(),
            format!("versions/{}", current.directory_key),
            format!("versions/{}", previous.directory_key),
        ] {
            if !expected.contains_key(path.as_str()) {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
        }
        let root_index = expected.len();
        if confirmed > root_index + 1 || (pending && confirmed == root_index + 1) {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        match fs::symlink_metadata(self.package_root(package)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(DeploymentActivationError::Io(error)),
            Ok(_) => return Err(DeploymentActivationError::ActiveDeploymentMismatch),
        }
        let root = self.uninstall_quarantine(package);
        match fs::symlink_metadata(&root) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if confirmed == root_index + 1 || (confirmed == root_index && pending) {
                    return Ok(CleanupTreeAudit {
                        guard: None,
                        pending_metadata_id: None,
                        pending_directory: None,
                        pending_present: false,
                    });
                }
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            Err(error) => return Err(DeploymentActivationError::Io(error)),
            Ok(metadata)
                if !metadata.is_dir() || is_reparse_point(&metadata) || confirmed > root_index =>
            {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            Ok(_) => {}
        }
        let observed = observe_tree(&root, &expected, confirmed, pending)?;
        if pending && confirmed == root_index {
            // The root cannot simultaneously be pinned by a deny-delete
            // guard and a DELETE handle. All children must already be absent.
            if !observed.is_empty() {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            let directory = prepare_verified_windows_cleanup_directory(&root, evidence.root_id)
                .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
            if !directory.is_present()
                || !observe_tree(&root, &expected, confirmed, pending)?.is_empty()
            {
                return Err(DeploymentActivationError::IntegrityMismatch);
            }
            return Ok(CleanupTreeAudit {
                guard: None,
                pending_metadata_id: None,
                pending_directory: Some(directory),
                pending_present: true,
            });
        }
        let pending_directory_evidence = if pending && confirmed >= evidence.metadata.len() {
            evidence
                .directories
                .iter()
                .rev()
                .nth(confirmed - evidence.metadata.len())
        } else {
            None
        };
        let remaining: Vec<_> = evidence
            .metadata
            .iter()
            .filter(|file| observed.binary_search(&file.path).is_ok())
            .collect();
        let mut guard = pin_verified_windows_retention(
            &root,
            remaining
                .iter()
                .map(|file| (file.path.as_str(), file.size_bytes, file.sha256.as_str())),
        )
        .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
        if guard.root_identity() != evidence.root_id
            || guard.file_identities().len() != remaining.len()
            || guard
                .file_identities()
                .iter()
                .zip(&remaining)
                .any(|(id, file)| file.windows_file_identity.as_deref() != Some(id.as_str()))
        {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        let mut pending_directory = None;
        for (path, identity) in evidence.directories {
            if observed.binary_search(path).is_ok() {
                if pending_directory_evidence.is_some_and(|(selected, _)| selected == path) {
                    // The deterministic order guarantees this directory is
                    // a leaf. Its parent and siblings can remain pinned.
                    let prepared =
                        prepare_verified_windows_cleanup_directory(&root.join(path), identity)
                            .map_err(|error| {
                                DeploymentActivationError::Io(io::Error::other(error))
                            })?;
                    if !prepared.is_present() {
                        return Err(DeploymentActivationError::IntegrityMismatch);
                    }
                    pending_directory = Some(prepared);
                    continue;
                }
                let actual = guard
                    .pin_cleanup_directory(&root.join(path))
                    .map_err(|error| DeploymentActivationError::Io(io::Error::other(error)))?;
                if actual != *identity {
                    return Err(DeploymentActivationError::IntegrityMismatch);
                }
            }
        }
        if observe_tree(&root, &expected, confirmed, pending)? != observed {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        let pending_present = pending
            && (confirmed == root_index
                || observed.iter().any(|path| {
                    expected
                        .get(path.as_str())
                        .is_some_and(|item| item.0 == confirmed)
                }));
        let pending_metadata_id = if pending_present && confirmed < evidence.metadata.len() {
            Some(
                evidence.metadata[confirmed]
                    .windows_file_identity
                    .clone()
                    .ok_or(DeploymentActivationError::IntegrityMismatch)?,
            )
        } else {
            None
        };
        Ok(CleanupTreeAudit {
            guard: Some(guard),
            pending_metadata_id,
            pending_directory,
            pending_present,
        })
    }
}
