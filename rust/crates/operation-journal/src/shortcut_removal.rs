// Dosya Yolu: REPO_ROOT/rust/crates/operation-journal/src/shortcut_removal.rs
// Amac: Signed kisayol kaldirma niyetlerini ve kalici ilerlemeyi dogrulamak
// Modul - Rust Repository Contract
// Version: 0.1.15
// Aciklama: Degismez sahiplik kaniti ve sirali mutation checkpointleri
// Bagimli Oldugu Katman: Repo | Security

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    JournalError, RetentionFile, ShortcutCreationPlan, ShortcutIntent, ShortcutMaintenanceRelease,
    ShortcutOutcome, ShortcutPlanIdentity,
    retention::{safe_key, safe_segment},
    shortcut_plan::{valid_digest, valid_object},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutRemovalItem {
    pub intent: ShortcutIntent,
    pub recorded: ShortcutOutcome,
}

const MAX_SCOPE_FILES: usize = 1024;
const MAX_SCOPE_PATH_BYTES: usize = 1024;
const MAX_SCOPE_BYTES: u64 = 32 * 1024 * 1024 * 1024;

/// Independently reconstructed release and file evidence for one publication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct PublicationRemovalEvidence {
    pub release: ShortcutMaintenanceRelease,
    pub directory_key: String,
    pub root_id: String,
    pub files: Vec<RetentionFile>,
}

/// Immutable candidate evidence. Persistence alone never authorizes removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct TwoPublicationRemovalScope {
    pub current: PublicationRemovalEvidence,
    pub previous: PublicationRemovalEvidence,
}

