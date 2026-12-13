// Dosya Yolu: REPO_ROOT/rust/crates/operation-journal/src/shortcut_maintenance.rs
// Amac: Signed kisayol guncelleme ve onarim icin sirali islem kontrati
// Modul - Rust Repository Contract
// Version: 0.1.9
// Aciklama: Eski sahiplik, yeni release, payload ve sonuc kanitlarini baglar
// Bagimli Oldugu Katman: Repo | Security

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use turkuaz_installer_domain::semantic_version::SemanticVersion;

use super::{
    JournalError, ShortcutCreationPlan, ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity,
    ShortcutRemovalPlan,
    shortcut_plan::{valid_digest, valid_object},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutMaintenanceRelease {
    pub version: String,
    pub artifact_sha256: String,
    pub manifest_sha256: String,
    pub trust_policy_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceStep {
    PublishInactivePayload,
    RemoveOldLink(usize),
    PublishNewLink(usize),
    ReplaceReceipt,
    ActivatePayload,
    CommitInstalledState,
}

/// Live evidence required at a confirmed pre-receipt transfer boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceLinkState {
    Original,
    Removed,
    Replacement,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaintenanceEvidence {
    PublicationRoot(String),
    Link(ShortcutOutcome),
    ReceiptDigest(String),
    VerifiedPostcondition,
}

/// Local consistency contract only. The workflow must independently verify
/// releases, state, current user, file objects and all postconditions.
/// The caller must persist every begin/confirm transition before continuing.
/// This type alone is not a durable repository or authority to mutate files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutMaintenancePlan {
    old: ShortcutRemovalPlan,
    old_version: String,
    desired: ShortcutMaintenanceRelease,
    desired_actions: Vec<ShortcutIntent>,
    plan_sha256: String,
    confirmed_steps: usize,
    pending: bool,
    publication_root_id: Option<String>,
    new_links: Vec<ShortcutOutcome>,
    new_receipt_sha256: Option<String>,
}

fn invalid(message: &'static str) -> JournalError {
    JournalError::InvalidEntry(message)
}

impl ShortcutMaintenancePlan {
    pub fn new(
        old: ShortcutRemovalPlan,
        old_version: String,
        desired: ShortcutMaintenanceRelease,
        desired_actions: Vec<ShortcutIntent>,
    ) -> Result<Self, JournalError> {
        let mut plan = Self {
            old,
            old_version,
            desired,
            desired_actions,
            plan_sha256: String::new(),
            confirmed_steps: 0,
            pending: false,
            publication_root_id: None,
            new_links: Vec::new(),
            new_receipt_sha256: None,
        };
        plan.plan_sha256 = plan.digest()?;
        plan.validate()?;
        Ok(plan)
    }

    fn digest(&self) -> Result<String, JournalError> {
        let bytes = serde_json::to_vec(&(
            &self.old,
            &self.old_version,
            &self.desired,
            &self.desired_actions,
        ))
        .map_err(JournalError::Json)?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    fn total_steps(&self) -> usize {
        self.desired_actions.len() * 2 + 4
    }

    pub fn plan_sha256(&self) -> &str {
        &self.plan_sha256
    }

    /// Compare the immutable fields to independently reconstructed evidence.
    pub fn verify_initial_evidence(&self, initial: &Self) -> Result<(), JournalError> {
        self.validate()?;
        initial.validate()?;
        if initial.pending
            || initial.confirmed_steps != 0
            || self.old != initial.old
            || self.old_version != initial.old_version
            || self.desired != initial.desired
            || self.desired_actions != initial.desired_actions
            || self.plan_sha256 != initial.plan_sha256
        {
            return Err(invalid("maintenance initial evidence changed"));
        }
        Ok(())
    }

    pub fn publication_root_id(&self) -> Option<&str> {
        self.publication_root_id.as_deref()
    }

    /// Confirmed replacement objects, in the immutable action order.
    pub fn new_links(&self) -> &[ShortcutOutcome] {
        &self.new_links
    }

    /// @dev-id TIZ-MAINTENANCE-LINK-RECOVERY-010
    /// Classify only durable, non-pending transfer progress before receipt
    /// replacement. This is not ownership evidence; the caller must pin and
    /// compare the actual objects and independently verify the signed plan.
    pub fn confirmed_link_state(&self, index: usize) -> Result<MaintenanceLinkState, JournalError> {
        self.validate()?;
        if self.pending
            || self.confirmed_steps == 0
            || self.new_receipt_sha256.is_some()
            || index >= self.desired_actions.len()
        {
            return Err(invalid(
                "maintenance link recovery boundary is not confirmed",
            ));
        }
        let removal = 1 + index * 2;
        Ok(if self.confirmed_steps <= removal {
            MaintenanceLinkState::Original
        } else if self.confirmed_steps == removal + 1 {
            MaintenanceLinkState::Removed
        } else {
            MaintenanceLinkState::Replacement
        })
    }

    pub fn desired_version(&self) -> &str {
        &self.desired.version
    }

    pub fn is_repair(&self) -> bool {
        self.old_version == self.desired.version
    }

    pub fn replacement_receipt_sha256(&self) -> Option<&str> {
        self.new_receipt_sha256.as_deref()
    }

    /// Bind the exact canonical receipt bytes before the old receipt can
    /// be removed. The caller persists this pending intent before mutation.
    pub fn begin_receipt_replacement(&mut self, bytes: &[u8]) -> Result<(), JournalError> {
        if bytes.is_empty() || bytes.len() > 128 * 1024 {
            return Err(invalid("invalid maintenance receipt size"));
        }
        self.begin_receipt_digest(format!("{:x}", Sha256::digest(bytes)))
    }

    fn begin_receipt_digest(&mut self, digest: String) -> Result<(), JournalError> {
        self.validate()?;
        if self.pending || self.next_step() != Some(MaintenanceStep::ReplaceReceipt) {
            return Err(invalid("maintenance receipt intent is out of order"));
        }
        let mut candidate = self.clone();
        candidate.pending = true;
        candidate.new_receipt_sha256 = Some(digest);
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }

    pub fn verify_replacement_receipt(&self, bytes: &[u8]) -> Result<(), JournalError> {
        if bytes.is_empty() || bytes.len() > 128 * 1024 {
            return Err(invalid("invalid maintenance receipt size"));
        }
        let digest = format!("{:x}", Sha256::digest(bytes));
        if self.new_receipt_sha256.as_deref() != Some(digest.as_str()) {
            return Err(invalid("maintenance replacement receipt mismatch"));
        }
        Ok(())
    }

    /// Reproduce exactly one transition from the old durable snapshot.
    /// Earlier recorded object identities and digests cannot be rewritten.
    pub(super) fn follows(&self, previous: &Self) -> bool {
        if self == previous {
            return true;
        }
        let mut expected = previous.clone();
        if !previous.pending() {
            if previous.next_step() == Some(MaintenanceStep::ReplaceReceipt) {
                return self.new_receipt_sha256.clone().is_some_and(|digest| {
                    expected.begin_receipt_digest(digest).is_ok() && expected == *self
                });
            }
            return expected.begin_next().is_ok() && expected == *self;
        }
        let evidence = match previous.next_step() {
            Some(MaintenanceStep::PublishInactivePayload) => self
                .publication_root_id
                .clone()
                .map(MaintenanceEvidence::PublicationRoot),
            Some(MaintenanceStep::PublishNewLink(index)) => self
                .new_links
                .get(index)
                .cloned()
                .map(MaintenanceEvidence::Link),
            Some(MaintenanceStep::ReplaceReceipt) => self
                .new_receipt_sha256
                .clone()
                .map(MaintenanceEvidence::ReceiptDigest),
            Some(_) => Some(MaintenanceEvidence::VerifiedPostcondition),
            None => None,
        };
        evidence.is_some_and(|value| expected.confirm_next(value).is_ok() && expected == *self)
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn confirmed_steps(&self) -> usize {
        self.confirmed_steps
    }

    pub fn is_complete(&self) -> bool {
        !self.pending && self.confirmed_steps == self.total_steps()
    }

    pub fn next_step(&self) -> Option<MaintenanceStep> {
        let index = self.confirmed_steps;
        if index == 0 {
            return Some(MaintenanceStep::PublishInactivePayload);
        }
        let count = self.desired_actions.len() * 2;
        if index <= count {
            let action = (index - 1) / 2;
            return if index % 2 == 1 {
                Some(MaintenanceStep::RemoveOldLink(action))
            } else {
                Some(MaintenanceStep::PublishNewLink(action))
            };
        }
        match index - count {
            1 => Some(MaintenanceStep::ReplaceReceipt),
            2 => Some(MaintenanceStep::ActivatePayload),
            3 => Some(MaintenanceStep::CommitInstalledState),
            _ => None,
        }
    }

    pub fn begin_next(&mut self) -> Result<MaintenanceStep, JournalError> {
        self.validate()?;
        if self.pending {
            return Err(invalid("maintenance already has a pending step"));
        }
        let step = self
            .next_step()
            .ok_or(invalid("maintenance is already complete"))?;
        if step == MaintenanceStep::ReplaceReceipt {
            return Err(invalid("maintenance receipt requires a bound intent"));
        }
        self.pending = true;
        Ok(step)
    }

    /// Record only evidence matching the pending step. Failure does not
    /// advance the plan or discard the previous durable intent.
    pub fn confirm_next(&mut self, evidence: MaintenanceEvidence) -> Result<(), JournalError> {
        self.validate()?;
        if !self.pending {
            return Err(invalid("maintenance has no pending intent"));
        }
        let mut candidate = self.clone();
        match (self.next_step(), evidence) {
            (
                Some(MaintenanceStep::PublishInactivePayload),
                MaintenanceEvidence::PublicationRoot(root),
            ) => candidate.publication_root_id = Some(root),
            (Some(MaintenanceStep::PublishNewLink(_)), MaintenanceEvidence::Link(link)) => {
                candidate.new_links.push(link);
            }
            (Some(MaintenanceStep::ReplaceReceipt), MaintenanceEvidence::ReceiptDigest(digest)) => {
                if self.new_receipt_sha256.as_deref() != Some(digest.as_str()) {
                    return Err(invalid(
                        "maintenance receipt confirmation differs from intent",
                    ));
                }
            }
            (
                Some(
                    MaintenanceStep::RemoveOldLink(_)
                    | MaintenanceStep::ActivatePayload
                    | MaintenanceStep::CommitInstalledState,
                ),
                MaintenanceEvidence::VerifiedPostcondition,
            ) => {}
            _ => return Err(invalid("maintenance evidence does not match pending step")),
        }
        candidate.confirmed_steps += 1;
        candidate.pending = false;
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }

    pub fn validate(&self) -> Result<(), JournalError> {
        self.old.validate()?;
        let old_version = SemanticVersion::parse(&self.old_version)
            .map_err(|_| invalid("invalid maintenance source version"))?;
        let desired_version = SemanticVersion::parse(&self.desired.version)
            .map_err(|_| invalid("invalid maintenance destination version"))?;
        let precedence = desired_version.compare_precedence(&old_version);
        if self.old.pending()
            || self.old.confirmed_steps() != 0
            || precedence.is_lt()
            || (precedence.is_eq()
                && (self.desired.version != self.old_version
                    || self.desired.artifact_sha256 != self.old.identity().artifact_sha256
                    || self.desired.manifest_sha256 != self.old.identity().manifest_sha256
                    || self.desired.trust_policy_sha256 != self.old.identity().trust_policy_sha256))
            || ![
                &self.desired.artifact_sha256,
                &self.desired.manifest_sha256,
                &self.desired.trust_policy_sha256,
            ]
            .into_iter()
            .all(|digest| valid_digest(digest))
            || self.old.publication_scope().is_some()
            || self.desired_actions.len() != self.old.items().len()
            || self.confirmed_steps > self.total_steps()
            || (self.pending && self.confirmed_steps == self.total_steps())
            || self.digest()? != self.plan_sha256
        {
            return Err(invalid("invalid maintenance identity or progress"));
        }
        for (old, new) in self.old.items().iter().zip(&self.desired_actions) {
            if old.intent.action_id != new.action_id
                || old.intent.name != new.name
                || old.intent.desktop != new.desktop
                || old.intent.executable_relative_path != new.executable_relative_path
                || old.intent.folder_object_id != new.folder_object_id
                || !valid_digest(&new.target_sha256)
            {
                return Err(invalid("maintenance changes shortcut declarations"));
            }
        }
        if self.publication_root_id.is_some() != (self.confirmed_steps > 0)
            || self.new_links.len()
                != (self.confirmed_steps.saturating_sub(1) / 2).min(self.desired_actions.len())
            || self.new_receipt_sha256.is_some()
                != (self.confirmed_steps >= self.desired_actions.len() * 2 + 2
                    || (self.pending && self.next_step() == Some(MaintenanceStep::ReplaceReceipt)))
        {
            return Err(invalid("maintenance outcomes do not match progress"));
        }
        if let Some(digest) = &self.new_receipt_sha256 {
            if !valid_digest(digest) || digest == self.old.receipt_sha256() {
                return Err(invalid("invalid replacement receipt digest"));
            }
        }
        if let Some(root) = &self.publication_root_id {
            if !valid_object(root)
                || root == &self.old.identity().publication_root_id
                || root == self.old.receipt_folder_id()
            {
                return Err(invalid("invalid replacement publication identity"));
            }
            let mut creation = ShortcutCreationPlan::new(
                ShortcutPlanIdentity {
                    artifact_sha256: self.desired.artifact_sha256.clone(),
                    manifest_sha256: self.desired.manifest_sha256.clone(),
                    trust_policy_sha256: self.desired.trust_policy_sha256.clone(),
                    user_sid_sha256: self.old.identity().user_sid_sha256.clone(),
                    publication_root_id: root.clone(),
                },
                self.desired_actions.clone(),
            )?;
            for link in &self.new_links {
                if self
                    .old
                    .items()
                    .iter()
                    .any(|item| item.recorded.object_id == link.object_id)
                    || link.object_id == self.old.receipt_folder_id()
                {
                    return Err(invalid("replacement shortcut aliases old evidence"));
                }
                creation.begin_next()?;
                creation.confirm_next(link.clone())?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::shortcut_removal::tests::fixture;

    fn object(byte: &str) -> String {
        format!("{}:{}", "1".repeat(16), byte.repeat(32))
    }

    pub(crate) fn plan() -> ShortcutMaintenancePlan {
        let old = fixture();
        let actions = old.items().iter().map(|item| item.intent.clone()).collect();
        ShortcutMaintenancePlan::new(
            old,
            "1.0.0".to_owned(),
            ShortcutMaintenanceRelease {
                version: "1.1.0".to_owned(),
                artifact_sha256: "c".repeat(64),
                manifest_sha256: "d".repeat(64),
                trust_policy_sha256: "e".repeat(64),
            },
            actions,
        )
        .unwrap()
    }

    #[test]
    fn confirmed_link_recovery_excludes_pending_and_receipt_boundaries() {
        let mut plan = plan();
        assert!(plan.confirmed_link_state(0).is_err());
        plan.begin_next().unwrap();
        assert!(plan.confirmed_link_state(0).is_err());
        plan.confirm_next(MaintenanceEvidence::PublicationRoot(object("5")))
            .unwrap();
        assert_eq!(
            plan.confirmed_link_state(0).unwrap(),
            MaintenanceLinkState::Original
        );
        assert!(plan.confirmed_link_state(1).is_err());
        plan.begin_next().unwrap();
        assert!(plan.confirmed_link_state(0).is_err());
        plan.confirm_next(MaintenanceEvidence::VerifiedPostcondition)
            .unwrap();
        assert_eq!(
            plan.confirmed_link_state(0).unwrap(),
            MaintenanceLinkState::Removed
        );
        plan.begin_next().unwrap();
        assert!(plan.confirmed_link_state(0).is_err());
        plan.confirm_next(MaintenanceEvidence::Link(ShortcutOutcome {
            object_id: object("6"),
            sha256: "a".repeat(64),
            size_bytes: 100,
        }))
        .unwrap();
        assert_eq!(
            plan.confirmed_link_state(0).unwrap(),
            MaintenanceLinkState::Replacement
        );
        plan.begin_receipt_replacement(b"replacement receipt")
            .unwrap();
        assert!(plan.confirmed_link_state(0).is_err());
    }

    #[test]
    fn maintenance_rejects_out_of_order_or_aliased_evidence() {
        let mut plan = plan();
        assert!(
            plan.confirm_next(MaintenanceEvidence::VerifiedPostcondition)
                .is_err()
        );
        assert_eq!(
            plan.begin_next().unwrap(),
            MaintenanceStep::PublishInactivePayload
        );
        assert!(plan.begin_next().is_err());
        assert!(
            plan.confirm_next(MaintenanceEvidence::PublicationRoot(object("1")))
                .is_err()
        );
        assert!(plan.pending());
        plan.confirm_next(MaintenanceEvidence::PublicationRoot(object("5")))
            .unwrap();
        assert_eq!(
            plan.begin_next().unwrap(),
            MaintenanceStep::RemoveOldLink(0)
        );
        plan.confirm_next(MaintenanceEvidence::VerifiedPostcondition)
            .unwrap();
        assert_eq!(
            plan.begin_next().unwrap(),
            MaintenanceStep::PublishNewLink(0)
        );
        let link = |id| {
            MaintenanceEvidence::Link(ShortcutOutcome {
                object_id: object(id),
                sha256: "a".repeat(64),
                size_bytes: 100,
            })
        };
        assert!(plan.confirm_next(link("3")).is_err());
        plan.confirm_next(link("6")).unwrap();
        assert_eq!(plan.next_step(), Some(MaintenanceStep::ReplaceReceipt));
        assert!(plan.begin_next().is_err());
        assert!(plan.begin_receipt_digest("e".repeat(64)).is_err());
        let bytes = b"replacement receipt";
        plan.begin_receipt_replacement(bytes).unwrap();
        assert!(plan.verify_replacement_receipt(b"changed").is_err());
        assert!(plan.verify_replacement_receipt(bytes).is_ok());
        assert!(
            plan.confirm_next(MaintenanceEvidence::ReceiptDigest("f".repeat(64)))
                .is_err()
        );
        assert!(plan.pending());
        plan.confirm_next(MaintenanceEvidence::ReceiptDigest(format!(
            "{:x}",
            Sha256::digest(bytes)
        )))
        .unwrap();
        for step in [
            MaintenanceStep::ActivatePayload,
            MaintenanceStep::CommitInstalledState,
        ] {
            assert_eq!(plan.begin_next().unwrap(), step);
            plan.confirm_next(MaintenanceEvidence::VerifiedPostcondition)
                .unwrap();
        }
        assert!(plan.is_complete());
        let mut restored: ShortcutMaintenancePlan =
            serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
        assert_eq!(restored, plan);
        assert!(restored.validate().is_ok());
        restored.desired.version = "0.9.0".to_owned();
        assert!(restored.validate().is_err());
    }
}
