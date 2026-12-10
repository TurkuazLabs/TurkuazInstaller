// Dosya Yolu: REPO_ROOT/rust/crates/install-state-store/src/lib.rs
// Amac: Kurulu package state kayitlarini kalici JSON dosyalarinda yonetmek
// Modul - Rust Library
// Version: 0.3.4
// Aciklama: Bounded okuma, deterministik listeleme ve atomik state guncellemesi saglar
// Bagimli Oldugu Katman: Repo

use std::{
    error::Error,
    fmt, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tokio::{
    fs::{self, OpenOptions},
    io::{AsyncReadExt, AsyncWriteExt},
};
use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest,
    package_id::PackageId,
    release_channel::ReleaseChannel,
    semantic_version::SemanticVersion,
    state::{InstalledPackageState, InstalledShortcutEvidence},
};
use uuid::Uuid;

const MAX_STATE_BYTES: u64 = 1024 * 1024;
const STATE_EXTENSION: &str = "json";

#[derive(Debug)]
pub enum InstallStateStoreError {
    Io(io::Error),
    Json(serde_json::Error),
    InvalidState(&'static str),
}

impl fmt::Display for InstallStateStoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "Install state I/O failed: {error}"),
            Self::Json(error) => write!(formatter, "Install state JSON is invalid: {error}"),
            Self::InvalidState(message) => {
                write!(formatter, "Install state is invalid: {message}")
            }
        }
    }
}

