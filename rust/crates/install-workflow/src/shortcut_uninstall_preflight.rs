// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_uninstall_preflight.rs
// Amac: Guncellenmis kurulum icin bagimsiz ve salt okunur kaldirma plani hazirlamak
// Modul - Rust Windows Service
// Version: 0.1.7
// Aciklama: Iki verified artifact, live publication ve bound receipt kanitlarini birlestirir
// Bagimli Oldugu Katman: Service | Security | Repo

use std::{fs, io, path::Path};

use turkuaz_installer_artifact_validation::VerifiedArtifact;
use turkuaz_installer_deployment_activation::AuditedRetentionPublication;
use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest, integrations::WindowsShortcutLocation, release::PackageRelease,
};
use turkuaz_installer_install_state_store::ShortcutRemovalAnchor;
use turkuaz_installer_operation_context::{InstallerOperationContext, RequiredJournalError};
use turkuaz_installer_operation_journal::{
    JournalEntry, PublicationRemovalEvidence, RetentionFile, ShortcutIntent,
    ShortcutMaintenanceRelease, ShortcutOutcome, ShortcutPlanIdentity, ShortcutRemovalItem,
    ShortcutRemovalPlan, ShortcutRemovalStep, TwoPublicationRemovalScope,
};
use turkuaz_installer_operation_lock::acquire_package_lock;
use turkuaz_installer_package_engine::{
    PackageExtractionLimits, PinnedShortcutFolder, ShortcutStatus, current_user_sid_sha256,
    inspect_integration_targets, pin_bound_shortcut_receipt, pin_current_user_shortcut_folder,
    pin_shortcut_observation, prepare_recorded_shortcut_removal, stage_full_package,
};
use uuid::Uuid;

use crate::{InstallWorkflow, InstallWorkflowError, VerifiedShortcutSource};

pub struct UpdatedShortcutRemovalRequest<'a> {
    pub current_release: &'a PackageRelease,
    pub previous_release: &'a PackageRelease,
    pub current_artifact: VerifiedArtifact,
    pub previous_artifact: VerifiedArtifact,
    pub current_source: VerifiedShortcutSource,
    pub previous_source: VerifiedShortcutSource,
    pub target_path: &'a str,
    pub limits: PackageExtractionLimits,
    pub receipt_folder: &'a PinnedShortcutFolder,
}

#[derive(Clone, Copy)]
enum RemovalPreparation {
    Inspect,
    Reserve,
    Cancel(Uuid),
    AdvanceLink(Uuid),
    Quarantine(Uuid),
    RemoveState(Uuid),
}

fn invalid(message: &'static str) -> InstallWorkflowError {
    InstallWorkflowError::Io(io::Error::new(io::ErrorKind::InvalidData, message))
}

fn publication_evidence(
    release: &PackageRelease,
    source: &VerifiedShortcutSource,
    directory: &Path,
    audit: &AuditedRetentionPublication,
) -> Result<PublicationRemovalEvidence, InstallWorkflowError> {
    Ok(PublicationRemovalEvidence {
        release: ShortcutMaintenanceRelease {
            version: release.version().to_string(),
            artifact_sha256: release.artifact().digest().to_string(),
            manifest_sha256: source.manifest_sha256.to_string(),
            trust_policy_sha256: source.trust_policy_sha256.to_string(),
        },
        directory_key: directory
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| invalid("publication directory key is missing"))?
            .to_owned(),
        root_id: audit
            .windows_root_identity
            .clone()
            .ok_or_else(|| invalid("publication root identity is missing"))?,
        files: audit
            .files
            .iter()
            .map(|file| RetentionFile {
                path: file.path.clone(),
                size_bytes: file.size_bytes,
                sha256: file.sha256.clone(),
                windows_file_identity: file.windows_file_identity.clone(),
            })
            .collect(),
    })
}

