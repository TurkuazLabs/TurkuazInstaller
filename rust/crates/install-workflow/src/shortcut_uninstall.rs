// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_uninstall.rs
// Amac: Signed kisayol kaldirma adayini tek package lock altinda tamamlamak
// Modul - Rust Windows Service
// Version: 0.1.11
// Aciklama: Bound receipt, tum hedefler icin on kontrol ve durable intent
// Bagimli Oldugu Katman: Service | Repo | Security

use std::{fs, io};

use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest, integrations::WindowsShortcutLocation, release::PackageRelease,
};
use turkuaz_installer_install_state_store::ShortcutRemovalAnchor;
use turkuaz_installer_operation_context::{InstallerOperationContext, RequiredJournalError};
use turkuaz_installer_operation_journal::{
    JournalEntry, JournalError, ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity,
    ShortcutRemovalItem, ShortcutRemovalPlan, ShortcutRemovalStep,
};
use turkuaz_installer_operation_lock::acquire_package_lock;
use turkuaz_installer_package_engine::{
    PinnedIntegrationTarget, PinnedShortcutFolder, current_user_sid_sha256,
    pin_current_user_shortcut_folder, pin_shortcut_folder, pin_shortcut_observation,
    prepare_bound_shortcut_receipt_removal, prepare_recorded_shortcut_removal,
};

use crate::{InstallWorkflow, InstallWorkflowError, VerifiedShortcutSource};

fn invalid(message: &'static str) -> InstallWorkflowError {
    InstallWorkflowError::Io(io::Error::new(io::ErrorKind::InvalidData, message))
}

fn journal_error(error: JournalError) -> InstallWorkflowError {
    InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
}

fn require_absent_receipt(path: &std::path::Path) -> Result<(), InstallWorkflowError> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(InstallWorkflowError::Io(error)),
        Ok(_) => Err(invalid("shortcut receipt remains after removal")),
    }
}

impl InstallWorkflow {
    /// @dev-id TIZ-SHORTCUT-UNINSTALL-LINKS-010
    /// Explicit candidate only. Preflight every link under the package lock,
    /// bind the receipt to installed state and the independently verified
    /// release/target guards, then execute the complete journaled removal.
    /// The private receipt directory must be outside the managed package root.
    /// Failures retain the reserved journal; explicit replay is bounded.
    /// Never invoke this as automatic cleanup or expose it in the CLI.
    pub async fn uninstall_initial_shortcuts_candidate(
        &self,
        release: &PackageRelease,
        source: VerifiedShortcutSource,
        target_path: &str,
        targets: Vec<PinnedIntegrationTarget>,
        receipt_folder: &PinnedShortcutFolder,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.execute_shortcut_uninstall_candidate(
            release,
            source,
            target_path,
            targets,
            receipt_folder,
            false,
        )
        .await
    }

    /// Explicit recovery while the bound receipt and verified live or
    /// intact quarantined payload exist, using retained state evidence if
    /// the ordinary state was deleted. Never creates a missing journal.
    pub async fn resume_initial_shortcuts_uninstall_candidate(
        &self,
        release: &PackageRelease,
        source: VerifiedShortcutSource,
        target_path: &str,
        targets: Vec<PinnedIntegrationTarget>,
        receipt_folder: &PinnedShortcutFolder,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.execute_shortcut_uninstall_candidate(
            release,
            source,
            target_path,
            targets,
            receipt_folder,
            true,
        )
        .await
    }