impl Error for InstallStateStoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::InvalidState(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct JsonInstallStateRepositoryOptions {
    root_directory: PathBuf,
}

impl JsonInstallStateRepositoryOptions {
    pub fn new(root_directory: impl AsRef<Path>) -> io::Result<Self> {
        let root_directory = root_directory.as_ref();
        if root_directory.as_os_str().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Install state root directory cannot be empty",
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

/// Private removal evidence survives deletion of the ordinary installed
/// record. It is a consistency anchor, not a cryptographic signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutRemovalAnchor {
    pub state: InstalledPackageState,
    pub operation_id: Uuid,
    pub plan_sha256: ArtifactDigest,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct ShortcutRemovalAnchorDocument {
    state: StateDocument,
    operation_id: Uuid,
    plan_sha256: String,
}

#[derive(Debug, Clone)]
pub struct JsonInstallStateRepository {
    options: JsonInstallStateRepositoryOptions,
}

impl JsonInstallStateRepository {
    pub fn new(options: JsonInstallStateRepositoryOptions) -> Self {
        Self { options }
    }

    pub async fn get(
        &self,
        package_id: &PackageId,
    ) -> Result<Option<InstalledPackageState>, InstallStateStoreError> {
        let path = self.path_for(package_id);
        let document = match read_document(&path).await {
            Ok(document) => document,
            Err(InstallStateStoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let state = document.into_state()?;
        if state.package_id() != package_id {
            return Err(InstallStateStoreError::InvalidState(
                "package ID does not match its file name",
            ));
        }
        Ok(Some(state))
    }

    pub async fn list(&self) -> Result<Vec<InstalledPackageState>, InstallStateStoreError> {
        let mut directory = match fs::read_dir(self.options.root_directory()).await {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(InstallStateStoreError::Io(error)),
        };

        let mut paths = Vec::new();
        while let Some(entry) = directory
            .next_entry()
            .await
            .map_err(InstallStateStoreError::Io)?
        {
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|extension| extension == STATE_EXTENSION)
            {
                paths.push(path);
            }
        }
        paths.sort_by(|left, right| left.file_name().cmp(&right.file_name()));

        let mut states = Vec::with_capacity(paths.len());
        for path in paths {
            let document = read_document(&path).await?;
            let state = document.into_state()?;
            let expected_name = format!("{}.{}", state.package_id(), STATE_EXTENSION);
            if path
                .file_name()
                .is_none_or(|name| name != expected_name.as_str())
            {
                return Err(InstallStateStoreError::InvalidState(
                    "package ID does not match its file name",
                ));
            }
            states.push(state);
        }
        Ok(states)
    }

    /// @dev-id TIZ-STATE-010
    /// @purpose Persist installed package version, channel, and target state.
    /// @reason Subsequent update, repair, rollback, and uninstall workflows need an authoritative local record.
    /// @contract Serializes the existing PascalCase/numeric-enum JSON shape and atomically replaces the package file.
    /// @depends Tokio filesystem, serde JSON, and Community domain types.
    pub async fn save(&self, state: &InstalledPackageState) -> Result<(), InstallStateStoreError> {
        if self
            .get_shortcut_removal_anchor(state.package_id())
            .await?
            .is_some()
        {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut removal anchor reserves installed state",
            ));
        }
        if let Some(previous) = self.get(state.package_id()).await? {
            if previous.shortcut_evidence().is_some() && previous != *state {
                return Err(InstallStateStoreError::InvalidState(
                    "shortcut installation requires dedicated state transition",
                ));
            }
        }
        self.write_state_document(state).await
    }

    /// @dev-id TIZ-STATE-SHORTCUT-MAINTENANCE-010
    /// Caller holds the package lock and independently verifies the signed
    /// releases, active publication, new receipt and durable commit intent.
    /// Ordinary save/delete remain blocked for changed shortcut-bound state.
    pub async fn replace_bound_shortcut_state(
        &self,
        expected: &InstalledPackageState,
        replacement: &InstalledPackageState,
    ) -> Result<(), InstallStateStoreError> {
        let old = expected
            .shortcut_evidence()
            .ok_or(InstallStateStoreError::InvalidState(
                "maintenance old shortcut binding missing",
            ))?;
        let new = replacement
            .shortcut_evidence()
            .ok_or(InstallStateStoreError::InvalidState(
                "maintenance new shortcut binding missing",
            ))?;
        if expected.package_id() != replacement.package_id()
            || expected.channel() != replacement.channel()
            || expected.target_path() != replacement.target_path()
            || old.user_sid_sha256() != new.user_sid_sha256()
            || old.receipt_sha256() == new.receipt_sha256()
            || replacement
                .version()
                .compare_precedence(expected.version())
                .is_lt()
            || (replacement
                .version()
                .compare_precedence(expected.version())
                .is_eq()
                && (replacement.version() != expected.version()
                    || old.artifact_sha256() != new.artifact_sha256()))
            || self
                .get_shortcut_removal_anchor(expected.package_id())
                .await?
                .is_some()
            || self.get(expected.package_id()).await?.as_ref() != Some(expected)
        {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut maintenance state transition refused",
            ));
        }
        self.write_state_document(replacement).await?;
        if self.get(replacement.package_id()).await?.as_ref() != Some(replacement) {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut maintenance state readback mismatch",
            ));
        }
        Ok(())
    }

    async fn write_state_document(
        &self,
        state: &InstalledPackageState,
    ) -> Result<(), InstallStateStoreError> {
        fs::create_dir_all(self.options.root_directory())
            .await
            .map_err(InstallStateStoreError::Io)?;

        let path = self.path_for(state.package_id());
        let temporary_path = path.with_extension(format!("tmp-{}", Uuid::new_v4()));
        let document = StateDocument::from_state(state);
        let bytes = serde_json::to_vec_pretty(&document).map_err(InstallStateStoreError::Json)?;

        let write_result = async {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temporary_path)
                .await
                .map_err(InstallStateStoreError::Io)?;
            file.write_all(&bytes)
                .await
                .map_err(InstallStateStoreError::Io)?;
            file.sync_all().await.map_err(InstallStateStoreError::Io)?;
            drop(file);
            fs::rename(&temporary_path, &path)
                .await
                .map_err(InstallStateStoreError::Io)
        }
        .await;

        if write_result.is_err() {
            let _ = fs::remove_file(&temporary_path).await;
        }
        write_result
    }

    pub async fn delete(&self, package_id: &PackageId) -> Result<(), InstallStateStoreError> {
        if self
            .get(package_id)
            .await?
            .is_some_and(|state| state.shortcut_evidence().is_some())
        {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut installation requires dedicated state removal",
            ));
        }
        match fs::remove_file(self.path_for(package_id)).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(InstallStateStoreError::Io(error)),
        }
    }

    /// Caller holds the package lock and has durably recorded the verified
    /// uninstall intent. Never remove a different or ordinary state record.
    pub async fn delete_bound_shortcut_state(
        &self,
        expected: &InstalledPackageState,
    ) -> Result<(), InstallStateStoreError> {
        if expected.shortcut_evidence().is_none()
            || self.get(expected.package_id()).await?.as_ref() != Some(expected)
        {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut installed state changed before removal",
            ));
        }
        fs::remove_file(self.path_for(expected.package_id()))
            .await
            .map_err(InstallStateStoreError::Io)
    }

    /// Caller holds the package lock and owns the private state root.
    /// A missing, malformed or conflicting anchor never authorizes replay.
    pub async fn get_shortcut_removal_anchor(
        &self,
        package_id: &PackageId,
    ) -> Result<Option<ShortcutRemovalAnchor>, InstallStateStoreError> {
        let path = self.removal_anchor_path(package_id);
        let file = match fs::File::open(&path).await {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(InstallStateStoreError::Io(error)),
        };
        let metadata = file.metadata().await.map_err(InstallStateStoreError::Io)?;
        if !metadata.is_file() || metadata.len() > MAX_STATE_BYTES {
            return Err(InstallStateStoreError::InvalidState(
                "invalid shortcut removal anchor object",
            ));
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_STATE_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(InstallStateStoreError::Io)?;
        if bytes.len() as u64 != metadata.len() {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut removal anchor length changed",
            ));
        }
        let document: ShortcutRemovalAnchorDocument =
            serde_json::from_slice(&bytes).map_err(InstallStateStoreError::Json)?;
        let state = document.state.into_state()?;
        if state.package_id() != package_id
            || state.shortcut_evidence().is_none()
            || document.operation_id.is_nil()
        {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut removal anchor identity is invalid",
            ));
        }
        let plan_sha256 = ArtifactDigest::parse_sha256(&document.plan_sha256)
            .map_err(|_| InstallStateStoreError::InvalidState("invalid removal plan digest"))?;
        if plan_sha256.as_str() != document.plan_sha256 {
            return Err(InstallStateStoreError::InvalidState(
                "noncanonical removal plan digest",
            ));
        }
        Ok(Some(ShortcutRemovalAnchor {
            state,
            operation_id: document.operation_id,
            plan_sha256,
        }))
    }

    /// Retain the exact installed state before its destructive transition.
    /// No replacement: a partial or conflicting file blocks recovery.
    pub async fn retain_shortcut_removal_anchor(
        &self,
        anchor: &ShortcutRemovalAnchor,
    ) -> Result<(), InstallStateStoreError> {
        let package = anchor.state.package_id();
        if anchor.state.shortcut_evidence().is_none()
            || anchor.operation_id.is_nil()
            || self.get(package).await?.as_ref() != Some(&anchor.state)
        {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut removal anchor requires exact installed state",
            ));
        }
        if let Some(previous) = self.get_shortcut_removal_anchor(package).await? {
            if previous == *anchor {
                return Ok(());
            }
            return Err(InstallStateStoreError::InvalidState(
                "shortcut removal anchor already exists",
            ));
        }
        let document = ShortcutRemovalAnchorDocument {
            state: StateDocument::from_state(&anchor.state),
            operation_id: anchor.operation_id,
            plan_sha256: anchor.plan_sha256.to_string(),
        };
        let bytes = serde_json::to_vec(&document).map_err(InstallStateStoreError::Json)?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut removal anchor exceeds size limit",
            ));
        }
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(self.removal_anchor_path(package))
            .await
            .map_err(InstallStateStoreError::Io)?;
        file.write_all(&bytes)
            .await
            .map_err(InstallStateStoreError::Io)?;
        file.sync_all().await.map_err(InstallStateStoreError::Io)?;
        drop(file);
        if self.get_shortcut_removal_anchor(package).await?.as_ref() != Some(anchor) {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut removal anchor readback mismatch",
            ));
        }
        Ok(())
    }

    /// Caller has confirmed complete uninstall and retired the journal.
    /// Never remove the anchor of a different operation.
    pub async fn clear_shortcut_removal_anchor(
        &self,
        expected: &ShortcutRemovalAnchor,
    ) -> Result<(), InstallStateStoreError> {
        let package = expected.state.package_id();
        if self.get(package).await?.is_some()
            || self.get_shortcut_removal_anchor(package).await?.as_ref() != Some(expected)
        {
            return Err(InstallStateStoreError::InvalidState(
                "shortcut removal anchor cleanup mismatch",
            ));
        }
        fs::remove_file(self.removal_anchor_path(package))
            .await
            .map_err(InstallStateStoreError::Io)
    }

    fn removal_anchor_path(&self, package_id: &PackageId) -> PathBuf {
        self.options
            .root_directory()
            .join(format!("{}.shortcut-removal", package_id.as_str()))
    }

    fn path_for(&self, package_id: &PackageId) -> PathBuf {
        self.options
            .root_directory()
            .join(format!("{}.{}", package_id.as_str(), STATE_EXTENSION))
    }
}

