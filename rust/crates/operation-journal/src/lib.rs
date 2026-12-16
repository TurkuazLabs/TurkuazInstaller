// Dosya Yolu: REPO_ROOT/rust/crates/operation-journal/src/lib.rs
// Amac: Install workflow recovery icin operation checkpointlerini kalici JSON journalda saklamak
// Modul - Rust Library
// Version: 0.4.19
// Aciklama: Bounded journal, Windows write-through replace ve Unix dizin sync
// Bagimli Oldugu Katman: Repo

use std::{
    error::Error,
    fmt, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio::{
    fs::{self, OpenOptions},
    io::{AsyncReadExt, AsyncWriteExt},
};
use turkuaz_installer_domain::{
    operation::{InstallerOperationPhase, InstallerOperationType},
    package_id::PackageId,
};
use uuid::Uuid;

mod protocol_reservation;
mod retention;
mod shortcut_maintenance;
mod shortcut_plan;
mod shortcut_removal;
pub use protocol_reservation::{
    ProtocolReservationIdentity, ProtocolReservationIntent, ProtocolReservationPlan,
    ProtocolReservationState,
};
pub use retention::{RetentionCleanupPlan, RetentionFile, RetentionIdentity};
pub use shortcut_maintenance::{
    MaintenanceEvidence, MaintenanceLinkState, MaintenanceStep, ShortcutMaintenancePlan,
    ShortcutMaintenanceRelease,
};
pub use shortcut_plan::{
    ShortcutCreationPlan, ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity,
};
pub use shortcut_removal::{
    PublicationRemovalEvidence, ScopedCleanupDirectory, ScopedCleanupEvidence, ScopedCleanupStep,
    ShortcutRemovalItem, ShortcutRemovalPlan, ShortcutRemovalStep, TwoPublicationRemovalScope,
};

const MAX_JOURNAL_BYTES: u64 = 1024 * 1024;
const JOURNAL_EXTENSION: &str = "json";
const MAXIMUM_JOURNAL_SCAN_ENTRIES: usize = 1024;

#[derive(Debug)]
pub enum JournalError {
    Io(io::Error),
    Json(serde_json::Error),
    InvalidEntry(&'static str),
}

impl fmt::Display for JournalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "Operation journal I/O failed: {error}"),
            Self::Json(error) => write!(formatter, "Operation journal JSON is invalid: {error}"),
            Self::InvalidEntry(message) => {
                write!(formatter, "Operation journal entry is invalid: {message}")
            }
        }
    }
}

impl Error for JournalError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::InvalidEntry(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct JsonOperationJournalRepositoryOptions {
    root_directory: PathBuf,
}

impl JsonOperationJournalRepositoryOptions {
    pub fn new(root_directory: impl AsRef<Path>) -> io::Result<Self> {
        let root_directory = root_directory.as_ref();
        if root_directory.as_os_str().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Operation journal root directory cannot be empty",
            ));
        }

        let absolute_directory = if root_directory.is_absolute() {
            root_directory.to_path_buf()
        } else {
            std::env::current_dir()?.join(root_directory)
        };
        let root_directory = match std::fs::canonicalize(&absolute_directory) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => absolute_directory,
            Err(error) => return Err(error),
        };

        Ok(Self { root_directory })
    }

    pub fn root_directory(&self) -> &Path {
        &self.root_directory
    }
}

#[derive(Debug, Clone)]
pub struct JournalEntry {
    pub operation_id: Uuid,
    pub package_id: PackageId,
    pub operation: InstallerOperationType,
    pub version: Option<String>,
    pub target_path: String,
    pub phase: InstallerOperationPhase,
    pub started_at_utc: OffsetDateTime,
    pub updated_at_utc: OffsetDateTime,
    pub failure: Option<String>,
    pub pending_prerequisite_id: Option<String>,
    pub retention_plan: Option<RetentionCleanupPlan>,
    pub shortcut_plan: Option<ShortcutCreationPlan>,
    pub shortcut_removal_plan: Option<ShortcutRemovalPlan>,
    pub shortcut_maintenance_plan: Option<ShortcutMaintenancePlan>,
}

#[derive(Debug, Clone)]
pub struct JsonOperationJournalRepository {
    options: JsonOperationJournalRepositoryOptions,
}

impl JsonOperationJournalRepository {
    pub fn new(options: JsonOperationJournalRepositoryOptions) -> Self {
        Self { options }
    }

    /// @dev-id TIZ-OP-JOURNAL-010
    /// @purpose Load a bounded package journal and reconstruct its typed recovery checkpoint.
    /// @reason Recovery must reject malformed or unbounded state before using it.
    /// @contract Returns None when no journal exists; rejects corrupt or mismatched package data.
    /// @depends Tokio filesystem and the Community domain operation types.
    pub async fn get(&self, package_id: &PackageId) -> Result<Option<JournalEntry>, JournalError> {
        let Some(document) = self.read_document(package_id).await? else {
            return Ok(None);
        };
        if document.protocol_reservation_plan.is_some() {
            return Err(JournalError::InvalidEntry(
                "protocol reservation requires dedicated recovery",
            ));
        }
        Ok(Some(document.into_entry()?))
    }