    /// @dev-id TIZ-SHORTCUT-UNINSTALL-FINAL-010
    /// Explicit late recovery only when both managed roots and ordinary state
    /// are absent. Never deletes payload, nor creates a missing journal.
    /// The independently trusted release and private anchor bind the plan.
    pub async fn finish_removed_shortcut_payload_candidate(
        &self,
        release: &PackageRelease,
        source: VerifiedShortcutSource,
        target_path: &str,
        receipt_folder: &PinnedShortcutFolder,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        let policy = release.install();
        let integration = policy.windows_integration();
        if !policy.prerequisites().is_empty()
            || !policy.preserve_paths().is_empty()
            || !integration.protocols().is_empty()
            || integration.shortcuts().is_empty()
        {
            return Err(InstallWorkflowError::UnsupportedWindowsIntegrations);
        }
        let package = release.package_id();
        let _lease = acquire_package_lock(&self.options.lock, package)
            .map_err(InstallWorkflowError::Lock)?;
        if !self
            .options
            .deployment
            .uninstall_roots_absent(package)
            .map_err(InstallWorkflowError::Activation)?
            || self
                .options
                .state
                .get(package)
                .await
                .map_err(InstallWorkflowError::State)?
                .is_some()
        {
            return Err(invalid(
                "late recovery requires absent package roots and state",
            ));
        }
        let anchor = self
            .options
            .state
            .get_shortcut_removal_anchor(package)
            .await
            .map_err(InstallWorkflowError::State)?
            .ok_or_else(|| invalid("shortcut removal anchor missing"))?;
        let binding = anchor
            .state
            .shortcut_evidence()
            .ok_or_else(|| invalid("shortcut removal anchor evidence missing"))?;
        let journal = self
            .options
            .journal
            .as_ref()
            .ok_or(InstallWorkflowError::Journal(
                RequiredJournalError::MissingRepository,
            ))?;
        let entry = journal
            .get(package)
            .await
            .map_err(journal_error)?
            .ok_or_else(|| invalid("shortcut removal recovery journal missing"))?;
        let mut plan = entry
            .shortcut_removal_plan
            .clone()
            .ok_or_else(|| invalid("shortcut removal recovery plan missing"))?;
        if plan.publication_scope().is_some() {
            return Err(invalid("scoped removal requires dedicated recovery"));
        }
        let user = current_user_sid_sha256().map_err(InstallWorkflowError::Package)?;
        let identity = plan.identity();
        if target_path.trim().is_empty()
            || anchor.state.target_path() != target_path
            || entry.target_path != target_path
            || anchor.state.version() != release.version()
            || entry.version.as_deref() != Some(release.version().to_string().as_str())
            || anchor.state.channel() != release.channel()
            || anchor.operation_id != entry.operation_id
            || anchor.plan_sha256.as_str() != plan.plan_sha256()
            || binding.artifact_sha256() != release.artifact().digest()
            || binding.user_sid_sha256().as_str() != user
            || identity.user_sid_sha256 != user
            || identity.artifact_sha256 != release.artifact().digest().as_str()
            || identity.manifest_sha256 != source.manifest_sha256.as_str()
            || identity.trust_policy_sha256 != source.trust_policy_sha256.as_str()
            || plan.receipt_sha256() != binding.receipt_sha256().as_str()
            || plan.receipt_folder_id() != receipt_folder.object_id()
            || plan.items().len() != integration.shortcuts().len()
        {
            return Err(invalid("late shortcut removal evidence mismatch"));
        }
        let payload_pending =
            plan.next_step() == Some(ShortcutRemovalStep::RemovePayload) && plan.pending();
        if !payload_pending
            && plan.next_step() != Some(ShortcutRemovalStep::RemoveReceipt)
            && !plan.is_complete()
        {
            return Err(invalid("late shortcut removal boundary is unsafe"));
        }
        let mut folders = Vec::new();
        for (action, item) in integration.shortcuts().iter().zip(plan.items()) {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if item.intent.action_id != action.id()
                || item.intent.name != action.name()
                || item.intent.desktop != (action.location() == WindowsShortcutLocation::Desktop)
                || item.intent.executable_relative_path != action.executable_relative_path()
                || item.intent.folder_object_id != folder.object_id()
                || pin_shortcut_observation(folder.path(), action)
                    .map_err(InstallWorkflowError::Package)?
                    .is_some()
            {
                return Err(invalid("late shortcut removal link evidence changed"));
            }
            folders.push(folder);
        }
        let path = receipt_folder
            .path()
            .join(format!("shortcut-{}.json", package.as_str()));
        let receipt = match fs::symlink_metadata(&path) {
            Ok(_) if !plan.is_complete() => {
                let prepared = prepare_bound_shortcut_receipt_removal(
                    receipt_folder,
                    release,
                    binding.receipt_sha256(),
                )
                .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                for (action, item) in integration.shortcuts().iter().zip(plan.items()) {
                    let observation = turkuaz_installer_package_engine::ShortcutObservation {
                        size_bytes: item.recorded.size_bytes,
                        sha256: item.recorded.sha256.clone(),
                    };
                    prepared
                        .receipt()
                        .verify_confirmed_outcome(
                            action,
                            &item.intent.target_sha256,
                            &item.recorded.object_id,
                            &observation,
                        )
                        .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                }
                Some(prepared)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !plan.is_complete()
                    && !(plan.next_step() == Some(ShortcutRemovalStep::RemoveReceipt)
                        && plan.pending())
                {
                    return Err(invalid("receipt missing before removal intent"));
                }
                None
            }
            Err(error) => return Err(InstallWorkflowError::Io(error)),
            Ok(_) => return Err(invalid("completed receipt removal has reappeared")),
        };
        let mut context =
            InstallerOperationContext::resume_shortcut_removal_required(entry, journal.clone())
                .await
                .map_err(InstallWorkflowError::Journal)?;
        if payload_pending {
            plan.confirm_next().map_err(journal_error)?;
            context
                .checkpoint_shortcut_removal_required(plan.clone())
                .await
                .map_err(InstallWorkflowError::Journal)?;
        }
        if !plan.is_complete() {
            if !plan.pending() {
                if plan.begin_next().map_err(journal_error)? != ShortcutRemovalStep::RemoveReceipt {
                    return Err(invalid("unexpected late receipt removal step"));
                }
                context
                    .checkpoint_shortcut_removal_required(plan.clone())
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
            }
            if let Some(receipt) = receipt {
                receipt.remove().map_err(InstallWorkflowError::Package)?;
            }
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(InstallWorkflowError::Io(error)),
                Ok(_) => return Err(invalid("late receipt removal postcondition failed")),
            }
            plan.confirm_next().map_err(journal_error)?;
            context
                .checkpoint_shortcut_removal_required(plan.clone())
                .await
                .map_err(InstallWorkflowError::Journal)?;
        }
        for (action, original) in integration.shortcuts().iter().zip(&folders) {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if folder.object_id() != original.object_id()
                || pin_shortcut_observation(folder.path(), action)
                    .map_err(InstallWorkflowError::Package)?
                    .is_some()
            {
                return Err(invalid("late shortcut removal postcondition changed"));
            }
        }
        if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
            || !self
                .options
                .deployment
                .uninstall_roots_absent(package)
                .map_err(InstallWorkflowError::Activation)?
            || self
                .options
                .state
                .get(package)
                .await
                .map_err(InstallWorkflowError::State)?
                .is_some()
        {
            return Err(invalid("late shortcut removal final evidence changed"));
        }
        require_absent_receipt(&path)?;
        journal
            .finish_shortcut_removal_checkpoint(context.entry())
            .await
            .map_err(journal_error)?;
        self.options
            .state
            .clear_shortcut_removal_anchor(&anchor)
            .await
            .map_err(InstallWorkflowError::State)?;
        Ok(context.entry().clone())
    }

    /// @dev-id TIZ-SHORTCUT-UNINSTALL-SCOPED-FINAL-010
    /// Explicit receipt and terminal journal recovery for a completed
    /// two-publication cleanup. Never deletes payload or creates a journal.
    /// Both release sources must be independently authenticated by the caller.
    pub async fn finish_updated_shortcut_removal_candidate(
        &self,
        request: crate::UpdatedShortcutRemovalRequest<'_>,
        operation_id: uuid::Uuid,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        let crate::UpdatedShortcutRemovalRequest {
            current_release: release,
            previous_release,
            current_artifact,
            previous_artifact,
            current_source: source,
            previous_source,
            target_path,
            receipt_folder,
            ..
        } = request;
        if previous_release.package_id() != release.package_id()
            || previous_release.channel() != release.channel()
            || current_artifact.descriptor() != release.artifact()
            || previous_artifact.descriptor() != previous_release.artifact()
            || previous_release.install().windows_integration()
                != release.install().windows_integration()
            || !previous_release.install().prerequisites().is_empty()
            || !previous_release.install().preserve_paths().is_empty()
        {
            return Err(InstallWorkflowError::CurrentReleaseMismatch);
        }
        let policy = release.install();
        let integration = policy.windows_integration();
        if !policy.prerequisites().is_empty()
            || !policy.preserve_paths().is_empty()
            || !integration.protocols().is_empty()
            || integration.shortcuts().is_empty()
        {
            return Err(InstallWorkflowError::UnsupportedWindowsIntegrations);
        }
        let package = release.package_id();
        let _lease = acquire_package_lock(&self.options.lock, package)
            .map_err(InstallWorkflowError::Lock)?;
        if !self
            .options
            .deployment
            .uninstall_roots_absent(package)
            .map_err(InstallWorkflowError::Activation)?
            || self
                .options
                .state
                .get(package)
                .await
                .map_err(InstallWorkflowError::State)?
                .is_some()
        {
            return Err(invalid(
                "late recovery requires absent package roots and state",
            ));
        }
        let anchor = self
            .options
            .state
            .get_shortcut_removal_anchor(package)
            .await
            .map_err(InstallWorkflowError::State)?;
        let journal = self
            .options
            .journal
            .as_ref()
            .ok_or(InstallWorkflowError::Journal(
                RequiredJournalError::MissingRepository,
            ))?;
        let entry = journal
            .get(package)
            .await
            .map_err(journal_error)?
            .ok_or_else(|| invalid("shortcut removal recovery journal missing"))?;
        let mut plan = entry
            .shortcut_removal_plan
            .clone()
            .ok_or_else(|| invalid("shortcut removal recovery plan missing"))?;
        let scope = plan
            .publication_scope()
            .ok_or_else(|| invalid("scoped removal evidence missing"))?;
        if scope.previous.release.version != previous_release.version().to_string()
            || scope.previous.release.artifact_sha256
                != previous_release.artifact().digest().as_str()
            || scope.previous.release.manifest_sha256 != previous_source.manifest_sha256.as_str()
            || scope.previous.release.trust_policy_sha256
                != previous_source.trust_policy_sha256.as_str()
            || plan.scoped_cleanup_evidence().is_none()
            || plan.scoped_cleanup_pending()
            || plan.next_scoped_cleanup_step().is_some()
            || entry.operation_id != operation_id
        {
            return Err(invalid("scoped final cleanup evidence mismatch"));
        }
        let user = current_user_sid_sha256().map_err(InstallWorkflowError::Package)?;
        let identity = plan.identity();
        if target_path.trim().is_empty()
            || entry.target_path != target_path
            || entry.version.as_deref() != Some(release.version().to_string().as_str())
            || identity.user_sid_sha256 != user
            || identity.artifact_sha256 != release.artifact().digest().as_str()
            || identity.manifest_sha256 != source.manifest_sha256.as_str()
            || identity.trust_policy_sha256 != source.trust_policy_sha256.as_str()
            || plan.receipt_folder_id() != receipt_folder.object_id()
            || plan.items().len() != integration.shortcuts().len()
        {
            return Err(invalid("late shortcut removal evidence mismatch"));
        }
        if let Some(anchor) = &anchor {
            let binding = anchor
                .state
                .shortcut_evidence()
                .ok_or_else(|| invalid("shortcut removal anchor evidence missing"))?;
            if anchor.state.target_path() != target_path
                || anchor.state.version() != release.version()
                || anchor.state.channel() != release.channel()
                || anchor.operation_id != operation_id
                || anchor.plan_sha256.as_str() != plan.plan_sha256()
                || binding.artifact_sha256() != release.artifact().digest()
                || binding.user_sid_sha256().as_str() != user
                || plan.receipt_sha256() != binding.receipt_sha256().as_str()
            {
                return Err(invalid("scoped final anchor mismatch"));
            }
        } else if !plan.is_complete() {
            return Err(invalid("scoped removal anchor missing before completion"));
        }
        let receipt_digest = ArtifactDigest::parse_sha256(plan.receipt_sha256())
            .map_err(|_| invalid("scoped receipt digest invalid"))?;
        let payload_complete = plan.next_step() == Some(ShortcutRemovalStep::RemovePayload);
        if !payload_complete
            && plan.next_step() != Some(ShortcutRemovalStep::RemoveReceipt)
            && !plan.is_complete()
        {
            return Err(invalid("scoped final removal boundary is unsafe"));
        }
        let mut folders = Vec::new();
        for (action, item) in integration.shortcuts().iter().zip(plan.items()) {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if item.intent.action_id != action.id()
                || item.intent.name != action.name()
                || item.intent.desktop != (action.location() == WindowsShortcutLocation::Desktop)
                || item.intent.executable_relative_path != action.executable_relative_path()
                || item.intent.folder_object_id != folder.object_id()
                || pin_shortcut_observation(folder.path(), action)
                    .map_err(InstallWorkflowError::Package)?
                    .is_some()
            {
                return Err(invalid("late shortcut removal link evidence changed"));
            }
            folders.push(folder);
        }
        let path = receipt_folder
            .path()
            .join(format!("shortcut-{}.json", package.as_str()));
        let receipt = match fs::symlink_metadata(&path) {
            Ok(_) if !plan.is_complete() => {
                let prepared = prepare_bound_shortcut_receipt_removal(
                    receipt_folder,
                    release,
                    &receipt_digest,
                )
                .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                for (action, item) in integration.shortcuts().iter().zip(plan.items()) {
                    let observation = turkuaz_installer_package_engine::ShortcutObservation {
                        size_bytes: item.recorded.size_bytes,
                        sha256: item.recorded.sha256.clone(),
                    };
                    prepared
                        .receipt()
                        .verify_confirmed_outcome(
                            action,
                            &item.intent.target_sha256,
                            &item.recorded.object_id,
                            &observation,
                        )
                        .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
                }
                Some(prepared)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !plan.is_complete()
                    && !(plan.next_step() == Some(ShortcutRemovalStep::RemoveReceipt)
                        && plan.pending())
                {
                    return Err(invalid("receipt missing before removal intent"));
                }
                None
            }
            Err(error) => return Err(InstallWorkflowError::Io(error)),
            Ok(_) => return Err(invalid("completed receipt removal has reappeared")),
        };
        let mut context =
            InstallerOperationContext::resume_shortcut_removal_required(entry, journal.clone())
                .await
                .map_err(InstallWorkflowError::Journal)?;
        if payload_complete {
            plan.confirm_scoped_cleanup_boundary()
                .map_err(journal_error)?;
            context
                .checkpoint_shortcut_removal_required(plan.clone())
                .await
                .map_err(InstallWorkflowError::Journal)?;
        }
        if !plan.is_complete() {
            if !plan.pending() {
                plan.begin_scoped_receipt_removal().map_err(journal_error)?;
                context
                    .checkpoint_shortcut_removal_required(plan.clone())
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
            }
            if let Some(receipt) = receipt {
                receipt.remove().map_err(InstallWorkflowError::Package)?;
            }
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(InstallWorkflowError::Io(error)),
                Ok(_) => return Err(invalid("late receipt removal postcondition failed")),
            }
            plan.confirm_scoped_receipt_removal()
                .map_err(journal_error)?;
            context
                .checkpoint_shortcut_removal_required(plan.clone())
                .await
                .map_err(InstallWorkflowError::Journal)?;
        }
        for (action, original) in integration.shortcuts().iter().zip(&folders) {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if folder.object_id() != original.object_id()
                || pin_shortcut_observation(folder.path(), action)
                    .map_err(InstallWorkflowError::Package)?
                    .is_some()
            {
                return Err(invalid("late shortcut removal postcondition changed"));
            }
        }
        if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
            || !self
                .options
                .deployment
                .uninstall_roots_absent(package)
                .map_err(InstallWorkflowError::Activation)?
            || self
                .options
                .state
                .get(package)
                .await
                .map_err(InstallWorkflowError::State)?
                .is_some()
        {
            return Err(invalid("late shortcut removal final evidence changed"));
        }
        require_absent_receipt(&path)?;
        // Keep the complete journal until anchor retirement succeeds.
        // If interrupted afterwards, only this exact complete journal may
        // be retired without an anchor; no further payload/receipt deletion.
        // This is a process-interruption contract, not a guarantee of
        // directory-entry durability across sudden Windows power loss.
        if self
            .options
            .state
            .get_shortcut_removal_anchor(package)
            .await
            .map_err(InstallWorkflowError::State)?
            != anchor
        {
            return Err(invalid("scoped final anchor changed"));
        }
        if let Some(anchor) = &anchor {
            self.options
                .state
                .clear_shortcut_removal_anchor(anchor)
                .await
                .map_err(InstallWorkflowError::State)?;
        }
        // Do not discard the last durable recovery record unless the
        // terminal postconditions still hold after anchor retirement.
        if self
            .options
            .state
            .get_shortcut_removal_anchor(package)
            .await
            .map_err(InstallWorkflowError::State)?
            .is_some()
            || self
                .options
                .state
                .get(package)
                .await
                .map_err(InstallWorkflowError::State)?
                .is_some()
            || !self
                .options
                .deployment
                .uninstall_roots_absent(package)
                .map_err(InstallWorkflowError::Activation)?
            || current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
        {
            return Err(invalid("scoped terminal retirement postcondition changed"));
        }
        require_absent_receipt(&path)?;
        for (action, original) in integration.shortcuts().iter().zip(&folders) {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if folder.object_id() != original.object_id()
                || pin_shortcut_observation(folder.path(), action)
                    .map_err(InstallWorkflowError::Package)?
                    .is_some()
            {
                return Err(invalid("scoped terminal shortcut evidence changed"));
            }
        }
        journal
            .finish_shortcut_removal_checkpoint(context.entry())
            .await
            .map_err(journal_error)?;
        Ok(context.entry().clone())
    }

    async fn execute_shortcut_uninstall_candidate(
        &self,
        release: &PackageRelease,
        source: VerifiedShortcutSource,
        target_path: &str,
        targets: Vec<PinnedIntegrationTarget>,
        receipt_folder: &PinnedShortcutFolder,
        resume: bool,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        let policy = release.install();
        let integration = policy.windows_integration();
        if !policy.prerequisites().is_empty()
            || !policy.preserve_paths().is_empty()
            || !integration.protocols().is_empty()
            || integration.shortcuts().is_empty()
        {
            return Err(InstallWorkflowError::UnsupportedWindowsIntegrations);
        }
        let package = release.package_id();
        let _lease = acquire_package_lock(&self.options.lock, package)
            .map_err(InstallWorkflowError::Lock)?;
        let quarantined = self
            .options
            .deployment
            .has_uninstall_quarantine(package)
            .map_err(InstallWorkflowError::Activation)?;
        if !resume {
            self.require_no_uninstall_quarantine(package)?;
        }
        let live_state = self
            .options
            .state
            .get(package)
            .await
            .map_err(InstallWorkflowError::State)?;
        let retained = self
            .options
            .state
            .get_shortcut_removal_anchor(package)
            .await
            .map_err(InstallWorkflowError::State)?;
        if !resume && retained.is_some() {
            return Err(InstallWorkflowError::UninstallHasPendingOperation);
        }
        let state_missing = live_state.is_none();
        let installed = match (live_state, retained.as_ref()) {
            (Some(state), None) => state,
            (Some(state), Some(anchor)) if state == anchor.state => state,
            (None, Some(anchor)) if resume && quarantined => anchor.state.clone(),
            _ => return Err(InstallWorkflowError::NotInstalled),
        };
        if installed.target_path() != target_path || target_path.trim().is_empty() {
            return Err(InstallWorkflowError::TargetPathChanged);
        }
        if installed.version() != release.version() || installed.channel() != release.channel() {
            return Err(InstallWorkflowError::CurrentReleaseMismatch);
        }
        let binding = installed
            .shortcut_evidence()
            .ok_or_else(|| invalid("shortcut installed-state evidence missing"))?;
        if binding.artifact_sha256() != release.artifact().digest() {
            return Err(InstallWorkflowError::CurrentReleaseMismatch);
        }
        let user = current_user_sid_sha256().map_err(InstallWorkflowError::Package)?;
        if user != binding.user_sid_sha256().as_str() {
            return Err(invalid("shortcut uninstall user identity changed"));
        }
        let journal = self
            .options
            .journal
            .as_ref()
            .ok_or(InstallWorkflowError::Journal(
                RequiredJournalError::MissingRepository,
            ))?;
        let pending = journal.get(package).await.map_err(journal_error)?;
        match (resume, pending.as_ref()) {
            (false, None) => {}
            (false, Some(_)) => return Err(InstallWorkflowError::UninstallHasPendingOperation),
            (true, Some(entry)) => {
                let plan = entry
                    .shortcut_removal_plan
                    .as_ref()
                    .ok_or_else(|| invalid("shortcut removal recovery plan missing"))?;
                if plan.publication_scope().is_some() {
                    return Err(invalid("scoped removal requires dedicated recovery"));
                }
                let safe_boundary = if state_missing {
                    quarantined
                        && ((plan.next_step() == Some(ShortcutRemovalStep::RemoveInstalledState)
                            && plan.pending())
                            || plan.next_step() == Some(ShortcutRemovalStep::RemovePayload))
                } else if quarantined {
                    (plan.next_step() == Some(ShortcutRemovalStep::QuarantinePayload)
                        && plan.pending())
                        || plan.next_step() == Some(ShortcutRemovalStep::RemoveInstalledState)
                } else {
                    matches!(
                        plan.next_step(),
                        Some(ShortcutRemovalStep::Link(_) | ShortcutRemovalStep::QuarantinePayload)
                    )
                };
                if let Some(anchor) = retained.as_ref() {
                    if anchor.operation_id != entry.operation_id
                        || anchor.plan_sha256.as_str() != plan.plan_sha256()
                    {
                        return Err(invalid("shortcut removal anchor conflicts with journal"));
                    }
                }
                if entry.target_path != target_path
                    || entry.version.as_deref() != Some(release.version().to_string().as_str())
                    || !safe_boundary
                {
                    return Err(invalid("shortcut removal recovery boundary is unsafe"));
                }
            }
            (true, None) => return Err(invalid("shortcut removal recovery journal missing")),
        }
        let report = if quarantined {
            self.options.deployment.verify_uninstall_quarantine(package)
        } else {
            self.options.deployment.verify_current(package)
        }
        .map_err(InstallWorkflowError::Activation)?
        .ok_or(InstallWorkflowError::ActiveAndInstalledStateMismatch)?;
        let active = report.active();
        if active.version() != installed.version() || active.previous_version().is_some() {
            return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch);
        }
        self.options
            .deployment
            .verify_single_publication_uninstall_layout(active, quarantined)
            .map_err(InstallWorkflowError::Activation)?;
        let root =
            pin_shortcut_folder(active.directory()).map_err(InstallWorkflowError::Package)?;
        let mut evidence = Vec::with_capacity(targets.len());
        for target in &targets {
            if target.root_object_id() != root.object_id() {
                return Err(invalid(
                    "shortcut target belongs to a different publication",
                ));
            }
            evidence.push(target.evidence().clone());
        }
        let receipt = prepare_bound_shortcut_receipt_removal(
            receipt_folder,
            release,
            binding.receipt_sha256(),
        )
        .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
        receipt
            .receipt()
            .verify_target_evidence(&evidence)
            .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;

        let mut items = Vec::new();
        let mut prepared = Vec::new();
        let mut folders = Vec::new();
        for action in integration.shortcuts() {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            let record = receipt
                .receipt()
                .entry(action.id())
                .ok_or_else(|| invalid("shortcut receipt action missing"))?;
            let object = record
                .windows_object_id()
                .ok_or_else(|| invalid("shortcut receipt object identity missing"))?;
            let observation = record.link_observation();
            let removal = prepare_recorded_shortcut_removal(&folder, action, record)
                .map_err(InstallWorkflowError::Package)?;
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
            prepared.push(removal);
            folders.push(folder);
        }
        let identity = ShortcutPlanIdentity {
            artifact_sha256: release.artifact().digest().to_string(),
            manifest_sha256: source.manifest_sha256.to_string(),
            trust_policy_sha256: source.trust_policy_sha256.to_string(),
            user_sid_sha256: user.clone(),
            publication_root_id: root.object_id().to_owned(),
        };
        let initial = ShortcutRemovalPlan::new(
            identity,
            binding.receipt_sha256().to_string(),
            receipt_folder.object_id().to_owned(),
            items,
        )
        .map_err(journal_error)?;
        let (mut plan, mut context) = if let Some(entry) = pending {
            let plan = entry
                .shortcut_removal_plan
                .clone()
                .ok_or_else(|| invalid("shortcut removal recovery plan missing"))?;
            plan.verify_initial_evidence(&initial)
                .map_err(journal_error)?;
            if prepared
                .iter()
                .take(plan.confirmed_steps())
                .any(Option::is_some)
            {
                return Err(invalid("confirmed removed shortcut reappeared"));
            }
            let context =
                InstallerOperationContext::resume_shortcut_removal_required(entry, journal.clone())
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
            (plan, context)
        } else {
            let context = InstallerOperationContext::start_shortcut_removal_required(
                package.clone(),
                release.version().to_string(),
                target_path.to_owned(),
                self.options.journal.clone(),
                initial.clone(),
            )
            .await
            .map_err(InstallWorkflowError::Journal)?;
            (initial, context)
        };
        let confirmed = plan.confirmed_steps();
        for (index, removal) in prepared.into_iter().enumerate().skip(confirmed) {
            let action = &integration.shortcuts()[index];
            if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user {
                return Err(invalid("shortcut uninstall user identity changed"));
            }
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if folder.object_id() != folders[index].object_id() {
                return Err(invalid("shortcut uninstall Known Folder changed"));
            }
            if plan.pending() {
                if plan.next_step() != Some(ShortcutRemovalStep::Link(index)) {
                    return Err(invalid("unexpected pending shortcut removal step"));
                }
            } else {
                if plan.begin_next().map_err(journal_error)? != ShortcutRemovalStep::Link(index) {
                    return Err(invalid("unexpected shortcut removal step"));
                }
                context
                    .checkpoint_shortcut_removal_required(plan.clone())
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
            }
            if let Some(removal) = removal {
                removal.remove().map_err(InstallWorkflowError::Package)?;
            }
            if pin_shortcut_observation(folder.path(), action)
                .map_err(InstallWorkflowError::Package)?
                .is_some()
            {
                return Err(invalid("shortcut removal postcondition is ambiguous"));
            }
            plan.confirm_next().map_err(journal_error)?;
            context
                .checkpoint_shortcut_removal_required(plan.clone())
                .await
                .map_err(InstallWorkflowError::Journal)?;
        }
        // Recheck the publication before releasing guards for the same-volume
        // quarantine move. Caller owns the private deployment/state roots.
        if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user {
            return Err(invalid("shortcut uninstall user identity changed"));
        }
        let current = if quarantined {
            self.options.deployment.verify_uninstall_quarantine(package)
        } else {
            self.options.deployment.verify_current(package)
        }
        .map_err(InstallWorkflowError::Activation)?
        .ok_or(InstallWorkflowError::ActiveAndInstalledStateMismatch)?;
        if current.active() != active {
            return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch);
        }
        self.options
            .deployment
            .verify_single_publication_uninstall_layout(active, quarantined)
            .map_err(InstallWorkflowError::Activation)?;
        let anchor = ShortcutRemovalAnchor {
            state: installed.clone(),
            operation_id: context.entry().operation_id,
            plan_sha256: ArtifactDigest::parse_sha256(plan.plan_sha256())
                .map_err(|_| invalid("shortcut removal plan digest is invalid"))?,
        };
        if retained
            .as_ref()
            .is_some_and(|previous| previous != &anchor)
        {
            return Err(invalid("shortcut removal anchor evidence changed"));
        }
        // Windows denies directory renames while these target/ancestor
        // handles are retained. The package lock stays held.
        let initial_root_id = root.object_id().to_owned();
        drop(targets);
        drop(root);

        for expected in [
            ShortcutRemovalStep::QuarantinePayload,
            ShortcutRemovalStep::RemoveInstalledState,
            ShortcutRemovalStep::RemovePayload,
        ] {
            if expected == ShortcutRemovalStep::QuarantinePayload
                && quarantined
                && matches!(
                    plan.next_step(),
                    Some(
                        ShortcutRemovalStep::RemoveInstalledState
                            | ShortcutRemovalStep::RemovePayload
                    )
                )
            {
                // This move was already durably confirmed and reverified.
                continue;
            }
            if expected == ShortcutRemovalStep::RemoveInstalledState
                && state_missing
                && plan.next_step() == Some(ShortcutRemovalStep::RemovePayload)
            {
                continue;
            }
            if plan.pending() {
                if plan.next_step() != Some(expected) {
                    return Err(invalid("unexpected pending payload removal step"));
                }
            } else {
                if plan.begin_next().map_err(journal_error)? != expected {
                    return Err(invalid("unexpected shortcut uninstall step"));
                }
                context
                    .checkpoint_shortcut_removal_required(plan.clone())
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
            }
            match expected {
                ShortcutRemovalStep::QuarantinePayload => {
                    if !quarantined {
                        self.options
                            .deployment
                            .begin_uninstall(package, installed.version())
                            .map_err(InstallWorkflowError::Activation)?;
                    }
                    let moved = self
                        .options
                        .deployment
                        .verify_uninstall_quarantine(package)
                        .map_err(InstallWorkflowError::Activation)?
                        .ok_or_else(|| invalid("payload quarantine postcondition failed"))?;
                    let moved_root = pin_shortcut_folder(moved.active().directory())
                        .map_err(InstallWorkflowError::Package)?;
                    if moved.active().version() != installed.version()
                        || moved.active().previous_version().is_some()
                        || moved_root.object_id() != initial_root_id
                    {
                        return Err(invalid("quarantined publication identity changed"));
                    }
                    self.options
                        .deployment
                        .verify_single_publication_uninstall_layout(moved.active(), true)
                        .map_err(InstallWorkflowError::Activation)?;
                }
                ShortcutRemovalStep::RemoveInstalledState => {
                    if !state_missing {
                        self.options
                            .state
                            .retain_shortcut_removal_anchor(&anchor)
                            .await
                            .map_err(InstallWorkflowError::State)?;
                        self.options
                            .state
                            .delete_bound_shortcut_state(&installed)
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
                    {
                        return Err(invalid("installed state removal postcondition failed"));
                    }
                }
                ShortcutRemovalStep::RemovePayload => {
                    let moved = self
                        .options
                        .deployment
                        .verify_uninstall_quarantine(package)
                        .map_err(InstallWorkflowError::Activation)?
                        .ok_or_else(|| invalid("payload quarantine is missing"))?;
                    let moved_root = pin_shortcut_folder(moved.active().directory())
                        .map_err(InstallWorkflowError::Package)?;
                    if moved.active().version() != installed.version()
                        || moved_root.object_id() != initial_root_id
                    {
                        return Err(invalid("quarantined publication identity changed"));
                    }
                    self.options
                        .deployment
                        .verify_single_publication_uninstall_layout(moved.active(), true)
                        .map_err(InstallWorkflowError::Activation)?;
                    drop(moved_root);
                    self.options
                        .deployment
                        .finish_uninstall(package)
                        .map_err(InstallWorkflowError::Activation)?;
                    if self
                        .options
                        .deployment
                        .has_uninstall_quarantine(package)
                        .map_err(InstallWorkflowError::Activation)?
                    {
                        return Err(invalid("payload removal postcondition failed"));
                    }
                }
                _ => return Err(invalid("unexpected payload removal step")),
            }
            plan.confirm_next().map_err(journal_error)?;
            context
                .checkpoint_shortcut_removal_required(plan.clone())
                .await
                .map_err(InstallWorkflowError::Journal)?;
        }
        if plan.begin_next().map_err(journal_error)? != ShortcutRemovalStep::RemoveReceipt {
            return Err(invalid("unexpected shortcut receipt removal step"));
        }
        context
            .checkpoint_shortcut_removal_required(plan.clone())
            .await
            .map_err(InstallWorkflowError::Journal)?;
        receipt.remove().map_err(InstallWorkflowError::Package)?;
        let receipt_path = receipt_folder
            .path()
            .join(format!("shortcut-{}.json", package.as_str()));
        match fs::symlink_metadata(receipt_path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(InstallWorkflowError::Io(error)),
            Ok(_) => return Err(invalid("shortcut receipt removal postcondition failed")),
        }
        plan.confirm_next().map_err(journal_error)?;
        context
            .checkpoint_shortcut_removal_required(plan.clone())
            .await
            .map_err(InstallWorkflowError::Journal)?;
        // Recheck link absence before retiring the exact journal snapshot.
        for (index, action) in integration.shortcuts().iter().enumerate() {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if folder.object_id() != folders[index].object_id()
                || pin_shortcut_observation(folder.path(), action)
                    .map_err(InstallWorkflowError::Package)?
                    .is_some()
            {
                return Err(invalid("shortcut uninstall final postcondition failed"));
            }
        }
        if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
            || !self
                .options
                .deployment
                .uninstall_roots_absent(package)
                .map_err(InstallWorkflowError::Activation)?
            || self
                .options
                .state
                .get(package)
                .await
                .map_err(InstallWorkflowError::State)?
                .is_some()
        {
            return Err(invalid("shortcut uninstall final evidence changed"));
        }
        require_absent_receipt(
            &receipt_folder
                .path()
                .join(format!("shortcut-{}.json", package.as_str())),
        )?;
        journal
            .finish_shortcut_removal_checkpoint(context.entry())
            .await
            .map_err(|error| {
                InstallWorkflowError::CommittedJournalCleanup(RequiredJournalError::Storage(error))
            })?;
        self.options
            .state
            .clear_shortcut_removal_anchor(&anchor)
            .await
            .map_err(InstallWorkflowError::State)?;
        Ok(context.entry().clone())
    }
}