impl InstallWorkflow {
    /// @dev-id TIZ-SHORTCUT-UNINSTALL-PREFLIGHT-020
    /// Build a non-executable removal candidate under the package lock.
    /// Caller establishes independently signed release provenance. Stages
    /// are freshly extracted from verified artifacts, not local inventories.
    /// No reservation, link mutation, activation or payload deletion.
    /// Returned evidence is a snapshot; rebuild it before any future action.
    pub async fn preflight_updated_shortcut_removal_candidate(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
    ) -> Result<ShortcutRemovalPlan, InstallWorkflowError> {
        self.prepare_updated_removal(request, RemovalPreparation::Inspect)
            .await
            .map(|(plan, _)| plan)
    }

    /// Reserve an initial scoped plan while the independently verified
    /// evidence and package lock are still live. No removal step is enabled.
    pub async fn reserve_updated_shortcut_removal_candidate(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.prepare_updated_removal(request, RemovalPreparation::Reserve)
            .await?
            .1
            .ok_or_else(|| invalid("removal reservation is missing"))
    }

    /// Cancel only the specified untouched scoped reservation after rebuilding
    /// its evidence. Never cancel a legacy or partially executed removal.
    pub async fn cancel_updated_shortcut_removal_candidate(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
        operation_id: Uuid,
    ) -> Result<(), InstallWorkflowError> {
        self.prepare_updated_removal(request, RemovalPreparation::Cancel(operation_id))
            .await
            .map(|_| ())
    }

    /// Advance at most one recorded link under the reserved operation ID.
    /// Rebuild all release and publication evidence before every step.
    /// A pending link can be rechecked after interruption. Stop before
    /// quarantine; no payload, installed state or receipt is removed.
    pub async fn advance_updated_shortcut_removal_link_candidate(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
        operation_id: Uuid,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.prepare_updated_removal(request, RemovalPreparation::AdvanceLink(operation_id))
            .await?
            .1
            .ok_or_else(|| invalid("removal link checkpoint is missing"))
    }

    /// Move the intact pair after all links are removed, or verify a move
    /// interrupted before confirmation. Does not remove state or payload.
    pub async fn quarantine_updated_shortcut_removal_candidate(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
        operation_id: Uuid,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.prepare_updated_removal(request, RemovalPreparation::Quarantine(operation_id))
            .await?
            .1
            .ok_or_else(|| invalid("removal quarantine checkpoint is missing"))
    }

    /// Retain a bound recovery anchor before deleting the exact installed
    /// state. Replay only a matching pending or confirmed state checkpoint.
    /// Both quarantined publications and the bound receipt remain intact.
    pub async fn remove_updated_shortcut_installed_state_candidate(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
        operation_id: Uuid,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.prepare_updated_removal(request, RemovalPreparation::RemoveState(operation_id))
            .await?
            .1
            .ok_or_else(|| invalid("removal state checkpoint is missing"))
    }

