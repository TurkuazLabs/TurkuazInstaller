// Dosya Yolu: REPO_ROOT/rust/crates/deployment-activation/src/maintenance.rs
// Amac: Etkin deployment'i degistirmeden yeni surumu hazirlamak
// Modul - Rust Service
// Version: 0.1.2
// Aciklama: Operation ID ile bagli immutable yayin ve tam payload denetimi
// Bagimli Oldugu Katman: Service | Infrastructure | Security

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use turkuaz_installer_domain::semantic_version::SemanticVersion;
use turkuaz_installer_package_engine::PackageStage;
use uuid::Uuid;

use super::{
    ActiveDeployment, ActiveDeploymentDocument, DeploymentActivationError, VersionedDeploymentStore,
    copy_payload, integrity, write_active_document,
};

/// Observation of a separately prepared candidate. Not an authorization
/// to activate: the caller must retain the package lock and reverify the
/// signed stage and durable maintenance journal before any later mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedMaintenancePublication {
    operation_id: Uuid,
    directory: PathBuf,
    version: SemanticVersion,
    entry_point: Option<String>,
    previous_active: ActiveDeployment,
}

impl PreparedMaintenancePublication {
    pub fn operation_id(&self) -> Uuid {
        self.operation_id
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn version(&self) -> &SemanticVersion {
        &self.version
    }

    pub fn entry_point(&self) -> Option<&str> {
        self.entry_point.as_deref()
    }

    pub fn previous_active(&self) -> &ActiveDeployment {
        &self.previous_active
    }
}

impl VersionedDeploymentStore {
    /// @dev-id TIZ-DEPLOY-MAINTENANCE-010
    /// Caller holds the package lock and persists PublishInactivePayload
    /// intent before this call. Never overwrites a previous attempt, never
    /// changes active.json, and leaves ambiguous failures for recovery.
    pub fn prepare_maintenance_publication(
        &self,
        stage: &PackageStage,
        expected: &ActiveDeployment,
        operation_id: Uuid,
    ) -> Result<PreparedMaintenancePublication, DeploymentActivationError> {
        self.check_maintenance_source(stage, expected, operation_id)?;
        let package = stage.package_id();
        let root = self.package_root(package);
        let key = format!("maintenance-{operation_id}");
        let directory = self.deployment_directory(package, &key);
        let inventory = integrity::inventory_path(&root, &key);
        match fs::symlink_metadata(&inventory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(DeploymentActivationError::Io(error)),
            Ok(_) => return Err(DeploymentActivationError::VersionAlreadyPublished),
        }
        // Exclusive directory creation; no rename over an existing candidate.
        // A partial copy stays inactive and cannot be mistaken for success.
        fs::create_dir(&directory).map_err(DeploymentActivationError::Io)?;
        copy_payload(stage.payload_directory(), &directory)?;
        if integrity::collect_inventory(stage.payload_directory())?
            != integrity::collect_inventory(&directory)?
        {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        integrity::write_inventory(&root, package, stage.version(), &directory)?;
        self.verify_maintenance_publication(stage, expected, operation_id)
    }

    /// Resolve only the candidate belonging to this exact operation and
    /// compare its complete local inventory with independently verified
    /// staged bytes. No incomplete publication or altered active record
    /// can be accepted. This method performs no mutation.
    pub fn verify_maintenance_publication(
        &self,
        stage: &PackageStage,
        expected: &ActiveDeployment,
        operation_id: Uuid,
    ) -> Result<PreparedMaintenancePublication, DeploymentActivationError> {
        self.check_maintenance_source(stage, expected, operation_id)?;
        let directory =
            self.deployment_directory(stage.package_id(), &format!("maintenance-{operation_id}"));
        self.verify_directory_inventory(stage.package_id(), stage.version(), &directory)?;
        if integrity::collect_inventory(stage.payload_directory())?
            != integrity::collect_inventory(&directory)?
        {
            return Err(DeploymentActivationError::IntegrityMismatch);
        }
        if self.current(stage.package_id())?.as_ref() != Some(expected) {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        Ok(PreparedMaintenancePublication {
            operation_id,
            directory,
            version: stage.version().clone(),
            entry_point: stage.entry_point().map(str::to_owned),
            previous_active: expected.clone(),
        })
    }

    /// @dev-id TIZ-DEPLOY-MAINTENANCE-ACTIVATE-010
    /// Caller holds the package lock, the verified target and root guards,
    /// and has durably reserved activation after receipt replacement.
    /// Reverify the independent stage and exact active snapshot before
    /// atomically switching the pointer. Never delete either publication.
    pub fn activate_maintenance_publication(
        &self,
        stage: &PackageStage,
        prepared: &PreparedMaintenancePublication,
    ) -> Result<ActiveDeployment, DeploymentActivationError> {
        let verified = self.verify_maintenance_publication(
            stage,
            prepared.previous_active(),
            prepared.operation_id(),
        )?;
        if &verified != prepared {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        let package = stage.package_id();
        let old = prepared.previous_active();
        let active = if old.version() == prepared.version() {
            // Repair retains the existing rollback pointer rather than
            // turning the damaged same-version publication into a rollback.
            let document = ActiveDeploymentDocument {
                package_id: package.to_string(),
                version: prepared.version().to_string(),
                directory_key: Some(format!("maintenance-{}", prepared.operation_id())),
                previous_version: old.previous_version().map(ToString::to_string),
                previous_directory_key: old.previous_directory().and_then(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .map(str::to_owned)
                }),
                entry_point: prepared.entry_point().map(str::to_owned),
                previous_entry_point: old.previous_entry_point().map(str::to_owned),
            };
            write_active_document(&self.package_root(package), &document)?;
            ActiveDeployment {
                package_id: package.clone(),
                version: prepared.version().clone(),
                directory: prepared.directory().to_path_buf(),
                previous_version: old.previous_version().cloned(),
                previous_directory: old.previous_directory().map(Path::to_path_buf),
                entry_point: prepared.entry_point().map(str::to_owned),
                previous_entry_point: old.previous_entry_point().map(str::to_owned),
            }
        } else {
            self.activate_published(
                package,
                prepared.version(),
                prepared.directory(),
                prepared.entry_point().map(str::to_owned),
            )?
        };
        if self.current(package)?.as_ref() != Some(&active) {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        Ok(active)
    }

    fn check_maintenance_source(
        &self,
        stage: &PackageStage,
        expected: &ActiveDeployment,
        operation_id: Uuid,
    ) -> Result<(), DeploymentActivationError> {
        let package = stage.package_id();
        if operation_id.is_nil()
            || expected.package_id() != package
            || stage
                .version()
                .compare_precedence(expected.version())
                .is_lt()
            || (stage
                .version()
                .compare_precedence(expected.version())
                .is_eq()
                && stage.version() != expected.version())
            || self.has_uninstall_quarantine(package)?
            || self.current(package)?.as_ref() != Some(expected)
        {
            return Err(DeploymentActivationError::ActiveDeploymentMismatch);
        }
        let root = self.package_root(package);
        for path in [&root, &root.join("versions")] {
            integrity::ensure_existing_real_directory(path)?;
        }
        for path in stage.payload_directory().ancestors() {
            integrity::ensure_existing_real_directory(path)?;
        }
        Ok(())
    }
}
