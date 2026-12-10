// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_maintenance.rs
// Amac: Signed kisayol guncelleme ve onarim icin mutation oncesi dogrulama
// Modul - Rust Windows Service
// Version: 0.1.0
// Aciklama: Verified artifact, installed state, receipt ve live link evidence
// Bagimli Oldugu Katman: Service | Security | Repo

use std::{fs, io, path::Path};

use turkuaz_installer_artifact_validation::VerifiedArtifact;
use turkuaz_installer_domain::release::PackageRelease;
use turkuaz_installer_operation_context::RequiredJournalError;
use turkuaz_installer_operation_lock::acquire_package_lock;
use turkuaz_installer_package_engine::{
    IntegrationTargetEvidence, PackageExtractionLimits, PinnedShortcutFolder, ShortcutStatus,
    current_user_sid_sha256, inspect_integration_targets, pin_bound_shortcut_receipt,
    pin_current_user_shortcut_folder, pin_published_integration_target, pin_shortcut_observation,
    stage_full_package,
};
use uuid::Uuid;

use crate::{InstallWorkflow, InstallWorkflowError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutMaintenanceKind {
    Update,
    Repair,
}

pub struct ShortcutMaintenanceRequest<'a> {
    pub kind: ShortcutMaintenanceKind,
    pub current_release: &'a PackageRelease,
    pub desired_release: &'a PackageRelease,
    pub current_artifact: VerifiedArtifact,
    pub desired_artifact: VerifiedArtifact,
    pub target_path: &'a str,
    pub limits: PackageExtractionLimits,
    pub receipt_folder: &'a PinnedShortcutFolder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutMaintenanceCheck {
    pub current_targets: Vec<IntegrationTargetEvidence>,
    pub desired_targets: Vec<IntegrationTargetEvidence>,
    pub missing_action_ids: Vec<String>,
    pub owned_action_ids: Vec<String>,
}

fn invalid(message: &'static str) -> InstallWorkflowError {
    InstallWorkflowError::Io(io::Error::new(io::ErrorKind::InvalidData, message))
}

async fn inspect_verified_artifact(
    artifact: VerifiedArtifact,
    release: &PackageRelease,
    stage_path: &Path,
    limits: PackageExtractionLimits,
) -> Result<Vec<IntegrationTargetEvidence>, InstallWorkflowError> {
    // This directory belongs exclusively to this preflight invocation.
    fs::create_dir(stage_path).map_err(InstallWorkflowError::Io)?;
    let result = async {
        let stage = stage_full_package(artifact, release, &stage_path.join("package"), limits)
            .await
            .map_err(InstallWorkflowError::Package)?;
        inspect_integration_targets(&stage, release).map_err(InstallWorkflowError::Package)
    }
    .await;
    let cleanup = fs::remove_dir_all(stage_path).map_err(InstallWorkflowError::Io);
    match result {
        Ok(evidence) => {
            cleanup?;
            Ok(evidence)
        }
        Err(error) => Err(error),
    }
}

