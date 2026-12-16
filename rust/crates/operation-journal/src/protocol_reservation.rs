// Dosya Yolu: REPO_ROOT/rust/crates/operation-journal/src/protocol_reservation.rs
// Amac: Signed protokol rezervasyonunun degismez kanitini ve sirali durumunu modellemek
// Modul - Rust Repository Contract
// Version: 0.1.0
// Aciklama: Bounded JSON, exact marker ve intent oncesi mutation reddi
// Bagimli Oldugu Katman: Repo | Security

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use turkuaz_installer_domain::{
    integrations::WindowsProtocolIntegration, package_id::PackageId,
    semantic_version::SemanticVersion,
};
use uuid::Uuid;

use super::{
    JournalError,
    shortcut_plan::{valid_digest, valid_object},
};

const MAX_PLAN_BYTES: usize = 16 * 1024;
const MAX_TARGET_BYTES: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ProtocolReservationIdentity {
    pub package_id: String,
    pub version: String,
    pub operation_id: Uuid,
    pub artifact_sha256: String,
    pub manifest_sha256: String,
    pub trust_policy_sha256: String,
    pub user_sid_sha256: String,
    pub publication_root_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ProtocolReservationIntent {
    pub scheme: String,
    pub executable_relative_path: String,
    pub target_sha256: String,
    pub target_size_bytes: u64,
    pub reservation_marker: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProtocolReservationState {
    Planned,
    Pending,
    Confirmed,
}

/// One reservation intent, not an active protocol registration. The caller
/// must establish signed release and live registry evidence independently.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ProtocolReservationPlan {
    identity: ProtocolReservationIdentity,
    intent: ProtocolReservationIntent,
    plan_sha256: String,
    state: ProtocolReservationState,
}

fn invalid(message: &'static str) -> JournalError {
    JournalError::InvalidEntry(message)
}

impl ProtocolReservationPlan {
    pub fn new(
        identity: ProtocolReservationIdentity,
        intent: ProtocolReservationIntent,
    ) -> Result<Self, JournalError> {
        let mut plan = Self {
            identity,
            intent,
            plan_sha256: String::new(),
            state: ProtocolReservationState::Planned,
        };
        plan.plan_sha256 = plan.digest()?;
        plan.validate()?;
        Ok(plan)
    }

    fn digest(&self) -> Result<String, JournalError> {
        let bytes = serde_json::to_vec(&(
            "turkuaz-protocol-reservation-plan-v1",
            &self.identity,
            &self.intent,
        ))
        .map_err(JournalError::Json)?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    pub fn identity(&self) -> &ProtocolReservationIdentity {
        &self.identity
    }

    pub fn intent(&self) -> &ProtocolReservationIntent {
        &self.intent
    }

    pub const fn state(&self) -> ProtocolReservationState {
        self.state
    }

    pub fn validate(&self) -> Result<(), JournalError> {
        let identity = &self.identity;
        let intent = &self.intent;
        if identity.operation_id.is_nil()
            || !PackageId::parse(&identity.package_id)
                .is_ok_and(|id| id.as_str() == identity.package_id)
            || !SemanticVersion::parse(&identity.version)
                .is_ok_and(|version| version.to_string() == identity.version)
            || !valid_object(&identity.publication_root_id)
            || ![
                &identity.artifact_sha256,
                &identity.manifest_sha256,
                &identity.trust_policy_sha256,
                &identity.user_sid_sha256,
                &intent.target_sha256,
                &intent.reservation_marker,
            ]
            .into_iter()
            .all(|digest| valid_digest(digest))
            || !(1..=MAX_TARGET_BYTES).contains(&intent.target_size_bytes)
            || self.digest()? != self.plan_sha256
        {
            return Err(invalid("protocol reservation identity is invalid"));
        }
        let action = WindowsProtocolIntegration::new(
            &intent.scheme,
            &intent.executable_relative_path,
        )
        .map_err(|_| invalid("protocol reservation action is invalid"))?;
        if action.scheme() != intent.scheme
            || action.executable_relative_path() != intent.executable_relative_path
        {
            return Err(invalid("protocol reservation action is not canonical"));
        }
        Ok(())
    }

    /// Bounded representation for future integration with the package journal.
    pub fn encode(&self) -> Result<Vec<u8>, JournalError> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(JournalError::Json)?;
        if bytes.len() > MAX_PLAN_BYTES {
            return Err(invalid("protocol reservation plan exceeds size limit"));
        }
        Ok(bytes)
    }

    /// The expected identity and intent must be reconstructed from trusted
    /// release and target evidence, never taken from the stored JSON itself.
    pub fn decode(
        bytes: &[u8],
        identity: &ProtocolReservationIdentity,
        intent: &ProtocolReservationIntent,
    ) -> Result<Self, JournalError> {
        if bytes.len() > MAX_PLAN_BYTES {
            return Err(invalid("protocol reservation plan exceeds size limit"));
        }
        let plan: Self = serde_json::from_slice(bytes).map_err(JournalError::Json)?;
        plan.validate()?;
        if plan.identity() != identity || plan.intent() != intent {
            return Err(invalid("protocol reservation evidence mismatch"));
        }
        Ok(plan)
    }

    /// The next checkpoint must be persisted before attempting key creation.
    /// Pending state is ambiguous after a crash and cannot be begun again.
    pub fn begin(&mut self) -> Result<(), JournalError> {
        self.validate()?;
        if self.state != ProtocolReservationState::Planned {
            return Err(invalid("protocol reservation is not planned"));
        }
        self.state = ProtocolReservationState::Pending;
        Ok(())
    }

    /// Caller independently verified the exact reservation in the trusted
    /// registry location. Marker equality alone is not an ownership proof.
    pub fn confirm(&mut self, observed_marker: &str) -> Result<(), JournalError> {
        self.validate()?;
        if self.state != ProtocolReservationState::Pending
            || observed_marker != self.intent.reservation_marker
        {
            return Err(invalid("protocol reservation confirmation mismatch"));
        }
        self.state = ProtocolReservationState::Confirmed;
        Ok(())
    }

    /// Only identical checkpoints or exactly one forward transition.
    /// Not an authorization to mutate the registry or delete a journal.
    pub fn follows(&self, previous: &Self) -> bool {
        self.validate().is_ok()
            && previous.validate().is_ok()
            && self.identity == previous.identity
            && self.intent == previous.intent
            && self.plan_sha256 == previous.plan_sha256
            && (self.state == previous.state
                || matches!(
                    (previous.state, self.state),
                    (
                        ProtocolReservationState::Planned,
                        ProtocolReservationState::Pending
                    ) | (
                        ProtocolReservationState::Pending,
                        ProtocolReservationState::Confirmed
                    )
                ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> ProtocolReservationPlan {
        ProtocolReservationPlan::new(
            ProtocolReservationIdentity {
                package_id: "qa.protocol".to_owned(),
                version: "1.0.0".to_owned(),
                operation_id: Uuid::new_v4(),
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
        .unwrap()
    }

    #[test]
    fn reservation_checkpoint_requires_pending_intent_and_exact_marker() {
        let initial = fixture();
        let mut plan = initial.clone();
        let marker = plan.intent().reservation_marker.clone();
        assert!(plan.confirm(&marker).is_err());
        plan.begin().unwrap();
        assert!(plan.follows(&initial));
        let pending = ProtocolReservationPlan::decode(
            &plan.encode().unwrap(),
            initial.identity(),
            initial.intent(),
        )
        .unwrap();
        assert_eq!(pending.state(), ProtocolReservationState::Pending);
        assert!(plan.begin().is_err());
        assert!(plan.confirm(&"0".repeat(64)).is_err());
        assert_eq!(plan, pending);
        plan.confirm(&marker).unwrap();
        assert!(plan.follows(&pending));
        assert!(!plan.follows(&initial));
        assert!(!pending.follows(&plan));
        assert!(plan.confirm(&marker).is_err());
        assert_eq!(
            ProtocolReservationPlan::decode(
                &plan.encode().unwrap(),
                initial.identity(),
                initial.intent(),
            )
            .unwrap(),
            plan
        );
    }

    #[test]
    fn reservation_decode_rejects_changed_evidence_and_oversized_data() {
        let plan = fixture();
        let bytes = plan.encode().unwrap();
        let mut other = plan.identity().clone();
        other.operation_id = Uuid::new_v4();
        assert!(ProtocolReservationPlan::decode(&bytes, &other, plan.intent()).is_err());
        let mut intent = plan.intent().clone();
        intent.reservation_marker = "0".repeat(64);
        assert!(ProtocolReservationPlan::decode(&bytes, plan.identity(), &intent).is_err());
        let mut changed = plan.clone();
        changed.intent = intent;
        assert!(changed.encode().is_err());
        let mut intent = plan.intent().clone();
        intent.scheme = "TZ-example".to_owned();
        assert!(ProtocolReservationPlan::new(plan.identity().clone(), intent).is_err());
        assert!(
            ProtocolReservationPlan::decode(
                &vec![0; MAX_PLAN_BYTES + 1],
                plan.identity(),
                plan.intent(),
            )
            .is_err()
        );
    }
}