async fn read_document(path: &Path) -> Result<StateDocument, InstallStateStoreError> {
    let file = fs::File::open(path)
        .await
        .map_err(InstallStateStoreError::Io)?;
    let file_length = file
        .metadata()
        .await
        .map_err(InstallStateStoreError::Io)?
        .len();
    if file_length > MAX_STATE_BYTES {
        return Err(InstallStateStoreError::InvalidState(
            "state document exceeds the 1 MiB limit",
        ));
    }

    let mut bytes = Vec::with_capacity(file_length as usize);
    file.take(MAX_STATE_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(InstallStateStoreError::Io)?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(InstallStateStoreError::InvalidState(
            "state document exceeds the 1 MiB limit",
        ));
    }
    serde_json::from_slice(&bytes).map_err(InstallStateStoreError::Json)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StateDocument {
    package_id: String,
    version: String,
    channel: i32,
    target_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shortcut_evidence: Option<ShortcutEvidenceDocument>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct ShortcutEvidenceDocument {
    receipt_sha256: String,
    user_sid_sha256: String,
    artifact_sha256: String,
}

impl StateDocument {
    fn from_state(state: &InstalledPackageState) -> Self {
        Self {
            package_id: state.package_id().to_string(),
            version: state.version().to_string(),
            channel: match state.channel() {
                ReleaseChannel::Stable => 0,
                ReleaseChannel::Beta => 1,
            },
            target_path: state.target_path().to_owned(),
            shortcut_evidence: state
                .shortcut_evidence()
                .map(|evidence| ShortcutEvidenceDocument {
                    receipt_sha256: evidence.receipt_sha256().to_string(),
                    user_sid_sha256: evidence.user_sid_sha256().to_string(),
                    artifact_sha256: evidence.artifact_sha256().to_string(),
                }),
        }
    }

    fn into_state(self) -> Result<InstalledPackageState, InstallStateStoreError> {
        let package_id = PackageId::parse(&self.package_id)
            .map_err(|_| InstallStateStoreError::InvalidState("package ID is invalid"))?;
        let version = SemanticVersion::parse(&self.version)
            .map_err(|_| InstallStateStoreError::InvalidState("version is invalid"))?;
        let channel = match self.channel {
            0 => ReleaseChannel::Stable,
            1 => ReleaseChannel::Beta,
            _ => {
                return Err(InstallStateStoreError::InvalidState(
                    "release channel value is unknown",
                ));
            }
        };

        let mut state = InstalledPackageState::new(package_id, version, channel, &self.target_path);
        if let Some(evidence) = self.shortcut_evidence {
            let parse = |value: &str| {
                ArtifactDigest::parse_sha256(value).map_err(|_| {
                    InstallStateStoreError::InvalidState("invalid shortcut evidence digest")
                })
            };
            state = state.with_shortcut_evidence(InstalledShortcutEvidence::new(
                parse(&evidence.receipt_sha256)?,
                parse(&evidence.user_sid_sha256)?,
                parse(&evidence.artifact_sha256)?,
            ));
        }
        Ok(state)
    }
}

#[cfg(test)]
mod shortcut_state_tests {
    use super::*;

    #[tokio::test]
    async fn shortcut_evidence_roundtrips_and_blocks_ordinary_state_loss() {
        let root = std::env::temp_dir().join(format!("ti-state-{}", Uuid::new_v4()));
        let repo =
            JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(&root).unwrap());
        let package = PackageId::parse("qa.shortcut-state").unwrap();
        let plain = InstalledPackageState::new(
            package.clone(),
            SemanticVersion::parse("1.0.0").unwrap(),
            ReleaseChannel::Stable,
            "target",
        );
        let digest = |c: &str| ArtifactDigest::parse_sha256(&c.repeat(64)).unwrap();
        repo.save(&plain).await.unwrap();
        assert_eq!(repo.get(&package).await.unwrap(), Some(plain.clone()));
        let bound = plain
            .clone()
            .with_shortcut_evidence(InstalledShortcutEvidence::new(
                digest("a"),
                digest("b"),
                digest("c"),
            ));
        repo.save(&bound).await.unwrap();
        assert_eq!(repo.get(&package).await.unwrap(), Some(bound.clone()));
        assert!(repo.save(&plain).await.is_err());
        assert!(repo.delete(&package).await.is_err());
        assert!(repo.delete_bound_shortcut_state(&plain).await.is_err());
        let changed = plain.with_shortcut_evidence(InstalledShortcutEvidence::new(
            digest("d"),
            digest("b"),
            digest("c"),
        ));
        assert!(repo.delete_bound_shortcut_state(&changed).await.is_err());
        assert_eq!(repo.get(&package).await.unwrap(), Some(bound.clone()));
        let anchor = ShortcutRemovalAnchor {
            state: bound.clone(),
            operation_id: Uuid::new_v4(),
            plan_sha256: digest("e"),
        };
        repo.retain_shortcut_removal_anchor(&anchor).await.unwrap();
        repo.retain_shortcut_removal_anchor(&anchor).await.unwrap();
        let mut different = anchor.clone();
        different.operation_id = Uuid::new_v4();
        assert!(
            repo.retain_shortcut_removal_anchor(&different)
                .await
                .is_err()
        );
        assert!(repo.clear_shortcut_removal_anchor(&anchor).await.is_err());
        repo.delete_bound_shortcut_state(&bound).await.unwrap();
        assert!(repo.get(&package).await.unwrap().is_none());
        assert!(repo.list().await.unwrap().is_empty());
        assert!(repo.save(&bound).await.is_err());
        assert_eq!(
            repo.get_shortcut_removal_anchor(&package).await.unwrap(),
            Some(anchor.clone())
        );
        assert!(
            repo.clear_shortcut_removal_anchor(&different)
                .await
                .is_err()
        );
        repo.clear_shortcut_removal_anchor(&anchor).await.unwrap();
        assert!(
            repo.get_shortcut_removal_anchor(&package)
                .await
                .unwrap()
                .is_none()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
