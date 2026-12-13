// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_uninstall_payload.rs
// Amac: Scoped kaldirmada tek verified payload dosyasini journal ile kaldirmak
// Modul - Rust Windows Service
// Version: 0.1.4
// Aciklama: Bagimsiz stage, anchor, receipt ve kalan quarantine kanitini yeniden dogrular
// Bagimli Oldugu Katman: Service | Security | Repo

use std::{fs, io};

use turkuaz_installer_deployment_activation::{
    AuditedRetentionFile, CleanupTreeEvidence, PartialPublicationEvidence,
};
use turkuaz_installer_domain::integrations::WindowsShortcutLocation;
use turkuaz_installer_operation_context::{InstallerOperationContext, RequiredJournalError};
use turkuaz_installer_operation_journal::{
    JournalEntry, JournalError, PublicationRemovalEvidence, RetentionFile, ScopedCleanupDirectory,
    ScopedCleanupEvidence, ScopedCleanupStep, ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity,
    ShortcutRemovalItem, ShortcutRemovalPlan, ShortcutRemovalStep,
};
use turkuaz_installer_operation_lock::acquire_package_lock;
use turkuaz_installer_package_engine::{
    current_user_sid_sha256, inspect_integration_targets, pin_bound_shortcut_receipt,
    pin_current_user_shortcut_folder, pin_shortcut_observation, stage_full_package,
};
use uuid::Uuid;

use crate::{InstallWorkflow, InstallWorkflowError, UpdatedShortcutRemovalRequest};

fn invalid(message: &'static str) -> InstallWorkflowError {
    InstallWorkflowError::Io(io::Error::new(io::ErrorKind::InvalidData, message))
}

fn journal_error(error: JournalError) -> InstallWorkflowError {
    InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
}

fn matches_release(
    evidence: &PublicationRemovalEvidence,
    release: &turkuaz_installer_domain::release::PackageRelease,
    source: &crate::VerifiedShortcutSource,
) -> bool {
    evidence.release.version == release.version().to_string()
        && evidence.release.artifact_sha256 == release.artifact().digest().as_str()
        && evidence.release.manifest_sha256 == source.manifest_sha256.as_str()
        && evidence.release.trust_policy_sha256 == source.trust_policy_sha256.as_str()
}

fn audit_files(publication: &PublicationRemovalEvidence) -> Vec<AuditedRetentionFile> {
    publication
        .files
        .iter()
        .map(|file| AuditedRetentionFile {
            path: file.path.clone(),
            size_bytes: file.size_bytes,
            sha256: file.sha256.clone(),
            windows_file_identity: file.windows_file_identity.clone(),
        })
        .collect()
}

impl InstallWorkflow {
    /// @dev-id TIZ-SHORTCUT-UNINSTALL-PAYLOAD-010
    /// Advance at most one payload file, or confirm an interrupted disposition.
    /// Caller independently authenticates both release sources. Never remove
    /// directories, metadata, receipt or anchor in this phase.
    pub async fn advance_updated_shortcut_payload_removal_candidate(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
        operation_id: Uuid,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.advance_scoped_payload_or_cleanup(request, operation_id, false)
            .await
    }

    /// Advance one reserved metadata cleanup step, including pending replay.
    /// Directory and root disposition stay disabled until their own guarded
    /// execution and recovery boundary is integrated.
    pub async fn advance_updated_shortcut_cleanup_candidate(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
        operation_id: Uuid,
    ) -> Result<JournalEntry, InstallWorkflowError> {
        self.advance_scoped_payload_or_cleanup(request, operation_id, true)
            .await
    }

