// Dosya Yolu: REPO_ROOT/rust/crates/package-engine/src/shortcut_receipt.rs
// Amac: Signed Windows kisayol kayitlarini release ve manifest action ile baglamak
// Modul - Rust Package Evidence
// Version: 0.1.12
// Aciklama: Bounded JSON ve salt okunur mevcut durum siniflandirmasi
// Bagimli Oldugu Katman: Service | Security

use std::{collections::HashSet, error::Error, fmt, io};

#[cfg(any(windows, test))]
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest,
    integrations::{WindowsIntegrationPolicy, WindowsShortcutIntegration, WindowsShortcutLocation},
    package_id::PackageId,
    semantic_version::SemanticVersion,
};

const FORMAT_VERSION: u32 = 1;
const MAX_RECEIPT_BYTES: usize = 128 * 1024;
const MAX_LINK_BYTES: u64 = 1024 * 1024;

#[derive(Debug)]
pub enum ShortcutReceiptError {
    Io(io::Error),
    Json(serde_json::Error),
    Invalid(&'static str),
}

impl fmt::Display for ShortcutReceiptError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "Shortcut receipt I/O failed: {error}"),
            Self::Json(error) => write!(formatter, "Shortcut receipt JSON is invalid: {error}"),
            Self::Invalid(message) => write!(formatter, "Shortcut receipt is invalid: {message}"),
        }
    }
}

