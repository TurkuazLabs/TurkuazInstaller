// Dosya Yolu: REPO_ROOT/rust/crates/operation-journal/src/shortcut_plan.rs
// Amac: Ilk signed kisayol yayimlamasi icin kalici niyet ve sonuc kaniti
// Modul - Rust Repository Contract
// Version: 0.1.4
// Aciklama: Monoton action ilerlemesi, belirsiz kesinti ve receipt siniri
// Bagimli Oldugu Katman: Repo | Security

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest,
    integrations::{WindowsShortcutIntegration, WindowsShortcutLocation},
};

use super::JournalError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutPlanIdentity {
    pub artifact_sha256: String,
    pub manifest_sha256: String,
    pub trust_policy_sha256: String,
    pub user_sid_sha256: String,
    pub publication_root_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutIntent {
    pub action_id: String,
    pub name: String,
    pub desktop: bool,
    pub executable_relative_path: String,
    pub target_sha256: String,
    pub folder_object_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutOutcome {
    pub object_id: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutCreationPlan {
    identity: ShortcutPlanIdentity,
    actions: Vec<ShortcutIntent>,
    plan_sha256: String,
    outcomes: Vec<ShortcutOutcome>,
    pending: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt_sha256: Option<String>,
}

fn invalid(message: &'static str) -> JournalError {
    JournalError::InvalidEntry(message)
}

pub(super) fn valid_digest(value: &str) -> bool {
    ArtifactDigest::parse_sha256(value).is_ok_and(|digest| digest.as_str() == value)
}

pub(super) fn valid_object(value: &str) -> bool {
    let Some((volume, object)) = value.split_once(':') else {
        return false;
    };
    let hex = |part: &str, size| {
        part.len() == size
            && part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    };
    hex(volume, 16) && hex(object, 32) && object.bytes().any(|byte| byte != b'0')
}

impl ShortcutCreationPlan {
    pub fn new(
        identity: ShortcutPlanIdentity,
        actions: Vec<ShortcutIntent>,
    ) -> Result<Self, JournalError> {
        let mut plan = Self {
            identity,
            actions,
            plan_sha256: String::new(),
            outcomes: Vec::new(),
            pending: false,
            receipt_sha256: None,
        };
        plan.plan_sha256 = plan.digest()?;
        plan.validate()?;
        Ok(plan)
    }

    fn digest(&self) -> Result<String, JournalError> {
        let bytes =
            serde_json::to_vec(&(&self.identity, &self.actions)).map_err(JournalError::Json)?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    pub fn actions(&self) -> &[ShortcutIntent] {
        &self.actions
    }

    pub fn outcomes(&self) -> &[ShortcutOutcome] {
        &self.outcomes
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn is_complete(&self) -> bool {
        !self.pending && self.outcomes.len() == self.actions.len()
    }

    /// @dev-id TIZ-SHORTCUT-CREATION-RESUME-010
    /// Only a confirmed prefix may continue. The caller rebuilds every
    /// intent from signed policy, pinned targets and actual Known Folders.
    /// A pending publication may already have created an object; never
    /// infer its ownership or retry it merely because the path is absent.
    pub fn verify_resumable_identity(
        &self,
        expected: &ShortcutPlanIdentity,
        actions: &[ShortcutIntent],
    ) -> Result<(), JournalError> {
        self.validate()?;
        if self.pending
            || self.receipt_sha256.is_some()
            || &self.identity != expected
            || self.actions != actions
        {
            return Err(invalid("shortcut creation resume evidence mismatch"));
        }
        Ok(())
    }

    /// Check a complete plan against independently re-established identity.
    /// This does not authenticate the journal or authorize mutation.
    pub fn verify_completion_identity(
        &self,
        expected: &ShortcutPlanIdentity,
    ) -> Result<(), JournalError> {
        self.validate()?;
        if !self.is_complete() || &self.identity != expected {
            return Err(invalid("shortcut completion identity or progress mismatch"));
        }
        Ok(())
    }

    /// A separate monotonic checkpoint after every link outcome is durable.
    /// The caller must independently verify the published receipt bytes.
    pub fn confirm_receipt(&mut self, bytes: &[u8]) -> Result<(), JournalError> {
        if !self.is_complete() || self.receipt_sha256.is_some() {
            return Err(invalid("shortcut receipt cannot be confirmed"));
        }
        if bytes.is_empty() || bytes.len() > 128 * 1024 {
            return Err(invalid("shortcut receipt size is invalid"));
        }
        let mut candidate = self.clone();
        candidate.receipt_sha256 = Some(format!("{:x}", Sha256::digest(bytes)));
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }

    pub fn receipt_sha256(&self) -> Option<&str> {
        self.receipt_sha256.as_deref()
    }

    pub fn verify_receipt_bytes(&self, bytes: &[u8]) -> Result<(), JournalError> {
        if bytes.is_empty() || bytes.len() > 128 * 1024 {
            return Err(invalid("shortcut receipt size is invalid"));
        }
        if let Some(expected) = self.receipt_sha256.as_deref() {
            if expected != format!("{:x}", Sha256::digest(bytes)) {
                return Err(invalid("shortcut receipt digest mismatch"));
            }
        }
        Ok(())
    }

    pub fn plan_sha256(&self) -> &str {
        &self.plan_sha256
    }

    /// Persist this state before attempting the next no-clobber publication.
    pub fn begin_next(&mut self) -> Result<(), JournalError> {
        if self.pending || self.is_complete() {
            return Err(invalid("shortcut creation cannot start another action"));
        }
        self.pending = true;
        Ok(())
    }

    /// Caller must independently prove the exact observed object. This model
    /// does not infer successful publication from a filename or matching bytes.
    pub fn confirm_next(&mut self, outcome: ShortcutOutcome) -> Result<(), JournalError> {
        if !self.pending {
            return Err(invalid("shortcut creation has no pending action"));
        }
        let mut candidate = self.clone();
        candidate.outcomes.push(outcome);
        candidate.pending = false;
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<(), JournalError> {
        if self.actions.is_empty()
            || self.actions.len() > 32
            || self.outcomes.len() > self.actions.len()
            || (self.pending && self.outcomes.len() == self.actions.len())
            || self
                .receipt_sha256
                .as_deref()
                .is_some_and(|digest| !self.is_complete() || !valid_digest(digest))
            || !valid_object(&self.identity.publication_root_id)
            || ![
                &self.identity.artifact_sha256,
                &self.identity.manifest_sha256,
                &self.identity.trust_policy_sha256,
                &self.identity.user_sid_sha256,
            ]
            .into_iter()
            .all(|digest| valid_digest(digest))
            || self.digest()? != self.plan_sha256
        {
            return Err(invalid(
                "shortcut creation plan identity or progress is invalid",
            ));
        }
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for action in &self.actions {
            let location = if action.desktop {
                WindowsShortcutLocation::Desktop
            } else {
                WindowsShortcutLocation::StartMenu
            };
            let typed = WindowsShortcutIntegration::new(
                &action.action_id,
                &action.name,
                location,
                &action.executable_relative_path,
            )
            .map_err(|_| invalid("shortcut creation action is invalid"))?;
            if typed.id() != action.action_id
                || typed.name() != action.name
                || typed.executable_relative_path() != action.executable_relative_path
                || !valid_digest(&action.target_sha256)
                || !valid_object(&action.folder_object_id)
                || action.folder_object_id == self.identity.publication_root_id
                || !ids.insert(action.action_id.as_str())
                || !names.insert((&action.folder_object_id, action.name.to_lowercase()))
            {
                return Err(invalid("shortcut creation action is ambiguous"));
            }
        }
        let mut objects = HashSet::new();
        for (action, outcome) in self.actions.iter().zip(&self.outcomes) {
            if !valid_object(&outcome.object_id)
                || !valid_digest(&outcome.sha256)
                || !(1..=1024 * 1024).contains(&outcome.size_bytes)
                || outcome.object_id[..16] != action.folder_object_id[..16]
                || outcome.object_id == self.identity.publication_root_id
                || self
                    .actions
                    .iter()
                    .any(|item| item.folder_object_id == outcome.object_id)
                || !objects.insert(outcome.object_id.as_str())
            {
                return Err(invalid("shortcut creation outcome is invalid"));
            }
        }
        Ok(())
    }

    pub(super) fn follows(&self, previous: &Self) -> bool {
        if self.identity != previous.identity
            || self.actions != previous.actions
            || self.plan_sha256 != previous.plan_sha256
            || !self.outcomes.starts_with(&previous.outcomes)
        {
            return false;
        }
        if previous.receipt_sha256.is_some() {
            return self == previous;
        }
        if self.receipt_sha256.is_some() {
            return previous.is_complete()
                && self.is_complete()
                && self.outcomes == previous.outcomes;
        }
        self == previous
            || (!previous.pending && self.pending && self.outcomes == previous.outcomes)
            || (previous.pending
                && !self.pending
                && self.outcomes.len() == previous.outcomes.len() + 1)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn object(byte: &str) -> String {
        format!("{}:{}", "1".repeat(16), byte.repeat(32))
    }

    pub(crate) fn fixture() -> ShortcutCreationPlan {
        ShortcutCreationPlan::new(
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
        .unwrap()
    }

    #[test]
    fn resume_requires_exact_identity_and_confirmed_prefix() {
        let mut plan = fixture();
        let identity = plan.identity.clone();
        let actions = plan.actions.clone();
        assert!(plan.verify_resumable_identity(&identity, &actions).is_ok());
        let mut wrong = actions.clone();
        wrong[0].target_sha256 = "9".repeat(64);
        assert!(plan.verify_resumable_identity(&identity, &wrong).is_err());
        let mut wrong_identity = identity.clone();
        wrong_identity.manifest_sha256 = "9".repeat(64);
        assert!(
            plan.verify_resumable_identity(&wrong_identity, &actions)
                .is_err()
        );
        plan.begin_next().unwrap();
        assert!(plan.verify_resumable_identity(&identity, &actions).is_err());
        plan.confirm_next(ShortcutOutcome {
            object_id: object("3"),
            sha256: "f".repeat(64),
            size_bytes: 100,
        })
        .unwrap();
        assert!(plan.verify_resumable_identity(&identity, &actions).is_ok());
        plan.confirm_receipt(b"receipt").unwrap();
        assert!(plan.verify_resumable_identity(&identity, &actions).is_err());
    }

    #[test]
    fn creation_progress_requires_intent_and_distinct_object() {
        let mut plan = fixture();
        let original = plan.clone();
        let outcome = ShortcutOutcome {
            object_id: object("3"),
            sha256: "f".repeat(64),
            size_bytes: 100,
        };
        assert!(plan.confirm_receipt(b"receipt").is_err());
        assert!(plan.confirm_next(outcome.clone()).is_err());
        plan.begin_next().unwrap();
        let pending = plan.clone();
        assert!(pending.follows(&original));
        assert!(plan.begin_next().is_err());
        let mut alias = outcome.clone();
        alias.object_id = object("2");
        assert!(plan.confirm_next(alias).is_err());
        assert_eq!(plan, pending);
        plan.confirm_next(outcome).unwrap();
        assert!(plan.is_complete());
        assert!(plan.follows(&pending));
        assert!(!plan.follows(&original));
        assert!(!pending.follows(&plan));
        assert!(pending.verify_completion_identity(&plan.identity).is_err());
        assert!(plan.verify_completion_identity(&plan.identity).is_ok());
        let mut changed_identity = plan.identity.clone();
        changed_identity.user_sid_sha256 = "a".repeat(64);
        assert!(plan.verify_completion_identity(&changed_identity).is_err());
        let completed = plan.clone();
        assert!(plan.confirm_receipt(&[]).is_err());
        plan.confirm_receipt(b"receipt").unwrap();
        assert!(plan.receipt_sha256().is_some());
        assert!(plan.follows(&completed));
        assert!(!completed.follows(&plan));
        assert!(!plan.follows(&pending));
        assert!(plan.confirm_receipt(b"replacement").is_err());
        assert!(plan.verify_receipt_bytes(b"receipt").is_ok());
        assert!(plan.verify_receipt_bytes(b"changed").is_err());
        let restored: ShortcutCreationPlan =
            serde_json::from_slice(&serde_json::to_vec(&plan).unwrap()).unwrap();
        assert_eq!(restored, plan);
    }
}
