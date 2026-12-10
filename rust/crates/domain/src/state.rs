// Dosya Yolu: REPO_ROOT/rust/crates/domain/src/state.rs
// Amac: Kurulu package bilgisini storage bagimsiz typed domain modeli olarak tasimak
// Modul - Rust Domain
// Version: 0.3.1
// Aciklama: Package, SemVer, release channel ve hedef yolu kurulu state kaydinda birlestirir
// Bagimli Oldugu Katman: Model | Service

use crate::{
    artifact_digest::ArtifactDigest, package_id::PackageId, release_channel::ReleaseChannel,
    semantic_version::SemanticVersion,
};

/// The exact receipt and user identity retained after integration journal
/// retirement. These are consistency anchors, not an authenticated signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledShortcutEvidence {
    receipt_sha256: ArtifactDigest,
    user_sid_sha256: ArtifactDigest,
    artifact_sha256: ArtifactDigest,
}

impl InstalledShortcutEvidence {
    pub fn new(
        receipt_sha256: ArtifactDigest,
        user_sid_sha256: ArtifactDigest,
        artifact_sha256: ArtifactDigest,
    ) -> Self {
        Self {
            receipt_sha256,
            user_sid_sha256,
            artifact_sha256,
        }
    }

    pub fn receipt_sha256(&self) -> &ArtifactDigest {
        &self.receipt_sha256
    }

    pub fn user_sid_sha256(&self) -> &ArtifactDigest {
        &self.user_sid_sha256
    }

    pub fn artifact_sha256(&self) -> &ArtifactDigest {
        &self.artifact_sha256
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPackageState {
    package_id: PackageId,
    version: SemanticVersion,
    channel: ReleaseChannel,
    target_path: String,
    shortcut_evidence: Option<InstalledShortcutEvidence>,
}

impl InstalledPackageState {
    pub fn new(
        package_id: PackageId,
        version: SemanticVersion,
        channel: ReleaseChannel,
        target_path: &str,
    ) -> Self {
        Self {
            package_id,
            version,
            channel,
            target_path: target_path.to_owned(),
            shortcut_evidence: None,
        }
    }

    pub fn with_shortcut_evidence(mut self, evidence: InstalledShortcutEvidence) -> Self {
        self.shortcut_evidence = Some(evidence);
        self
    }

    pub fn shortcut_evidence(&self) -> Option<&InstalledShortcutEvidence> {
        self.shortcut_evidence.as_ref()
    }

    pub fn package_id(&self) -> &PackageId {
        &self.package_id
    }

    pub fn version(&self) -> &SemanticVersion {
        &self.version
    }

    pub const fn channel(&self) -> ReleaseChannel {
        self.channel
    }

    pub fn target_path(&self) -> &str {
        &self.target_path
    }
}
