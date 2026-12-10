// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_uninstall.rs
// Amac: Signed kisayol kaldirma adayinin ilk mutation adimlarini calistirmak
// Modul - Rust Windows Service
// Version: 0.1.0
// Aciklama: Bound receipt, tum hedefler icin on kontrol ve durable intent
// Bagimli Oldugu Katman: Service | Repo | Security

use std::io;

use turkuaz_installer_domain::{integrations::WindowsShortcutLocation, release::PackageRelease};
use turkuaz_installer_operation_context::{InstallerOperationContext, RequiredJournalError};
use turkuaz_installer_operation_journal::{
    JournalEntry, JournalError, ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity,
    ShortcutRemovalItem, ShortcutRemovalPlan, ShortcutRemovalStep,
};
use turkuaz_installer_operation_lock::acquire_package_lock;
use turkuaz_installer_package_engine::{
    PinnedIntegrationTarget, PinnedShortcutFolder, current_user_sid_sha256,
    pin_bound_shortcut_receipt, pin_current_user_shortcut_folder, pin_shortcut_folder,
    pin_shortcut_observation, prepare_recorded_shortcut_removal,
};

use crate::{InstallWorkflow, InstallWorkflowError, VerifiedShortcutSource};

fn invalid(message: &'static str) -> InstallWorkflowError {
    InstallWorkflowError::Io(io::Error::new(io::ErrorKind::InvalidData, message))
}

fn journal_error(error: JournalError) -> InstallWorkflowError {
    InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
}

impl InstallWorkflow {
    /// @dev-id TIZ-SHORTCUT-UNINSTALL-LINKS-010
    /// Explicit candidate only. Preflight every link under the package lock,
    /// bind the receipt to installed state and the independently verified
    /// release/target guards, then execute only the journaled link steps.
    /// A successful return is NOT a completed uninstall: payload, state and
    /// receipt are deliberately retained for the dedicated continuation.
    /// Never invoke this as an automatic cleanup or expose it in the CLI.
    pub async fn remove_initial_shortcut_links_candidate(
        &self,
        release: &PackageRelease,
        source: VerifiedShortcutSource,
        target_path: &str,
        targets: &[PinnedIntegrationTarget],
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
        self.require_no_uninstall_quarantine(package)?;
        let installed = self
            .options
            .state
            .get(package)
            .await
            .map_err(InstallWorkflowError::State)?
            .ok_or(InstallWorkflowError::NotInstalled)?;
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
        if journal.get(package).await.map_err(journal_error)?.is_some() {
            return Err(InstallWorkflowError::UninstallHasPendingOperation);
        }
        let report = self
            .options
            .deployment
            .verify_current(package)
            .map_err(InstallWorkflowError::Activation)?
            .ok_or(InstallWorkflowError::ActiveAndInstalledStateMismatch)?;
        let active = report.active();
        if active.version() != installed.version() || active.previous_version().is_some() {
            return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch);
        }
        let root =
            pin_shortcut_folder(active.directory()).map_err(InstallWorkflowError::Package)?;
        let mut evidence = Vec::with_capacity(targets.len());
        for target in targets {
            if target.root_object_id() != root.object_id() {
                return Err(invalid(
                    "shortcut target belongs to a different publication",
                ));
            }
            evidence.push(target.evidence().clone());
        }
        let receipt = pin_bound_shortcut_receipt(receipt_folder, release, binding.receipt_sha256())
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
        let mut plan = ShortcutRemovalPlan::new(
            identity,
            binding.receipt_sha256().to_string(),
            receipt_folder.object_id().to_owned(),
            items,
        )
        .map_err(journal_error)?;
        let mut context = InstallerOperationContext::start_shortcut_removal_required(
            package.clone(),
            release.version().to_string(),
            target_path.to_owned(),
            self.options.journal.clone(),
            plan.clone(),
        )
        .await
        .map_err(InstallWorkflowError::Journal)?;

        for (index, removal) in prepared.into_iter().enumerate() {
            let action = &integration.shortcuts()[index];
            if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user {
                return Err(invalid("shortcut uninstall user identity changed"));
            }
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if folder.object_id() != folders[index].object_id() {
                return Err(invalid("shortcut uninstall Known Folder changed"));
            }
            if plan.begin_next().map_err(journal_error)? != ShortcutRemovalStep::Link(index) {
                return Err(invalid("unexpected shortcut removal step"));
            }
            context
                .checkpoint_shortcut_removal_required(plan.clone())
                .await
                .map_err(InstallWorkflowError::Journal)?;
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
        // The reserved journal intentionally remains, including after a
        // fully successful link phase. No payload or state mutation here.
        if plan.next_step() != Some(ShortcutRemovalStep::QuarantinePayload) || plan.pending() {
            return Err(invalid(
                "shortcut removal plan did not reach payload boundary",
            ));
        }
        Ok(context.entry().clone())
    }
}
