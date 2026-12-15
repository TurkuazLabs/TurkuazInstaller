// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_install.rs
// Amac: Ilk signed kisayol adayini tek package lock altinda calistirmak
// Modul - Rust Windows Service
// Version: 0.1.1
// Aciklama: Stage, activation, journaled publication ve state commit
// Bagimli Oldugu Katman: Service | Adapter | Security

use std::{fs, io};

use turkuaz_installer_artifact_validation::VerifiedArtifact;
use turkuaz_installer_deployment_activation::ActiveDeployment;
use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest,
    integrations::WindowsShortcutIntegration,
    operation::{InstallerOperationPhase, InstallerOperationType},
    release::PackageRelease,
};
use turkuaz_installer_operation_context::InstallerOperationContext;
use turkuaz_installer_operation_journal::ShortcutPlanIdentity;
use turkuaz_installer_operation_lock::acquire_package_lock;
use turkuaz_installer_package_engine::{
    PackageExtractionLimits, PinnedShortcutFolder, PinnedShortcutObservation, ShortcutReceiptError,
    current_user_sid_sha256, inspect_integration_targets, pin_current_user_shortcut_folder,
    pin_published_integration_target, pin_shortcut_observation, stage_full_package,
};
use uuid::Uuid;

use crate::{
    InstallWorkflow, InstallWorkflowError,
    shortcut_publication::{PreparedShortcut, publish_current_user_initial_shortcuts},
};

/// Independent digests from the caller's verified manifest/trust snapshot.
/// The caller must not obtain these values from a journal or receipt.
pub struct VerifiedShortcutSource {
    pub manifest_sha256: ArtifactDigest,
    pub trust_policy_sha256: ArtifactDigest,
}

fn invalid(message: &'static str) -> InstallWorkflowError {
    InstallWorkflowError::Io(io::Error::new(io::ErrorKind::InvalidData, message))
}

impl InstallWorkflow {
    /// @dev-id TIZ-SHORTCUT-INSTALL-CANDIDATE-010
    /// First-install integration candidate. Not exposed through CLI or setup
    /// until update/repair/uninstall and interrupted recovery are accepted.
    /// Caller establishes verified signed release/trust provenance and
    /// provisions a private receipt repository. The synchronous adapter
    /// must prove a freshly published no-clobber shortcut object.
    pub async fn install_initial_shortcuts_candidate(
        &self,
        artifact: VerifiedArtifact,
        release: PackageRelease,
        source: VerifiedShortcutSource,
        target_path: &str,
        limits: PackageExtractionLimits,
        receipt_folder: &PinnedShortcutFolder,
        publisher: impl FnMut(
            &WindowsShortcutIntegration,
            &PreparedShortcut<'_>,
        ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
    ) -> Result<ActiveDeployment, InstallWorkflowError> {
        let policy = release.install();
        let integration = policy.windows_integration();
        if !policy.prerequisites().is_empty()
            || !policy.preserve_paths().is_empty()
            || !integration.protocols().is_empty()
            || integration.shortcuts().is_empty()
        {
            return Err(InstallWorkflowError::UnsupportedWindowsIntegrations);
        }
        if target_path.trim().is_empty() || artifact.descriptor() != release.artifact() {
            return Err(invalid("invalid shortcut install target or artifact"));
        }
        let package = release.package_id();
        let _lease = acquire_package_lock(&self.options.lock, package)
            .map_err(InstallWorkflowError::Lock)?;
        self.require_no_uninstall_quarantine(package)?;
        if self
            .options
            .state
            .get_shortcut_removal_anchor(package)
            .await
            .map_err(InstallWorkflowError::State)?
            .is_some()
        {
            return Err(InstallWorkflowError::UninstallHasPendingOperation);
        }
        if self
            .options
            .state
            .get(package)
            .await
            .map_err(InstallWorkflowError::State)?
            .is_some()
        {
            return Err(InstallWorkflowError::AlreadyInstalled);
        }
        if self
            .options
            .deployment
            .current(package)
            .map_err(InstallWorkflowError::Activation)?
            .is_some()
        {
            return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch);
        }
        let receipt_path = receipt_folder
            .path()
            .join(format!("shortcut-{}.json", package.as_str()));
        match fs::symlink_metadata(receipt_path) {
            Ok(_) => return Err(invalid("shortcut receipt already exists")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(InstallWorkflowError::Io(error)),
        }
        let user = current_user_sid_sha256().map_err(InstallWorkflowError::Package)?;
        let mut folders = Vec::new();
        for action in integration.shortcuts() {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if folder.object_id() == receipt_folder.object_id()
                || pin_shortcut_observation(folder.path(), action)
                    .map_err(InstallWorkflowError::Package)?
                    .is_some()
            {
                return Err(invalid("shortcut destination collision"));
            }
            folders.push(folder);
        }
        let mut context = InstallerOperationContext::start_required(
            package.clone(),
            InstallerOperationType::Install,
            Some(release.version().to_string()),
            target_path.to_owned(),
            self.options.journal.clone(),
        )
        .await
        .map_err(InstallWorkflowError::Journal)?;
        context
            .checkpoint_required(InstallerOperationPhase::Verifying)
            .await
            .map_err(InstallWorkflowError::Journal)?;
        context
            .checkpoint_required(InstallerOperationPhase::Staging)
            .await
            .map_err(InstallWorkflowError::Journal)?;
        let stage_path =
            self.options
                .staging_root
                .join(format!("{}-{}", package.as_str(), Uuid::new_v4()));
        let result = async {
            let stage = stage_full_package(artifact, &release, &stage_path, limits)
                .await
                .map_err(InstallWorkflowError::Package)?;
            let evidence = inspect_integration_targets(&stage, &release)
                .map_err(InstallWorkflowError::Package)?;
            context
                .checkpoint_required(InstallerOperationPhase::Applying)
                .await
                .map_err(InstallWorkflowError::Journal)?;
            let active = self
                .options
                .deployment
                .publish_and_activate(stage)
                .map_err(InstallWorkflowError::Activation)?;
            let mut targets = Vec::with_capacity(evidence.len());
            for expected in &evidence {
                targets.push(
                    pin_published_integration_target(active.directory(), expected)
                        .map_err(InstallWorkflowError::Package)?,
                );
            }
            let root_id = targets
                .first()
                .ok_or_else(|| invalid("shortcut executable evidence missing"))?
                .root_object_id()
                .to_owned();
            let identity = ShortcutPlanIdentity {
                artifact_sha256: release.artifact().digest().to_string(),
                manifest_sha256: source.manifest_sha256.to_string(),
                trust_policy_sha256: source.trust_policy_sha256.to_string(),
                user_sid_sha256: user,
                publication_root_id: root_id,
            };
            let _publication = publish_current_user_initial_shortcuts(
                &mut context,
                &release,
                identity.clone(),
                &targets,
                receipt_folder,
                publisher,
            )
            .await
            .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
            self.finish_confirmed_shortcut_install_locked(
                &release,
                &identity,
                target_path,
                &targets,
                receipt_folder,
            )
            .await
        }
        .await;
        // Never compensate by guessing shortcut ownership; preserve the
        // durable checkpoint and active publication on an ambiguous failure.
        let _ = fs::remove_dir_all(stage_path);
        drop(folders);
        result
    }
}