    async fn read_document(
        &self,
        package_id: &PackageId,
    ) -> Result<Option<JournalDocument>, JournalError> {
        let path = self.path_for(package_id);
        let file = match fs::File::open(&path).await {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(JournalError::Io(error)),
        };

        let file_length = file.metadata().await.map_err(JournalError::Io)?.len();
        if file_length > MAX_JOURNAL_BYTES {
            return Err(JournalError::InvalidEntry(
                "journal exceeds the 1 MiB limit",
            ));
        }

        let mut bytes = Vec::with_capacity(file_length as usize);
        file.take(MAX_JOURNAL_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(JournalError::Io)?;
        if bytes.len() as u64 > MAX_JOURNAL_BYTES {
            return Err(JournalError::InvalidEntry(
                "journal exceeds the 1 MiB limit",
            ));
        }

        let document: JournalDocument =
            serde_json::from_slice(&bytes).map_err(JournalError::Json)?;
        if document.package_id != package_id.as_str() {
            return Err(JournalError::InvalidEntry(
                "journal package ID does not match its file name",
            ));
        }
        Ok(Some(document))
    }

    /// @dev-id TIZ-OP-JOURNAL-012
    /// @purpose Enumerate and validate canonical package journals for conservative startup recovery.
    /// @reason An interrupted operation must be discoverable before the user selects a package.
    /// @contract Ignores temporary files, bounds entries, validates file types and package IDs, and returns entries sorted by package ID.
    /// @depends Bounded package journal reads and Tokio directory iteration.
    pub async fn list(&self) -> Result<Vec<JournalEntry>, JournalError> {
        let mut directory = match fs::read_dir(self.options.root_directory()).await {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(JournalError::Io(error)),
        };
        let mut package_ids = Vec::new();
        while let Some(file) = directory.next_entry().await.map_err(JournalError::Io)? {
            let path = file.path();
            let extension = path.extension().and_then(|value| value.to_str());
            if !extension.is_some_and(|value| value.eq_ignore_ascii_case(JOURNAL_EXTENSION)) {
                continue;
            }
            if extension != Some(JOURNAL_EXTENSION) {
                return Err(JournalError::InvalidEntry(
                    "journal file extension is not canonical",
                ));
            }
            if !file.file_type().await.map_err(JournalError::Io)?.is_file() {
                return Err(JournalError::InvalidEntry(
                    "journal entry must be a regular file",
                ));
            }
            let file_stem = path.file_stem().and_then(|value| value.to_str()).ok_or(
                JournalError::InvalidEntry("journal filename is not valid UTF-8"),
            )?;
            let package_id = PackageId::parse(file_stem).map_err(|_| {
                JournalError::InvalidEntry("journal filename has an invalid package ID")
            })?;
            if package_id.as_str() != file_stem {
                return Err(JournalError::InvalidEntry(
                    "journal filename package ID is not canonical",
                ));
            }
            if package_ids.len() >= MAXIMUM_JOURNAL_SCAN_ENTRIES {
                return Err(JournalError::InvalidEntry(
                    "journal scan exceeds the 1024-entry limit",
                ));
            }
            package_ids.push(package_id);
        }

        package_ids.sort();
        let mut entries = Vec::with_capacity(package_ids.len());
        for package_id in package_ids {
            if let Some(entry) = self.get(&package_id).await? {
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    /// @dev-id TIZ-OP-JOURNAL-011
    /// @purpose Persist a typed operation checkpoint for crash and reboot recovery.
    /// @reason Workflow progress must survive process termination and reboot.
    /// @contract Writes a same-directory temporary file, flushes it, then atomically replaces the package journal.
    /// @depends Tokio filesystem, JSON serialization, and unique temporary names.
    pub async fn save(&self, entry: &JournalEntry) -> Result<(), JournalError> {
        if entry.shortcut_plan.is_some()
            || entry.shortcut_removal_plan.is_some()
            || entry.shortcut_maintenance_plan.is_some()
            || entry.phase == InstallerOperationPhase::ApplyingIntegrations
            || self
                .get(&entry.package_id)
                .await?
                .is_some_and(|old| old.phase == InstallerOperationPhase::ApplyingIntegrations)
        {
            return Err(JournalError::InvalidEntry(
                "integration checkpoint requires a dedicated transaction writer",
            ));
        }
        if entry.retention_plan.is_some()
            || self
                .get(&entry.package_id)
                .await?
                .is_some_and(|old| old.operation == InstallerOperationType::RetentionCleanup)
        {
            return Err(JournalError::InvalidEntry(
                "use the dedicated retention checkpoint writer",
            ));
        }
        self.save_document(entry).await
    }

    /// @dev-id TIZ-RETENTION-PLAN-011
    /// Caller holds the package lock. No file disposition is performed here.
    pub async fn save_retention_checkpoint(
        &self,
        entry: &JournalEntry,
    ) -> Result<(), JournalError> {
        let plan = entry
            .retention_plan
            .as_ref()
            .ok_or(JournalError::InvalidEntry(
                "retention checkpoint requires a complete plan",
            ))?;
        validate_retention_entry(entry)?;
        validate_shortcut_entry(entry)?;
        validate_shortcut_removal_entry(entry)?;
        validate_shortcut_maintenance_entry(entry)?;
        match self.get(&entry.package_id).await? {
            None if entry.phase == InstallerOperationPhase::Started => {}
            Some(previous)
                if previous.operation == InstallerOperationType::RetentionCleanup
                    && previous.operation_id == entry.operation_id
                    && previous.version == entry.version
                    && previous.target_path == entry.target_path
                    && previous.started_at_utc == entry.started_at_utc
                    && entry.updated_at_utc >= previous.updated_at_utc
                    && previous
                        .retention_plan
                        .as_ref()
                        .is_some_and(|old| plan.follows(old))
                    && retention_phase_follows(&previous, entry) => {}
            _ => {
                return Err(JournalError::InvalidEntry(
                    "retention checkpoint conflicts with previous durable state",
                ));
            }
        }
        self.save_document(entry).await
    }

    /// Persist initial-install shortcut intent or exactly one progress step.
    /// Caller holds the package lock. No integration mutation is performed.
    /// The journal remains reserved even when all outcomes are recorded.
    pub async fn save_shortcut_checkpoint(&self, entry: &JournalEntry) -> Result<(), JournalError> {
        let plan = entry
            .shortcut_plan
            .as_ref()
            .ok_or(JournalError::InvalidEntry(
                "shortcut checkpoint requires a plan",
            ))?;
        validate_shortcut_entry(entry)?;
        let previous = self
            .get(&entry.package_id)
            .await?
            .ok_or(JournalError::InvalidEntry(
                "shortcut checkpoint requires an install journal",
            ))?;
        let same_identity = previous.operation == entry.operation
            && previous.operation_id == entry.operation_id
            && previous.version == entry.version
            && previous.target_path == entry.target_path
            && previous.started_at_utc == entry.started_at_utc
            && previous.updated_at_utc <= entry.updated_at_utc;
        let valid_transition = match (previous.phase, previous.shortcut_plan.as_ref()) {
            (InstallerOperationPhase::Applying, None) => {
                plan.outcomes().is_empty() && !plan.pending()
            }
            (InstallerOperationPhase::ApplyingIntegrations, Some(old)) => plan.follows(old),
            _ => false,
        };
        if !same_identity || !valid_transition {
            return Err(JournalError::InvalidEntry(
                "shortcut checkpoint conflicts with previous durable state",
            ));
        }
        self.save_document(entry).await
    }

    /// @dev-id TIZ-SHORTCUT-JOURNAL-FINISH-010
    /// Caller holds the package lock and has verified the installed state,
    /// signed release, receipt and live Windows guards. No shortcut is changed.
    /// Compare the entire durable snapshot; never clear a pending intent or
    /// an unconfirmed receipt, including a legacy plan without its digest.
    pub async fn finish_shortcut_checkpoint(
        &self,
        expected: &JournalEntry,
        receipt_bytes: &[u8],
    ) -> Result<(), JournalError> {
        validate_shortcut_entry(expected)?;
        let plan = expected
            .shortcut_plan
            .as_ref()
            .ok_or(JournalError::InvalidEntry("shortcut plan missing"))?;
        if !plan.is_complete() || plan.receipt_sha256().is_none() {
            return Err(JournalError::InvalidEntry(
                "shortcut receipt checkpoint is not complete",
            ));
        }
        plan.verify_receipt_bytes(receipt_bytes)?;
        let durable = self
            .get(&expected.package_id)
            .await?
            .ok_or(JournalError::InvalidEntry("shortcut checkpoint missing"))?;
        let expected_document = serde_json::to_vec(&JournalDocument::from_entry(expected))
            .map_err(JournalError::Json)?;
        let durable_document = serde_json::to_vec(&JournalDocument::from_entry(&durable))
            .map_err(JournalError::Json)?;
        if expected_document != durable_document {
            return Err(JournalError::InvalidEntry("shortcut checkpoint changed"));
        }
        fs::remove_file(self.path_for(&expected.package_id))
            .await
            .map_err(JournalError::Io)?;
        sync_directory(self.options.root_directory())
            .await
            .map_err(JournalError::Io)
    }

    /// @dev-id TIZ-SHORTCUT-REMOVE-JOURNAL-010
    /// A removal starts directly in the reserved integration phase, before
    /// the first irreversible mutation. Caller holds the package lock.
    pub async fn save_shortcut_removal_checkpoint(
        &self,
        entry: &JournalEntry,
    ) -> Result<(), JournalError> {
        validate_shortcut_removal_entry(entry)?;
        let plan = entry
            .shortcut_removal_plan
            .as_ref()
            .ok_or(JournalError::InvalidEntry("shortcut removal plan missing"))?;
        let permitted = match self.get(&entry.package_id).await? {
            None => plan.confirmed_steps() == 0 && !plan.pending(),
            Some(previous) => {
                previous.operation == entry.operation
                    && previous.phase == entry.phase
                    && previous.operation_id == entry.operation_id
                    && previous.version == entry.version
                    && previous.target_path == entry.target_path
                    && previous.started_at_utc == entry.started_at_utc
                    && previous.updated_at_utc <= entry.updated_at_utc
                    && previous
                        .shortcut_removal_plan
                        .as_ref()
                        .is_some_and(|old| plan.follows(old))
            }
        };
        if !permitted {
            return Err(JournalError::InvalidEntry(
                "shortcut removal checkpoint conflicts with durable state",
            ));
        }
        self.save_document(entry).await
    }

    /// Cancel only an untouched scoped reservation, after the caller
    /// independently verifies the live initial evidence under the package lock.
    /// This never cancels legacy removal, pending intent or confirmed steps.
    pub async fn cancel_unstarted_scoped_removal_checkpoint(
        &self,
        expected: &JournalEntry,
    ) -> Result<(), JournalError> {
        validate_shortcut_removal_entry(expected)?;
        if !expected.shortcut_removal_plan.as_ref().is_some_and(|plan| {
            plan.publication_scope().is_some() && plan.confirmed_steps() == 0 && !plan.pending()
        }) {
            return Err(JournalError::InvalidEntry(
                "only an unstarted scoped removal can be cancelled",
            ));
        }
        let durable = self
            .get(&expected.package_id)
            .await?
            .ok_or(JournalError::InvalidEntry(
                "shortcut removal journal missing",
            ))?;
        let expected_document = serde_json::to_vec(&JournalDocument::from_entry(expected))
            .map_err(JournalError::Json)?;
        let durable_document = serde_json::to_vec(&JournalDocument::from_entry(&durable))
            .map_err(JournalError::Json)?;
        if expected_document != durable_document {
            return Err(JournalError::InvalidEntry(
                "shortcut removal journal changed",
            ));
        }
        fs::remove_file(self.path_for(&expected.package_id))
            .await
            .map_err(JournalError::Io)?;
        sync_directory(self.options.root_directory())
            .await
            .map_err(JournalError::Io)
    }

    /// Caller holds the package lock and verifies all removal postconditions.
    /// Retire only the exact complete durable snapshot, never a pending step.
    pub async fn finish_shortcut_removal_checkpoint(
        &self,
        expected: &JournalEntry,
    ) -> Result<(), JournalError> {
        validate_shortcut_removal_entry(expected)?;
        if !expected
            .shortcut_removal_plan
            .as_ref()
            .is_some_and(ShortcutRemovalPlan::is_complete)
        {
            return Err(JournalError::InvalidEntry(
                "shortcut removal is not complete",
            ));
        }
        let durable = self
            .get(&expected.package_id)
            .await?
            .ok_or(JournalError::InvalidEntry(
                "shortcut removal journal missing",
            ))?;
        let expected_document = serde_json::to_vec(&JournalDocument::from_entry(expected))
            .map_err(JournalError::Json)?;
        let durable_document = serde_json::to_vec(&JournalDocument::from_entry(&durable))
            .map_err(JournalError::Json)?;
        if expected_document != durable_document {
            return Err(JournalError::InvalidEntry(
                "shortcut removal journal changed",
            ));
        }
        fs::remove_file(self.path_for(&expected.package_id))
            .await
            .map_err(JournalError::Io)?;
        sync_directory(self.options.root_directory())
            .await
            .map_err(JournalError::Io)
    }

    /// @dev-id TIZ-SHORTCUT-MAINTENANCE-JOURNAL-010
    /// Reserve the integration phase before any mutation. Caller holds
    /// the package lock and independently establishes ownership evidence.
    pub async fn save_shortcut_maintenance_checkpoint(
        &self,
        entry: &JournalEntry,
    ) -> Result<(), JournalError> {
        validate_shortcut_maintenance_entry(entry)?;
        let plan = entry
            .shortcut_maintenance_plan
            .as_ref()
            .ok_or(JournalError::InvalidEntry(
                "shortcut maintenance plan missing",
            ))?;
        let permitted = match self.get(&entry.package_id).await? {
            None => plan.confirmed_steps() == 0 && !plan.pending(),
            Some(previous) => {
                previous.operation == entry.operation
                    && previous.phase == entry.phase
                    && previous.operation_id == entry.operation_id
                    && previous.version == entry.version
                    && previous.target_path == entry.target_path
                    && previous.started_at_utc == entry.started_at_utc
                    && previous.updated_at_utc <= entry.updated_at_utc
                    && previous
                        .shortcut_maintenance_plan
                        .as_ref()
                        .is_some_and(|old| plan.follows(old))
            }
        };
        if !permitted {
            return Err(JournalError::InvalidEntry(
                "shortcut maintenance checkpoint conflicts with durable state",
            ));
        }
        self.save_document(entry).await
    }

    /// The caller must independently verify active payload, exact bound state
    /// and live links. Only a complete, unchanged snapshot can be retired.
    pub async fn finish_shortcut_maintenance_checkpoint(
        &self,
        expected: &JournalEntry,
        receipt_bytes: &[u8],
    ) -> Result<(), JournalError> {
        validate_shortcut_maintenance_entry(expected)?;
        let plan =
            expected
                .shortcut_maintenance_plan
                .as_ref()
                .ok_or(JournalError::InvalidEntry(
                    "shortcut maintenance plan missing",
                ))?;
        if !plan.is_complete() {
            return Err(JournalError::InvalidEntry(
                "shortcut maintenance is not complete",
            ));
        }
        plan.verify_replacement_receipt(receipt_bytes)?;
        let durable = self
            .get(&expected.package_id)
            .await?
            .ok_or(JournalError::InvalidEntry(
                "shortcut maintenance journal missing",
            ))?;
        let expected_document = serde_json::to_vec(&JournalDocument::from_entry(expected))
            .map_err(JournalError::Json)?;
        let durable_document = serde_json::to_vec(&JournalDocument::from_entry(&durable))
            .map_err(JournalError::Json)?;
        if expected_document != durable_document {
            return Err(JournalError::InvalidEntry(
                "shortcut maintenance journal changed",
            ));
        }
        fs::remove_file(self.path_for(&expected.package_id))
            .await
            .map_err(JournalError::Io)?;
        sync_directory(self.options.root_directory())
            .await
            .map_err(JournalError::Io)
    }

    /// @dev-id TI-PROTOCOL-JOURNAL-001
    /// Read the reserved snapshot, not authorization to resume. The caller
    /// must reconstruct signed identity and independently inspect live state.
    pub async fn get_protocol_reservation(
        &self,
        package_id: &PackageId,
    ) -> Result<Option<(JournalEntry, ProtocolReservationPlan)>, JournalError> {
        let Some(mut document) = self.read_document(package_id).await? else {
            return Ok(None);
        };
        let Some(plan) = document.protocol_reservation_plan.take() else {
            return Ok(None);
        };
        let entry = document.into_entry()?;
        validate_protocol_reservation(&entry, &plan)?;
        Ok(Some((entry, plan)))
    }

    /// @dev-id TI-PROTOCOL-JOURNAL-002
    /// Caller holds the package lock. Persist only an initial plan or one
    /// exact forward transition in the existing canonical package journal.
    /// No registry write or journal retirement is performed here.
    pub async fn save_protocol_reservation(
        &self,
        entry: &JournalEntry,
        plan: &ProtocolReservationPlan,
    ) -> Result<(), JournalError> {
        validate_protocol_reservation(entry, plan)?;
        let mut previous =
            self.read_document(&entry.package_id)
                .await?
                .ok_or(JournalError::InvalidEntry(
                    "protocol reservation requires an install journal",
                ))?;
        let old_plan = previous.protocol_reservation_plan.take();
        let old = previous.into_entry()?;
        let same_identity = old.operation == entry.operation
            && old.operation_id == entry.operation_id
            && old.package_id == entry.package_id
            && old.version == entry.version
            && old.target_path == entry.target_path
            && old.started_at_utc == entry.started_at_utc
            && old.updated_at_utc <= entry.updated_at_utc
            && old.failure.is_none()
            && old.pending_prerequisite_id.is_none()
            && old.retention_plan.is_none()
            && old.shortcut_plan.is_none()
            && old.shortcut_removal_plan.is_none()
            && old.shortcut_maintenance_plan.is_none();
        let valid_transition = match (old.phase, old_plan) {
            (InstallerOperationPhase::Applying, None) => {
                plan.state() == ProtocolReservationState::Planned
            }
            (InstallerOperationPhase::ApplyingIntegrations, Some(previous)) => {
                validate_protocol_reservation(&old, &previous)?;
                plan.follows(&previous)
            }
            _ => false,
        };
        if !same_identity || !valid_transition {
            return Err(JournalError::InvalidEntry(
                "protocol reservation conflicts with durable state",
            ));
        }
        let mut document = JournalDocument::from_entry(entry);
        document.protocol_reservation_plan = Some(plan.clone());
        self.write_document(&entry.package_id, &document).await
    }

    async fn save_document(&self, entry: &JournalEntry) -> Result<(), JournalError> {
        self.write_document(&entry.package_id, &JournalDocument::from_entry(entry))
            .await
    }

    async fn write_document(
        &self,
        package_id: &PackageId,
        document: &JournalDocument,
    ) -> Result<(), JournalError> {
        let bytes = serde_json::to_vec_pretty(document).map_err(JournalError::Json)?;
        if bytes.len() as u64 > MAX_JOURNAL_BYTES {
            return Err(JournalError::InvalidEntry(
                "journal exceeds the 1 MiB limit",
            ));
        }
        fs::create_dir_all(self.options.root_directory())
            .await
            .map_err(JournalError::Io)?;

        let path = self.path_for(package_id);
        let temporary_path = path.with_extension(format!("tmp-{}", Uuid::new_v4()));

        let write_result = async {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temporary_path)
                .await
                .map_err(JournalError::Io)?;
            file.write_all(&bytes).await.map_err(JournalError::Io)?;
            file.sync_all().await.map_err(JournalError::Io)?;
            drop(file);
            publish_checkpoint(&temporary_path, &path)
                .await
                .map_err(JournalError::Io)
        }
        .await;

        if write_result.is_err() {
            let _ = fs::remove_file(&temporary_path).await;
        }
        write_result
    }

    pub async fn delete(&self, package_id: &PackageId) -> Result<(), JournalError> {
        if let Some(entry) = self.get(package_id).await? {
            if entry.operation == InstallerOperationType::RetentionCleanup {
                return Err(JournalError::InvalidEntry(
                    "retention cleanup journal requires dedicated recovery",
                ));
            }
            if entry.phase == InstallerOperationPhase::ApplyingIntegrations {
                return Err(JournalError::InvalidEntry(
                    "integration checkpoint requires dedicated recovery",
                ));
            }
        }
        match fs::remove_file(self.path_for(package_id)).await {
            Ok(()) => sync_directory(self.options.root_directory())
                .await
                .map_err(JournalError::Io),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(JournalError::Io(error)),
        }
    }

    fn path_for(&self, package_id: &PackageId) -> PathBuf {
        self.options
            .root_directory()
            .join(format!("{}.{}", package_id.as_str(), JOURNAL_EXTENSION))
    }
}

// @dev-id TIZ-OP-JOURNAL-013
// The temporary file is already flushed and lives beside the destination.
// An error after rename can mean the new checkpoint is visible; callers must
// stop mutation rather than assume the previous phase is still on disk.
async fn publish_checkpoint(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };

        let source: Vec<u16> = source
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let destination: Vec<u16> = destination
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        tokio::task::spawn_blocking(move || {
            // Both buffers are NUL-terminated and valid for the call.
            let succeeded = unsafe {
                MoveFileExW(
                    source.as_ptr(),
                    destination.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if succeeded == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        })
        .await
        .map_err(io::Error::other)?
    }
    #[cfg(not(windows))]
    {
        fs::rename(source, destination).await?;
        let parent = destination
            .parent()
            .ok_or_else(|| io::Error::other("Journal path has no parent directory"))?;
        sync_directory(parent).await
    }
}

async fn sync_directory(directory: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(directory).await?.sync_all().await
    }
    #[cfg(not(unix))]
    {
        // Windows publication uses MOVEFILE_WRITE_THROUGH. Directory deletion
        // durability and newly-created ancestor metadata are not guaranteed.
        let _ = directory;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JournalDocument {
    operation_id: Uuid,
    package_id: String,
    operation: i32,
    version: Option<String>,
    target_path: String,
    phase: i32,
    #[serde(with = "time::serde::rfc3339")]
    started_at_utc: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    updated_at_utc: OffsetDateTime,
    failure: Option<String>,
    pending_prerequisite_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retention_plan: Option<RetentionCleanupPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shortcut_plan: Option<ShortcutCreationPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shortcut_removal_plan: Option<ShortcutRemovalPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shortcut_maintenance_plan: Option<ShortcutMaintenancePlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protocol_reservation_plan: Option<ProtocolReservationPlan>,
}

impl JournalDocument {
    fn from_entry(entry: &JournalEntry) -> Self {
        Self {
            operation_id: entry.operation_id,
            package_id: entry.package_id.to_string(),
            operation: entry.operation as i32,
            version: entry.version.clone(),
            target_path: entry.target_path.clone(),
            phase: entry.phase as i32,
            started_at_utc: entry.started_at_utc,
            updated_at_utc: entry.updated_at_utc,
            failure: entry.failure.clone(),
            pending_prerequisite_id: entry.pending_prerequisite_id.clone(),
            retention_plan: entry.retention_plan.clone(),
            shortcut_plan: entry.shortcut_plan.clone(),
            shortcut_removal_plan: entry.shortcut_removal_plan.clone(),
            shortcut_maintenance_plan: entry.shortcut_maintenance_plan.clone(),
            protocol_reservation_plan: None,
        }
    }

    fn into_entry(self) -> Result<JournalEntry, JournalError> {
        if self.protocol_reservation_plan.is_some() {
            return Err(JournalError::InvalidEntry(
                "protocol reservation requires dedicated recovery",
            ));
        }
        let entry = JournalEntry {
            operation_id: self.operation_id,
            package_id: PackageId::parse(&self.package_id)
                .map_err(|_| JournalError::InvalidEntry("package ID is invalid"))?,
            operation: operation_from_number(self.operation)?,
            version: self.version,
            target_path: self.target_path,
            phase: phase_from_number(self.phase)?,
            started_at_utc: self.started_at_utc,
            updated_at_utc: self.updated_at_utc,
            failure: self.failure,
            pending_prerequisite_id: self.pending_prerequisite_id,
            retention_plan: self.retention_plan,
            shortcut_plan: self.shortcut_plan,
            shortcut_removal_plan: self.shortcut_removal_plan,
            shortcut_maintenance_plan: self.shortcut_maintenance_plan,
        };
        validate_retention_entry(&entry)?;
        validate_shortcut_entry(&entry)?;
        validate_shortcut_removal_entry(&entry)?;
        validate_shortcut_maintenance_entry(&entry)?;
        Ok(entry)
    }
}

fn validate_protocol_reservation(
    entry: &JournalEntry,
    plan: &ProtocolReservationPlan,
) -> Result<(), JournalError> {
    plan.validate()?;
    let identity = plan.identity();
    if entry.operation != InstallerOperationType::Install
        || entry.phase != InstallerOperationPhase::ApplyingIntegrations
        || entry.operation_id != identity.operation_id
        || entry.package_id.as_str() != identity.package_id
        || entry.version.as_deref() != Some(identity.version.as_str())
        || entry.target_path.trim().is_empty()
        || entry.failure.is_some()
        || entry.pending_prerequisite_id.is_some()
        || entry.retention_plan.is_some()
        || entry.shortcut_plan.is_some()
        || entry.shortcut_removal_plan.is_some()
        || entry.shortcut_maintenance_plan.is_some()
    {
        return Err(JournalError::InvalidEntry(
            "invalid protocol reservation journal identity",
        ));
    }
    Ok(())
}

fn validate_shortcut_entry(entry: &JournalEntry) -> Result<(), JournalError> {
    if let Some(plan) = &entry.shortcut_plan {
        if entry.operation != InstallerOperationType::Install
            || entry.phase != InstallerOperationPhase::ApplyingIntegrations
            || entry.shortcut_removal_plan.is_some()
            || entry.shortcut_maintenance_plan.is_some()
            || entry.operation_id.is_nil()
            || entry.target_path.trim().is_empty()
            || entry.retention_plan.is_some()
            || entry.pending_prerequisite_id.is_some()
            || entry.failure.is_some()
            || entry.version.as_deref().is_none_or(|value| {
                turkuaz_installer_domain::semantic_version::SemanticVersion::parse(value).is_err()
            })
        {
            return Err(JournalError::InvalidEntry(
                "invalid shortcut journal identity",
            ));
        }
        plan.validate()?;
    }
    Ok(())
}

fn validate_shortcut_removal_entry(entry: &JournalEntry) -> Result<(), JournalError> {
    if let Some(plan) = &entry.shortcut_removal_plan {
        if entry.operation != InstallerOperationType::Uninstall
            || entry.phase != InstallerOperationPhase::ApplyingIntegrations
            || entry.operation_id.is_nil()
            || entry.target_path.trim().is_empty()
            || entry.retention_plan.is_some()
            || entry.shortcut_plan.is_some()
            || entry.shortcut_maintenance_plan.is_some()
            || entry.pending_prerequisite_id.is_some()
            || entry.failure.is_some()
            || entry.version.as_deref().is_none_or(|value| {
                turkuaz_installer_domain::semantic_version::SemanticVersion::parse(value).is_err()
            })
        {
            return Err(JournalError::InvalidEntry(
                "invalid shortcut removal journal identity",
            ));
        }
        plan.validate()?;
        if plan.publication_scope().is_some_and(|scope| {
            entry.version.as_deref() != Some(scope.current.release.version.as_str())
        }) {
            return Err(JournalError::InvalidEntry(
                "publication scope version differs from journal",
            ));
        }
    }
    Ok(())
}

fn validate_shortcut_maintenance_entry(entry: &JournalEntry) -> Result<(), JournalError> {
    if let Some(plan) = &entry.shortcut_maintenance_plan {
        let operation = if plan.is_repair() {
            InstallerOperationType::Repair
        } else {
            InstallerOperationType::Update
        };
        if entry.operation != operation
            || entry.phase != InstallerOperationPhase::ApplyingIntegrations
            || entry.operation_id.is_nil()
            || entry.target_path.trim().is_empty()
            || entry.version.as_deref() != Some(plan.desired_version())
            || entry.retention_plan.is_some()
            || entry.shortcut_plan.is_some()
            || entry.shortcut_removal_plan.is_some()
            || entry.failure.is_some()
            || entry.pending_prerequisite_id.is_some()
        {
            return Err(JournalError::InvalidEntry(
                "invalid shortcut maintenance journal identity",
            ));
        }
        plan.validate()?;
    }
    Ok(())
}

fn validate_retention_entry(entry: &JournalEntry) -> Result<(), JournalError> {
    if let Some(plan) = &entry.retention_plan {
        if entry.operation != InstallerOperationType::RetentionCleanup
            || entry.operation_id.is_nil()
            || entry.target_path.trim().is_empty()
            || entry.pending_prerequisite_id.is_some()
            || entry.version.as_deref().is_none_or(|value| {
                turkuaz_installer_domain::semantic_version::SemanticVersion::parse(value).is_err()
            })
        {
            return Err(JournalError::InvalidEntry(
                "invalid retention journal identity",
            ));
        }
        plan.validate_phase(entry.phase)?;
    }
    Ok(())
}

fn retention_phase_follows(previous: &JournalEntry, next: &JournalEntry) -> bool {
    use InstallerOperationPhase::{Applying, Completed, Failed, Started};
    match (previous.phase, next.phase) {
        (Started, Started | Applying | Failed)
        | (Applying, Completed | Failed)
        | (Failed, Failed)
        | (Completed, Completed) => previous.retention_plan == next.retention_plan,
        (Applying, Applying) => true,
        _ => false,
    }
}

fn operation_from_number(value: i32) -> Result<InstallerOperationType, JournalError> {
    match value {
        0 => Ok(InstallerOperationType::Install),
        1 => Ok(InstallerOperationType::Update),
        2 => Ok(InstallerOperationType::Repair),
        3 => Ok(InstallerOperationType::Rollback),
        4 => Ok(InstallerOperationType::Uninstall),
        5 => Ok(InstallerOperationType::RetentionCleanup),
        _ => Err(JournalError::InvalidEntry("operation value is unknown")),
    }
}

fn phase_from_number(value: i32) -> Result<InstallerOperationPhase, JournalError> {
    match value {
        0 => Ok(InstallerOperationPhase::Started),
        1 => Ok(InstallerOperationPhase::ValidatingPrerequisites),
        2 => Ok(InstallerOperationPhase::Downloading),
        3 => Ok(InstallerOperationPhase::Verifying),
        4 => Ok(InstallerOperationPhase::Staging),
        5 => Ok(InstallerOperationPhase::Applying),
        6 => Ok(InstallerOperationPhase::SavingState),
        7 => Ok(InstallerOperationPhase::RemovingState),
        8 => Ok(InstallerOperationPhase::Completed),
        9 => Ok(InstallerOperationPhase::Cancelled),
        10 => Ok(InstallerOperationPhase::Failed),
        11 => Ok(InstallerOperationPhase::AwaitingReboot),
        12 => Ok(InstallerOperationPhase::RebootResumeArmed),
        13 => Ok(InstallerOperationPhase::ApplyingIntegrations),
        _ => Err(JournalError::InvalidEntry("phase value is unknown")),
    }
}

#[cfg(test)]
mod tests {
    use std::{future::Future, path::PathBuf};

    use super::*;

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("current-thread runtime should build")
            .block_on(future)
    }

    fn temporary_directory() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "turkuaz-operation-journal-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&path).expect("test directory should be created");
        path
    }

    fn sample_entry(package_id: &str) -> JournalEntry {
        let now = OffsetDateTime::now_utc();
        JournalEntry {
            operation_id: uuid::Uuid::new_v4(),
            package_id: PackageId::parse(package_id).expect("package ID should be valid"),
            operation: InstallerOperationType::Install,
            version: Some("1.0.0".to_owned()),
            target_path: "C:\\Turkuaz\\Example".to_owned(),
            phase: InstallerOperationPhase::Started,
            started_at_utc: now,
            updated_at_utc: now,
            failure: None,
            pending_prerequisite_id: None,
            retention_plan: None,
            shortcut_plan: None,
            shortcut_removal_plan: None,
            shortcut_maintenance_plan: None,
        }
    }

    // @dev-id TI-PROTOCOL-JOURNAL-TEST-001
    #[test]
    fn protocol_reservation_persists_and_blocks_legacy_writers() {
        let root = temporary_directory();
        let reopen = || {
            JsonOperationJournalRepository::new(
                JsonOperationJournalRepositoryOptions::new(&root).unwrap(),
            )
        };
        block_on(async {
            let mut entry = sample_entry("ci.protocol");
            entry.phase = InstallerOperationPhase::Applying;
            reopen().save(&entry).await.unwrap();
            let ordinary = entry.clone();
            entry.phase = InstallerOperationPhase::ApplyingIntegrations;
            let mut plan = ProtocolReservationPlan::new(
                ProtocolReservationIdentity {
                    package_id: entry.package_id.to_string(),
                    version: entry.version.clone().unwrap(),
                    operation_id: entry.operation_id,
                    artifact_sha256: "a".repeat(64),
                    manifest_sha256: "b".repeat(64),
                    trust_policy_sha256: "c".repeat(64),
                    user_sid_sha256: "d".repeat(64),
                    publication_root_id: format!("{}:{}", "1".repeat(16), "2".repeat(32)),
                },
                ProtocolReservationIntent {
                    scheme: "tz-example".to_owned(),
                    executable_relative_path: "bin/app.exe".to_owned(),
                    target_sha256: "e".repeat(64),
                    target_size_bytes: 100,
                    reservation_marker: "f".repeat(64),
                },
            )
            .unwrap();
            let initial = plan.clone();
            let path = root.join("ci.protocol.json");
            let original = std::fs::read(&path).unwrap();
            plan.begin().unwrap();
            assert!(
                reopen()
                    .save_protocol_reservation(&entry, &plan)
                    .await
                    .is_err()
            );
            assert_eq!(std::fs::read(&path).unwrap(), original);
            reopen()
                .save_protocol_reservation(&entry, &initial)
                .await
                .unwrap();
            let planned = std::fs::read(&path).unwrap();
            assert!(reopen().get(&entry.package_id).await.is_err());
            assert!(reopen().list().await.is_err());
            assert!(reopen().save(&ordinary).await.is_err());
            assert!(reopen().delete(&entry.package_id).await.is_err());
            assert_eq!(std::fs::read(&path).unwrap(), planned);
            reopen()
                .save_protocol_reservation(&entry, &plan)
                .await
                .unwrap();
            let (stored, pending) = reopen()
                .get_protocol_reservation(&entry.package_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.operation_id, entry.operation_id);
            assert_eq!(pending, plan);
            assert_eq!(pending.state(), ProtocolReservationState::Pending);
            let marker = plan.intent().reservation_marker.clone();
            plan.confirm(&marker).unwrap();
            reopen()
                .save_protocol_reservation(&stored, &plan)
                .await
                .unwrap();
            let confirmed = std::fs::read(&path).unwrap();
            assert!(
                reopen()
                    .save_protocol_reservation(&stored, &pending)
                    .await
                    .is_err()
            );
            let mut changed = stored.clone();
            changed.target_path.push_str("-other");
            assert!(
                reopen()
                    .save_protocol_reservation(&changed, &plan)
                    .await
                    .is_err()
            );
            assert!(reopen().delete(&entry.package_id).await.is_err());
            assert_eq!(std::fs::read(&path).unwrap(), confirmed);
            let (_, final_plan) = reopen()
                .get_protocol_reservation(&entry.package_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(final_plan.state(), ProtocolReservationState::Confirmed);
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn maintenance_journal_reserves_exact_progress_and_receipt() {
        use sha2::{Digest, Sha256};

        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root).unwrap(),
        );
        block_on(async {
            let mut entry = sample_entry("qa.maintenance");
            let mut plan = shortcut_maintenance::tests::plan();
            entry.operation = InstallerOperationType::Update;
            entry.version = Some(plan.desired_version().to_owned());
            entry.phase = InstallerOperationPhase::ApplyingIntegrations;
            entry.shortcut_maintenance_plan = Some(plan.clone());
            let original = entry.clone();
            let mut wrong_operation = entry.clone();
            wrong_operation.operation = InstallerOperationType::Repair;
            assert!(
                repository
                    .save_shortcut_maintenance_checkpoint(&wrong_operation)
                    .await
                    .is_err()
            );
            repository
                .save_shortcut_maintenance_checkpoint(&entry)
                .await
                .unwrap();
            assert!(repository.save(&entry).await.is_err());
            assert!(repository.delete(&entry.package_id).await.is_err());
            let bytes = b"replacement receipt";
            let object = |id: &str| format!("{}:{}", "1".repeat(16), id.repeat(32));
            while !plan.is_complete() {
                let step = plan.next_step().unwrap();
                if step == MaintenanceStep::ReplaceReceipt {
                    plan.begin_receipt_replacement(bytes).unwrap();
                } else {
                    assert_eq!(plan.begin_next().unwrap(), step);
                }
                let pending = plan.clone();
                let evidence = match step {
                    MaintenanceStep::PublishInactivePayload => {
                        MaintenanceEvidence::PublicationRoot(object("5"))
                    }
                    MaintenanceStep::PublishNewLink(_) => {
                        MaintenanceEvidence::Link(ShortcutOutcome {
                            object_id: object("6"),
                            sha256: "a".repeat(64),
                            size_bytes: 100,
                        })
                    }
                    MaintenanceStep::ReplaceReceipt => {
                        MaintenanceEvidence::ReceiptDigest(format!("{:x}", Sha256::digest(bytes)))
                    }
                    _ => MaintenanceEvidence::VerifiedPostcondition,
                };
                plan.confirm_next(evidence).unwrap();
                entry.shortcut_maintenance_plan = Some(plan.clone());
                // A result cannot skip the preceding durable intent.
                assert!(
                    repository
                        .save_shortcut_maintenance_checkpoint(&entry)
                        .await
                        .is_err()
                );
                entry.shortcut_maintenance_plan = Some(pending);
                repository
                    .save_shortcut_maintenance_checkpoint(&entry)
                    .await
                    .unwrap();
                entry.shortcut_maintenance_plan = Some(plan.clone());
                repository
                    .save_shortcut_maintenance_checkpoint(&entry)
                    .await
                    .unwrap();
            }
            assert!(
                repository
                    .save_shortcut_maintenance_checkpoint(&original)
                    .await
                    .is_err()
            );
            assert!(
                repository
                    .finish_shortcut_maintenance_checkpoint(&entry, b"changed")
                    .await
                    .is_err()
            );
            let mut stale = entry.clone();
            stale.operation_id = Uuid::new_v4();
            assert!(
                repository
                    .finish_shortcut_maintenance_checkpoint(&stale, bytes)
                    .await
                    .is_err()
            );
            repository
                .finish_shortcut_maintenance_checkpoint(&entry, bytes)
                .await
                .unwrap();
            assert!(repository.get(&entry.package_id).await.unwrap().is_none());
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn list_returns_canonical_journals_in_package_order_and_ignores_temporary_files() {
        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root)
                .expect("journal options should be valid"),
        );

        let entries = block_on(async {
            repository
                .save(&sample_entry("z.example"))
                .await
                .expect("first journal should save");
            repository
                .save(&sample_entry("a.example"))
                .await
                .expect("second journal should save");
            std::fs::write(root.join("a.example.tmp-leftover"), b"partial")
                .expect("temporary file should be written");
            repository
                .list()
                .await
                .expect("journal scan should succeed")
        });

        let package_ids = entries
            .iter()
            .map(|entry| entry.package_id.to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            package_ids,
            vec!["a.example".to_owned(), "z.example".to_owned()]
        );
        std::fs::remove_dir_all(root).expect("test directory should be removed");
    }

    #[test]
    fn retention_checkpoint_preserves_pending_intent_and_rejects_skipped_progress() {
        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root).unwrap(),
        );
        block_on(async {
            let mut entry = sample_entry("ci.cleanup-plan");
            entry.operation = InstallerOperationType::RetentionCleanup;
            let files = vec![RetentionFile {
                path: "bin/app.exe".to_owned(),
                size_bytes: 42,
                sha256: "d".repeat(64),
                windows_file_identity: Some(format!("{}:{}", "1".repeat(16), "2".repeat(32))),
            }];
            let inventory_sha256 = RetentionCleanupPlan::inventory_sha256(&files).unwrap();
            entry.retention_plan = Some(
                RetentionCleanupPlan::new(
                    RetentionIdentity {
                        directory_key: "1.0.0".to_owned(),
                        windows_root_identity: Some(format!(
                            "{}:{}",
                            "1".repeat(16),
                            "4".repeat(32)
                        )),
                        active_key: "2.0.0".to_owned(),
                        windows_active_identity: Some(format!(
                            "{}:{}",
                            "1".repeat(16),
                            "6".repeat(32)
                        )),
                        rollback_key: Some("1.5.0".to_owned()),
                        windows_rollback_identity: Some(format!(
                            "{}:{}",
                            "1".repeat(16),
                            "7".repeat(32)
                        )),
                        artifact_sha256: "a".repeat(64),
                        trust_policy_sha256: "b".repeat(64),
                        inventory_sha256,
                    },
                    files,
                )
                .unwrap(),
            );
            repository.save_retention_checkpoint(&entry).await.unwrap();
            let path = root.join("ci.cleanup-plan.json");
            let original = std::fs::read(&path).unwrap();
            let mut changed: serde_json::Value = serde_json::from_slice(&original).unwrap();
            changed["RetentionPlan"]["Files"][0]["SizeBytes"] = serde_json::json!(43);
            std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
            assert!(matches!(
                repository.get(&entry.package_id).await,
                Err(JournalError::InvalidEntry(
                    "retention inventory digest does not match its file list"
                ))
            ));
            assert!(repository.save_retention_checkpoint(&entry).await.is_err());
            assert!(repository.delete(&entry.package_id).await.is_err());
            std::fs::write(&path, original).unwrap();
            let unrelated = sample_entry("ci.cleanup-plan");
            assert!(repository.save(&unrelated).await.is_err());
            assert!(repository.delete(&entry.package_id).await.is_err());
            entry.phase = InstallerOperationPhase::Applying;
            repository.save_retention_checkpoint(&entry).await.unwrap();
            let mut skipped = entry.clone();
            skipped
                .retention_plan
                .as_mut()
                .unwrap()
                .begin_next()
                .unwrap();
            skipped
                .retention_plan
                .as_mut()
                .unwrap()
                .confirm_next()
                .unwrap();
            assert!(
                repository
                    .save_retention_checkpoint(&skipped)
                    .await
                    .is_err()
            );
            entry.retention_plan.as_mut().unwrap().begin_next().unwrap();
            repository.save_retention_checkpoint(&entry).await.unwrap();
            let mut recovered = repository.get(&entry.package_id).await.unwrap().unwrap();
            assert!(
                recovered
                    .retention_plan
                    .as_ref()
                    .unwrap()
                    .disposition_pending()
            );
            recovered.phase = InstallerOperationPhase::Completed;
            assert!(
                repository
                    .save_retention_checkpoint(&recovered)
                    .await
                    .is_err()
            );
            recovered.phase = InstallerOperationPhase::Applying;
            recovered
                .retention_plan
                .as_mut()
                .unwrap()
                .confirm_next()
                .unwrap();
            repository
                .save_retention_checkpoint(&recovered)
                .await
                .unwrap();
            recovered.phase = InstallerOperationPhase::Completed;
            repository
                .save_retention_checkpoint(&recovered)
                .await
                .unwrap();
            assert!(repository.save_retention_checkpoint(&entry).await.is_err());
            let stored = repository.get(&entry.package_id).await.unwrap().unwrap();
            assert_eq!(stored.phase, InstallerOperationPhase::Completed);
            assert_eq!(stored.retention_plan.unwrap().confirmed_prefix(), 1);
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shortcut_checkpoint_roundtrip_preserves_pending_intent() {
        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root).unwrap(),
        );
        block_on(async {
            let mut entry = sample_entry("ci.shortcut-plan");
            entry.phase = InstallerOperationPhase::Applying;
            repository.save(&entry).await.unwrap();
            entry.phase = InstallerOperationPhase::ApplyingIntegrations;
            entry.shortcut_plan = Some(shortcut_plan::tests::fixture());
            repository.save_shortcut_checkpoint(&entry).await.unwrap();
            entry.shortcut_plan.as_mut().unwrap().begin_next().unwrap();
            repository.save_shortcut_checkpoint(&entry).await.unwrap();
            let mut stored = repository.get(&entry.package_id).await.unwrap().unwrap();
            assert!(stored.shortcut_plan.as_ref().unwrap().pending());
            let outcome = ShortcutOutcome {
                object_id: format!("{}:{}", "1".repeat(16), "3".repeat(32)),
                sha256: "f".repeat(64),
                size_bytes: 100,
            };
            stored
                .shortcut_plan
                .as_mut()
                .unwrap()
                .confirm_next(outcome)
                .unwrap();
            repository.save_shortcut_checkpoint(&stored).await.unwrap();
            assert!(repository.save_shortcut_checkpoint(&entry).await.is_err());
            assert!(repository.delete(&stored.package_id).await.is_err());
            assert!(
                repository
                    .finish_shortcut_checkpoint(&stored, b"receipt")
                    .await
                    .is_err()
            );
            let unconfirmed = stored.clone();
            stored
                .shortcut_plan
                .as_mut()
                .unwrap()
                .confirm_receipt(b"receipt")
                .unwrap();
            repository.save_shortcut_checkpoint(&stored).await.unwrap();
            assert!(
                repository
                    .finish_shortcut_checkpoint(&unconfirmed, b"receipt")
                    .await
                    .is_err()
            );
            let mut different = stored.clone();
            different.operation_id = Uuid::new_v4();
            assert!(
                repository
                    .finish_shortcut_checkpoint(&different, b"receipt")
                    .await
                    .is_err()
            );
            assert!(
                repository
                    .finish_shortcut_checkpoint(&stored, b"changed")
                    .await
                    .is_err()
            );
            assert!(repository.delete(&stored.package_id).await.is_err());
            assert!(repository.get(&stored.package_id).await.unwrap().is_some());
            repository
                .finish_shortcut_checkpoint(&stored, b"receipt")
                .await
                .unwrap();
            assert!(repository.get(&stored.package_id).await.unwrap().is_none());
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scoped_removal_evidence_round_trips_in_reserved_journal() {
        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root).unwrap(),
        );
        block_on(async {
            let mut entry = sample_entry("ci.scoped-removal");
            entry.operation = InstallerOperationType::Uninstall;
            entry.phase = InstallerOperationPhase::ApplyingIntegrations;
            entry.shortcut_removal_plan = Some(shortcut_removal::tests::scoped_fixture());
            repository
                .save_shortcut_removal_checkpoint(&entry)
                .await
                .unwrap();
            let stored = repository.get(&entry.package_id).await.unwrap().unwrap();
            assert_eq!(stored.shortcut_removal_plan, entry.shortcut_removal_plan);
            let mut changed = entry.clone();
            changed.shortcut_removal_plan = Some(shortcut_removal::tests::fixture());
            assert!(
                repository
                    .save_shortcut_removal_checkpoint(&changed)
                    .await
                    .is_err()
            );
            changed = entry.clone();
            changed.version = Some("2.0.0".to_owned());
            assert!(
                repository
                    .save_shortcut_removal_checkpoint(&changed)
                    .await
                    .is_err()
            );
            assert!(repository.delete(&entry.package_id).await.is_err());
            let mut stale = stored.clone();
            stale.operation_id = Uuid::new_v4();
            assert!(
                repository
                    .cancel_unstarted_scoped_removal_checkpoint(&stale)
                    .await
                    .is_err()
            );
            assert!(
                repository
                    .cancel_unstarted_scoped_removal_checkpoint(&changed)
                    .await
                    .is_err()
            );
            repository
                .cancel_unstarted_scoped_removal_checkpoint(&stored)
                .await
                .unwrap();
            assert!(repository.get(&entry.package_id).await.unwrap().is_none());
            assert!(
                repository
                    .cancel_unstarted_scoped_removal_checkpoint(&stored)
                    .await
                    .is_err()
            );
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scoped_payload_checkpoint_survives_reload_and_rejects_skipped_intent() {
        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root).unwrap(),
        );
        block_on(async {
            let mut entry = sample_entry("ci.scoped-payload");
            entry.operation = InstallerOperationType::Uninstall;
            entry.phase = InstallerOperationPhase::ApplyingIntegrations;
            let mut plan = shortcut_removal::tests::scoped_fixture();
            entry.shortcut_removal_plan = Some(plan.clone());
            repository
                .save_shortcut_removal_checkpoint(&entry)
                .await
                .unwrap();
            for advance in [
                ShortcutRemovalPlan::begin_scoped_link,
                ShortcutRemovalPlan::confirm_scoped_link,
                ShortcutRemovalPlan::begin_scoped_quarantine,
                ShortcutRemovalPlan::confirm_scoped_quarantine,
                ShortcutRemovalPlan::begin_scoped_state_removal,
                ShortcutRemovalPlan::confirm_scoped_state_removal,
            ] {
                advance(&mut plan).unwrap();
                entry.shortcut_removal_plan = Some(plan.clone());
                repository
                    .save_shortcut_removal_checkpoint(&entry)
                    .await
                    .unwrap();
            }
            let initial = entry.clone();
            plan.begin_scoped_payload_file().unwrap();
            let mut skipped = entry.clone();
            let mut confirmed = plan.clone();
            confirmed.confirm_scoped_payload_file().unwrap();
            skipped.shortcut_removal_plan = Some(confirmed.clone());
            assert!(
                repository
                    .save_shortcut_removal_checkpoint(&skipped)
                    .await
                    .is_err()
            );
            entry.shortcut_removal_plan = Some(plan);
            repository
                .save_shortcut_removal_checkpoint(&entry)
                .await
                .unwrap();
            let stored = repository.get(&entry.package_id).await.unwrap().unwrap();
            assert!(
                stored
                    .shortcut_removal_plan
                    .as_ref()
                    .unwrap()
                    .scoped_payload_pending()
            );
            repository
                .save_shortcut_removal_checkpoint(&skipped)
                .await
                .unwrap();
            assert!(
                repository
                    .save_shortcut_removal_checkpoint(&initial)
                    .await
                    .is_err()
            );
            assert_eq!(
                repository
                    .get(&entry.package_id)
                    .await
                    .unwrap()
                    .unwrap()
                    .shortcut_removal_plan,
                Some(confirmed)
            );
            assert!(
                repository
                    .finish_shortcut_removal_checkpoint(&skipped)
                    .await
                    .is_err()
            );
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shortcut_removal_journal_reserves_progress_and_rejects_legacy_writers() {
        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root).unwrap(),
        );
        block_on(async {
            let mut entry = sample_entry("ci.shortcut-removal");
            entry.operation = InstallerOperationType::Uninstall;
            entry.phase = InstallerOperationPhase::ApplyingIntegrations;
            entry.shortcut_removal_plan = Some(shortcut_removal::tests::fixture());
            repository
                .save_shortcut_removal_checkpoint(&entry)
                .await
                .unwrap();
            assert!(repository.save(&entry).await.is_err());
            assert!(repository.delete(&entry.package_id).await.is_err());
            let initial = entry.clone();
            let plan = entry.shortcut_removal_plan.as_mut().unwrap();
            plan.begin_next().unwrap();
            repository
                .save_shortcut_removal_checkpoint(&entry)
                .await
                .unwrap();
            let mut stored = repository.get(&entry.package_id).await.unwrap().unwrap();
            assert!(stored.shortcut_removal_plan.as_ref().unwrap().pending());
            assert!(
                repository
                    .save_shortcut_removal_checkpoint(&initial)
                    .await
                    .is_err()
            );
            stored
                .shortcut_removal_plan
                .as_mut()
                .unwrap()
                .confirm_next()
                .unwrap();
            repository
                .save_shortcut_removal_checkpoint(&stored)
                .await
                .unwrap();
            let mut stale = stored.clone();
            stale.operation_id = Uuid::new_v4();
            assert!(
                repository
                    .save_shortcut_removal_checkpoint(&stale)
                    .await
                    .is_err()
            );
            assert!(repository.delete(&entry.package_id).await.is_err());
            assert!(
                repository
                    .finish_shortcut_removal_checkpoint(&stored)
                    .await
                    .is_err()
            );
            while !stored.shortcut_removal_plan.as_ref().unwrap().is_complete() {
                stored
                    .shortcut_removal_plan
                    .as_mut()
                    .unwrap()
                    .begin_next()
                    .unwrap();
                repository
                    .save_shortcut_removal_checkpoint(&stored)
                    .await
                    .unwrap();
                stored
                    .shortcut_removal_plan
                    .as_mut()
                    .unwrap()
                    .confirm_next()
                    .unwrap();
                repository
                    .save_shortcut_removal_checkpoint(&stored)
                    .await
                    .unwrap();
            }
            let mut stale = stored.clone();
            stale.operation_id = Uuid::new_v4();
            assert!(
                repository
                    .finish_shortcut_removal_checkpoint(&stale)
                    .await
                    .is_err()
            );
            repository
                .finish_shortcut_removal_checkpoint(&stored)
                .await
                .unwrap();
            assert!(repository.get(&entry.package_id).await.unwrap().is_none());
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ordinary_journal_writer_cannot_clear_or_replace_integration_checkpoint() {
        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root).unwrap(),
        );
        block_on(async {
            let mut entry = sample_entry("ci.integrations");
            entry.phase = InstallerOperationPhase::ApplyingIntegrations;
            assert!(repository.save(&entry).await.is_err());

            // Synthetic persisted record from an interrupted integration
            // transaction. Only the test bypasses the public writer.
            repository.save_document(&entry).await.unwrap();
            let path = root.join("ci.integrations.json");
            let before = std::fs::read(&path).unwrap();
            let stored = repository.get(&entry.package_id).await.unwrap().unwrap();
            assert_eq!(stored.phase, InstallerOperationPhase::ApplyingIntegrations);
            assert_eq!(repository.list().await.unwrap().len(), 1);
            assert!(repository.delete(&entry.package_id).await.is_err());
            entry.phase = InstallerOperationPhase::Completed;
            assert!(repository.save(&entry).await.is_err());
            let unrelated = sample_entry("ci.integrations");
            assert!(repository.save(&unrelated).await.is_err());
            assert_eq!(std::fs::read(&path).unwrap(), before);
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn retention_cleanup_round_trips_without_changing_legacy_operation_values() {
        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root)
                .expect("journal options should be valid"),
        );
        block_on(async {
            let mut entry = sample_entry("ci.retention");
            entry.operation = InstallerOperationType::RetentionCleanup;
            entry.phase = InstallerOperationPhase::Applying;
            repository.save(&entry).await.unwrap();
            let stored = repository.get(&entry.package_id).await.unwrap().unwrap();
            assert_eq!(stored.operation, InstallerOperationType::RetentionCleanup);
            assert_eq!(stored.phase, InstallerOperationPhase::Applying);
            assert_eq!(repository.list().await.unwrap().len(), 1);
            let bytes = std::fs::read(root.join("ci.retention.json")).unwrap();
            let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(document["Operation"].as_i64(), Some(5));
            assert_eq!(InstallerOperationType::Install as i32, 0);
            assert_eq!(InstallerOperationType::Update as i32, 1);
            assert_eq!(InstallerOperationType::Repair as i32, 2);
            assert_eq!(InstallerOperationType::Rollback as i32, 3);
            assert_eq!(InstallerOperationType::Uninstall as i32, 4);
            assert!(operation_from_number(6).is_err());
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn list_returns_empty_when_the_journal_directory_does_not_exist() {
        let parent = temporary_directory();
        let root = parent.join("journal");
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root)
                .expect("journal options should be valid"),
        );

        let entries = block_on(repository.list()).expect("missing journal directory is empty");
        assert!(entries.is_empty());
        std::fs::remove_dir_all(parent).expect("test directory should be removed");
    }

    #[test]
    fn checkpoint_replacement_is_readable_and_oversized_write_preserves_it() {
        let root = temporary_directory();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root)
                .expect("journal options should be valid"),
        );
        block_on(async {
            let mut entry = sample_entry("ci.checkpoint");
            repository.save(&entry).await.unwrap();
            entry.phase = InstallerOperationPhase::Applying;
            repository.save(&entry).await.unwrap();
            let path = root.join("ci.checkpoint.json");
            let bytes = std::fs::read(&path).unwrap();
            entry.failure = Some("x".repeat(MAX_JOURNAL_BYTES as usize));
            assert!(matches!(
                repository.save(&entry).await,
                Err(JournalError::InvalidEntry(_))
            ));
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            let stored = repository.get(&entry.package_id).await.unwrap().unwrap();
            assert_eq!(stored.phase, InstallerOperationPhase::Applying);
            assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
            repository.delete(&entry.package_id).await.unwrap();
            assert!(repository.get(&entry.package_id).await.unwrap().is_none());
        });
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn list_rejects_corrupt_journal_json() {
        let root = temporary_directory();
        std::fs::write(root.join("broken.example.json"), b"{")
            .expect("corrupt journal fixture should be written");
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&root)
                .expect("journal options should be valid"),
        );

        let result = block_on(repository.list());
        assert!(matches!(result, Err(JournalError::Json(_))));
        std::fs::remove_dir_all(root).expect("test directory should be removed");
    }
}