    async fn advance_scoped_payload_or_cleanup(
        &self,
        request: UpdatedShortcutRemovalRequest<'_>,
        operation_id: Uuid,
        cleanup: bool,
    ) -> Result<JournalEntry, InstallWorkflowError> {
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
        let integration = current_release.install().windows_integration();
        if integration != previous_release.install().windows_integration() {
            return Err(InstallWorkflowError::UnsupportedWindowsIntegrations);
        }

        let _lease = acquire_package_lock(&self.options.lock, package)
            .map_err(InstallWorkflowError::Lock)?;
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
            .ok_or_else(|| invalid("scoped payload reservation missing"))?;
        let mut plan = entry
            .shortcut_removal_plan
            .clone()
            .ok_or_else(|| invalid("scoped payload plan missing"))?;
        let scope = plan
            .publication_scope()
            .cloned()
            .ok_or_else(|| invalid("scoped payload evidence missing"))?;
        let anchor = self
            .options
            .state
            .get_shortcut_removal_anchor(package)
            .await
            .map_err(InstallWorkflowError::State)?
            .ok_or_else(|| invalid("scoped payload anchor missing"))?;
        let binding = anchor
            .state
            .shortcut_evidence()
            .ok_or_else(|| invalid("scoped payload state binding missing"))?;
        let user = current_user_sid_sha256().map_err(InstallWorkflowError::Package)?;
        if entry.operation_id != operation_id
            || anchor.operation_id != operation_id
            || anchor.plan_sha256.as_str() != plan.plan_sha256()
            || entry.target_path != target_path
            || anchor.state.target_path() != target_path
            || entry.version.as_deref() != Some(current_release.version().to_string().as_str())
            || anchor.state.version() != current_release.version()
            || anchor.state.channel() != current_release.channel()
            || binding.artifact_sha256() != current_release.artifact().digest()
            || binding.user_sid_sha256().as_str() != user
            || plan.next_step() != Some(ShortcutRemovalStep::RemovePayload)
            || plan.pending()
            || !matches_release(&scope.current, current_release, &current_source)
            || !matches_release(&scope.previous, previous_release, &previous_source)
            || self
                .options
                .state
                .get(package)
                .await
                .map_err(InstallWorkflowError::State)?
                .is_some()
        {
            return Err(invalid("scoped payload operation evidence changed"));
        }
        let receipt =
            pin_bound_shortcut_receipt(receipt_folder, current_release, binding.receipt_sha256())
                .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
        let mut items = Vec::new();
        let mut folders = Vec::new();
        for action in integration.shortcuts() {
            let folder = pin_current_user_shortcut_folder(action.location())
                .map_err(InstallWorkflowError::Package)?;
            if pin_shortcut_observation(folder.path(), action)
                .map_err(InstallWorkflowError::Package)?
                .is_some()
            {
                return Err(invalid("removed shortcut reappeared"));
            }
            let record = receipt
                .receipt()
                .entry(action.id())
                .ok_or_else(|| invalid("scoped payload shortcut receipt missing"))?;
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
                    object_id: record
                        .windows_object_id()
                        .ok_or_else(|| invalid("scoped payload shortcut object missing"))?
                        .to_owned(),
                    sha256: observation.sha256,
                    size_bytes: observation.size_bytes,
                },
            });
            folders.push(folder);
        }
        let initial = ShortcutRemovalPlan::new(
            ShortcutPlanIdentity {
                artifact_sha256: current_release.artifact().digest().to_string(),
                manifest_sha256: current_source.manifest_sha256.to_string(),
                trust_policy_sha256: current_source.trust_policy_sha256.to_string(),
                user_sid_sha256: user.clone(),
                publication_root_id: scope.current.root_id.clone(),
            },
            binding.receipt_sha256().to_string(),
            receipt_folder.object_id().to_owned(),
            items,
        )
        .and_then(|initial| initial.with_publication_scope(scope.clone()))
        .map_err(journal_error)?;
        plan.verify_initial_evidence(&initial)
            .map_err(journal_error)?;

        fs::create_dir_all(&self.options.staging_root).map_err(InstallWorkflowError::Io)?;
        let workspace = self
            .options
            .staging_root
            .join(format!("shortcut-payload-check-{}", Uuid::new_v4()));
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
            receipt
                .receipt()
                .verify_target_evidence(&targets)
                .map_err(|error| InstallWorkflowError::Io(io::Error::other(error)))?;
            let current_files = audit_files(&scope.current);
            let previous_files = audit_files(&scope.previous);
            let audit = |confirmed, pending| {
                self.options
                    .deployment
                    .pin_partial_uninstall_quarantine(
                        [
                            PartialPublicationEvidence {
                                stage: &current_stage,
                                directory_key: &scope.current.directory_key,
                                root_identity: &scope.current.root_id,
                                files: &current_files,
                            },
                            PartialPublicationEvidence {
                                stage: &previous_stage,
                                directory_key: &scope.previous.directory_key,
                                root_identity: &scope.previous.root_id,
                                files: &previous_files,
                            },
                        ],
                        confirmed,
                        pending,
                    )
                    .map_err(InstallWorkflowError::Activation)
            };
            if cleanup {
                let evidence = plan
                    .scoped_cleanup_evidence()
                    .cloned()
                    .ok_or_else(|| invalid("scoped cleanup reservation missing"))?;
                if !matches!(
                    plan.next_scoped_cleanup_step(),
                    Some(ScopedCleanupStep::Metadata(_))
                ) {
                    return Err(invalid("scoped directory cleanup is not enabled"));
                }
                let metadata: Vec<_> = evidence
                    .metadata
                    .iter()
                    .map(|file| AuditedRetentionFile {
                        path: file.path.clone(),
                        size_bytes: file.size_bytes,
                        sha256: file.sha256.clone(),
                        windows_file_identity: file.windows_file_identity.clone(),
                    })
                    .collect();
                let directories: Vec<_> = evidence
                    .directories
                    .iter()
                    .map(|directory| (directory.path.clone(), directory.object_id.clone()))
                    .collect();
                let audit_cleanup = |confirmed, pending| {
                    self.options
                        .deployment
                        .pin_scoped_cleanup_tree(
                            [
                                PartialPublicationEvidence {
                                    stage: &current_stage,
                                    directory_key: &scope.current.directory_key,
                                    root_identity: &scope.current.root_id,
                                    files: &current_files,
                                },
                                PartialPublicationEvidence {
                                    stage: &previous_stage,
                                    directory_key: &scope.previous.directory_key,
                                    root_identity: &scope.previous.root_id,
                                    files: &previous_files,
                                },
                            ],
                            CleanupTreeEvidence {
                                root_id: &evidence.root_id,
                                metadata: &metadata,
                                directories: &directories,
                            },
                            confirmed,
                            pending,
                        )
                        .map_err(InstallWorkflowError::Activation)
                };
                let confirmed = plan.scoped_cleanup_confirmed();
                let already_pending = plan.scoped_cleanup_pending();
                let mut pinned = audit_cleanup(confirmed, true)?;
                if !already_pending && !pinned.pending_present() {
                    return Err(invalid("cleanup metadata missing before durable intent"));
                }
                let mut context = InstallerOperationContext::resume_shortcut_removal_required(
                    entry.clone(),
                    journal.clone(),
                )
                .await
                .map_err(InstallWorkflowError::Journal)?;
                if !already_pending {
                    plan.begin_scoped_cleanup_step().map_err(journal_error)?;
                    context
                        .checkpoint_shortcut_removal_required(plan.clone())
                        .await
                        .map_err(InstallWorkflowError::Journal)?;
                }
                if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user {
                    return Err(invalid("scoped cleanup user changed"));
                }
                if pinned.pending_present() {
                    pinned
                        .dispose_pending_metadata()
                        .map_err(InstallWorkflowError::Activation)?;
                }
                drop(pinned);
                let after = audit_cleanup(confirmed + 1, false)?;
                for (action, folder) in integration.shortcuts().iter().zip(&folders) {
                    let live = pin_current_user_shortcut_folder(action.location())
                        .map_err(InstallWorkflowError::Package)?;
                    if live.object_id() != folder.object_id()
                        || pin_shortcut_observation(live.path(), action)
                            .map_err(InstallWorkflowError::Package)?
                            .is_some()
                    {
                        return Err(invalid("scoped cleanup shortcut evidence changed"));
                    }
                }
                if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
                    || self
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
                    return Err(invalid("scoped cleanup recovery anchor changed"));
                }
                fs::remove_dir_all(&workspace).map_err(InstallWorkflowError::Io)?;
                plan.confirm_scoped_cleanup_step().map_err(journal_error)?;
                context
                    .checkpoint_shortcut_removal_required(plan)
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
                drop(after);
                return Ok(context.entry().clone());
            }
            if plan.scoped_cleanup_confirmed() != 0 || plan.scoped_cleanup_pending() {
                return Err(invalid("scoped cleanup already started"));
            }
            let confirmed = plan.scoped_payload_confirmed();
            if plan.next_scoped_payload_file().is_none() {
                let complete = audit(confirmed, false)?;
                let (root_id, metadata) = complete
                    .empty_payload_metadata()
                    .ok_or_else(|| invalid("scoped payload cleanup evidence is missing"))?;
                let directories = complete
                    .empty_payload_directories()
                    .ok_or_else(|| invalid("scoped cleanup directories are missing"))?;
                let evidence = ScopedCleanupEvidence {
                    root_id: root_id.to_owned(),
                    metadata: metadata
                        .iter()
                        .map(|file| RetentionFile {
                            path: file.path.clone(),
                            size_bytes: file.size_bytes,
                            sha256: file.sha256.clone(),
                            windows_file_identity: file.windows_file_identity.clone(),
                        })
                        .collect(),
                    directories: directories
                        .iter()
                        .map(|(path, object_id)| ScopedCleanupDirectory {
                            path: path.clone(),
                            object_id: object_id.clone(),
                        })
                        .collect(),
                };
                fs::remove_dir_all(&workspace).map_err(InstallWorkflowError::Io)?;
                if let Some(previous) = plan.scoped_cleanup_evidence() {
                    if previous != &evidence {
                        return Err(invalid("reserved cleanup evidence changed"));
                    }
                    return Ok(entry.clone());
                }
                let mut context = InstallerOperationContext::resume_shortcut_removal_required(
                    entry.clone(),
                    journal.clone(),
                )
                .await
                .map_err(InstallWorkflowError::Journal)?;
                plan.reserve_scoped_cleanup(evidence)
                    .map_err(journal_error)?;
                context
                    .checkpoint_shortcut_removal_required(plan)
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
                drop(complete);
                return Ok(context.entry().clone());
            }
            let already_pending = plan.scoped_payload_pending();
            // Inspect the candidate as pending, but require presence when
            // no durable intent exists. Keep the very same handle across
            // journal persistence and disposition.
            let mut pending = audit(confirmed, true)?;
            if !already_pending && !pending.pending_file_present() {
                return Err(invalid("payload file missing before durable intent"));
            }
            let mut context = InstallerOperationContext::resume_shortcut_removal_required(
                entry.clone(),
                journal.clone(),
            )
            .await
            .map_err(InstallWorkflowError::Journal)?;
            if !already_pending {
                plan.begin_scoped_payload_file().map_err(journal_error)?;
                context
                    .checkpoint_shortcut_removal_required(plan.clone())
                    .await
                    .map_err(InstallWorkflowError::Journal)?;
            }
            if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user {
                return Err(invalid("scoped payload user changed"));
            }
            if pending.pending_file_present() {
                pending
                    .dispose_pending_file()
                    .map_err(InstallWorkflowError::Activation)?;
            }
            drop(pending);
            // The next prefix must exactly match the independently verified
            // remaining files. Keep its guards through the confirmation.
            let after = audit(confirmed + 1, false)?;
            for (action, folder) in integration.shortcuts().iter().zip(&folders) {
                let live = pin_current_user_shortcut_folder(action.location())
                    .map_err(InstallWorkflowError::Package)?;
                if live.object_id() != folder.object_id()
                    || pin_shortcut_observation(live.path(), action)
                        .map_err(InstallWorkflowError::Package)?
                        .is_some()
                {
                    return Err(invalid("scoped payload shortcut evidence changed"));
                }
            }
            if current_user_sid_sha256().map_err(InstallWorkflowError::Package)? != user
                || self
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
                return Err(invalid("scoped payload recovery anchor changed"));
            }
            fs::remove_dir_all(&workspace).map_err(InstallWorkflowError::Io)?;
            plan.confirm_scoped_payload_file().map_err(journal_error)?;
            context
                .checkpoint_shortcut_removal_required(plan)
                .await
                .map_err(InstallWorkflowError::Journal)?;
            drop(after);
            Ok(context.entry().clone())
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_dir_all(&workspace);
        }
        result
    }
}