    /// @dev-id TIZ-SHORTCUT-UNINSTALL-DISPATCH-010
    /// Resume one step of an already reserved scoped operation. The initial
    /// journal read is only a routing hint; each selected service reacquires
    /// the package lock and validates the operation ID and live evidence.
    /// Never reserve a new operation or fall back to legacy recursive removal.
    pub async fn advance_reserved_updated_shortcut_removal(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
        operation_id: Uuid,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        let journal = self
            .options
            .journal
            .as_ref()
            .ok_or(InstallWorkflowError::Journal(
                RequiredJournalError::MissingRepository,
            ))?;
        let entry = journal
            .get(request.current_release.package_id())
            .await
            .map_err(|error| InstallWorkflowError::Journal(RequiredJournalError::Storage(error)))?
            .ok_or_else(|| invalid("reserved scoped removal journal is missing"))?;
        let plan = entry
            .shortcut_removal_plan
            .as_ref()
            .ok_or_else(|| invalid("reserved scoped removal plan is missing"))?;
        if entry.operation_id != operation_id
            || entry.target_path != request.target_path
            || entry.version.as_deref()
                != Some(request.current_release.version().to_string().as_str())
            || plan.publication_scope().is_none()
        {
            return Err(invalid("reserved scoped removal routing identity mismatch"));
        }
        match plan.next_step() {
            Some(ShortcutRemovalStep::Link(_)) => {
                self.advance_updated_shortcut_removal_link_candidate(request, operation_id)
                    .await
            }
            Some(ShortcutRemovalStep::QuarantinePayload) => {
                self.quarantine_updated_shortcut_removal_candidate(request, operation_id)
                    .await
            }
            Some(ShortcutRemovalStep::RemoveInstalledState) => {
                self.remove_updated_shortcut_installed_state_candidate(request, operation_id)
                    .await
            }
            Some(ShortcutRemovalStep::RemovePayload)
                if plan.scoped_cleanup_evidence().is_none() =>
            {
                self.advance_updated_shortcut_payload_removal_candidate(request, operation_id)
                    .await
            }
            Some(ShortcutRemovalStep::RemovePayload)
                if plan.next_scoped_cleanup_step().is_some() =>
            {
                self.advance_updated_shortcut_cleanup_candidate(request, operation_id)
                    .await
            }
            Some(ShortcutRemovalStep::RemovePayload | ShortcutRemovalStep::RemoveReceipt)
            | None => {
                self.finish_updated_shortcut_removal_candidate(request, operation_id)
                    .await
            }
        }
    }

