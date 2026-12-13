// Dosya Yolu: REPO_ROOT/rust/crates/operation-context/src/lib.rs
// Amac: Installer operation journal checkpoint yasam dongusunu koordine etmek
// Modul - Rust Library
// Version: 0.3.7
// Aciklama: Typed workflow phase ve reboot resume sozlesmesini uygular
// Bagimli Oldugu Katman: Service

use std::{error::Error, fmt};

use time::OffsetDateTime;
use turkuaz_installer_domain::{
    operation::{InstallerOperationPhase, InstallerOperationType},
    package_id::PackageId,
};
use turkuaz_installer_operation_journal::{
    JournalEntry, JournalError, JsonOperationJournalRepository, ShortcutCreationPlan,
    ShortcutMaintenancePlan, ShortcutRemovalPlan,
};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationContextError {
    InvalidPrerequisiteId,
    ResumePhaseNotSafe,
    ResumeRequestMismatch,
}

impl fmt::Display for OperationContextError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidPrerequisiteId => "Prerequisite ID cannot be empty.",
            Self::ResumePhaseNotSafe => {
                "Operation can only resume from a reboot-safe checkpoint phase."
            }
            Self::ResumeRequestMismatch => {
                "Reboot resume journal does not match the requested operation."
            }
        };
        formatter.write_str(message)
    }
}

impl Error for OperationContextError {}

/// Required journal failures must stop a signed workflow before mutation.
#[derive(Debug)]
pub enum RequiredJournalError {
    MissingRepository,
    PendingOperation,
    Storage(JournalError),
}

impl fmt::Display for RequiredJournalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingRepository => {
                formatter.write_str("A signed operation requires a journal repository.")
            }
            Self::PendingOperation => formatter
                .write_str("A pending journal must be recovered before starting a new operation."),
            Self::Storage(error) => write!(formatter, "Required operation journal failed: {error}"),
        }
    }
}

