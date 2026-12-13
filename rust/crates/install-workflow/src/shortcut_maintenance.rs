// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_maintenance.rs
// Amac: Signed kisayol guncelleme ve onarim icin mutation oncesi dogrulama
// Modul - Rust Windows Service
// Version: 0.1.12
// Aciklama: Verified artifact, installed state, receipt ve live link evidence
// Bagimli Oldugu Katman: Service | Security | Repo

use std::{fs, io, path::Path};

use turkuaz_installer_artifact_validation::VerifiedArtifact;
use turkuaz_installer_deployment_activation::{ActiveDeployment, AuditedRetentionPublication};
use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest,
    integrations::{WindowsShortcutIntegration, WindowsShortcutLocation},
    release::PackageRelease,
    state::{InstalledPackageState, InstalledShortcutEvidence},
};
use turkuaz_installer_operation_context::{InstallerOperationContext, RequiredJournalError};
use turkuaz_installer_operation_journal::{
    JournalEntry, MaintenanceEvidence, MaintenanceLinkState, MaintenanceStep, ShortcutIntent,
    ShortcutMaintenancePlan, ShortcutMaintenanceRelease, ShortcutOutcome, ShortcutPlanIdentity,
    ShortcutRemovalItem, ShortcutRemovalPlan,
};
use turkuaz_installer_operation_lock::acquire_package_lock;
use turkuaz_installer_package_engine::{
    IntegrationTargetEvidence, PackageExtractionLimits, PinnedShortcutFolder,
    PinnedShortcutObservation, ShortcutReceipt, ShortcutReceiptError, ShortcutStatus,
    current_user_sid_sha256, inspect_integration_targets, pin_bound_shortcut_receipt,
    pin_current_user_shortcut_folder, pin_published_integration_target, pin_shortcut_folder,
    pin_shortcut_observation, prepare_recorded_shortcut_removal, replace_bound_shortcut_receipt,
    stage_full_package,
};
use uuid::Uuid;

use crate::{
    InstallWorkflow, InstallWorkflowError, VerifiedShortcutSource,
    shortcut_publication::PreparedShortcut,
};

type MaintenancePublisher<'a> = dyn FnMut(
        &WindowsShortcutIntegration,
        &PreparedShortcut<'_>,
    ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>
    + 'a;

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

fn journal_error(error: turkuaz_installer_operation_journal::JournalError) -> InstallWorkflowError {
    InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
}

async fn inspect_verified_artifact(
    artifact: VerifiedArtifact,
    release: &PackageRelease,
    stage_path: &Path,
    limits: PackageExtractionLimits,
    signed_active: Option<(
        &turkuaz_installer_deployment_activation::VersionedDeploymentStore,
        &ActiveDeployment,
    )>,
) -> Result<
    (
        Vec<IntegrationTargetEvidence>,
        Option<AuditedRetentionPublication>,
    ),
    InstallWorkflowError,