    async fn prepare_updated_removal(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
        preparation: RemovalPreparation,
    ) -> Result<(ShortcutRemovalPlan, Option<JournalEntry>), InstallWorkflowError> {
        let UpdatedShortcutRemovalRequest {
            current_release,
            previous_release,
            current_artifact,
            previous_artifact,
            current_source,
            previous_source,
            target_path,
            limits,
            receipt_folder,
        } = request;
        let package = current_release.package_id();
        if previous_release.package_id() != package
            || current_release.channel() != previous_release.channel()
            || current_artifact.descriptor() != current_release.artifact()
            || previous_artifact.descriptor() != previous_release.artifact()
            || target_path.trim().is_empty()
        {
            return Err(InstallWorkflowError::CurrentReleaseMismatch);
        }
        for release in [current_release, previous_release] {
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
            != previous_release.install().windows_integration()
        {
            return Err(InstallWorkflowError::UnsupportedWindowsIntegrations);
        }
        let _lease = acquire_package_lock(&self.options.lock, package)
            .map_err(InstallWorkflowError::Lock)?;
        let quarantined = self
            .options
            .deployment
            .has_uninstall_quarantine(package)
            .map_err(InstallWorkflowError::Activation)?;
        if !matches!(
            preparation,
            RemovalPreparation::Quarantine(_) | RemovalPreparation::RemoveState(_)
        ) {
            self.require_no_uninstall_quarantine(package)?;
        }
        let journal = self
            .options
            .journal
            .as_ref()
            .ok_or(InstallWorkflowError::Journal(
                RequiredJournalError::MissingRepository,
            ))?;
        let pending = journal
            .get(package)
            .await
            .map_err(|error| InstallWorkflowError::Journal(RequiredJournalError::Storage(error)))?;
        let retained = self
            .options
            .state
            .get_shortcut_removal_anchor(package)
            .await
            .map_err(InstallWorkflowError::State)?;
        if retained.is_some() && !matches!(preparation, RemovalPreparation::RemoveState(_)) {
            return Err(InstallWorkflowError::UninstallHasPendingOperation);
        }
        match (preparation, pending.as_ref()) {
            (RemovalPreparation::Inspect | RemovalPreparation::Reserve, None) => {}
            (RemovalPreparation::Cancel(operation_id), Some(entry))
                if entry.operation_id == operation_id
                    && entry.target_path == target_path
                    && entry.version.as_deref()
                        == Some(current_release.version().to_string().as_str())
                    && entry.shortcut_removal_plan.as_ref().is_some_and(|plan| {
                        plan.publication_scope().is_some()
                            && plan.confirmed_steps() == 0
                            && !plan.pending()
                    }) => {}
            (RemovalPreparation::AdvanceLink(operation_id), Some(entry))
                if entry.operation_id == operation_id
                    && entry.target_path == target_path
                    && entry.version.as_deref()
                        == Some(current_release.version().to_string().as_str())
                    && entry.shortcut_removal_plan.as_ref().is_some_and(|plan| {
                        plan.publication_scope().is_some()
                            && plan.confirmed_steps() <= plan.items().len()
                            && (!plan.pending() || plan.confirmed_steps() < plan.items().len())
                    }) => {}
            (RemovalPreparation::Quarantine(operation_id), Some(entry))
                if entry.operation_id == operation_id
                    && entry.target_path == target_path
                    && entry.version.as_deref()
                        == Some(current_release.version().to_string().as_str())
                    && entry.shortcut_removal_plan.as_ref().is_some_and(|plan| {
                        plan.publication_scope().is_some()
                            && ((plan.confirmed_steps() == plan.items().len()
                                && (!quarantined || plan.pending()))
                                || (quarantined
                                    && !plan.pending()
                                    && plan.confirmed_steps() == plan.items().len() + 1))
                    }) => {}
            (RemovalPreparation::RemoveState(operation_id), Some(entry))
                if quarantined
                    && entry.operation_id == operation_id
                    && entry.target_path == target_path
                    && entry.version.as_deref()
                        == Some(current_release.version().to_string().as_str())
                    && entry.shortcut_removal_plan.as_ref().is_some_and(|plan| {
                        plan.publication_scope().is_some()
                            && (plan.confirmed_steps() == plan.items().len() + 1
                                || (!plan.pending()
                                    && plan.confirmed_steps() == plan.items().len() + 2))
                            && (retained.is_none()
                                || plan.pending()
                                || plan.confirmed_steps() == plan.items().len() + 2)
                    }) => {}
            _ => return Err(InstallWorkflowError::UninstallHasPendingOperation),
        }
        let live_state = self
            .options
            .state
            .get(package)
            .await
            .map_err(InstallWorkflowError::State)?;
        let state_missing = live_state.is_none();
        let state = match (live_state, retained.as_ref()) {
            (Some(state), None) => state,
            (Some(state), Some(anchor)) if state == anchor.state => state,
            (None, Some(anchor)) if matches!(preparation, RemovalPreparation::RemoveState(_)) => {
                let entry = pending
                    .as_ref()
                    .ok_or_else(|| invalid("removal reservation is missing"))?;
                let plan = entry
                    .shortcut_removal_plan
                    .as_ref()
                    .ok_or_else(|| invalid("removal plan is missing"))?;
                if !plan.pending() && plan.confirmed_steps() != plan.items().len() + 2 {
                    return Err(invalid("installed state missing without removal intent"));
                }
                anchor.state.clone()
            }
            _ => return Err(InstallWorkflowError::NotInstalled),
        };
        if state.target_path() != target_path {
            return Err(InstallWorkflowError::TargetPathChanged);
        }
        let binding = state
            .shortcut_evidence()
            .ok_or_else(|| invalid("shortcut installed evidence missing"))?;
        let user = current_user_sid_sha256().map_err(InstallWorkflowError::Package)?;
        if state.version() != current_release.version()
            || state.channel() != current_release.channel()
            || binding.artifact_sha256() != current_release.artifact().digest()
            || binding.user_sid_sha256().as_str() != user
        {
            return Err(InstallWorkflowError::CurrentReleaseMismatch);
        }
        let active = if quarantined {
            self.options
                .deployment
                .verify_uninstall_quarantine(package)
                .map_err(InstallWorkflowError::Activation)?
                .map(|report| report.active().clone())
        } else {
            self.options
                .deployment
                .current(package)
                .map_err(InstallWorkflowError::Activation)?
        }
        .ok_or(InstallWorkflowError::ActiveAndInstalledStateMismatch)?;
        let previous = active
            .previous_directory()
            .ok_or(InstallWorkflowError::PreviousVersionUnavailable)?;
        fs::create_dir_all(&self.options.staging_root).map_err(InstallWorkflowError::Io)?;
        let workspace = self
            .options
            .staging_root
            .join(format!("shortcut-removal-check-{}", Uuid::new_v4()));
        fs::create_dir(&workspace).map_err(InstallWorkflowError::Io)?;
        let result = async {
            let current_stage = stage_full_package(
                current_artifact,
                current_release,
                &workspace.join("current"),
                limits,
            )
            .await
            .map_err(InstallWorkflowError::Package)?;
            let previous_stage = stage_full_package(
                previous_artifact,
                previous_release,
                &workspace.join("previous"),
                limits,
            )
            .await
            .map_err(InstallWorkflowError::Package)?;
            let targets = inspect_integration_targets(&current_stage, current_release)
                .map_err(InstallWorkflowError::Package)?;
            let (current_pin, previous_pin) = if quarantined {
                self.options
                    .deployment
                    .pin_two_publication_uninstall_quarantine(&current_stage, &previous_stage)
            } else {
                self.options
                    .deployment
                    .pin_two_publication_uninstall_scope(&current_stage, &previous_stage)
            }
            .map_err(InstallWorkflowError::Activation)?;
            let scope = TwoPublicationRemovalScope {
                current: publication_evidence(
                    current_release,
                    &current_source,
                    active.directory(),
                    &current_pin,
                )?,
                previous: publication_evidence(
                    previous_release,
                    &previous_source,
                    previous,
                    &previous_pin,
                )?,
            };
            let receipt = pin_bound_shortcut_receipt(
                receipt_folder,
                current_release,
                binding.receipt_sha256(),
            )
            .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
            receipt
                .receipt()
                .verify_target_evidence(&targets)
                .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
            let mut items = Vec::new();
            let mut folders = Vec::new();
            let mut links = Vec::new();
            let mut removals = Vec::new();
            let advancing = matches!(
                preparation,
                RemovalPreparation::AdvanceLink(_)
                    | RemovalPreparation::Quarantine(_)
                    | RemovalPreparation::RemoveState(_)
            );
            let progress = pending
                .as_ref()
                .and_then(|entry| entry.shortcut_removal_plan.as_ref());
            let actions = current_release.install().windows_integration().shortcuts();
            for (index, action) in actions.iter().enumerate() {
                let folder = pin_current_user_shortcut_folder(action.location())
                    .map_err(InstallWorkflowError::Package)?;
                let record = receipt
                    .receipt()
                    .entry(action.id())
                    .ok_or_else(|| invalid("shortcut receipt action missing"))?;
                if advancing {
                    let plan = progress.ok_or_else(|| invalid("removal progress missing"))?;
                    let removal = prepare_recorded_shortcut_removal(&folder, action, record)
                        .map_err(InstallWorkflowError::Package)?;
                    if index < plan.confirmed_steps() {
                        if removal.is_some() {
                            return Err(invalid("confirmed removed shortcut reappeared"));
                        }
                    } else if removal.is_none()
                        && !(index == plan.confirmed_steps() && plan.pending())
                    {
                        return Err(invalid("shortcut missing without recorded intent"));
                    }
                    removals.push(removal);
                } else {
                    let link = pin_shortcut_observation(folder.path(), action)
                        .map_err(InstallWorkflowError::Package)?
                        .ok_or_else(|| invalid("recorded shortcut missing"))?;
                    if link.classify(Some(record)) != ShortcutStatus::RecordedObjectMatch {
                        return Err(invalid("shortcut ownership changed"));
                    }
                    links.push(link);
                }
                let object = record
                    .windows_object_id()
                    .ok_or_else(|| invalid("shortcut object identity missing"))?;
                let observation = record.link_observation();
                items.push(ShortcutRemovalItem {
                    intent: ShortcutIntent {
                        action_id: action.id().to_owned(),
                        name: action.name().to_owned(),
                        desktop: action.location() == WindowsShortcutLocation::Desktop,
                        executable_relative_path: action.executable_relative_path().to_owned(),
                        target_sha256: record.target_sha256().to_owned(),
                        folder_object_id: folder.object_id().to_owned(),
                    },
                    recorded: ShortcutOutcome {
                        object_id: object.to_owned(),
                        sha256: observation.sha256,
                        size_bytes: observation.size_bytes,
                    },
                });
                folders.push(folder);
            }
            let identity = ShortcutPlanIdentity {
                artifact_sha256: current_release.artifact().digest().to_string(),
                manifest_sha256: current_source.manifest_sha256.to_string(),
                trust_policy_sha256: current_source.trust_policy_sha256.to_string(),
                user_sid_sha256: user.clone(),
                publication_root_id: scope.current.root_id.clone(),
            };
            let plan = ShortcutRemovalPlan::new(
                identity,
                binding.receipt_sha256().to_string(),
                receipt_folder.object_id().to_owned(),
                items,
            )
            .and_then(|plan| plan.with_publication_scope(scope))
            .map_err(|error| InstallWorkflowError::Journal(RequiredJournalError::Storage(error)))?;
            let observed = if quarantined {
                self.options
                    .deployment
                    .verify_uninstall_quarantine(package)
                    .map_err(InstallWorkflowError::Activation)?
                    .map(|report| report.active().clone())
            } else {
                self.options
                    .deployment
                    .current(package)
                    .map_err(InstallWorkflowError::Activation)?
            };
            if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
                || observed.as_ref() != Some(&active)
            {
                return Err(invalid("removal preflight identity changed"));
            }
            // Quarantine needs the independent stages for its postcondition.
            if !matches!(preparation, RemovalPreparation::Quarantine(_)) {
                fs::remove_dir_all(&workspace).map_err(InstallWorkflowError::Io)?;
            }
            if matches!(preparation, RemovalPreparation::Quarantine(_)) {
                let entry = pending
                    .as_ref()
                    .ok_or_else(|| invalid("removal reservation is missing"))?;
                let mut durable = entry
                    .shortcut_removal_plan
                    .clone()
                    .ok_or_else(|| invalid("removal plan is missing"))?;
                durable.verify_initial_evidence(&plan).map_err(|error| {
                    InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                })?;
                if durable.confirmed_steps() == actions.len() + 1 {
                    fs::remove_dir_all(&workspace).map_err(InstallWorkflowError::Io)?;
                    return Ok((plan, Some(entry.clone())));
                }
                let mut context = InstallerOperationContext::resume_shortcut_removal_required(
                    entry.clone(),
                    journal.clone(),
                )
                .await
                .map_err(InstallWorkflowError::Journal)?;
                if !durable.pending() {
                    durable.begin_scoped_quarantine().map_err(|error| {
                        InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                    })?;
                    context
                        .checkpoint_shortcut_removal_required(durable.clone())
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                }
                drop((current_pin, previous_pin));
                if !quarantined {
                    self.options
                        .deployment
                        .begin_uninstall(package, current_release.version())
                        .map_err(InstallWorkflowError::Activation)?;
                }
                let moved = self
                    .options
                    .deployment
                    .verify_uninstall_quarantine(package)
                    .map_err(InstallWorkflowError::Activation)?
                    .ok_or_else(|| invalid("quarantine is missing after move"))?;
                let (current_pin, previous_pin) = self
                    .options
                    .deployment
                    .pin_two_publication_uninstall_quarantine(&current_stage, &previous_stage)
                    .map_err(InstallWorkflowError::Activation)?;
                let moved_scope = TwoPublicationRemovalScope {
                    current: publication_evidence(
                        current_release,
                        &current_source,
                        moved.active().directory(),
                        &current_pin,
                    )?,
                    previous: publication_evidence(
                        previous_release,
                        &previous_source,
                        moved
                            .active()
                            .previous_directory()
                            .ok_or(InstallWorkflowError::PreviousVersionUnavailable)?,
                        &previous_pin,
                    )?,
                };
                if durable.publication_scope() != Some(&moved_scope)
                    || current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
                {
                    return Err(invalid("quarantine publication evidence changed"));
                }
                for (index, action) in actions.iter().enumerate() {
                    let folder = pin_current_user_shortcut_folder(action.location())
                        .map_err(InstallWorkflowError::Package)?;
                    if folder.object_id() != folders[index].object_id()
                        || pin_shortcut_observation(folder.path(), action)
                            .map_err(InstallWorkflowError::Package)?
                            .is_some()
                    {
                        return Err(invalid("quarantine shortcut evidence changed"));
                    }
                }
                fs::remove_dir_all(&workspace).map_err(InstallWorkflowError::Io)?;
                durable.confirm_scoped_quarantine().map_err(|error| {
                    InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                })?;
                context
                    .checkpoint_shortcut_removal_required(durable)
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
                drop((receipt, folders, current_pin, previous_pin));
                return Ok((plan, Some(context.entry().clone())));
            }
            let entry = match preparation {
                RemovalPreparation::Quarantine(_) => {
                    return Err(invalid("unexpected quarantine preparation"));
                }
                RemovalPreparation::RemoveState(_) => {
                    let entry = pending
                        .as_ref()
                        .ok_or_else(|| invalid("removal reservation is missing"))?;
                    let mut durable = entry
                        .shortcut_removal_plan
                        .clone()
                        .ok_or_else(|| invalid("removal plan is missing"))?;
                    durable.verify_initial_evidence(&plan).map_err(|error| {
                        InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                    })?;
                    let anchor = ShortcutRemovalAnchor {
                        state: state.clone(),
                        operation_id: entry.operation_id,
                        plan_sha256: ArtifactDigest::parse_sha256(durable.plan_sha256())
                            .map_err(|_| invalid("removal plan digest is invalid"))?,
                    };
                    if retained.as_ref().is_some_and(|old| old != &anchor) {
                        return Err(invalid("scoped removal anchor changed"));
                    }
                    if durable.confirmed_steps() == actions.len() + 2 {
                        if !state_missing || retained.as_ref() != Some(&anchor) {
                            return Err(invalid("confirmed state removal evidence changed"));
                        }
                        Some(entry.clone())
                    } else {
                        if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
                        {
                            return Err(invalid("state removal user changed"));
                        }
                        let mut context =
                            InstallerOperationContext::resume_shortcut_removal_required(
                                entry.clone(),
                                journal.clone(),
                            )
                            .await
                            .map_err(InstallWorkflowError::Journal)?;
                        if !durable.pending() {
                            durable.begin_scoped_state_removal().map_err(|error| {
                                InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                            })?;
                            context
                                .checkpoint_shortcut_removal_required(durable.clone())
                                .await
                                .map_err(InstallWorkflowError::Journal)?;
                        }
                        if !state_missing {
                            self.options
                                .state
                                .retain_shortcut_removal_anchor(&anchor)
                                .await
                                .map_err(InstallWorkflowError::State)?;
                            self.options
                                .state
                                .delete_bound_shortcut_state(&state)
                                .await
                                .map_err(InstallWorkflowError::State)?;
                        }
                        if self
                            .options
                            .state
                            .get(package)
                            .await
                            .map_err(InstallWorkflowError::State)?
                            .is_some()
                            || self
                                .options
                                .state
                                .get_shortcut_removal_anchor(package)
                                .await
                                .map_err(InstallWorkflowError::State)?
                                .as_ref()
                                != Some(&anchor)
                        {
                            return Err(invalid("scoped state removal postcondition failed"));
                        }
                        durable.confirm_scoped_state_removal().map_err(|error| {
                            InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                        })?;
                        context
                            .checkpoint_shortcut_removal_required(durable)
                            .await
                            .map_err(InstallWorkflowError::Journal)?;
                        Some(context.entry().clone())
                    }
                }
                RemovalPreparation::Inspect => None,
                RemovalPreparation::Reserve => {
                    let context = InstallerOperationContext::start_shortcut_removal_required(
                        package.clone(),
                        current_release.version().to_string(),
                        target_path.to_owned(),
                        self.options.journal.clone(),
                        plan.clone(),
                    )
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
                    Some(context.entry().clone())
                }
                RemovalPreparation::Cancel(_) => {
                    let entry = pending
                        .as_ref()
                        .ok_or_else(|| invalid("removal reservation is missing"))?;
                    entry
                        .shortcut_removal_plan
                        .as_ref()
                        .ok_or_else(|| invalid("removal plan is missing"))?
                        .verify_initial_evidence(&plan)
                        .map_err(|error| {
                            InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                        })?;
                    journal
                        .cancel_unstarted_scoped_removal_checkpoint(entry)
                        .await
                        .map_err(|error| {
                            InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                        })?;
                    None
                }
                RemovalPreparation::AdvanceLink(_) => {
                    let entry = pending
                        .as_ref()
                        .ok_or_else(|| invalid("removal reservation is missing"))?;
                    let mut durable = entry
                        .shortcut_removal_plan
                        .clone()
                        .ok_or_else(|| invalid("removal plan is missing"))?;
                    durable.verify_initial_evidence(&plan).map_err(|error| {
                        InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                    })?;
                    if durable.confirmed_steps() == actions.len() {
                        Some(entry.clone())
                    } else {
                        let index = durable.confirmed_steps();
                        let action = &actions[index];
                        let folder = pin_current_user_shortcut_folder(action.location())
                            .map_err(InstallWorkflowError::Package)?;
                        if folder.object_id() != folders[index].object_id()
                            || current_user_sid_sha256().map_err(InstallWorkflowError::Package)?
                                != user
                        {
                            return Err(invalid("removal link identity changed"));
                        }
                        let mut context =
                            InstallerOperationContext::resume_shortcut_removal_required(
                                entry.clone(),
                                journal.clone(),
                            )
                            .await
                            .map_err(InstallWorkflowError::Journal)?;
                        if !durable.pending() {
                            durable.begin_scoped_link().map_err(|error| {
                                InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                            })?;
                            context
                                .checkpoint_shortcut_removal_required(durable.clone())
                                .await
                                .map_err(InstallWorkflowError::Journal)?;
                        }
                        if durable.next_step() != Some(ShortcutRemovalStep::Link(index)) {
                            return Err(invalid("unexpected scoped removal step"));
                        }
                        if let Some(removal) = removals[index].take() {
                            removal.remove().map_err(InstallWorkflowError::Package)?;
                        }
                        if pin_shortcut_observation(folder.path(), action)
                            .map_err(InstallWorkflowError::Package)?
                            .is_some()
                        {
                            return Err(invalid("scoped shortcut removal postcondition failed"));
                        }
                        durable.confirm_scoped_link().map_err(|error| {
                            InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                        })?;
                        context
                            .checkpoint_shortcut_removal_required(durable)
                            .await
                            .map_err(InstallWorkflowError::Journal)?;
                        Some(context.entry().clone())
                    }
                }
            };
            drop((links, removals, folders, receipt, current_pin, previous_pin));
            Ok((plan, entry))
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_dir_all(&workspace);
        }
        result
    }
}