impl Error for RequiredJournalError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Storage(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub struct InstallerOperationContext {
    entry: JournalEntry,
    journal: Option<JsonOperationJournalRepository>,
}

impl InstallerOperationContext {
    /// @dev-id TIZ-OP-CONTEXT-010
    /// @purpose Start an operation with an initial durable checkpoint.
    /// @reason A workflow should have a stable operation ID and recoverable initial state.
    /// @contract Journal persistence is best-effort and cannot authorize unsafe continuation.
    /// @depends Domain operation types and optional journal repository.
    pub async fn start(
        package_id: PackageId,
        operation: InstallerOperationType,
        version: Option<String>,
        target_path: String,
        journal: Option<JsonOperationJournalRepository>,
    ) -> Self {
        let context = Self::new_context(package_id, operation, version, target_path, journal);
        context.persist_best_effort().await;
        context
    }

    fn new_context(
        package_id: PackageId,
        operation: InstallerOperationType,
        version: Option<String>,
        target_path: String,
        journal: Option<JsonOperationJournalRepository>,
    ) -> Self {
        let now = OffsetDateTime::now_utc();
        let entry = JournalEntry {
            operation_id: Uuid::new_v4(),
            package_id,
            operation,
            version,
            target_path,
            phase: InstallerOperationPhase::Started,
            started_at_utc: now,
            updated_at_utc: now,
            failure: None,
            pending_prerequisite_id: None,
            retention_plan: None,
            shortcut_plan: None,
            shortcut_removal_plan: None,
            shortcut_maintenance_plan: None,
        };
        Self { entry, journal }
    }

    /// @dev-id TIZ-OP-CONTEXT-012
    /// @contract Caller holds the package lock; a pending record is never overwritten.
    pub async fn start_required(
        package_id: PackageId,
        operation: InstallerOperationType,
        version: Option<String>,
        target_path: String,
        journal: Option<JsonOperationJournalRepository>,
    ) -> Result<Self, RequiredJournalError> {
        let repository = journal
            .as_ref()
            .ok_or(RequiredJournalError::MissingRepository)?;
        if repository
            .get(&package_id)
            .await
            .map_err(RequiredJournalError::Storage)?
            .is_some()
        {
            return Err(RequiredJournalError::PendingOperation);
        }
        let context = Self::new_context(package_id, operation, version, target_path, journal);
        context.persist_required(&context.entry).await?;
        Ok(context)
    }

    /// Publish a checkpoint before advancing in-memory state or mutating deployment.
    pub async fn checkpoint_required(
        &mut self,
        phase: InstallerOperationPhase,
    ) -> Result<(), RequiredJournalError> {
        let mut next = self.entry.clone();
        next.phase = phase;
        next.updated_at_utc = OffsetDateTime::now_utc();
        next.failure = None;
        self.persist_required(&next).await?;
        self.entry = next;
        Ok(())
    }

    /// @dev-id TIZ-OP-CONTEXT-SHORTCUT-010
    /// Caller holds the package lock. Persist one validated integration
    /// checkpoint before advancing the in-memory context. The journal enforces
    /// initial-install identity, intent/outcome order and immutable plan data.
    pub async fn checkpoint_shortcuts_required(
        &mut self,
        plan: ShortcutCreationPlan,
    ) -> Result<(), RequiredJournalError> {
        let mut next = self.entry.clone();
        next.phase = InstallerOperationPhase::ApplyingIntegrations;
        next.updated_at_utc = OffsetDateTime::now_utc();
        next.shortcut_plan = Some(plan);
        self.journal
            .as_ref()
            .ok_or(RequiredJournalError::MissingRepository)?
            .save_shortcut_checkpoint(&next)
            .await
            .map_err(RequiredJournalError::Storage)?;
        self.entry = next;
        Ok(())
    }

    /// @dev-id TIZ-SHORTCUT-CREATION-CONTEXT-RESUME-010
    /// Reopen the canonical creation checkpoint without rewriting it.
    /// Caller holds the package lock and must independently verify signed
    /// identity, all intents and live objects before further checkpoints.
    /// Ambiguous pending actions and confirmed receipts use other paths.
    pub async fn resume_shortcut_creation_required(
        package: &PackageId,
        operation_id: Uuid,
        journal: JsonOperationJournalRepository,
    ) -> Result<Self, RequiredJournalError> {
        let entry = journal
            .get(package)
            .await
            .map_err(RequiredJournalError::Storage)?
            .ok_or(RequiredJournalError::PendingOperation)?;
        if operation_id.is_nil()
            || entry.operation_id != operation_id
            || entry.operation != InstallerOperationType::Install
            || entry.phase != InstallerOperationPhase::ApplyingIntegrations
            || !entry
                .shortcut_plan
                .as_ref()
                .is_some_and(|plan| !plan.pending() && plan.receipt_sha256().is_none())
        {
            return Err(RequiredJournalError::PendingOperation);
        }
        Ok(Self {
            entry,
            journal: Some(journal),
        })
    }

    /// @dev-id TIZ-SHORTCUT-REMOVE-CONTEXT-010
    /// Start a reserved removal before any irreversible mutation.
    /// The caller must hold the package lock and verify all ownership evidence.
    pub async fn start_shortcut_removal_required(
        package_id: PackageId,
        version: String,
        target_path: String,
        journal: Option<JsonOperationJournalRepository>,
        plan: ShortcutRemovalPlan,
    ) -> Result<Self, RequiredJournalError> {
        let mut context = Self::new_context(
            package_id,
            InstallerOperationType::Uninstall,
            Some(version),
            target_path,
            journal,
        );
        context.entry.phase = InstallerOperationPhase::ApplyingIntegrations;
        context.entry.shortcut_removal_plan = Some(plan);
        context
            .journal
            .as_ref()
            .ok_or(RequiredJournalError::MissingRepository)?
            .save_shortcut_removal_checkpoint(&context.entry)
            .await
            .map_err(RequiredJournalError::Storage)?;
        Ok(context)
    }

    /// Resume only the already persisted removal snapshot, never recreate
    /// a missing journal. The caller holds the package lock and independently
    /// verifies the live ownership evidence before any mutation.
    pub async fn resume_shortcut_removal_required(
        entry: JournalEntry,
        journal: JsonOperationJournalRepository,
    ) -> Result<Self, RequiredJournalError> {
        let durable = journal
            .get(&entry.package_id)
            .await
            .map_err(RequiredJournalError::Storage)?
            .ok_or(RequiredJournalError::PendingOperation)?;
        if durable.operation_id != entry.operation_id
            || durable.shortcut_removal_plan != entry.shortcut_removal_plan
            || entry.shortcut_removal_plan.is_none()
        {
            return Err(RequiredJournalError::PendingOperation);
        }
        // The dedicated writer additionally checks operation/version/target,
        // phase, timestamps and the typed plan transition.
        journal
            .save_shortcut_removal_checkpoint(&entry)
            .await
            .map_err(RequiredJournalError::Storage)?;
        Ok(Self {
            entry,
            journal: Some(journal),
        })
    }

    pub async fn checkpoint_shortcut_removal_required(
        &mut self,
        plan: ShortcutRemovalPlan,
    ) -> Result<(), RequiredJournalError> {
        let mut next = self.entry.clone();
        next.updated_at_utc = OffsetDateTime::now_utc();
        next.shortcut_removal_plan = Some(plan);
        self.journal
            .as_ref()
            .ok_or(RequiredJournalError::MissingRepository)?
            .save_shortcut_removal_checkpoint(&next)
            .await
            .map_err(RequiredJournalError::Storage)?;
        self.entry = next;
        Ok(())
    }

    /// @dev-id TIZ-SHORTCUT-MAINTENANCE-CONTEXT-010
    /// Start a reserved update or repair before any mutation.
    /// Caller holds the package lock and establishes signed provenance.
    pub async fn start_shortcut_maintenance_required(
        package_id: PackageId,
        target_path: String,
        journal: Option<JsonOperationJournalRepository>,
        plan: ShortcutMaintenancePlan,
    ) -> Result<Self, RequiredJournalError> {
        let operation = if plan.is_repair() {
            InstallerOperationType::Repair
        } else {
            InstallerOperationType::Update
        };
        let mut context = Self::new_context(
            package_id,
            operation,
            Some(plan.desired_version().to_owned()),
            target_path,
            journal,
        );
        context.entry.phase = InstallerOperationPhase::ApplyingIntegrations;
        context.entry.shortcut_maintenance_plan = Some(plan);
        context
            .journal
            .as_ref()
            .ok_or(RequiredJournalError::MissingRepository)?
            .save_shortcut_maintenance_checkpoint(&context.entry)
            .await
            .map_err(RequiredJournalError::Storage)?;
        Ok(context)
    }

    /// Caller holds the package lock and independently verifies the plan.
    /// Never create a missing operation or advance a stale snapshot.
    pub async fn resume_shortcut_maintenance_required(
        entry: JournalEntry,
        journal: JsonOperationJournalRepository,
    ) -> Result<Self, RequiredJournalError> {
        let durable = journal
            .get(&entry.package_id)
            .await
            .map_err(RequiredJournalError::Storage)?
            .ok_or(RequiredJournalError::PendingOperation)?;
        if durable.operation_id != entry.operation_id
            || durable.shortcut_maintenance_plan != entry.shortcut_maintenance_plan
            || entry.shortcut_maintenance_plan.is_none()
        {
            return Err(RequiredJournalError::PendingOperation);
        }
        journal
            .save_shortcut_maintenance_checkpoint(&entry)
            .await
            .map_err(RequiredJournalError::Storage)?;
        Ok(Self {
            entry,
            journal: Some(journal),
        })
    }

    pub async fn checkpoint_shortcut_maintenance_required(
        &mut self,
        plan: ShortcutMaintenancePlan,
    ) -> Result<(), RequiredJournalError> {
        let mut next = self.entry.clone();
        next.updated_at_utc = OffsetDateTime::now_utc();
        next.shortcut_maintenance_plan = Some(plan);
        self.journal
            .as_ref()
            .ok_or(RequiredJournalError::MissingRepository)?
            .save_shortcut_maintenance_checkpoint(&next)
            .await
            .map_err(RequiredJournalError::Storage)?;
        self.entry = next;
        Ok(())
    }

    /// A failed completion write must not remove the last recovery record.
    pub async fn complete_required(&mut self) -> Result<(), RequiredJournalError> {
        self.checkpoint_required(InstallerOperationPhase::Completed)
            .await?;
        self.journal
            .as_ref()
            .ok_or(RequiredJournalError::MissingRepository)?
            .delete(&self.entry.package_id)
            .await
            .map_err(RequiredJournalError::Storage)
    }

    async fn persist_required(&self, entry: &JournalEntry) -> Result<(), RequiredJournalError> {
        self.journal
            .as_ref()
            .ok_or(RequiredJournalError::MissingRepository)?
            .save(entry)
            .await
            .map_err(RequiredJournalError::Storage)
    }

    /// @dev-id TIZ-OP-CONTEXT-011
    /// @purpose Resume only a validated reboot-safe journal for the exact requested operation.
    /// @reason A stale or mismatched journal must not authorize a different package mutation.
    /// @contract Requires AwaitingReboot/RebootResumeArmed, matching package/op/version/target and pending prerequisite.
    /// @depends Previously loaded typed journal entry.
    pub async fn resume(
        entry: JournalEntry,
        package_id: &PackageId,
        operation: InstallerOperationType,
        version: Option<&str>,
        target_path: &str,
        journal: Option<JsonOperationJournalRepository>,
    ) -> Result<Self, OperationContextError> {
        if !matches!(
            entry.phase,
            InstallerOperationPhase::AwaitingReboot | InstallerOperationPhase::RebootResumeArmed
        ) {
            return Err(OperationContextError::ResumePhaseNotSafe);
        }

        let request_matches = &entry.package_id == package_id
            && entry.operation == operation
            && entry.version.as_deref() == version
            && entry.target_path.eq_ignore_ascii_case(target_path)
            && entry
                .pending_prerequisite_id
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty());
        if !request_matches {
            return Err(OperationContextError::ResumeRequestMismatch);
        }

        let context = Self { entry, journal };
        context.persist_best_effort().await;
        Ok(context)
    }

    pub fn entry(&self) -> &JournalEntry {
        &self.entry
    }

    pub fn pending_prerequisite_id(&self) -> Option<&str> {
        self.entry.pending_prerequisite_id.as_deref()
    }

    pub async fn set_phase(&mut self, phase: InstallerOperationPhase) {
        self.entry.phase = phase;
        self.entry.updated_at_utc = OffsetDateTime::now_utc();
        self.entry.failure = None;
        self.persist_best_effort().await;
    }

    pub async fn arm_reboot_resume(
        &mut self,
        prerequisite_id: &str,
    ) -> Result<(), OperationContextError> {
        let prerequisite_id = prerequisite_id.trim();
        if prerequisite_id.is_empty() {
            return Err(OperationContextError::InvalidPrerequisiteId);
        }
        self.entry.phase = InstallerOperationPhase::RebootResumeArmed;
        self.entry.updated_at_utc = OffsetDateTime::now_utc();
        self.entry.failure = None;
        self.entry.pending_prerequisite_id = Some(prerequisite_id.to_owned());
        self.persist_best_effort().await;
        Ok(())
    }

    pub async fn await_reboot(
        &mut self,
        prerequisite_id: &str,
    ) -> Result<(), OperationContextError> {
        let prerequisite_id = prerequisite_id.trim();
        if prerequisite_id.is_empty() {
            return Err(OperationContextError::InvalidPrerequisiteId);
        }
        self.entry.phase = InstallerOperationPhase::AwaitingReboot;
        self.entry.updated_at_utc = OffsetDateTime::now_utc();
        self.entry.failure = None;
        self.entry.pending_prerequisite_id = Some(prerequisite_id.to_owned());
        self.persist_best_effort().await;
        Ok(())
    }

    pub async fn clear_reboot_checkpoint(&mut self) {
        if self.entry.pending_prerequisite_id.is_none() {
            return;
        }
        self.entry.phase = InstallerOperationPhase::ValidatingPrerequisites;
        self.entry.updated_at_utc = OffsetDateTime::now_utc();
        self.entry.failure = None;
        self.entry.pending_prerequisite_id = None;
        self.persist_best_effort().await;
    }

    pub async fn complete(&mut self) {
        self.entry.phase = InstallerOperationPhase::Completed;
        self.entry.updated_at_utc = OffsetDateTime::now_utc();
        self.entry.failure = None;
        self.persist_best_effort().await;
        if let Some(journal) = &self.journal {
            let _ = journal.delete(&self.entry.package_id).await;
        }
    }

    pub async fn cancel(&mut self) {
        self.finish_with_failure(
            InstallerOperationPhase::Cancelled,
            "Installer operation was cancelled.",
        )
        .await;
    }

    pub async fn fail(&mut self, message: &str) {
        self.finish_with_failure(InstallerOperationPhase::Failed, message)
            .await;
    }

    async fn finish_with_failure(&mut self, phase: InstallerOperationPhase, message: &str) {
        self.entry.phase = phase;
        self.entry.updated_at_utc = OffsetDateTime::now_utc();
        self.entry.failure = Some(message.to_owned());
        self.persist_best_effort().await;
    }

    async fn persist_best_effort(&self) {
        if let Some(journal) = &self.journal {
            let _ = journal.save(&self.entry).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};
    use turkuaz_installer_operation_journal::JsonOperationJournalRepositoryOptions;

    fn fixture() -> (PathBuf, JsonOperationJournalRepository) {
        let root =
            std::env::temp_dir().join(format!("turkuaz-required-journal-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let repo = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root).unwrap(),
        );
        (root, repo)
    }

    async fn start(
        repo: Option<JsonOperationJournalRepository>,
    ) -> Result<InstallerOperationContext, RequiredJournalError> {
        InstallerOperationContext::start_required(
            PackageId::parse("ci.journal").unwrap(),
            InstallerOperationType::Install,
            Some("1.0.0".to_owned()),
            "test-target".to_owned(),
            repo,
        )
        .await
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn required_start_rejects_missing_and_unwritable_repository() {
        block_on(async {
            assert!(matches!(
                start(None).await,
                Err(RequiredJournalError::MissingRepository)
            ));
            let (root, repo) = fixture();
            fs::remove_dir(&root).unwrap();
            fs::write(&root, b"not a directory").unwrap();
            assert!(matches!(
                start(Some(repo)).await,
                Err(RequiredJournalError::Storage(_))
            ));
            fs::remove_file(root).unwrap();
        });
    }

    #[test]
    fn pending_record_is_not_overwritten_and_successful_completion_clears_it() {
        block_on(async {
            let (root, repo) = fixture();
            let mut context = start(Some(repo.clone())).await.unwrap();
            let id = context.entry().operation_id;
            assert!(matches!(
                start(Some(repo.clone())).await,
                Err(RequiredJournalError::PendingOperation)
            ));
            let saved = repo
                .get(&context.entry().package_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.operation_id, id);
            context
                .checkpoint_required(InstallerOperationPhase::Applying)
                .await
                .unwrap();
            context.complete_required().await.unwrap();
            assert!(
                repo.get(&context.entry().package_id)
                    .await
                    .unwrap()
                    .is_none()
            );
            fs::remove_dir_all(root).unwrap();
        });
    }

    #[test]
    fn shortcut_checkpoints_preserve_durable_intent_and_block_generic_completion() {
        use turkuaz_installer_operation_journal::{
            ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity,
        };

        block_on(async {
            let (root, repo) = fixture();
            let mut context = start(Some(repo.clone())).await.unwrap();
            let object = |value: &str| format!("{}:{}", "1".repeat(16), value.repeat(32));
            let mut plan = ShortcutCreationPlan::new(
                ShortcutPlanIdentity {
                    artifact_sha256: "a".repeat(64),
                    manifest_sha256: "b".repeat(64),
                    trust_policy_sha256: "c".repeat(64),
                    user_sid_sha256: "d".repeat(64),
                    publication_root_id: object("1"),
                },
                vec![ShortcutIntent {
                    action_id: "launch".to_owned(),
                    name: "Turkuaz".to_owned(),
                    desktop: true,
                    executable_relative_path: "app.exe".to_owned(),
                    target_sha256: "e".repeat(64),
                    folder_object_id: object("2"),
                }],
            )
            .unwrap();
            assert!(
                context
                    .checkpoint_shortcuts_required(plan.clone())
                    .await
                    .is_err()
            );
            assert_eq!(context.entry().phase, InstallerOperationPhase::Started);
            context
                .checkpoint_required(InstallerOperationPhase::Applying)
                .await
                .unwrap();
            context
                .checkpoint_shortcuts_required(plan.clone())
                .await
                .unwrap();
            plan.begin_next().unwrap();
            context
                .checkpoint_shortcuts_required(plan.clone())
                .await
                .unwrap();
            let pending = plan.clone();
            let package = context.entry().package_id.clone();
            let operation_id = context.entry().operation_id;
            assert!(
                InstallerOperationContext::resume_shortcut_creation_required(
                    &package,
                    operation_id,
                    repo.clone(),
                )
                .await
                .is_err()
            );
            plan.confirm_next(ShortcutOutcome {
                object_id: object("3"),
                sha256: "f".repeat(64),
                size_bytes: 100,
            })
            .unwrap();

            let path = root.join("ci.journal.json");
            let saved = root.join("saved.json");
            fs::rename(&path, &saved).unwrap();
            fs::create_dir(&path).unwrap();
            assert!(
                context
                    .checkpoint_shortcuts_required(plan.clone())
                    .await
                    .is_err()
            );
            assert_eq!(context.entry().shortcut_plan.as_ref(), Some(&pending));
            fs::remove_dir(&path).unwrap();
            fs::rename(saved, &path).unwrap();
            context
                .checkpoint_shortcuts_required(plan.clone())
                .await
                .unwrap();
            assert!(context.complete_required().await.is_err());
            assert!(
                context
                    .checkpoint_shortcuts_required(pending)
                    .await
                    .is_err()
            );
            let durable = repo
                .get(&context.entry().package_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(durable.shortcut_plan.as_ref(), Some(&plan));
            assert_eq!(context.entry().shortcut_plan.as_ref(), Some(&plan));
            let before = fs::read(&path).unwrap();
            assert!(
                InstallerOperationContext::resume_shortcut_creation_required(
                    &package,
                    Uuid::new_v4(),
                    repo.clone(),
                )
                .await
                .is_err()
            );
            let mut resumed = InstallerOperationContext::resume_shortcut_creation_required(
                &package,
                operation_id,
                repo.clone(),
            )
            .await
            .unwrap();
            assert_eq!(resumed.entry().shortcut_plan.as_ref(), Some(&plan));
            assert_eq!(fs::read(&path).unwrap(), before);
            plan.confirm_receipt(b"receipt").unwrap();
            resumed.checkpoint_shortcuts_required(plan).await.unwrap();
            assert!(
                InstallerOperationContext::resume_shortcut_creation_required(
                    &package,
                    operation_id,
                    repo.clone(),
                )
                .await
                .is_err()
            );
            fs::remove_dir_all(root).unwrap();
        });
    }

    #[test]
    fn failed_checkpoint_preserves_previous_phase_and_completion_does_not_delete() {
        block_on(async {
            let (root, repo) = fixture();
            let mut context = start(Some(repo.clone())).await.unwrap();
            let path = root.join("ci.journal.json");
            let saved = root.join("saved.json");
            fs::rename(&path, &saved).unwrap();
            fs::create_dir(&path).unwrap();
            assert!(
                context
                    .checkpoint_required(InstallerOperationPhase::Applying)
                    .await
                    .is_err()
            );
            assert_eq!(context.entry().phase, InstallerOperationPhase::Started);
            assert!(context.complete_required().await.is_err());
            assert!(path.is_dir());
            fs::remove_dir(&path).unwrap();
            fs::rename(saved, path).unwrap();
            let saved = repo
                .get(&context.entry().package_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(saved.phase, InstallerOperationPhase::Started);
            fs::remove_dir_all(root).unwrap();
        });
    }
}