impl InstallWorkflow {
    /// @dev-id TIZ-SHORTCUT-MAINTENANCE-PREFLIGHT-010
    /// Read-only assessment of live state. Both releases must originate
    /// from independently verified signed manifests; both artifacts must
    /// be verified. No authority to overwrite links or activate payload.
    /// Only unchanged integration declarations are supported initially.
    /// All evidence must be rebuilt under the future mutation lock.
    pub async fn preflight_shortcut_maintenance_candidate(
        &self,
        request: ShortcutMaintenanceRequest<'_>,
    ) -> Result<ShortcutMaintenanceCheck, InstallWorkflowError> {
        let ShortcutMaintenanceRequest {
            kind,
            current_release,
            desired_release,
            current_artifact,
            desired_artifact,
            target_path,
            limits,
            receipt_folder,
        } = request;
        let package = current_release.package_id();
        if package != desired_release.package_id()
            || current_release.channel() != desired_release.channel()
            || current_artifact.descriptor() != current_release.artifact()
            || desired_artifact.descriptor() != desired_release.artifact()
            || target_path.trim().is_empty()
        {
            return Err(InstallWorkflowError::CurrentReleaseMismatch);
        }
        for release in [current_release, desired_release] {
            let policy = release.install();
            if !policy.prerequisites().is_empty()
                || !policy.preserve_paths().is_empty()
                || !policy.windows_integration().protocols().is_empty()
                || policy.windows_integration().shortcuts().is_empty()
            {
                return Err(InstallWorkflowError::UnsupportedWindowsIntegrations);
            }
        }
        if current_release.install().windows_integration()
            != desired_release.install().windows_integration()
        {
            return Err(InstallWorkflowError::UnsupportedWindowsIntegrations);
        }
        match kind {
            ShortcutMaintenanceKind::Update => {
                if desired_release
                    .version()
                    .compare_precedence(current_release.version())
                    .is_le()
                {
                    return Err(InstallWorkflowError::UpdateIsNotForward);
                }
            }
            ShortcutMaintenanceKind::Repair => {
                if current_release != desired_release {
                    return Err(InstallWorkflowError::CurrentReleaseMismatch);
                }
            }
        }

        let _lease = acquire_package_lock(&self.options.lock, package)
            .map_err(InstallWorkflowError::Lock)?;
        self.require_no_uninstall_quarantine(package)?;
        let journal = self
            .options
            .journal
            .as_ref()
            .ok_or(InstallWorkflowError::Journal(
                RequiredJournalError::MissingRepository,
            ))?;
        if journal
            .get(package)
            .await
            .map_err(|error| InstallWorkflowError::Journal(RequiredJournalError::Storage(error)))?
            .is_some()
            || self
                .options
                .state
                .get_shortcut_removal_anchor(package)
                .await
                .map_err(InstallWorkflowError::State)?
                .is_some()
        {
            return Err(InstallWorkflowError::RepairHasPendingOperation);
        }
        let state = self
            .options
            .state
            .get(package)
            .await
            .map_err(InstallWorkflowError::State)?
            .ok_or(InstallWorkflowError::NotInstalled)?;
        if state.target_path() != target_path {
            return Err(InstallWorkflowError::TargetPathChanged);
        }
        if state.version() != current_release.version()
            || state.channel() != current_release.channel()
        {
            return Err(InstallWorkflowError::CurrentReleaseMismatch);
        }
        let binding = state
            .shortcut_evidence()
            .ok_or_else(|| invalid("shortcut maintenance installed evidence missing"))?;
        let user = current_user_sid_sha256().map_err(InstallWorkflowError::Package)?;
        if binding.artifact_sha256() != current_release.artifact().digest()
            || binding.user_sid_sha256().as_str() != user
        {
            return Err(invalid("shortcut maintenance identity changed"));
        }
        let active = self
            .options
            .deployment
            .current(package)
            .map_err(InstallWorkflowError::Activation)?
            .ok_or(InstallWorkflowError::ActiveAndInstalledStateMismatch)?;
        if active.version() != state.version() {
            return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch);
        }
        let receipt =
            pin_bound_shortcut_receipt(receipt_folder, current_release, binding.receipt_sha256())
                .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
        let mut owned_action_ids = Vec::new();
        let mut missing_action_ids = Vec::new();
        let mut folders = Vec::new();
        let mut links = Vec::new();
        for action in current_release.install().windows_integration().shortcuts() {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            let recorded = receipt
                .receipt()
                .entry(action.id())
                .ok_or_else(|| invalid("shortcut maintenance record missing"))?;
            if recorded.windows_object_id().is_none() {
                return Err(invalid(
                    "shortcut maintenance requires recorded object identity",
                ));
            }
            match pin_shortcut_observation(folder.path(), action)
                .map_err(InstallWorkflowError::Package)?
            {
                Some(link)
                    if link.classify(Some(recorded)) == ShortcutStatus::RecordedObjectMatch =>
                {
                    owned_action_ids.push(action.id().to_owned());
                    links.push(link);
                }
                None => missing_action_ids.push(action.id().to_owned()),
                Some(_) => {
                    return Err(invalid(
                        "shortcut maintenance destination is foreign or changed",
                    ));
                }
            }
            folders.push(folder);
        }

        // Independently extract old and desired artifacts, not local receipt
        // hashes or a possibly damaged installation as the source of truth.
        fs::create_dir_all(&self.options.staging_root).map_err(InstallWorkflowError::Io)?;
        let current_targets = inspect_verified_artifact(
            current_artifact,
            current_release,
            &self
                .options
                .staging_root
                .join(format!("shortcut-check-{}", Uuid::new_v4())),
            limits,
        )
        .await?;
        receipt
            .receipt()
            .verify_target_evidence(&current_targets)
            .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
        let mut current_guards = Vec::new();
        if kind == ShortcutMaintenanceKind::Update {
            self.options
                .deployment
                .verify_current(package)
                .map_err(InstallWorkflowError::Activation)?
                .ok_or(InstallWorkflowError::ActiveAndInstalledStateMismatch)?;
            for evidence in &current_targets {
                current_guards.push(
                    pin_published_integration_target(active.directory(), evidence)
                        .map_err(InstallWorkflowError::Package)?,
                );
            }
        }
        let desired_targets = inspect_verified_artifact(
            desired_artifact,
            desired_release,
            &self
                .options
                .staging_root
                .join(format!("shortcut-check-{}", Uuid::new_v4())),
            limits,
        )
        .await?;
        if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user {
            return Err(invalid("shortcut maintenance user changed"));
        }
        for (action, original) in current_release
            .install()
            .windows_integration()
            .shortcuts()
            .iter()
            .zip(&folders)
        {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if folder.object_id() != original.object_id()
                || (missing_action_ids.iter().any(|id| id == action.id())
                    && pin_shortcut_observation(folder.path(), action)
                        .map_err(InstallWorkflowError::Package)?
                        .is_some())
            {
                return Err(invalid("shortcut maintenance destination changed"));
            }
        }
        drop(current_guards);
        drop(links);
        Ok(ShortcutMaintenanceCheck {
            current_targets,
            desired_targets,
            missing_action_ids,
            owned_action_ids,
        })
    }
}