impl TwoPublicationRemovalScope {
    fn validate(&self, identity: &ShortcutPlanIdentity) -> Result<(), JournalError> {
        if self
            .current
            .directory_key
            .eq_ignore_ascii_case(&self.previous.directory_key)
            || self.current.root_id != identity.publication_root_id
            || self.current.release.artifact_sha256 != identity.artifact_sha256
            || self.current.release.manifest_sha256 != identity.manifest_sha256
            || self.current.release.trust_policy_sha256 != identity.trust_policy_sha256
            || self
                .current
                .files
                .len()
                .saturating_add(self.previous.files.len())
                > MAX_SCOPE_FILES
        {
            return Err(invalid("publication scope differs from removal identity"));
        }
        let mut identities = HashSet::new();
        let mut total = 0_u64;
        for publication in [&self.current, &self.previous] {
            let release = &publication.release;
            if turkuaz_installer_domain::semantic_version::SemanticVersion::parse(&release.version)
                .is_err()
                || !safe_key(&publication.directory_key)
                || !valid_object(&publication.root_id)
                || !identities.insert(publication.root_id.as_str())
                || ![
                    &release.artifact_sha256,
                    &release.manifest_sha256,
                    &release.trust_policy_sha256,
                ]
                .into_iter()
                .all(|digest| valid_digest(digest))
                || publication.files.is_empty()
            {
                return Err(invalid("invalid publication removal evidence"));
            }
            let mut paths = HashSet::new();
            for file in &publication.files {
                let object = file
                    .windows_file_identity
                    .as_deref()
                    .ok_or(invalid("publication file identity is missing"))?;
                if !valid_object(object)
                    || object[..16] != publication.root_id[..16]
                    || !identities.insert(object)
                    || file.path.len() > MAX_SCOPE_PATH_BYTES
                    || !file.path.split('/').all(safe_segment)
                    || !paths.insert(file.path.to_ascii_lowercase())
                    || !valid_digest(&file.sha256)
                {
                    return Err(invalid("invalid publication removal file"));
                }
                total = total
                    .checked_add(file.size_bytes)
                    .ok_or(invalid("publication scope size overflow"))?;
                if total > MAX_SCOPE_BYTES {
                    return Err(invalid("publication scope size exceeds limit"));
                }
            }
            for path in &paths {
                for (index, _) in path.match_indices('/') {
                    if paths.contains(&path[..index]) {
                        return Err(invalid("publication scope file paths collide"));
                    }
                }
            }
        }
        if self.current.root_id[..16] != self.previous.root_id[..16] {
            return Err(invalid("publication roots differ in volume"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutRemovalStep {
    Link(usize),
    QuarantinePayload,
    RemoveInstalledState,
    RemovePayload,
    RemoveReceipt,
}

/// Observed directory identity relative to the quarantine root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ScopedCleanupDirectory {
    pub path: String,
    pub object_id: String,
}

/// Frozen cleanup evidence, separate from the original anchor digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ScopedCleanupEvidence {
    pub root_id: String,
    pub metadata: Vec<RetentionFile>,
    pub directories: Vec<ScopedCleanupDirectory>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct ScopedCleanupReservation {
    evidence: ScopedCleanupEvidence,
    sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    progress: Option<ScopedPayloadProgress>,
}

/// Deterministic next cleanup object. The root is always last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopedCleanupStep<'a> {
    Metadata(&'a RetentionFile),
    Directory(&'a ScopedCleanupDirectory),
    Root(&'a str),
}

/// Mutable prefix over the immutable current-then-previous file list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct ScopedPayloadProgress {
    confirmed: usize,
    pending: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutRemovalPlan {
    identity: ShortcutPlanIdentity,
    receipt_sha256: String,
    receipt_folder_id: String,
    items: Vec<ShortcutRemovalItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication_scope: Option<TwoPublicationRemovalScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scoped_payload_progress: Option<ScopedPayloadProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scoped_cleanup: Option<ScopedCleanupReservation>,
    plan_sha256: String,
    confirmed_steps: usize,
    pending: bool,
}

fn invalid(message: &'static str) -> JournalError {
    JournalError::InvalidEntry(message)
}

impl ShortcutRemovalPlan {
    pub fn new(
        identity: ShortcutPlanIdentity,
        receipt_sha256: String,
        receipt_folder_id: String,
        items: Vec<ShortcutRemovalItem>,
    ) -> Result<Self, JournalError> {
        let mut plan = Self {
            identity,
            receipt_sha256,
            receipt_folder_id,
            items,
            publication_scope: None,
            scoped_payload_progress: None,
            scoped_cleanup: None,
            plan_sha256: String::new(),
            confirmed_steps: 0,
            pending: false,
        };
        plan.plan_sha256 = plan.digest()?;
        plan.validate()?;
        Ok(plan)
    }

    fn digest(&self) -> Result<String, JournalError> {
        let bytes = if let Some(scope) = &self.publication_scope {
            serde_json::to_vec(&(
                &self.identity,
                &self.receipt_sha256,
                &self.receipt_folder_id,
                &self.items,
                scope,
            ))
        } else {
            // Preserve the exact historical digest of existing removal records.
            serde_json::to_vec(&(
                &self.identity,
                &self.receipt_sha256,
                &self.receipt_folder_id,
                &self.items,
            ))
        }
        .map_err(JournalError::Json)?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    /// Bind independently audited publications before any progress is recorded.
    /// Scoped link progress uses the dedicated transition methods only.
    pub fn with_publication_scope(
        mut self,
        scope: TwoPublicationRemovalScope,
    ) -> Result<Self, JournalError> {
        self.validate()?;
        if self.pending || self.confirmed_steps != 0 || self.publication_scope.is_some() {
            return Err(invalid("cannot replace publication scope"));
        }
        self.publication_scope = Some(scope);
        self.plan_sha256 = self.digest()?;
        self.validate()?;
        Ok(self)
    }

    pub fn publication_scope(&self) -> Option<&TwoPublicationRemovalScope> {
        self.publication_scope.as_ref()
    }

    /// Compare independently reconstructed ownership evidence, ignoring only
    /// the durable progress fields. Never use the stored plan as its own proof.
    pub fn verify_initial_evidence(&self, initial: &Self) -> Result<(), JournalError> {
        self.validate()?;
        initial.validate()?;
        if initial.confirmed_steps != 0
            || initial.pending
            || initial.scoped_payload_progress.is_some()
            || initial.scoped_cleanup.is_some()
            || self.identity != initial.identity
            || self.receipt_sha256 != initial.receipt_sha256
            || self.receipt_folder_id != initial.receipt_folder_id
            || self.items != initial.items
            || self.publication_scope != initial.publication_scope
            || self.plan_sha256 != initial.plan_sha256
        {
            return Err(invalid("shortcut removal evidence changed"));
        }
        Ok(())
    }

    /// Immutable plan digest; the removal anchor also binds the operation ID.
    pub fn plan_sha256(&self) -> &str {
        &self.plan_sha256
    }

    pub fn identity(&self) -> &ShortcutPlanIdentity {
        &self.identity
    }

    pub fn receipt_sha256(&self) -> &str {
        &self.receipt_sha256
    }

    pub fn receipt_folder_id(&self) -> &str {
        &self.receipt_folder_id
    }

    pub fn items(&self) -> &[ShortcutRemovalItem] {
        &self.items
    }

    pub fn confirmed_steps(&self) -> usize {
        self.confirmed_steps
    }

    pub fn scoped_payload_confirmed(&self) -> usize {
        self.scoped_payload_progress
            .map_or(0, |progress| progress.confirmed)
    }

    pub fn scoped_payload_pending(&self) -> bool {
        self.scoped_payload_progress
            .is_some_and(|progress| progress.pending)
    }

    /// File order is the immutable plan order: current, then previous.
    /// No filesystem path is accepted from the mutable progress record.
    pub fn next_scoped_payload_file(
        &self,
    ) -> Option<(&PublicationRemovalEvidence, &RetentionFile)> {
        if self.pending || self.next_step() != Some(ShortcutRemovalStep::RemovePayload) {
            return None;
        }
        let scope = self.publication_scope.as_ref()?;
        let index = self.scoped_payload_confirmed();
        if index < scope.current.files.len() {
            Some((&scope.current, &scope.current.files[index]))
        } else {
            scope
                .previous
                .files
                .get(index - scope.current.files.len())
                .map(|file| (&scope.previous, file))
        }
    }

    /// Persist this intent before marking the selected verified handle.
    /// The workflow must independently prove the remaining quarantine scope.
    pub fn begin_scoped_payload_file(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.scoped_payload_pending() || self.next_scoped_payload_file().is_none() {
            return Err(invalid("scoped payload file intent is not available"));
        }
        self.scoped_payload_progress = Some(ScopedPayloadProgress {
            confirmed: self.scoped_payload_confirmed(),
            pending: true,
        });
        Ok(())
    }

    /// Caller proves absence of the exact pending file and validates all
    /// remaining evidence. Finishing this prefix never authorizes root deletion.
    pub fn confirm_scoped_payload_file(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if !self.scoped_payload_pending() || self.next_scoped_payload_file().is_none() {
            return Err(invalid("scoped payload file confirmation is not available"));
        }
        self.scoped_payload_progress = Some(ScopedPayloadProgress {
            confirmed: self.scoped_payload_confirmed() + 1,
            pending: false,
        });
        Ok(())
    }

    pub fn scoped_cleanup_evidence(&self) -> Option<&ScopedCleanupEvidence> {
        self.scoped_cleanup.as_ref().map(|record| &record.evidence)
    }

    fn cleanup_digest(&self, evidence: &ScopedCleanupEvidence) -> Result<String, JournalError> {
        let bytes =
            serde_json::to_vec(&(&self.plan_sha256, evidence)).map_err(JournalError::Json)?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    /// Bind an exact, independently observed empty-payload snapshot once.
    /// No cleanup disposition is enabled by this reservation.
    pub fn reserve_scoped_cleanup(
        &mut self,
        evidence: ScopedCleanupEvidence,
    ) -> Result<(), JournalError> {
        self.validate()?;
        if self.scoped_cleanup.is_some() {
            return Err(invalid("scoped cleanup already reserved"));
        }
        self.validate_cleanup_evidence(&evidence)?;
        let sha256 = self.cleanup_digest(&evidence)?;
        self.scoped_cleanup = Some(ScopedCleanupReservation {
            evidence,
            sha256,
            progress: None,
        });
        Ok(())
    }

    pub fn scoped_cleanup_confirmed(&self) -> usize {
        self.scoped_cleanup
            .as_ref()
            .and_then(|record| record.progress)
            .map_or(0, |progress| progress.confirmed)
    }

    pub fn scoped_cleanup_pending(&self) -> bool {
        self.scoped_cleanup
            .as_ref()
            .and_then(|record| record.progress)
            .is_some_and(|progress| progress.pending)
    }

    pub fn next_scoped_cleanup_step(&self) -> Option<ScopedCleanupStep<'_>> {
        let evidence = self.scoped_cleanup_evidence()?;
        let index = self.scoped_cleanup_confirmed();
        if let Some(file) = evidence.metadata.get(index) {
            return Some(ScopedCleanupStep::Metadata(file));
        }
        let directory_index = index.checked_sub(evidence.metadata.len())?;
        if directory_index < evidence.directories.len() {
            // Reverse lexical order is deterministic and puts every child
            // before its parent because the parent is a strict path prefix.
            return evidence
                .directories
                .iter()
                .rev()
                .nth(directory_index)
                .map(ScopedCleanupStep::Directory);
        }
        if directory_index == evidence.directories.len() {
            return Some(ScopedCleanupStep::Root(&evidence.root_id));
        }
        None
    }

    /// Persist before exact object disposition. No path supplied by progress.
    pub fn begin_scoped_cleanup_step(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.next_step() != Some(ShortcutRemovalStep::RemovePayload)
            || self.scoped_cleanup_pending()
            || self.next_scoped_cleanup_step().is_none()
        {
            return Err(invalid("scoped cleanup intent is not available"));
        }
        let confirmed = self.scoped_cleanup_confirmed();
        self.scoped_cleanup
            .as_mut()
            .ok_or(invalid("scoped cleanup reservation missing"))?
            .progress = Some(ScopedPayloadProgress {
            confirmed,
            pending: true,
        });
        Ok(())
    }

    /// Caller proves exact absence and revalidates every remaining object.
    /// The final root checkpoint is not yet a complete removal.
    pub fn confirm_scoped_cleanup_step(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.next_step() != Some(ShortcutRemovalStep::RemovePayload)
            || !self.scoped_cleanup_pending()
            || self.next_scoped_cleanup_step().is_none()
        {
            return Err(invalid("scoped cleanup confirmation is not available"));
        }
        let confirmed = self.scoped_cleanup_confirmed() + 1;
        self.scoped_cleanup
            .as_mut()
            .ok_or(invalid("scoped cleanup reservation missing"))?
            .progress = Some(ScopedPayloadProgress {
            confirmed,
            pending: false,
        });
        Ok(())
    }

    fn scoped_cleanup_complete(&self) -> bool {
        self.scoped_cleanup.as_ref().is_some_and(|record| {
            !self.scoped_cleanup_pending()
                && self.scoped_cleanup_confirmed()
                    == record.evidence.metadata.len() + record.evidence.directories.len() + 1
        })
    }

    /// Caller independently verifies both managed roots are absent.
    pub fn confirm_scoped_cleanup_boundary(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.pending
            || self.next_step() != Some(ShortcutRemovalStep::RemovePayload)
            || !self.scoped_cleanup_complete()
        {
            return Err(invalid("scoped cleanup boundary is incomplete"));
        }
        self.confirmed_steps += 1;
        Ok(())
    }

    pub fn begin_scoped_receipt_removal(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.pending
            || self.next_step() != Some(ShortcutRemovalStep::RemoveReceipt)
            || !self.scoped_cleanup_complete()
        {
            return Err(invalid("scoped receipt intent is not available"));
        }
        self.pending = true;
        Ok(())
    }

    pub fn confirm_scoped_receipt_removal(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if !self.pending
            || self.next_step() != Some(ShortcutRemovalStep::RemoveReceipt)
            || !self.scoped_cleanup_complete()
        {
            return Err(invalid("scoped receipt confirmation is not available"));
        }
        self.pending = false;
        self.confirmed_steps += 1;
        Ok(())
    }

    fn validate_cleanup_evidence(
        &self,
        evidence: &ScopedCleanupEvidence,
    ) -> Result<(), JournalError> {
        let scope = self
            .publication_scope
            .as_ref()
            .ok_or(invalid("cleanup requires publication scope"))?;
        if self.confirmed_steps < self.items.len() + 2
            || (self.confirmed_steps == self.items.len() + 2 && self.pending)
            || self.scoped_payload_pending()
            || self.scoped_payload_confirmed()
                != scope.current.files.len() + scope.previous.files.len()
            || !valid_object(&evidence.root_id)
            || evidence.root_id[..16] != scope.current.root_id[..16]
            || evidence.metadata.len() != 3
            || evidence.directories.len() > 1024
        {
            return Err(invalid("invalid scoped cleanup boundary"));
        }
        let mut identities = HashSet::new();
        identities.insert(self.receipt_folder_id.as_str());
        for item in &self.items {
            identities.insert(item.intent.folder_object_id.as_str());
            identities.insert(item.recorded.object_id.as_str());
        }
        for publication in [&scope.current, &scope.previous] {
            identities.insert(publication.root_id.as_str());
            for file in &publication.files {
                identities.insert(
                    file.windows_file_identity
                        .as_deref()
                        .ok_or(invalid("publication file identity missing"))?,
                );
            }
        }
        if !identities.insert(evidence.root_id.as_str()) {
            return Err(invalid("cleanup root aliases existing evidence"));
        }
        let expected_metadata = [
            "active.json".to_owned(),
            format!("integrity/{}.json", scope.current.directory_key),
            format!("integrity/{}.json", scope.previous.directory_key),
        ];
        for (index, (file, path)) in evidence.metadata.iter().zip(expected_metadata).enumerate() {
            let id = file
                .windows_file_identity
                .as_deref()
                .ok_or(invalid("cleanup metadata identity missing"))?;
            let limit = if index == 0 { 4096 } else { 64 * 1024 * 1024 };
            if file.path != path
                || !valid_object(id)
                || id[..16] != evidence.root_id[..16]
                || !identities.insert(id)
                || !valid_digest(&file.sha256)
                || file.size_bytes == 0
                || file.size_bytes > limit
            {
                return Err(invalid("invalid cleanup metadata evidence"));
            }
        }
        let mut required = vec!["integrity".to_owned(), "versions".to_owned()];
        let mut allowed = HashSet::new();
        for publication in [&scope.current, &scope.previous] {
            let base = format!("versions/{}", publication.directory_key);
            required.push(base.clone());
            for file in &publication.files {
                for (index, _) in file.path.match_indices('/') {
                    allowed.insert(format!("{base}/{}", &file.path[..index]));
                }
            }
        }
        allowed.extend(required.iter().cloned());
        let mut seen = HashSet::new();
        let mut last: Option<&str> = None;
        for directory in &evidence.directories {
            let path = directory.path.as_str();
            if !allowed.contains(path)
                || path.len() > MAX_SCOPE_PATH_BYTES + 256
                || last.is_some_and(|previous| previous >= path)
                || !valid_object(&directory.object_id)
                || directory.object_id[..16] != evidence.root_id[..16]
            {
                return Err(invalid("invalid cleanup directory evidence"));
            }
            let publication = [&scope.current, &scope.previous]
                .into_iter()
                .find(|publication| path == format!("versions/{}", publication.directory_key));
            if let Some(publication) = publication {
                if directory.object_id != publication.root_id {
                    return Err(invalid("cleanup publication root identity changed"));
                }
            } else if !identities.insert(directory.object_id.as_str()) {
                return Err(invalid(
                    "cleanup directory identity aliases existing evidence",
                ));
            }
            if let Some((parent, _)) = path.rsplit_once('/') {
                if !seen.contains(parent) {
                    return Err(invalid("cleanup directory parent missing"));
                }
            }
            seen.insert(path);
            last = Some(path);
        }
        if required.iter().any(|path| !seen.contains(path.as_str())) {
            return Err(invalid("required cleanup directory missing"));
        }
        Ok(())
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn is_complete(&self) -> bool {
        !self.pending && self.confirmed_steps == self.items.len() + 4
    }

    pub fn next_step(&self) -> Option<ShortcutRemovalStep> {
        let index = self.confirmed_steps;
        if index < self.items.len() {
            return Some(ShortcutRemovalStep::Link(index));
        }
        match index - self.items.len() {
            0 => Some(ShortcutRemovalStep::QuarantinePayload),
            1 => Some(ShortcutRemovalStep::RemoveInstalledState),
            2 => Some(ShortcutRemovalStep::RemovePayload),
            3 => Some(ShortcutRemovalStep::RemoveReceipt),
            _ => None,
        }
    }

    /// Persist before mutation. Never execute a second pending step.
    pub fn begin_next(&mut self) -> Result<ShortcutRemovalStep, JournalError> {
        if self.publication_scope.is_some() {
            return Err(invalid(
                "scoped removal requires dedicated link transitions",
            ));
        }
        if self.pending {
            return Err(invalid("shortcut removal already has pending intent"));
        }
        let step = self
            .next_step()
            .ok_or(invalid("shortcut removal is already complete"))?;
        self.pending = true;
        Ok(step)
    }

    /// Scoped execution cannot advance beyond the shortcut prefix.
    pub fn begin_scoped_link(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.publication_scope.is_none()
            || self.pending
            || self.confirmed_steps >= self.items.len()
        {
            return Err(invalid("scoped link intent is not available"));
        }
        self.pending = true;
        Ok(())
    }

    pub fn confirm_scoped_link(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.publication_scope.is_none()
            || !self.pending
            || self.confirmed_steps >= self.items.len()
        {
            return Err(invalid("scoped link confirmation is not available"));
        }
        self.confirmed_steps += 1;
        self.pending = false;
        Ok(())
    }

    /// Only an intact pair can be moved; later destructive steps stay disabled.
    pub fn begin_scoped_quarantine(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.publication_scope.is_none()
            || self.pending
            || self.next_step() != Some(ShortcutRemovalStep::QuarantinePayload)
        {
            return Err(invalid("scoped quarantine intent is not available"));
        }
        self.pending = true;
        Ok(())
    }

    pub fn confirm_scoped_quarantine(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.publication_scope.is_none()
            || !self.pending
            || self.next_step() != Some(ShortcutRemovalStep::QuarantinePayload)
        {
            return Err(invalid("scoped quarantine confirmation is not available"));
        }
        self.confirmed_steps += 1;
        self.pending = false;
        Ok(())
    }

    /// The workflow must retain exact installed state and confirm quarantine.
    pub fn begin_scoped_state_removal(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.publication_scope.is_none()
            || self.pending
            || self.next_step() != Some(ShortcutRemovalStep::RemoveInstalledState)
        {
            return Err(invalid("scoped state removal intent is not available"));
        }
        self.pending = true;
        Ok(())
    }

    pub fn confirm_scoped_state_removal(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.publication_scope.is_none()
            || !self.pending
            || self.next_step() != Some(ShortcutRemovalStep::RemoveInstalledState)
        {
            return Err(invalid(
                "scoped state removal confirmation is not available",
            ));
        }
        self.confirmed_steps += 1;
        self.pending = false;
        Ok(())
    }

    /// Caller independently proves the exact postcondition of the pending
    /// step. This does not infer deletion from a name or trust local JSON.
    pub fn confirm_next(&mut self) -> Result<(), JournalError> {
        if self.publication_scope.is_some() {
            return Err(invalid(
                "scoped removal requires dedicated link transitions",
            ));
        }
        if !self.pending || self.next_step().is_none() {
            return Err(invalid("shortcut removal has no pending intent"));
        }
        self.confirmed_steps += 1;
        self.pending = false;
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), JournalError> {
        if !valid_digest(&self.receipt_sha256)
            || !valid_object(&self.receipt_folder_id)
            || self.receipt_folder_id == self.identity.publication_root_id
            || self.confirmed_steps > self.items.len() + 4
            || (self.pending && self.confirmed_steps == self.items.len() + 4)
            || self.digest()? != self.plan_sha256
        {
            return Err(invalid("invalid shortcut removal identity or progress"));
        }
        if let Some(scope) = &self.publication_scope {
            scope.validate(&self.identity)?;
            if (self.confirmed_steps > self.items.len() + 2 && !self.scoped_cleanup_complete())
                || (self.pending && self.confirmed_steps == self.items.len() + 2)
            {
                return Err(invalid("scoped removal requires complete cleanup"));
            }
        }
        if let Some(progress) = self.scoped_payload_progress {
            let scope = self
                .publication_scope
                .as_ref()
                .ok_or(invalid("payload progress requires a scoped removal"))?;
            let total = scope.current.files.len() + scope.previous.files.len();
            if self.confirmed_steps < self.items.len() + 2
                || (self.confirmed_steps == self.items.len() + 2 && self.pending)
                || (self.confirmed_steps > self.items.len() + 2
                    && (progress.pending || progress.confirmed != total))
                || progress.confirmed > total
                || (progress.pending && progress.confirmed == total)
                || (!progress.pending && progress.confirmed == 0)
            {
                return Err(invalid("invalid scoped payload progress"));
            }
        }
        if let Some(cleanup) = &self.scoped_cleanup {
            self.validate_cleanup_evidence(&cleanup.evidence)?;
            if self.cleanup_digest(&cleanup.evidence)? != cleanup.sha256 {
                return Err(invalid("scoped cleanup digest mismatch"));
            }
            if let Some(progress) = cleanup.progress {
                let total =
                    cleanup.evidence.metadata.len() + cleanup.evidence.directories.len() + 1;
                if progress.confirmed > total
                    || (progress.pending && progress.confirmed == total)
                    || (!progress.pending && progress.confirmed == 0)
                {
                    return Err(invalid("invalid scoped cleanup progress"));
                }
            }
        }
        // Reuse creation evidence validation, without claiming that these
        // reconstructed records are the original creation journal.
        let mut evidence = ShortcutCreationPlan::new(
            self.identity.clone(),
            self.items.iter().map(|item| item.intent.clone()).collect(),
        )?;
        for item in &self.items {
            if item.intent.folder_object_id == self.receipt_folder_id
                || item.recorded.object_id == self.receipt_folder_id
            {
                return Err(invalid("shortcut receipt folder aliases a link"));
            }
            evidence.begin_next()?;
            evidence.confirm_next(item.recorded.clone())?;
        }
        Ok(())
    }

    pub(super) fn follows(&self, previous: &Self) -> bool {
        if self.identity != previous.identity
            || self.receipt_sha256 != previous.receipt_sha256
            || self.receipt_folder_id != previous.receipt_folder_id
            || self.items != previous.items
            || self.publication_scope != previous.publication_scope
            || self.plan_sha256 != previous.plan_sha256
        {
            return false;
        }
        if self.scoped_cleanup != previous.scoped_cleanup {
            let Some(cleanup) = &self.scoped_cleanup else {
                return false;
            };
            let mut expected = previous.clone();
            let result = if previous.scoped_cleanup.is_none() {
                expected.reserve_scoped_cleanup(cleanup.evidence.clone())
            } else if previous.scoped_cleanup_pending() {
                expected.confirm_scoped_cleanup_step()
            } else {
                expected.begin_scoped_cleanup_step()
            };
            return result.is_ok() && expected == *self;
        }
        if self.scoped_cleanup.is_some() {
            if self == previous {
                return true;
            }
            let mut expected = previous.clone();
            let result = match previous.next_step() {
                Some(ShortcutRemovalStep::RemovePayload) => {
                    expected.confirm_scoped_cleanup_boundary()
                }
                Some(ShortcutRemovalStep::RemoveReceipt) if previous.pending() => {
                    expected.confirm_scoped_receipt_removal()
                }
                Some(ShortcutRemovalStep::RemoveReceipt) => expected.begin_scoped_receipt_removal(),
                _ => return false,
            };
            return result.is_ok() && expected == *self;
        }
        if self.scoped_payload_progress != previous.scoped_payload_progress {
            let mut expected = previous.clone();
            let result = if previous.scoped_payload_pending() {
                expected.confirm_scoped_payload_file()
            } else {
                expected.begin_scoped_payload_file()
            };
            return result.is_ok() && expected == *self;
        }
        if self.scoped_payload_progress.is_some() {
            return self == previous;
        }
        self == previous
            || (!previous.pending
                && self.pending
                && self.confirmed_steps == previous.confirmed_steps)
            || (previous.pending
                && !self.pending
                && self.confirmed_steps == previous.confirmed_steps + 1)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn object(byte: &str) -> String {
        format!("{}:{}", "1".repeat(16), byte.repeat(32))
    }

    pub(crate) fn fixture() -> ShortcutRemovalPlan {
        ShortcutRemovalPlan::new(
            ShortcutPlanIdentity {
                artifact_sha256: "a".repeat(64),
                manifest_sha256: "b".repeat(64),
                trust_policy_sha256: "c".repeat(64),
                user_sid_sha256: "d".repeat(64),
                publication_root_id: object("1"),
            },
            "e".repeat(64),
            object("4"),
            vec![ShortcutRemovalItem {
                intent: ShortcutIntent {
                    action_id: "launch".to_owned(),
                    name: "Turkuaz".to_owned(),
                    desktop: true,
                    executable_relative_path: "app.exe".to_owned(),
                    target_sha256: "f".repeat(64),
                    folder_object_id: object("2"),
                },
                recorded: ShortcutOutcome {
                    object_id: object("3"),
                    sha256: "a".repeat(64),
                    size_bytes: 100,
                },
            }],
        )
        .unwrap()
    }

    pub(crate) fn scoped_fixture() -> ShortcutRemovalPlan {
        let plan = fixture();
        let publication = |version: &str, root: &str, file: &str| PublicationRemovalEvidence {
            release: ShortcutMaintenanceRelease {
                version: version.to_owned(),
                artifact_sha256: "a".repeat(64),
                manifest_sha256: "b".repeat(64),
                trust_policy_sha256: "c".repeat(64),
            },
            directory_key: version.to_owned(),
            root_id: object(root),
            files: vec![RetentionFile {
                path: "app.exe".to_owned(),
                size_bytes: 100,
                sha256: "f".repeat(64),
                windows_file_identity: Some(object(file)),
            }],
        };
        plan.with_publication_scope(TwoPublicationRemovalScope {
            current: publication("1.0.0", "1", "5"),
            previous: publication("0.9.0", "6", "7"),
        })
        .unwrap()
    }

    #[test]
    fn scope_binds_release_and_file_identity_without_enabling_removal() {
        let mut plan = scoped_fixture();
        assert_ne!(plan.plan_sha256(), fixture().plan_sha256());
        assert!(plan.begin_next().is_err());
        assert!(plan.verify_initial_evidence(&scoped_fixture()).is_ok());
        assert!(plan.verify_initial_evidence(&fixture()).is_err());
        let mut changed = plan.clone();
        changed.publication_scope.as_mut().unwrap().previous.files[0].sha256 = "1".repeat(64);
        assert!(changed.validate().is_err());
        changed.plan_sha256 = changed.digest().unwrap();
        assert!(changed.validate().is_ok());
        assert!(changed.verify_initial_evidence(&plan).is_err());
        assert!(!changed.follows(&plan));
        let mut scope = plan.publication_scope().unwrap().clone();
        scope.previous.files[0].windows_file_identity =
            scope.current.files[0].windows_file_identity.clone();
        assert!(fixture().with_publication_scope(scope).is_err());
        let restored: ShortcutRemovalPlan =
            serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
        assert_eq!(restored, plan);
        assert!(restored.validate().is_ok());
    }

    #[test]
    fn scoped_link_progress_stops_before_payload() {
        let mut plan = scoped_fixture();
        let initial = plan.clone();
        assert!(plan.confirm_scoped_link().is_err());
        plan.begin_scoped_link().unwrap();
        assert!(plan.follows(&initial));
        assert!(plan.confirm_next().is_err());
        let pending = plan.clone();
        plan.confirm_scoped_link().unwrap();
        assert!(plan.follows(&pending));
        assert_eq!(
            plan.next_step(),
            Some(ShortcutRemovalStep::QuarantinePayload)
        );
        assert!(plan.begin_scoped_link().is_err());
        assert!(plan.begin_next().is_err());
        assert!(!plan.is_complete());
        assert!(plan.verify_initial_evidence(&initial).is_ok());
        plan.begin_scoped_quarantine().unwrap();
        assert!(plan.begin_scoped_quarantine().is_err());
        assert!(plan.confirm_next().is_err());
        plan.confirm_scoped_quarantine().unwrap();
        assert_eq!(
            plan.next_step(),
            Some(ShortcutRemovalStep::RemoveInstalledState)
        );
        assert!(plan.begin_scoped_quarantine().is_err());
        assert!(plan.begin_next().is_err());
        assert!(plan.confirm_scoped_state_removal().is_err());
        let before_state = plan.clone();
        plan.begin_scoped_state_removal().unwrap();
        assert!(plan.follows(&before_state));
        let pending_state = plan.clone();
        assert!(plan.begin_scoped_state_removal().is_err());
        plan.confirm_scoped_state_removal().unwrap();
        assert!(plan.follows(&pending_state));
        assert_eq!(plan.next_step(), Some(ShortcutRemovalStep::RemovePayload));
        assert!(plan.begin_scoped_state_removal().is_err());
        assert!(plan.begin_next().is_err());
        assert!(!plan.is_complete());
    }

    #[test]
    fn scoped_payload_prefix_is_monotonic_and_keeps_root_removal_disabled() {
        let mut plan = scoped_fixture();
        let initial = plan.clone();
        assert!(plan.begin_scoped_payload_file().is_err());
        plan.begin_scoped_link().unwrap();
        plan.confirm_scoped_link().unwrap();
        plan.begin_scoped_quarantine().unwrap();
        plan.confirm_scoped_quarantine().unwrap();
        plan.begin_scoped_state_removal().unwrap();
        plan.confirm_scoped_state_removal().unwrap();
        let before_files = plan.clone();
        for (index, version) in ["1.0.0", "0.9.0"].into_iter().enumerate() {
            assert_eq!(
                plan.next_scoped_payload_file().unwrap().0.release.version,
                version
            );
            assert!(plan.confirm_scoped_payload_file().is_err());
            let before = plan.clone();
            plan.begin_scoped_payload_file().unwrap();
            assert!(plan.follows(&before));
            assert!(plan.begin_scoped_payload_file().is_err());
            let pending = plan.clone();
            plan.confirm_scoped_payload_file().unwrap();
            assert!(plan.follows(&pending));
            assert!(!plan.follows(&before));
            assert!(!pending.follows(&plan));
            assert_eq!(plan.scoped_payload_confirmed(), index + 1);
            assert_eq!(plan.plan_sha256(), initial.plan_sha256());
        }
        assert!(plan.next_scoped_payload_file().is_none());
        assert!(plan.begin_scoped_payload_file().is_err());
        assert!(plan.begin_next().is_err());
        assert!(!plan.is_complete());
        assert!(plan.verify_initial_evidence(&initial).is_ok());
        assert!(!plan.follows(&before_files));
        let restored: ShortcutRemovalPlan =
            serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
        assert_eq!(restored, plan);
        assert!(restored.validate().is_ok());
        let mut invalid_progress = restored;
        invalid_progress
            .scoped_payload_progress
            .as_mut()
            .unwrap()
            .confirmed += 1;
        assert!(invalid_progress.validate().is_err());
    }

    pub(crate) fn scoped_cleanup_fixture() -> ScopedCleanupEvidence {
        ScopedCleanupEvidence {
            root_id: object("8"),
            metadata: [
                ("active.json", "9"),
                ("integrity/1.0.0.json", "a"),
                ("integrity/0.9.0.json", "b"),
            ]
            .into_iter()
            .map(|(path, id)| RetentionFile {
                path: path.to_owned(),
                size_bytes: 100,
                sha256: "f".repeat(64),
                windows_file_identity: Some(object(id)),
            })
            .collect(),
            directories: [
                ("integrity", "c"),
                ("versions", "d"),
                ("versions/0.9.0", "6"),
                ("versions/1.0.0", "1"),
            ]
            .into_iter()
            .map(|(path, id)| ScopedCleanupDirectory {
                path: path.to_owned(),
                object_id: object(id),
            })
            .collect(),
        }
    }

    #[test]
    fn cleanup_reservation_binds_only_complete_payload_prefix() {
        let mut plan = scoped_fixture();
        let cleanup = scoped_cleanup_fixture();
        assert!(plan.reserve_scoped_cleanup(cleanup.clone()).is_err());
        plan.begin_scoped_link().unwrap();
        plan.confirm_scoped_link().unwrap();
        plan.begin_scoped_quarantine().unwrap();
        plan.confirm_scoped_quarantine().unwrap();
        plan.begin_scoped_state_removal().unwrap();
        plan.confirm_scoped_state_removal().unwrap();
        for _ in 0..2 {
            plan.begin_scoped_payload_file().unwrap();
            plan.confirm_scoped_payload_file().unwrap();
        }
        let before = plan.clone();
        let mut foreign = cleanup.clone();
        foreign.directories[0].path = "foreign".to_owned();
        assert!(plan.reserve_scoped_cleanup(foreign).is_err());
        plan.reserve_scoped_cleanup(cleanup.clone()).unwrap();
        assert!(plan.follows(&before));
        assert!(!before.follows(&plan));
        assert_eq!(plan.plan_sha256(), before.plan_sha256());
        assert!(plan.reserve_scoped_cleanup(cleanup).is_err());
        assert!(!plan.is_complete());
        let restored: ShortcutRemovalPlan =
            serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
        assert_eq!(restored, plan);
        let mut tampered = restored;
        tampered.scoped_cleanup.as_mut().unwrap().evidence.metadata[0].sha256 = "a".repeat(64);
        assert!(tampered.validate().is_err());

        let expected_paths = [
            "active.json",
            "integrity/1.0.0.json",
            "integrity/0.9.0.json",
            "versions/1.0.0",
            "versions/0.9.0",
            "versions",
            "integrity",
            "",
        ];
        for (index, path) in expected_paths.into_iter().enumerate() {
            let observed = match plan.next_scoped_cleanup_step().unwrap() {
                ScopedCleanupStep::Metadata(file) => file.path.as_str(),
                ScopedCleanupStep::Directory(directory) => directory.path.as_str(),
                ScopedCleanupStep::Root(_) => "",
            };
            assert_eq!(observed, path);
            assert!(plan.confirm_scoped_cleanup_step().is_err());
            let before = plan.clone();
            plan.begin_scoped_cleanup_step().unwrap();
            assert!(plan.follows(&before));
            assert!(plan.begin_scoped_cleanup_step().is_err());
            let pending = plan.clone();
            plan.confirm_scoped_cleanup_step().unwrap();
            assert!(plan.follows(&pending));
            assert!(!plan.follows(&before));
            assert!(!pending.follows(&plan));
            assert_eq!(plan.scoped_cleanup_confirmed(), index + 1);
            assert!(!plan.is_complete());
        }
        assert!(plan.next_scoped_cleanup_step().is_none());
        assert!(plan.begin_scoped_cleanup_step().is_err());
        assert!(plan.begin_next().is_err());
        assert!(plan.begin_scoped_receipt_removal().is_err());
        let before_boundary = plan.clone();
        plan.confirm_scoped_cleanup_boundary().unwrap();
        assert!(plan.follows(&before_boundary));
        assert!(!plan.is_complete());
        let before_receipt = plan.clone();
        plan.begin_scoped_receipt_removal().unwrap();
        assert!(plan.follows(&before_receipt));
        let pending_receipt = plan.clone();
        plan.confirm_scoped_receipt_removal().unwrap();
        assert!(plan.follows(&pending_receipt));
        assert!(plan.is_complete());
        assert!(!plan.follows(&before_receipt));
        assert!(plan.begin_scoped_receipt_removal().is_err());
        let restored: ShortcutRemovalPlan =
            serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
        assert_eq!(restored, plan);
        assert!(restored.validate().is_ok());
    }

    #[test]
    fn removal_steps_are_ordered_and_cannot_skip_intent() {
        let mut plan = fixture();
        assert!(plan.confirm_next().is_err());
        for step in [
            ShortcutRemovalStep::Link(0),
            ShortcutRemovalStep::QuarantinePayload,
            ShortcutRemovalStep::RemoveInstalledState,
            ShortcutRemovalStep::RemovePayload,
            ShortcutRemovalStep::RemoveReceipt,
        ] {
            let before = plan.clone();
            assert_eq!(plan.begin_next().unwrap(), step);
            assert!(plan.follows(&before));
            assert!(plan.begin_next().is_err());
            let pending = plan.clone();
            plan.confirm_next().unwrap();
            assert!(plan.follows(&pending));
            assert!(!plan.follows(&before));
            assert!(!pending.follows(&plan));
        }
        assert!(plan.is_complete());
        assert!(plan.verify_initial_evidence(&fixture()).is_ok());
        assert!(plan.verify_initial_evidence(&plan).is_err());
        assert!(plan.begin_next().is_err());
        let restored: ShortcutRemovalPlan =
            serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
        assert_eq!(restored, plan);
        assert!(restored.validate().is_ok());
        let mut changed = restored;
        changed.receipt_sha256 = "b".repeat(64);
        assert!(changed.validate().is_err());
    }
}