impl Error for ShortcutReceiptError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::Invalid(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum ShortcutLocation {
    Desktop,
    StartMenu,
}

impl From<WindowsShortcutLocation> for ShortcutLocation {
    fn from(value: WindowsShortcutLocation) -> Self {
        match value {
            WindowsShortcutLocation::Desktop => Self::Desktop,
            WindowsShortcutLocation::StartMenu => Self::StartMenu,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct RecordedShortcut {
    action_id: String,
    name: String,
    location: ShortcutLocation,
    executable_relative_path: String,
    target_sha256: String,
    link_sha256: String,
    link_size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    windows_object_id: Option<String>,
}

impl RecordedShortcut {
    pub fn new(
        action: &WindowsShortcutIntegration,
        target_digest: &ArtifactDigest,
        link: &ShortcutObservation,
    ) -> Result<Self, ShortcutReceiptError> {
        if !link.valid() {
            return Err(ShortcutReceiptError::Invalid(
                "invalid shortcut observation",
            ));
        }
        Ok(Self {
            action_id: action.id().to_owned(),
            name: action.name().to_owned(),
            location: action.location().into(),
            executable_relative_path: action.executable_relative_path().to_owned(),
            target_sha256: target_digest.to_string(),
            link_sha256: link.sha256.clone(),
            link_size_bytes: link.size_bytes,
            windows_object_id: None,
        })
    }

    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    pub fn target_sha256(&self) -> &str {
        &self.target_sha256
    }

    pub fn link_observation(&self) -> ShortcutObservation {
        ShortcutObservation {
            size_bytes: self.link_size_bytes,
            sha256: self.link_sha256.clone(),
        }
    }

    pub fn windows_object_id(&self) -> Option<&str> {
        self.windows_object_id.as_deref()
    }

    fn matches_action(&self, action: &WindowsShortcutIntegration) -> bool {
        self.action_id == action.id()
            && self.name == action.name()
            && self.location == ShortcutLocation::from(action.location())
            && self.executable_relative_path == action.executable_relative_path()
            && canonical_digest(&self.target_sha256)
            && canonical_digest(&self.link_sha256)
            && (1..=MAX_LINK_BYTES).contains(&self.link_size_bytes)
            && self
                .windows_object_id
                .as_deref()
                .is_none_or(valid_object_id)
    }
}

fn canonical_digest(value: &str) -> bool {
    ArtifactDigest::parse_sha256(value).is_ok_and(|digest| digest.as_str() == value)
}

fn valid_object_id(value: &str) -> bool {
    let Some((volume, object)) = value.split_once(':') else {
        return false;
    };
    let valid_hex = |part: &str, length| {
        part.len() == length
            && part
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    };
    valid_hex(volume, 16) && valid_hex(object, 32) && object.bytes().any(|byte| byte != b'0')
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct ShortcutReceipt {
    format_version: u32,
    package_id: String,
    version: String,
    artifact_sha256: String,
    shortcuts: Vec<RecordedShortcut>,
}

impl ShortcutReceipt {
    pub fn new(
        package: &PackageId,
        version: &SemanticVersion,
        artifact: &ArtifactDigest,
        policy: &WindowsIntegrationPolicy,
        shortcuts: Vec<RecordedShortcut>,
    ) -> Result<Self, ShortcutReceiptError> {
        let receipt = Self {
            format_version: FORMAT_VERSION,
            package_id: package.to_string(),
            version: version.to_string(),
            artifact_sha256: artifact.to_string(),
            shortcuts,
        };
        receipt.validate_for(package, version, artifact, policy)?;
        Ok(receipt)
    }

    /// Decode only against an independently verified release and its policy.
    /// The local record remains unauthenticated; matching bytes are not consent.
    pub fn decode(
        bytes: &[u8],
        package: &PackageId,
        version: &SemanticVersion,
        artifact: &ArtifactDigest,
        policy: &WindowsIntegrationPolicy,
    ) -> Result<Self, ShortcutReceiptError> {
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(ShortcutReceiptError::Invalid("receipt exceeds size limit"));
        }
        let receipt: Self = serde_json::from_slice(bytes).map_err(ShortcutReceiptError::Json)?;
        receipt.validate_for(package, version, artifact, policy)?;
        Ok(receipt)
    }

    pub fn encode(&self) -> Result<Vec<u8>, ShortcutReceiptError> {
        let bytes = serde_json::to_vec(self).map_err(ShortcutReceiptError::Json)?;
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(ShortcutReceiptError::Invalid("receipt exceeds size limit"));
        }
        Ok(bytes)
    }

    pub fn entry(&self, action_id: &str) -> Option<&RecordedShortcut> {
        self.shortcuts
            .iter()
            .find(|item| item.action_id == action_id)
    }

    /// Compare a confirmed journal outcome with its exact receipt entry.
    /// A byte-only legacy entry cannot satisfy this completion contract.
    pub fn verify_confirmed_outcome(
        &self,
        action: &WindowsShortcutIntegration,
        target_sha256: &str,
        object_id: &str,
        link: &ShortcutObservation,
    ) -> Result<(), ShortcutReceiptError> {
        if !link.valid()
            || !valid_object_id(object_id)
            || !self.entry(action.id()).is_some_and(|entry| {
                entry.matches_action(action)
                    && entry.target_sha256 == target_sha256
                    && entry.link_sha256 == link.sha256
                    && entry.link_size_bytes == link.size_bytes
                    && entry.windows_object_id.as_deref() == Some(object_id)
            })
        {
            return Err(ShortcutReceiptError::Invalid(
                "shortcut confirmed outcome mismatch",
            ));
        }
        Ok(())
    }

    /// Check independently measured executable evidence before using a receipt.
    /// Matching bytes alone still do not establish ownership or consent.
    pub fn verify_target_evidence(
        &self,
        targets: &[crate::IntegrationTargetEvidence],
    ) -> Result<(), ShortcutReceiptError> {
        let mut paths = HashSet::new();
        for target in targets {
            if !paths.insert(target.relative_path.as_str()) || !canonical_digest(&target.sha256) {
                return Err(ShortcutReceiptError::Invalid(
                    "invalid or duplicate target evidence",
                ));
            }
        }
        for entry in &self.shortcuts {
            if !targets.iter().any(|target| {
                target.relative_path == entry.executable_relative_path
                    && target.sha256 == entry.target_sha256
            }) {
                return Err(ShortcutReceiptError::Invalid(
                    "shortcut target evidence mismatch",
                ));
            }
        }
        Ok(())
    }

    fn validate_for(
        &self,
        package: &PackageId,
        version: &SemanticVersion,
        artifact: &ArtifactDigest,
        policy: &WindowsIntegrationPolicy,
    ) -> Result<(), ShortcutReceiptError> {
        if self.format_version != FORMAT_VERSION
            || self.package_id != package.as_str()
            || self.version != version.to_string()
            || self.artifact_sha256 != artifact.as_str()
            || self.shortcuts.len() != policy.shortcuts().len()
        {
            return Err(ShortcutReceiptError::Invalid(
                "release identity or action count mismatch",
            ));
        }
        let mut seen = HashSet::new();
        let mut object_ids = HashSet::new();
        for entry in &self.shortcuts {
            if !seen.insert(entry.action_id.as_str())
                || entry
                    .windows_object_id
                    .as_deref()
                    .is_some_and(|id| !object_ids.insert(id))
                || !policy
                    .shortcuts()
                    .iter()
                    .any(|action| entry.matches_action(action))
            {
                return Err(ShortcutReceiptError::Invalid(
                    "unknown, duplicate or changed action",
                ));
            }
        }
        Ok(())
    }
}

/// Publish an initial evidence record into a caller-owned, existing private
/// repository. Caller must hold the package lock. Never replace an existing
/// record, and never infer permission to mutate shortcuts from this result.
/// An error after publication may leave a record visible; recovery must inspect
/// it rather than retry blindly. No production workflow calls this function.
#[cfg(windows)]
pub fn publish_initial_shortcut_receipt(
    repository: &Path,
    release: &turkuaz_installer_domain::release::PackageRelease,
    receipt: &ShortcutReceipt,
    targets: &[crate::IntegrationTargetEvidence],
) -> Result<PathBuf, ShortcutReceiptError> {
    receipt.validate_for(
        release.package_id(),
        release.version(),
        release.artifact().digest(),
        release.install().windows_integration(),
    )?;
    receipt.verify_target_evidence(targets)?;
    if receipt.shortcuts.is_empty()
        || receipt
            .shortcuts
            .iter()
            .any(|entry| entry.windows_object_id.is_none())
    {
        return Err(ShortcutReceiptError::Invalid(
            "initial shortcut receipt requires Windows object evidence",
        ));
    }
    publish_initial_document(repository, release.package_id(), &receipt.encode()?)
}

#[cfg(any(windows, test))]
fn publish_initial_document(
    repository: &Path,
    package: &PackageId,
    bytes: &[u8],
) -> Result<PathBuf, ShortcutReceiptError> {
    if bytes.len() > MAX_RECEIPT_BYTES || !repository.is_absolute() || repository.parent().is_none()
    {
        return Err(ShortcutReceiptError::Invalid(
            "invalid receipt repository or document size",
        ));
    }
    // This is a private, caller-provisioned repository; never create an
    // arbitrary folder or follow links in its ancestors.
    #[cfg(windows)]
    let _directory_pins = {
        let mut pins = std::collections::HashMap::new();
        crate::local_install_receipt::pin_retention_ancestors(repository, &mut pins)
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
        pins
    };
    #[cfg(not(windows))]
    for directory in repository.ancestors() {
        let metadata = fs::symlink_metadata(directory).map_err(ShortcutReceiptError::Io)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(ShortcutReceiptError::Invalid(
                "receipt repository contains a link",
            ));
        }
    }
    let destination = repository.join(format!("shortcut-{}.json", package.as_str()));
    let temporary = repository.join(format!(".shortcut-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(ShortcutReceiptError::Io)?;
    let result: io::Result<PathBuf> = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        publish_without_replacement(&temporary, &destination)?;
        Ok(destination)
    })();
    // Only the newly reserved temporary name is eligible for cleanup.
    // Never remove the destination even if publication or sync reports failure.
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(ShortcutReceiptError::Io)
}

#[cfg(any(windows, test))]
fn publish_without_replacement(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

        let source: Vec<u16> = source.as_os_str().encode_wide().chain([0]).collect();
        let destination: Vec<u16> = destination.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: both path buffers are NUL-terminated and live for the call.
        // No REPLACE_EXISTING or COPY_ALLOWED flag is supplied.
        if unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::hard_link(source, destination)?;
        fs::remove_file(source)?;
        #[cfg(unix)]
        fs::File::open(
            destination
                .parent()
                .ok_or_else(|| io::Error::other("receipt destination has no parent"))?,
        )?
        .sync_all()?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutObservation {
    pub size_bytes: u64,
    pub sha256: String,
}

impl ShortcutObservation {
    fn valid(&self) -> bool {
        (1..=MAX_LINK_BYTES).contains(&self.size_bytes) && canonical_digest(&self.sha256)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutStatus {
    Vacant,
    Foreign,
    RecordedMissing,
    RecordedBytesMatch,
    RecordedObjectMatch,
    RecordedObjectChanged,
    RecordedChanged,
    InvalidObservation,
}

/// A read-only comparison, never permission to overwrite or remove.
/// The caller must establish actual path/object identity and provenance.
pub fn classify_shortcut(
    recorded: Option<&RecordedShortcut>,
    observed: Option<&ShortcutObservation>,
) -> ShortcutStatus {
    match (recorded, observed) {
        (_, Some(value)) if !value.valid() => ShortcutStatus::InvalidObservation,
        (None, None) => ShortcutStatus::Vacant,
        (None, Some(_)) => ShortcutStatus::Foreign,
        (Some(_), None) => ShortcutStatus::RecordedMissing,
        (Some(entry), Some(value))
            if entry.link_size_bytes == value.size_bytes && entry.link_sha256 == value.sha256 =>
        {
            ShortcutStatus::RecordedBytesMatch
        }
        (Some(_), Some(_)) => ShortcutStatus::RecordedChanged,
    }
}

/// A live, read-only Windows shortcut observation. No DELETE or WRITE access
/// is requested. Parent directory pins and the file handle remain private.
#[cfg(windows)]
pub struct PinnedShortcutObservation {
    action: WindowsShortcutIntegration,
    observation: ShortcutObservation,
    object_id: String,
    folder_object_id: String,
    _file: std::fs::File,
    _directories: std::collections::HashMap<std::path::PathBuf, std::fs::File>,
}

#[cfg(windows)]
impl PinnedShortcutObservation {
    pub fn observation(&self) -> &ShortcutObservation {
        &self.observation
    }

    pub fn object_id(&self) -> &str {
        &self.object_id
    }

    pub fn folder_object_id(&self) -> &str {
        &self.folder_object_id
    }

    /// Bind observed object identity to the logical manifest action.
    /// This does not prove historical ownership or authenticate the receipt.
    pub fn record(
        &self,
        action: &WindowsShortcutIntegration,
        target_digest: &ArtifactDigest,
    ) -> Result<RecordedShortcut, ShortcutReceiptError> {
        if action != &self.action {
            return Err(ShortcutReceiptError::Invalid(
                "shortcut observation action mismatch",
            ));
        }
        let mut record = RecordedShortcut::new(action, target_digest, &self.observation)?;
        record.windows_object_id = Some(self.object_id.clone());
        Ok(record)
    }

    pub fn classify(&self, recorded: Option<&RecordedShortcut>) -> ShortcutStatus {
        if recorded.is_some_and(|entry| !entry.matches_action(&self.action)) {
            return ShortcutStatus::InvalidObservation;
        }
        let status = classify_shortcut(recorded, Some(&self.observation));
        if status != ShortcutStatus::RecordedBytesMatch {
            return status;
        }
        match recorded.and_then(|entry| entry.windows_object_id.as_deref()) {
            Some(id) if id == self.object_id => ShortcutStatus::RecordedObjectMatch,
            Some(_) => ShortcutStatus::RecordedObjectChanged,
            None => ShortcutStatus::RecordedBytesMatch,
        }
    }
}

/// @dev-id TI-SIGNED-LINK-PUBLISH-010
/// Publish a caller-created staging link without replacement. Retain its
/// handle across the rename so a replacement object cannot be mistaken for
/// the staged file. Caller must establish provenance of the staged bytes.
#[cfg(windows)]
pub fn publish_staged_shortcut(
    staged: &Path,
    folder: &crate::PinnedShortcutFolder,
    action: &WindowsShortcutIntegration,
) -> Result<PinnedShortcutObservation, crate::PackageEngineError> {
    use std::{
        io::Read,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };

    use sha2::{Digest, Sha256};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
    };

    use crate::{
        PackageEngineError,
        local_install_receipt::{require_single_windows_link, windows_file_identity},
    };

    let destination = folder.path().join(format!("{}.lnk", action.name()));
    if staged.parent() != Some(folder.path())
        || staged == destination
        || !staged
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
    {
        return Err(PackageEngineError::InvalidPackage(
            "invalid staged shortcut path",
        ));
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(staged)
        .map_err(PackageEngineError::Io)?;
    let metadata = file.metadata().map_err(PackageEngineError::Io)?;
    if !metadata.is_file()
        || metadata.file_attributes() & 0x0400 != 0
        || !(1..=MAX_LINK_BYTES).contains(&metadata.len())
    {
        return Err(PackageEngineError::InvalidPackage(
            "invalid staged shortcut object",
        ));
    }
    require_single_windows_link(&file)?;
    let object_id = windows_file_identity(&file)?;
    let mut digest = Sha256::new();
    let size = io::copy(
        &mut Read::by_ref(&mut file).take(MAX_LINK_BYTES + 1),
        &mut digest,
    )
    .map_err(PackageEngineError::Io)?;
    if size != metadata.len() {
        return Err(PackageEngineError::InvalidPackage(
            "staged shortcut size changed",
        ));
    }
    let sha256 = format!("{:x}", digest.finalize());
    publish_without_replacement(staged, &destination).map_err(PackageEngineError::Io)?;
    let result = pin_shortcut_observation(folder.path(), action)?.ok_or(
        PackageEngineError::InvalidPackage("published shortcut is missing"),
    )?;
    if result.object_id() != object_id
        || result.folder_object_id() != folder.object_id()
        || result.observation().size_bytes != size
        || result.observation().sha256 != sha256
    {
        return Err(PackageEngineError::InvalidPackage(
            "published shortcut differs from staged object",
        ));
    }
    drop(file);
    Ok(result)
}

/// Inspect the exact logical shortcut name under a caller-resolved Known
/// Folder. A caller must independently obtain that folder from Windows;
/// this primitive does not authorize arbitrary path writes.
#[cfg(windows)]
pub fn pin_shortcut_observation(
    known_folder: &std::path::Path,
    action: &WindowsShortcutIntegration,
) -> Result<Option<PinnedShortcutObservation>, crate::PackageEngineError> {
    pin_shortcut_with_access(known_folder, action, false)
}

/// Read-only observations never expose a DELETE-capable handle. Only the
/// removal preflight below uses this private alternate access mode.
#[cfg(windows)]
fn pin_shortcut_with_access(
    known_folder: &Path,
    action: &WindowsShortcutIntegration,
    delete_access: bool,
) -> Result<Option<PinnedShortcutObservation>, crate::PackageEngineError> {
    use std::{
        collections::HashMap,
        fs,
        io::{self, Read},
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };

    use sha2::{Digest, Sha256};
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

    use crate::{
        PackageEngineError,
        local_install_receipt::{
            pin_retention_ancestors, require_single_windows_link, windows_file_identity,
        },
    };

    if !known_folder.is_absolute() || known_folder.parent().is_none() {
        return Err(PackageEngineError::InvalidPackage(
            "shortcut folder must be an absolute non-root directory",
        ));
    }
    let mut directories = HashMap::new();
    pin_retention_ancestors(known_folder, &mut directories)?;
    let folder = directories
        .get(known_folder)
        .ok_or(PackageEngineError::InvalidPackage(
            "shortcut folder pin missing",
        ))?;
    let folder_object_id = windows_file_identity(folder)?;
    let destination = known_folder.join(format!("{}.lnk", action.name()));
    const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
    const DELETE_ACCESS: u32 = 0x0001_0000;
    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    if delete_access {
        options.access_mode(GENERIC_READ_ACCESS | DELETE_ACCESS);
    }
    let mut file = match options.open(destination) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(PackageEngineError::Io(error)),
    };
    let metadata = file.metadata().map_err(PackageEngineError::Io)?;
    if !metadata.is_file()
        || metadata.file_attributes() & 0x0400 != 0
        || !(1..=MAX_LINK_BYTES).contains(&metadata.len())
    {
        return Err(PackageEngineError::InvalidPackage(
            "shortcut is linked, nonregular or oversized",
        ));
    }
    require_single_windows_link(&file)?;
    let object_id = windows_file_identity(&file)?;
    let mut digest = Sha256::new();
    let observed = io::copy(
        &mut Read::by_ref(&mut file).take(MAX_LINK_BYTES + 1),
        &mut digest,
    )
    .map_err(PackageEngineError::Io)?;
    if observed != metadata.len() {
        return Err(PackageEngineError::InvalidPackage(
            "shortcut size changed during observation",
        ));
    }
    Ok(Some(PinnedShortcutObservation {
        action: action.clone(),
        observation: ShortcutObservation {
            size_bytes: observed,
            sha256: format!("{:x}", digest.finalize()),
        },
        object_id,
        folder_object_id,
        _file: file,
        _directories: directories,
    }))
}

/// Retained read-only evidence for a receipt whose exact bytes were
/// committed in independently established installed state.
#[cfg(windows)]
pub struct PinnedShortcutReceipt {
    receipt: ShortcutReceipt,
    _file: fs::File,
}

#[cfg(windows)]
impl PinnedShortcutReceipt {
    pub fn receipt(&self) -> &ShortcutReceipt {
        &self.receipt
    }
}

/// @dev-id TI-SIGNED-RECEIPT-PIN-010
/// The caller holds the private receipt folder and package lock. Reject
/// changed, linked or nonregular receipts before interpreting their records.
#[cfg(windows)]
pub fn pin_bound_shortcut_receipt(
    folder: &crate::PinnedShortcutFolder,
    release: &turkuaz_installer_domain::release::PackageRelease,
    expected_digest: &ArtifactDigest,
) -> Result<PinnedShortcutReceipt, ShortcutReceiptError> {
    pin_bound_receipt_with_access(folder, release, expected_digest, false)
}

/// Owns a DELETE-capable receipt handle; dropping does not delete.
#[cfg(windows)]
pub struct PreparedShortcutReceiptRemoval(PinnedShortcutReceipt);

#[cfg(windows)]
impl PreparedShortcutReceiptRemoval {
    pub fn receipt(&self) -> &ShortcutReceipt {
        self.0.receipt()
    }

    pub fn remove(self) -> Result<(), crate::PackageEngineError> {
        crate::local_install_receipt::remove_verified_windows_handle(self.0._file)
    }
}

/// The verified receipt remains locked until its final journaled disposition.
#[cfg(windows)]
pub fn prepare_bound_shortcut_receipt_removal(
    folder: &crate::PinnedShortcutFolder,
    release: &turkuaz_installer_domain::release::PackageRelease,
    expected_digest: &ArtifactDigest,
) -> Result<PreparedShortcutReceiptRemoval, ShortcutReceiptError> {
    pin_bound_receipt_with_access(folder, release, expected_digest, true)
        .map(PreparedShortcutReceiptRemoval)
}

/// @dev-id TI-SIGNED-RECEIPT-REPLACE-010
/// Caller holds the package lock, pinned private folder and live new link
/// guards, and has durably reserved the exact replacement receipt digest.
/// Stage and verify new bytes before removing the exact old object.
/// No overwrite is permitted; a failure after removal leaves the pending
/// journal and possibly staged bytes for dedicated recovery.
#[cfg(windows)]
pub fn replace_bound_shortcut_receipt(
    folder: &crate::PinnedShortcutFolder,
    current: &turkuaz_installer_domain::release::PackageRelease,
    old_digest: &ArtifactDigest,
    desired: &turkuaz_installer_domain::release::PackageRelease,
    receipt: &ShortcutReceipt,
    targets: &[crate::IntegrationTargetEvidence],
    expected_digest: &ArtifactDigest,
) -> Result<PinnedShortcutReceipt, ShortcutReceiptError> {
    use std::{
        io::Read,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };

    use sha2::{Digest, Sha256};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ,
    };

    use crate::local_install_receipt::{require_single_windows_link, windows_file_identity};

    if current.package_id() != desired.package_id()
        || current.channel() != desired.channel()
        || old_digest == expected_digest
        || current.install().windows_integration() != desired.install().windows_integration()
        || receipt.shortcuts.is_empty()
        || receipt
            .shortcuts
            .iter()
            .any(|item| item.windows_object_id.is_none())
    {
        return Err(ShortcutReceiptError::Invalid(
            "invalid replacement receipt identity",
        ));
    }
    receipt.validate_for(
        desired.package_id(),
        desired.version(),
        desired.artifact().digest(),
        desired.install().windows_integration(),
    )?;
    receipt.verify_target_evidence(targets)?;
    let bytes = receipt.encode()?;
    if format!("{:x}", Sha256::digest(&bytes)) != expected_digest.as_str() {
        return Err(ShortcutReceiptError::Invalid(
            "replacement receipt differs from intent",
        ));
    }

    let old = prepare_bound_shortcut_receipt_removal(folder, current, old_digest)?;
    let staged = folder.path().join(format!(
        ".shortcut-replacement-{}.tmp",
        uuid::Uuid::new_v4()
    ));
    let destination = folder
        .path()
        .join(format!("shortcut-{}.json", desired.package_id()));
    let mut writer = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(ShortcutReceiptError::Io)?;
    writer.write_all(&bytes).map_err(ShortcutReceiptError::Io)?;
    writer.sync_all().map_err(ShortcutReceiptError::Io)?;
    let staged_id = windows_file_identity(&writer)
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    drop(writer);
    let mut staged_file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&staged)
        .map_err(ShortcutReceiptError::Io)?;
    let metadata = staged_file.metadata().map_err(ShortcutReceiptError::Io)?;
    require_single_windows_link(&staged_file)
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    let observed_id = windows_file_identity(&staged_file)
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    let mut observed = Vec::new();
    Read::by_ref(&mut staged_file)
        .take(MAX_RECEIPT_BYTES as u64 + 1)
        .read_to_end(&mut observed)
        .map_err(ShortcutReceiptError::Io)?;
    if !metadata.is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.len() != bytes.len() as u64
        || observed_id != staged_id
        || observed != bytes
    {
        return Err(ShortcutReceiptError::Invalid(
            "replacement staging object changed",
        ));
    }
    old.remove()
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    publish_without_replacement(&staged, &destination).map_err(ShortcutReceiptError::Io)?;
    let published = pin_bound_shortcut_receipt(folder, desired, expected_digest)?;
    let published_id = windows_file_identity(&published._file)
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    if published_id != staged_id || published.receipt() != receipt {
        return Err(ShortcutReceiptError::Invalid(
            "published replacement receipt changed",
        ));
    }
    drop(staged_file);
    Ok(published)
}

#[cfg(windows)]
fn pin_bound_receipt_with_access(
    folder: &crate::PinnedShortcutFolder,
    release: &turkuaz_installer_domain::release::PackageRelease,
    expected_digest: &ArtifactDigest,
    delete_access: bool,
) -> Result<PinnedShortcutReceipt, ShortcutReceiptError> {
    use std::{
        io::Read,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };

    use sha2::{Digest, Sha256};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };

    let path = folder
        .path()
        .join(format!("shortcut-{}.json", release.package_id().as_str()));
    const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
    const DELETE_ACCESS: u32 = 0x0001_0000;
    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    if delete_access {
        options.access_mode(GENERIC_READ_ACCESS | DELETE_ACCESS);
    }
    let mut file = options.open(path).map_err(ShortcutReceiptError::Io)?;
    let metadata = file.metadata().map_err(ShortcutReceiptError::Io)?;
    if !metadata.is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !(1..=MAX_RECEIPT_BYTES as u64).contains(&metadata.len())
    {
        return Err(ShortcutReceiptError::Invalid(
            "invalid shortcut receipt object",
        ));
    }
    crate::local_install_receipt::require_single_windows_link(&file)
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    Read::by_ref(&mut file)
        .take(MAX_RECEIPT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(ShortcutReceiptError::Io)?;
    if bytes.len() as u64 != metadata.len()
        || format!("{:x}", Sha256::digest(&bytes)) != expected_digest.as_str()
    {
        return Err(ShortcutReceiptError::Invalid(
            "shortcut receipt differs from installed state",
        ));
    }
    let receipt = ShortcutReceipt::decode(
        &bytes,
        release.package_id(),
        release.version(),
        release.artifact().digest(),
        release.install().windows_integration(),
    )?;
    Ok(PinnedShortcutReceipt {
        receipt,
        _file: file,
    })
}

/// A removal preflight retains the exact verified object with DELETE
/// access and denies concurrent writes/deletes. Dropping it never removes
/// a file. Callers must verify signed release, receipt provenance, user and
/// Known Folder identity and hold the package lock before using this API.
#[cfg(windows)]
pub struct PreparedShortcutRemoval {
    observation: PinnedShortcutObservation,
}

#[cfg(windows)]
impl PreparedShortcutRemoval {
    /// Dispose only the retained file object, never reopen a path.
    pub fn remove(self) -> Result<(), crate::PackageEngineError> {
        let PinnedShortcutObservation {
            _file,
            _directories,
            ..
        } = self.observation;
        let result = crate::local_install_receipt::remove_verified_windows_handle(_file);
        drop(_directories);
        result
    }
}

/// @dev-id TI-SIGNED-LINK-REMOVE-010
/// Missing recorded links are idempotently absent. An unrelated or altered
/// object, legacy bytes-only receipt, hard link or sharing violation fails
/// closed. The caller must independently authenticate the recorded entry
/// and folder; this primitive cannot establish ownership on its own.
#[cfg(windows)]
pub fn prepare_recorded_shortcut_removal(
    folder: &crate::PinnedShortcutFolder,
    action: &WindowsShortcutIntegration,
    recorded: &RecordedShortcut,
) -> Result<Option<PreparedShortcutRemoval>, crate::PackageEngineError> {
    use crate::PackageEngineError;

    if !recorded.matches_action(action) || recorded.windows_object_id.is_none() {
        return Err(PackageEngineError::InvalidPackage(
            "shortcut removal requires exact recorded object evidence",
        ));
    }
    let Some(observation) = pin_shortcut_with_access(folder.path(), action, true)? else {
        return Ok(None);
    };
    if observation.folder_object_id() != folder.object_id()
        || observation.classify(Some(recorded)) != ShortcutStatus::RecordedObjectMatch
    {
        return Err(PackageEngineError::InvalidPackage(
            "shortcut removal refused a changed or foreign object",
        ));
    }
    Ok(Some(PreparedShortcutRemoval { observation }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(byte: char) -> ShortcutObservation {
        ShortcutObservation {
            size_bytes: 100,
            sha256: byte.to_string().repeat(64),
        }
    }

    #[test]
    fn receipt_is_bound_to_release_and_exact_manifest_actions() {
        let package = PackageId::parse("qa.shortcuts").unwrap();
        let version = SemanticVersion::parse("1.0.0").unwrap();
        let artifact = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "bin/app.exe",
        )
        .unwrap();
        let policy = WindowsIntegrationPolicy::new(vec![action.clone()], vec![]).unwrap();
        let entry = RecordedShortcut::new(&action, &artifact, &observation('b')).unwrap();
        let receipt =
            ShortcutReceipt::new(&package, &version, &artifact, &policy, vec![entry]).unwrap();
        let bytes = receipt.encode().unwrap();
        assert_eq!(
            ShortcutReceipt::decode(&bytes, &package, &version, &artifact, &policy).unwrap(),
            receipt
        );
        let other_version = SemanticVersion::parse("2.0.0").unwrap();
        assert!(
            ShortcutReceipt::decode(&bytes, &package, &other_version, &artifact, &policy).is_err()
        );
        let mut tampered: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        tampered["Shortcuts"][0]["ExecutableRelativePath"] = serde_json::json!("other.exe");
        assert!(
            ShortcutReceipt::decode(
                &serde_json::to_vec(&tampered).unwrap(),
                &package,
                &version,
                &artifact,
                &policy,
            )
            .is_err()
        );
        tampered["Shortcuts"][0]["Path"] = serde_json::json!("C:/foreign.lnk");
        assert!(
            ShortcutReceipt::decode(
                &serde_json::to_vec(&tampered).unwrap(),
                &package,
                &version,
                &artifact,
                &policy,
            )
            .is_err()
        );
    }

    #[test]
    fn initial_receipt_publication_never_replaces_an_existing_record() {
        let root = std::env::temp_dir().join(format!("turkuaz-receipt-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let package = PackageId::parse("qa.shortcuts").unwrap();
        let destination = root.join("shortcut-qa.shortcuts.json");

        fs::write(&destination, b"foreign record").unwrap();
        assert!(publish_initial_document(&root, &package, b"candidate").is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"foreign record");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);

        fs::remove_file(&destination).unwrap();
        assert_eq!(
            publish_initial_document(&root, &package, b"initial record").unwrap(),
            destination
        );
        assert!(publish_initial_document(&root, &package, b"replacement").is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"initial record");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        assert!(
            publish_initial_document(&root, &package, &vec![0; MAX_RECEIPT_BYTES + 1]).is_err()
        );
        assert_eq!(fs::read(&destination).unwrap(), b"initial record");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn receipt_rejects_missing_duplicate_or_changed_target_evidence() {
        let package = PackageId::parse("qa.shortcuts").unwrap();
        let version = SemanticVersion::parse("1.0.0").unwrap();
        let artifact = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        let target = ArtifactDigest::parse_sha256(&"c".repeat(64)).unwrap();
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "bin/app.exe",
        )
        .unwrap();
        let policy = WindowsIntegrationPolicy::new(vec![action.clone()], vec![]).unwrap();
        let entry = RecordedShortcut::new(&action, &target, &observation('b')).unwrap();
        let receipt =
            ShortcutReceipt::new(&package, &version, &artifact, &policy, vec![entry]).unwrap();
        let evidence = crate::IntegrationTargetEvidence {
            relative_path: "bin/app.exe".to_owned(),
            size_bytes: 42,
            sha256: target.to_string(),
        };
        assert!(receipt.verify_target_evidence(&[]).is_err());
        assert!(
            receipt
                .verify_target_evidence(std::slice::from_ref(&evidence))
                .is_ok()
        );
        assert!(
            receipt
                .verify_target_evidence(&[evidence.clone(), evidence.clone()])
                .is_err()
        );
        let changed = crate::IntegrationTargetEvidence {
            sha256: "d".repeat(64),
            ..evidence
        };
        assert!(receipt.verify_target_evidence(&[changed]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn shortcut_object_observation_rejects_identical_replacement_and_hardlink() {
        use std::fs;

        let root = std::env::temp_dir().join(format!("turkuaz-link-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "app.exe",
        )
        .unwrap();
        let path = root.join("Turkuaz.lnk");
        let moved = root.join("original.lnk");
        let digest = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        assert!(pin_shortcut_observation(&root, &action).unwrap().is_none());
        fs::write(&path, b"fixture link bytes").unwrap();
        let original = pin_shortcut_observation(&root, &action).unwrap().unwrap();
        let receipt = original.record(&action, &digest).unwrap();
        let other = WindowsShortcutIntegration::new(
            "other",
            "Other",
            WindowsShortcutLocation::Desktop,
            "app.exe",
        )
        .unwrap();
        assert!(original.record(&other, &digest).is_err());
        let wrong = RecordedShortcut::new(&other, &digest, original.observation()).unwrap();
        assert_eq!(
            original.classify(Some(&wrong)),
            ShortcutStatus::InvalidObservation
        );
        assert_eq!(
            original.classify(Some(&receipt)),
            ShortcutStatus::RecordedObjectMatch
        );
        assert!(fs::rename(&path, &moved).is_err());
        assert!(fs::write(&path, b"changed").is_err());
        drop(original);

        fs::rename(&path, &moved).unwrap();
        fs::copy(&moved, &path).unwrap();
        let replacement = pin_shortcut_observation(&root, &action).unwrap().unwrap();
        assert_eq!(
            replacement.classify(Some(&receipt)),
            ShortcutStatus::RecordedObjectChanged
        );
        drop(replacement);
        fs::remove_file(&path).unwrap();
        fs::rename(&moved, &path).unwrap();
        fs::hard_link(&path, &moved).unwrap();
        assert!(pin_shortcut_observation(&root, &action).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn removal_preflight_preserves_replacement_and_disposes_only_recorded_handle() {
        let root = std::env::temp_dir().join(format!("turkuaz-remove-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let folder = crate::pin_shortcut_folder(&root).unwrap();
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "app.exe",
        )
        .unwrap();
        let path = root.join("Turkuaz.lnk");
        let moved = root.join("original.lnk");
        let digest = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        fs::write(&path, b"fixture link").unwrap();
        let original = pin_shortcut_observation(&root, &action).unwrap().unwrap();
        let record = original.record(&action, &digest).unwrap();
        let legacy = RecordedShortcut::new(&action, &digest, original.observation()).unwrap();
        assert!(prepare_recorded_shortcut_removal(&folder, &action, &legacy).is_err());
        assert!(prepare_recorded_shortcut_removal(&folder, &action, &record).is_err());
        drop(original);

        fs::rename(&path, &moved).unwrap();
        fs::copy(&moved, &path).unwrap();
        assert!(prepare_recorded_shortcut_removal(&folder, &action, &record).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"fixture link");
        fs::remove_file(&path).unwrap();
        fs::rename(&moved, &path).unwrap();
        fs::hard_link(&path, &moved).unwrap();
        assert!(prepare_recorded_shortcut_removal(&folder, &action, &record).is_err());
        fs::remove_file(&moved).unwrap();
        let prepared = prepare_recorded_shortcut_removal(&folder, &action, &record)
            .unwrap()
            .unwrap();
        assert!(fs::rename(&path, &moved).is_err());
        assert!(fs::write(&path, b"changed").is_err());
        drop(prepared);
        assert_eq!(fs::read(&path).unwrap(), b"fixture link");
        prepare_recorded_shortcut_removal(&folder, &action, &record)
            .unwrap()
            .unwrap()
            .remove()
            .unwrap();
        assert!(!path.exists());
        assert!(
            prepare_recorded_shortcut_removal(&folder, &action, &record)
                .unwrap()
                .is_none()
        );
        drop(folder);
        fs::remove_dir_all(root).unwrap();
    }

    // @dev-id TI-SHORTCUT-DISPOSITION-REGRESSION-001
    #[cfg(windows)]
    #[test]
    fn readonly_recorded_shortcut_is_preserved_until_attribute_is_restored() {
        let root = std::env::temp_dir().join(format!("ti-link-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let folder = crate::pin_shortcut_folder(&root).unwrap();
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "app.exe",
        )
        .unwrap();
        let path = root.join("Turkuaz.lnk");
        let digest = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        fs::write(&path, b"fixture link").unwrap();
        let original = pin_shortcut_observation(&root, &action).unwrap().unwrap();
        let record = original.record(&action, &digest).unwrap();
        drop(original);

        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).unwrap();
        let result = match prepare_recorded_shortcut_removal(&folder, &action, &record) {
            Ok(Some(prepared)) => prepared.remove(),
            Ok(None) => panic!("recorded read-only shortcut was unexpectedly absent"),
            Err(error) => Err(error),
        };
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"fixture link");
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        let observation = pin_shortcut_observation(&root, &action).unwrap().unwrap();
        assert_eq!(
            observation.classify(Some(&record)),
            ShortcutStatus::RecordedObjectMatch
        );
        drop(observation);

        // Only the test fixture owner changes its own attribute. Production
        // removal must never clear external restrictions or fall back to paths.
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&path, permissions).unwrap();
        prepare_recorded_shortcut_removal(&folder, &action, &record)
            .unwrap()
            .unwrap()
            .remove()
            .unwrap();
        assert!(!path.exists());
        drop(folder);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shortcut_comparison_distinguishes_foreign_missing_and_changed_bytes() {
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "app.exe",
        )
        .unwrap();
        let digest = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        let recorded = RecordedShortcut::new(&action, &digest, &observation('b')).unwrap();
        assert_eq!(classify_shortcut(None, None), ShortcutStatus::Vacant);
        assert_eq!(
            classify_shortcut(None, Some(&observation('b'))),
            ShortcutStatus::Foreign
        );
        assert_eq!(
            classify_shortcut(Some(&recorded), None),
            ShortcutStatus::RecordedMissing
        );
        assert_eq!(
            classify_shortcut(Some(&recorded), Some(&observation('b'))),
            ShortcutStatus::RecordedBytesMatch
        );
        assert_eq!(
            classify_shortcut(Some(&recorded), Some(&observation('c'))),
            ShortcutStatus::RecordedChanged
        );
        assert_eq!(
            classify_shortcut(Some(&recorded), Some(&observation('z'))),
            ShortcutStatus::InvalidObservation
        );
    }
}