> {
    // This directory belongs exclusively to this preflight invocation.
    fs::create_dir(stage_path).map_err(InstallWorkflowError::Io)?;
    let result = async {
        let stage = stage_full_package(artifact, release, &stage_path.join("package"), limits)
            .await
            .map_err(InstallWorkflowError::Package)?;
        let targets =
            inspect_integration_targets(&stage, release).map_err(InstallWorkflowError::Package)?;
        let audit = signed_active
            .map(|(deployment, active)| deployment.pin_current_signed_publication(&stage, active))
            .transpose()
            .map_err(InstallWorkflowError::Activation)?;
        Ok((targets, audit))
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
        self.check_or_prepare_shortcut_maintenance(request, None, false, None, None)
            .await
            .map(|(check, _)| check)
    }

    /// @dev-id TIZ-SHORTCUT-MAINTENANCE-PREPARE-010
    /// Rebuild all ownership evidence under the package lock and reserve
    /// the maintenance journal before copying an inactive publication.
    /// Stops at the first confirmed checkpoint; no link or active mutation.
    /// The caller establishes independently verified manifest provenance.
    pub async fn prepare_shortcut_maintenance_candidate(
        &self,
        request: ShortcutMaintenanceRequest<'_>,
        current_source: VerifiedShortcutSource,
        desired_source: VerifiedShortcutSource,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.check_or_prepare_shortcut_maintenance(
            request,
            Some((current_source, desired_source)),
            false,
            None,
            None,
        )
        .await?
        .1
        .ok_or_else(|| invalid("maintenance preparation did not reserve a journal"))
    }

    /// Resume only the initial publication boundary. A pending copy is
    /// confirmed only if the complete operation-scoped candidate already
    /// exists and independently matches verified bytes. Never overwrite
    /// or delete a partial candidate and never touch existing shortcuts.
    pub async fn resume_shortcut_maintenance_preparation_candidate(
        &self,
        request: ShortcutMaintenanceRequest<'_>,
        current_source: VerifiedShortcutSource,
        desired_source: VerifiedShortcutSource,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.check_or_prepare_shortcut_maintenance(
            request,
            Some((current_source, desired_source)),
            true,
            None,
            None,
        )
        .await?
        .1
        .ok_or_else(|| invalid("maintenance preparation journal missing"))
    }

    /// @dev-id TIZ-SHORTCUT-MAINTENANCE-TRANSFER-010
    /// Explicitly transfer links after confirmed inactive preparation.
    /// Rebuild the signed evidence under the same package lock; persist
    /// every removal and publication intent before invoking its adapter.
    /// Replaces the receipt after binding the exact replacement digest.
    /// Completes activation and bound installed-state commit on the
    /// uninterrupted path. Interrupted transfers remain
    /// reserved and require dedicated recovery; never infer ownership.
    pub async fn transfer_prepared_shortcut_maintenance_candidate(
        &self,
        request: ShortcutMaintenanceRequest<'_>,
        current_source: VerifiedShortcutSource,
        desired_source: VerifiedShortcutSource,
        mut publish: impl FnMut(
            &WindowsShortcutIntegration,
            &PreparedShortcut<'_>,
        ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.check_or_prepare_shortcut_maintenance(
            request,
            Some((current_source, desired_source)),
            true,
            Some(&mut publish),
            None,
        )
        .await?
        .1
        .ok_or_else(|| invalid("maintenance transfer journal missing"))
    }

    /// Resume only a confirmed link-transfer prefix, before receipt replacement.
    /// The exact operation UUID is checked under the package lock. Pending
    /// mutations and receipt/activation recovery remain separate boundaries.
    pub async fn resume_confirmed_shortcut_maintenance_transfer(
        &self,
        request: ShortcutMaintenanceRequest<'_>,
        current_source: VerifiedShortcutSource,
        desired_source: VerifiedShortcutSource,
        operation_id: Uuid,
        mut publish: impl FnMut(
            &WindowsShortcutIntegration,
            &PreparedShortcut<'_>,
        ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.check_or_prepare_shortcut_maintenance(
            request,
            Some((current_source, desired_source)),
            true,
            Some(&mut publish),
            Some(operation_id),
        )
        .await?
        .1
        .ok_or_else(|| invalid("maintenance transfer recovery journal missing"))
    }

    async fn check_or_prepare_shortcut_maintenance(
        &self,
        request: ShortcutMaintenanceRequest<'_>,
        sources: Option<(VerifiedShortcutSource, VerifiedShortcutSource)>,
        resume: bool,
        publisher: Option<&mut MaintenancePublisher<'_>>,
        transfer_recovery: Option<Uuid>,
    ) -> Result<(ShortcutMaintenanceCheck, Option<JournalEntry>), InstallWorkflowError> {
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
        let pending = journal.get(package).await.map_err(journal_error)?;
        if pending.is_some() != resume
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
        if let Some(entry) = &pending {
            let plan = entry
                .shortcut_maintenance_plan
                .as_ref()
                .ok_or_else(|| invalid("maintenance recovery plan missing"))?;
            let valid_boundary = if let Some(operation_id) = transfer_recovery {
                !operation_id.is_nil()
                    && entry.operation_id == operation_id
                    && plan.confirmed_link_state(0).is_ok()
            } else {
                plan.confirmed_steps() <= 1
                    && !(plan.confirmed_steps() == 1 && plan.pending())
                    && (publisher.is_none() || (plan.confirmed_steps() == 1 && !plan.pending()))
            };
            if entry.target_path != target_path || !valid_boundary {
                return Err(invalid("maintenance preparation recovery boundary changed"));
            }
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
        let root =
            pin_shortcut_folder(active.directory()).map_err(InstallWorkflowError::Package)?;
        let receipt =
            pin_bound_shortcut_receipt(receipt_folder, current_release, binding.receipt_sha256())
                .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
        let mut owned_action_ids = Vec::new();
        let mut missing_action_ids = Vec::new();
        let mut folders = Vec::new();
        let mut links = Vec::new();
        let mut old_items = Vec::new();
        let mut confirmed_links = Vec::new();
        let recovery_plan = transfer_recovery.and_then(|_| {
            pending
                .as_ref()
                .and_then(|entry| entry.shortcut_maintenance_plan.as_ref())
        });
        for (index, action) in current_release
            .install()
            .windows_integration()
            .shortcuts()
            .iter()
            .enumerate()
        {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            let recorded = receipt
                .receipt()
                .entry(action.id())
                .ok_or_else(|| invalid("shortcut maintenance record missing"))?;
            let object_id = recorded
                .windows_object_id()
                .ok_or_else(|| invalid("shortcut maintenance requires recorded object identity"))?;
            let observation = recorded.link_observation();
            old_items.push(ShortcutRemovalItem {
                intent: ShortcutIntent {
                    action_id: action.id().to_owned(),
                    name: action.name().to_owned(),
                    desktop: action.location() == WindowsShortcutLocation::Desktop,
                    executable_relative_path: action.executable_relative_path().to_owned(),
                    target_sha256: recorded.target_sha256().to_owned(),
                    folder_object_id: folder.object_id().to_owned(),
                },
                recorded: ShortcutOutcome {
                    object_id: object_id.to_owned(),
                    sha256: observation.sha256,
                    size_bytes: observation.size_bytes,
                },
            });
            let progress = recovery_plan
                .map(|plan| plan.confirmed_link_state(index))
                .transpose()
                .map_err(journal_error)?
                .unwrap_or(MaintenanceLinkState::Original);
            let observed = pin_shortcut_observation(folder.path(), action)
                .map_err(InstallWorkflowError::Package)?;
            match (progress, observed) {
                (MaintenanceLinkState::Original, Some(link))
                    if link.classify(Some(recorded)) == ShortcutStatus::RecordedObjectMatch =>
                {
                    owned_action_ids.push(action.id().to_owned());
                    links.push(link);
                }
                (MaintenanceLinkState::Original | MaintenanceLinkState::Removed, None) => {
                    missing_action_ids.push(action.id().to_owned());
                }
                (MaintenanceLinkState::Replacement, Some(link)) => {
                    let expected = recovery_plan
                        .and_then(|plan| plan.new_links().get(index))
                        .ok_or_else(|| invalid("maintenance confirmed replacement missing"))?;
                    if link.folder_object_id() != folder.object_id()
                        || link.object_id() != expected.object_id
                        || link.observation().sha256 != expected.sha256
                        || link.observation().size_bytes != expected.size_bytes
                    {
                        return Err(invalid("maintenance confirmed replacement changed"));
                    }
                    confirmed_links.push(link);
                }
                _ => {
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
        let (current_targets, signed_active_guard) = inspect_verified_artifact(
            current_artifact,
            current_release,
            &self
                .options
                .staging_root
                .join(format!("shortcut-check-{}", Uuid::new_v4())),
            limits,
            (kind == ShortcutMaintenanceKind::Update)
                .then_some((&self.options.deployment, &active)),
        )
        .await?;
        receipt
            .receipt()
            .verify_target_evidence(&current_targets)
            .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
        let mut current_guards = Vec::new();
        if kind == ShortcutMaintenanceKind::Update {
            let report = self
                .options
                .deployment
                .verify_current(package)
                .map_err(InstallWorkflowError::Activation)?
                .ok_or(InstallWorkflowError::ActiveAndInstalledStateMismatch)?;
            if report.active() != &active {
                return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch);
            }
            for evidence in &current_targets {
                current_guards.push(
                    pin_published_integration_target(active.directory(), evidence)
                        .map_err(InstallWorkflowError::Package)?,
                );
            }
        }
        let stage_path = self
            .options
            .staging_root
            .join(format!("shortcut-check-{}", Uuid::new_v4()));
        fs::create_dir(&stage_path).map_err(InstallWorkflowError::Io)?;
        let result = async {
            let stage = stage_full_package(
                desired_artifact,
                desired_release,
                stage_path.join("package"),
                limits,
            )
            .await
            .map_err(InstallWorkflowError::Package)?;
            let desired_targets = inspect_integration_targets(&stage, desired_release)
                .map_err(InstallWorkflowError::Package)?;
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
            let entry = if let Some((old_source, new_source)) = sources {
                if self
                    .options
                    .deployment
                    .current(package)
                    .map_err(InstallWorkflowError::Activation)?
                    .as_ref()
                    != Some(&active)
                    || self
                        .options
                        .state
                        .get(package)
                        .await
                        .map_err(InstallWorkflowError::State)?
                        .as_ref()
                        != Some(&state)
                {
                    return Err(invalid("maintenance source changed before reservation"));
                }
                let mut desired_actions = Vec::with_capacity(old_items.len());
                for item in &old_items {
                    let mut action = item.intent.clone();
                    let target = desired_targets
                        .iter()
                        .find(|target| target.relative_path == action.executable_relative_path)
                        .ok_or_else(|| invalid("maintenance desired target missing"))?;
                    action.target_sha256 = target.sha256.clone();
                    desired_actions.push(action);
                }
                let old = ShortcutRemovalPlan::new(
                    ShortcutPlanIdentity {
                        artifact_sha256: current_release.artifact().digest().to_string(),
                        manifest_sha256: old_source.manifest_sha256.to_string(),
                        trust_policy_sha256: old_source.trust_policy_sha256.to_string(),
                        user_sid_sha256: user.clone(),
                        publication_root_id: root.object_id().to_owned(),
                    },
                    binding.receipt_sha256().to_string(),
                    receipt_folder.object_id().to_owned(),
                    old_items,
                )
                .map_err(journal_error)?;
                let initial = ShortcutMaintenancePlan::new(
                    old,
                    current_release.version().to_string(),
                    ShortcutMaintenanceRelease {
                        version: desired_release.version().to_string(),
                        artifact_sha256: desired_release.artifact().digest().to_string(),
                        manifest_sha256: new_source.manifest_sha256.to_string(),
                        trust_policy_sha256: new_source.trust_policy_sha256.to_string(),
                    },
                    desired_actions,
                )
                .map_err(journal_error)?;
                let (mut plan, mut context) = if let Some(entry) = pending {
                    let plan = entry
                        .shortcut_maintenance_plan
                        .clone()
                        .ok_or_else(|| invalid("maintenance recovery plan missing"))?;
                    plan.verify_initial_evidence(&initial)
                        .map_err(journal_error)?;
                    let context = InstallerOperationContext::resume_shortcut_maintenance_required(
                        entry,
                        journal.clone(),
                    )
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
                    (plan, context)
                } else {
                    let context = InstallerOperationContext::start_shortcut_maintenance_required(
                        package.clone(),
                        target_path.to_owned(),
                        self.options.journal.clone(),
                        initial.clone(),
                    )
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
                    (initial, context)
                };
                let publication = if plan.confirmed_steps() == 0 && !plan.pending() {
                    if plan.begin_next().map_err(journal_error)?
                        != MaintenanceStep::PublishInactivePayload
                    {
                        return Err(invalid("unexpected maintenance preparation step"));
                    }
                    context
                        .checkpoint_shortcut_maintenance_required(plan.clone())
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                    self.options
                        .deployment
                        .prepare_maintenance_publication(
                            &stage,
                            &active,
                            context.entry().operation_id,
                        )
                        .map_err(InstallWorkflowError::Activation)?
                } else {
                    self.options
                        .deployment
                        .verify_maintenance_publication(
                            &stage,
                            &active,
                            context.entry().operation_id,
                        )
                        .map_err(InstallWorkflowError::Activation)?
                };
                let new_root = pin_shortcut_folder(publication.directory())
                    .map_err(InstallWorkflowError::Package)?;
                let mut new_guards = Vec::new();
                for evidence in &desired_targets {
                    let guard = pin_published_integration_target(publication.directory(), evidence)
                        .map_err(InstallWorkflowError::Package)?;
                    if guard.root_object_id() != new_root.object_id() {
                        return Err(invalid("maintenance publication root changed"));
                    }
                    new_guards.push(guard);
                }
                if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
                    || self
                        .options
                        .deployment
                        .current(package)
                        .map_err(InstallWorkflowError::Activation)?
                        .as_ref()
                        != Some(&active)
                {
                    return Err(invalid("maintenance source changed during preparation"));
                }
                if plan.pending() {
                    plan.confirm_next(MaintenanceEvidence::PublicationRoot(
                        new_root.object_id().to_owned(),
                    ))
                    .map_err(journal_error)?;
                    context
                        .checkpoint_shortcut_maintenance_required(plan.clone())
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                } else if plan.publication_root_id() != Some(new_root.object_id()) {
                    return Err(invalid(
                        "maintenance confirmed publication identity changed",
                    ));
                }
                if let Some(publish) = publisher {
                    // Read-only observations deny DELETE sharing. Release
                    // them before acquiring exact owned-object DELETE handles.
                    // Keep target, folder and receipt guards throughout.
                    links.clear();
                    let actions = desired_release.install().windows_integration().shortcuts();
                    let mut removals = Vec::with_capacity(actions.len());
                    for (index, (action, folder)) in actions.iter().zip(&folders).enumerate() {
                        let progress = plan.confirmed_link_state(index).map_err(journal_error)?;
                        let removal = if progress == MaintenanceLinkState::Original {
                            let record = receipt
                                .receipt()
                                .entry(action.id())
                                .ok_or_else(|| invalid("maintenance old link receipt missing"))?;
                            prepare_recorded_shortcut_removal(folder, action, record)
                                .map_err(InstallWorkflowError::Package)?
                        } else {
                            None
                        };
                        removals.push(removal);
                    }
                    let mut published_links = confirmed_links;
                    let mut records = Vec::with_capacity(actions.len());
                    for (index, ((action, folder), removal)) in
                        actions.iter().zip(&folders).zip(removals).enumerate()
                    {
                        let current_folder = pin_current_user_shortcut_folder(action.location())
                            .map_err(InstallWorkflowError::Package)?;
                        if current_folder.object_id() != folder.object_id()
                            || current_user_sid_sha256().map_err(InstallWorkflowError::Package)?
                                != user
                        {
                            return Err(invalid("maintenance transfer destination changed"));
                        }
                        let target = new_guards
                            .iter()
                            .find(|guard| {
                                guard.evidence().relative_path == action.executable_relative_path()
                            })
                            .ok_or_else(|| invalid("maintenance transfer target missing"))?;
                        let target_digest = ArtifactDigest::parse_sha256(&target.evidence().sha256)
                            .map_err(|_| invalid("maintenance transfer target digest invalid"))?;
                        let progress = plan.confirmed_link_state(index).map_err(journal_error)?;
                        if progress == MaintenanceLinkState::Replacement {
                            let link = published_links
                                .get(index)
                                .ok_or_else(|| invalid("maintenance replacement guard missing"))?;
                            records.push(
                                link.record(action, &target_digest)
                                    .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?,
                            );
                            continue;
                        }
                        if progress == MaintenanceLinkState::Original {
                            if plan.begin_next().map_err(journal_error)?
                                != MaintenanceStep::RemoveOldLink(index)
                            {
                                return Err(invalid("unexpected maintenance link removal step"));
                            }
                            context
                                .checkpoint_shortcut_maintenance_required(plan.clone())
                                .await
                                .map_err(InstallWorkflowError::Journal)?;
                            if let Some(removal) = removal {
                                removal.remove().map_err(InstallWorkflowError::Package)?;
                            }
                            if pin_shortcut_observation(folder.path(), action)
                                .map_err(InstallWorkflowError::Package)?
                                .is_some()
                            {
                                return Err(invalid("maintenance old link still exists"));
                            }
                            plan.confirm_next(MaintenanceEvidence::VerifiedPostcondition)
                                .map_err(journal_error)?;
                            context
                                .checkpoint_shortcut_maintenance_required(plan.clone())
                                .await
                                .map_err(InstallWorkflowError::Journal)?;
                        } else if pin_shortcut_observation(folder.path(), action)
                            .map_err(InstallWorkflowError::Package)?
                            .is_some()
                        {
                            return Err(invalid("maintenance removed destination reappeared"));
                        }
                        let current_folder = pin_current_user_shortcut_folder(action.location())
                            .map_err(InstallWorkflowError::Package)?;
                        if current_folder.object_id() != folder.object_id()
                            || current_user_sid_sha256().map_err(InstallWorkflowError::Package)?
                                != user
                        {
                            return Err(invalid("maintenance publication destination changed"));
                        }
                        if plan.begin_next().map_err(journal_error)?
                            != MaintenanceStep::PublishNewLink(index)
                        {
                            return Err(invalid("unexpected maintenance link publication step"));
                        }
                        context
                            .checkpoint_shortcut_maintenance_required(plan.clone())
                            .await
                            .map_err(InstallWorkflowError::Journal)?;
                        let link = publish(action, &PreparedShortcut { target, folder })
                            .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                        if link.folder_object_id() != folder.object_id() {
                            return Err(invalid("maintenance published link folder changed"));
                        }
                        let record = link
                            .record(action, &target_digest)
                            .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                        let live = pin_shortcut_observation(folder.path(), action)
                            .map_err(InstallWorkflowError::Package)?
                            .ok_or_else(|| invalid("maintenance published link missing"))?;
                        if live.folder_object_id() != folder.object_id()
                            || live.classify(Some(&record)) != ShortcutStatus::RecordedObjectMatch
                            || current_user_sid_sha256().map_err(InstallWorkflowError::Package)?
                                != user
                        {
                            return Err(invalid("maintenance published link evidence changed"));
                        }
                        plan.confirm_next(MaintenanceEvidence::Link(ShortcutOutcome {
                            object_id: link.object_id().to_owned(),
                            sha256: link.observation().sha256.clone(),
                            size_bytes: link.observation().size_bytes,
                        }))
                        .map_err(journal_error)?;
                        context
                            .checkpoint_shortcut_maintenance_required(plan.clone())
                            .await
                            .map_err(InstallWorkflowError::Journal)?;
                        records.push(record);
                        published_links.push(link);
                    }
                    if plan.next_step() != Some(MaintenanceStep::ReplaceReceipt) || plan.pending() {
                        return Err(invalid("maintenance link transfer is incomplete"));
                    }
                    if self
                        .options
                        .deployment
                        .current(package)
                        .map_err(InstallWorkflowError::Activation)?
                        .as_ref()
                        != Some(&active)
                        || self
                            .options
                            .state
                            .get(package)
                            .await
                            .map_err(InstallWorkflowError::State)?
                            .as_ref()
                            != Some(&state)
                    {
                        return Err(invalid("maintenance source changed during transfer"));
                    }
                    let replacement = ShortcutReceipt::new(
                        package,
                        desired_release.version(),
                        desired_release.artifact().digest(),
                        desired_release.install().windows_integration(),
                        records,
                    )
                    .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                    replacement
                        .verify_target_evidence(&desired_targets)
                        .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                    for (action, outcome) in actions.iter().zip(plan.new_links()) {
                        let target = desired_targets
                            .iter()
                            .find(|item| item.relative_path == action.executable_relative_path())
                            .ok_or_else(|| invalid("maintenance receipt target missing"))?;
                        replacement
                            .verify_confirmed_outcome(
                                action,
                                &target.sha256,
                                &outcome.object_id,
                                &turkuaz_installer_package_engine::ShortcutObservation {
                                    sha256: outcome.sha256.clone(),
                                    size_bytes: outcome.size_bytes,
                                },
                            )
                            .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                    }
                    let replacement_bytes = replacement
                        .encode()
                        .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                    plan.begin_receipt_replacement(&replacement_bytes)
                        .map_err(journal_error)?;
                    context
                        .checkpoint_shortcut_maintenance_required(plan.clone())
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                    let expected_digest = ArtifactDigest::parse_sha256(
                        plan.replacement_receipt_sha256()
                            .ok_or_else(|| invalid("maintenance receipt intent missing"))?,
                    )
                    .map_err(|_| invalid("maintenance receipt intent digest invalid"))?;
                    // Old receipt is pinned without DELETE sharing. Reopen
                    // through the exact digest-bound removal primitive.
                    drop(receipt);
                    let new_receipt = replace_bound_shortcut_receipt(
                        receipt_folder,
                        current_release,
                        binding.receipt_sha256(),
                        desired_release,
                        &replacement,
                        &desired_targets,
                        &expected_digest,
                    )
                    .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                    let readback = new_receipt
                        .receipt()
                        .encode()
                        .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                    plan.verify_replacement_receipt(&readback)
                        .map_err(journal_error)?;
                    if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user {
                        return Err(invalid("maintenance receipt user changed"));
                    }
                    plan.confirm_next(MaintenanceEvidence::ReceiptDigest(
                        expected_digest.to_string(),
                    ))
                    .map_err(journal_error)?;
                    context
                        .checkpoint_shortcut_maintenance_required(plan.clone())
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                    if plan.begin_next().map_err(journal_error)? != MaintenanceStep::ActivatePayload
                    {
                        return Err(invalid("unexpected maintenance activation step"));
                    }
                    context
                        .checkpoint_shortcut_maintenance_required(plan.clone())
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                    let activated = self
                        .options
                        .deployment
                        .activate_maintenance_publication(&stage, &publication)
                        .map_err(InstallWorkflowError::Activation)?;
                    if activated.directory() != publication.directory()
                        || activated.version() != desired_release.version()
                        || current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
                    {
                        return Err(invalid("maintenance activation result changed"));
                    }
                    plan.confirm_next(MaintenanceEvidence::VerifiedPostcondition)
                        .map_err(journal_error)?;
                    context
                        .checkpoint_shortcut_maintenance_required(plan.clone())
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                    let user_digest = ArtifactDigest::parse_sha256(&user)
                        .map_err(|_| invalid("maintenance user digest invalid"))?;
                    let replacement_state = InstalledPackageState::new(
                        package.clone(),
                        desired_release.version().clone(),
                        desired_release.channel(),
                        target_path,
                    )
                    .with_shortcut_evidence(InstalledShortcutEvidence::new(
                        expected_digest,
                        user_digest,
                        desired_release.artifact().digest().clone(),
                    ));
                    if plan.begin_next().map_err(journal_error)?
                        != MaintenanceStep::CommitInstalledState
                    {
                        return Err(invalid("unexpected maintenance state commit step"));
                    }
                    context
                        .checkpoint_shortcut_maintenance_required(plan.clone())
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                    self.options
                        .state
                        .replace_bound_shortcut_state(&state, &replacement_state)
                        .await
                        .map_err(InstallWorkflowError::State)?;
                    if self
                        .options
                        .deployment
                        .current(package)
                        .map_err(InstallWorkflowError::Activation)?
                        .as_ref()
                        != Some(&activated)
                        || self
                            .options
                            .state
                            .get(package)
                            .await
                            .map_err(InstallWorkflowError::State)?
                            .as_ref()
                            != Some(&replacement_state)
                        || current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
                    {
                        return Err(invalid("maintenance committed state changed"));
                    }
                    plan.confirm_next(MaintenanceEvidence::VerifiedPostcondition)
                        .map_err(journal_error)?;
                    context
                        .checkpoint_shortcut_maintenance_required(plan)
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                    journal
                        .finish_shortcut_maintenance_checkpoint(context.entry(), &readback)
                        .await
                        .map_err(|error| {
                            InstallWorkflowError::CommittedJournalCleanup(
                                RequiredJournalError::Storage(error),
                            )
                        })?;
                    drop(new_receipt);
                    drop(published_links);
                }
                drop(new_guards);
                Some(context.entry().clone())
            } else {
                None
            };
            Ok((
                ShortcutMaintenanceCheck {
                    current_targets,
                    desired_targets,
                    missing_action_ids,
                    owned_action_ids,
                },
                entry,
            ))
        }
        .await;
        drop(current_guards);
        drop(signed_active_guard);
        drop(links);
        let cleanup = fs::remove_dir_all(stage_path).map_err(InstallWorkflowError::Io);
        match result {
            Ok(value) => {
                cleanup?;
                Ok(value)
            }
            Err(error) => Err(error),
        }
    }
}
