// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/verified_bundle.rs
// Amac: Offline imzali surum kaynagini tek dogrulama akisinda edinmek
// Modul - Rust Application
// Version: 0.1.1
// Aciklama: Bounded manifest, CMS trust snapshot, package kimligi ve artifact dogrulamasi
// Bagimli Oldugu Katman: Application | Security | Package Engine

use std::{
    error::Error,
    io,
    path::{Path, PathBuf},
    process,
};

use sha2::{Digest, Sha256};
use turkuaz_installer_artifact_validation::{VerifiedArtifact, verify_staged_artifact};
use turkuaz_installer_domain::{
    package_id::PackageId, release::PackageRelease, semantic_version::SemanticVersion,
};
use turkuaz_installer_manifest_pipeline::read_verified_release;
use turkuaz_installer_manifest_trust_store::YamlManifestTrustPolicyRepository;
use turkuaz_installer_metadata::{MAXIMUM_DETACHED_SIGNATURE_BYTES, MAXIMUM_MANIFEST_BYTES};
use turkuaz_installer_package_engine::extract_setup_bundle;

use super::read_bounded_local_file;

struct ExtractionGuard(PathBuf);

impl Drop for ExtractionGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) struct VerifiedBundle {
    pub(super) release: PackageRelease,
    pub(super) artifact: VerifiedArtifact,
    pub(super) trust_policy_sha256: String,
    #[cfg(windows)]
    manifest_sha256: String,
    extraction: ExtractionGuard,
}

impl VerifiedBundle {
    pub(super) fn extraction_root(&self) -> &Path {
        &self.extraction.0
    }

    #[cfg(windows)]
    pub(super) fn shortcut_source(
        &self,
    ) -> Result<turkuaz_installer_install_workflow::VerifiedShortcutSource, Box<dyn Error>> {
        use turkuaz_installer_domain::artifact_digest::ArtifactDigest;
        use turkuaz_installer_install_workflow::VerifiedShortcutSource;

        Ok(VerifiedShortcutSource {
            manifest_sha256: ArtifactDigest::parse_sha256(&self.manifest_sha256)?,
            trust_policy_sha256: ArtifactDigest::parse_sha256(&self.trust_policy_sha256)?,
        })
    }
}

/// @dev-id TIZ-BUNDLE-SOURCE-010
/// Use one independent signed source for installation or read-only auditing.
/// The owned extraction guard must remain alive until artifact use is complete.
/// This function neither creates an operation journal nor modifies deployment state.
pub(super) async fn load(
    bundle_path: PathBuf,
    trust_path: &Path,
    data_root: &Path,
    package_id: &PackageId,
    expected_version: Option<&SemanticVersion>,
) -> Result<VerifiedBundle, Box<dyn Error>> {
    let (policy_bytes, _) = read_bounded_local_file(trust_path, 1024 * 1024)?;
    let trust_store = YamlManifestTrustPolicyRepository::from_snapshot(&policy_bytes)?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let extraction = data_root.join(format!(".setup-bundle-{}-{nonce}", process::id()));
    let files = tokio::task::spawn_blocking(move || extract_setup_bundle(bundle_path, extraction))
        .await??;
    let extraction = ExtractionGuard(files.root().to_path_buf());
    let (manifest, manifest_length) =
        read_bounded_local_file(files.manifest_path(), MAXIMUM_MANIFEST_BYTES)?;
    let (signature, signature_length) =
        read_bounded_local_file(files.signature_path(), MAXIMUM_DETACHED_SIGNATURE_BYTES)?;
    let release = read_verified_release(
        &mut std::io::Cursor::new(manifest.as_slice()),
        &mut std::io::Cursor::new(signature.as_slice()),
        Some(manifest_length),
        Some(signature_length),
        package_id,
        &trust_store,
    )
    .await?;
    if expected_version.is_some_and(|version| release.version() != version) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Signed audit bundle version does not match the requested version.",
        )
        .into());
    }
    let artifact = verify_staged_artifact(files.artifact_path(), release.artifact()).await?;
    Ok(VerifiedBundle {
        release,
        artifact,
        trust_policy_sha256: format!("{:x}", Sha256::digest(&policy_bytes)),
        #[cfg(windows)]
        manifest_sha256: format!("{:x}", Sha256::digest(&manifest)),
        extraction,
    })
}
