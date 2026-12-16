// Dosya Yolu: REPO_ROOT/rust/crates/package-engine/src/local_install_receipt.rs
// Amac: Imzasiz yerel kurulumun sahip oldugu payload dosyalarini guvenli kaydetmek ve kaldirmak
// Modul - Rust Package Lifecycle Service
// Version: 0.1.25
// Aciklama: Windows DELETE yetkisi on kontrolu ve handle ile envanter silme
// Bagimli Oldugu Katman: Service | Security

use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{PackageEngineError, validate_archive_path};

/// Name of the owned payload inventory. Consumers may use it for
/// read-only collision checks; they must not infer ownership from its presence.
pub const LOCAL_INSTALL_RECEIPT_FILE_NAME: &str = ".turkuaz-local-install.json";
const RECORD_NAME: &str = LOCAL_INSTALL_RECEIPT_FILE_NAME;
const RECORD_VERSION: u32 = 1;
const MAX_RECORD_BYTES: u64 = 32 * 1024 * 1024;
const MAX_OWNED_FILES: usize = 100_000;

/// Used by Windows presentation to offer an actionable retry instead of a
/// generic package corruption message; this does not request process termination.
pub const LOCAL_INSTALL_RUNNING_APPLICATION_ERROR: &str =
    "installed application or one of its modules is still running";

// Windows file sharing/open flags from the platform SDK. Keep the verified
// payload receipt stable while uninstalling and reject reparse files.
#[cfg(windows)]
const WINDOWS_FILE_SHARE_READ: u32 = 0x0000_0001;
#[cfg(windows)]
const WINDOWS_FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(all(windows, test))]
const WINDOWS_FILE_SHARE_ALL: u32 = 0x0000_0007;
#[cfg(windows)]
const WINDOWS_FILE_SHARE_DELETE: u32 = 0x0000_0004;
#[cfg(windows)]
const WINDOWS_DELETE_ACCESS: u32 = 0x0001_0000;
#[cfg(windows)]
const WINDOWS_GENERIC_READ_ACCESS: u32 = 0x8000_0000;
#[cfg(windows)]
const WINDOWS_FILE_DISPOSITION_INFO_CLASS: i32 = 4;
#[cfg(windows)]
const WINDOWS_RESTART_MANAGER_MORE_DATA: u32 = 234;
#[cfg(windows)]
const WINDOWS_RESTART_MANAGER_RESOURCE_BATCH: usize = 128;

#[cfg(windows)]
#[link(name = "rstrtmgr")]
unsafe extern "system" {
    #[link_name = "RmStartSession"]
    fn restart_manager_start_session(
        session_handle: *mut u32,
        session_flags: u32,
        session_key: *mut u16,
    ) -> u32;
    #[link_name = "RmRegisterResources"]
    fn restart_manager_register_resources(
        session_handle: u32,
        file_count: u32,
        filenames: *const *const u16,
        application_count: u32,
        applications: *const std::ffi::c_void,
        service_count: u32,
        services: *const *const u16,
    ) -> u32;
    #[link_name = "RmGetList"]
    fn restart_manager_get_list(
        session_handle: u32,
        processes_needed: *mut u32,
        processes_capacity: *mut u32,
        processes: *mut std::ffi::c_void,
        reboot_reasons: *mut u32,
    ) -> u32;
    #[link_name = "RmEndSession"]
    fn restart_manager_end_session(session_handle: u32) -> u32;
}

#[cfg(windows)]
struct RestartManagerSession(u32);

#[cfg(windows)]
impl RestartManagerSession {
    fn start() -> Result<Self, PackageEngineError> {
        // CCH_RM_SESSION_KEY is 32 WCHARs plus the final terminator.
        let mut session_key = [0_u16; 33];
        let mut handle = 0_u32;
        let result =
            unsafe { restart_manager_start_session(&mut handle, 0, session_key.as_mut_ptr()) };
        if result != 0 {
            return Err(PackageEngineError::Io(io::Error::from_raw_os_error(
                result as i32,
            )));
        }
        Ok(Self(handle))
    }
}

#[cfg(windows)]
impl Drop for RestartManagerSession {
    fn drop(&mut self) {
        let _ = unsafe { restart_manager_end_session(self.0) };
    }
}

#[cfg(windows)]
pub fn running_resource(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["exe", "dll", "com", "ocx"]
                .iter()
                .any(|candidate| ext.eq_ignore_ascii_case(candidate))
        })
}

/// @dev-id TI-WIN-UNINSTALL-ORDER-001
/// @purpose Check and remove running-capable files before unrelated payload.
/// @reason An application could start after Restart Manager preflight. When a
/// running EXE now denies DELETE access, unrelated data must not already be gone.
/// @contract Deterministic, allocation-free ordering; only receipt-owned items.
/// This reduces the race window but cannot guarantee atomic multi-file deletion.
/// @tests local_install_receipt::tests::windows_uninstall_prioritizes_executable_resources
#[cfg(windows)]
fn windows_uninstall_order(record: &InstallRecord) -> impl Iterator<Item = &OwnedFile> {
    record
        .files
        .iter()
        .filter(|item| running_resource(Path::new(&item.path)))
        .chain(
            record
                .files
                .iter()
                .filter(|item| !running_resource(Path::new(&item.path))),
        )
}

/// @dev-id TI-WIN-UNINSTALL-RUNNING-001
/// @purpose Refuse removal before deleting anything while installed executables
/// or modules are in use by another Windows process.
/// @contract Inspect only receipt-owned, existing binary paths. Never shut down
/// a process or silently restart Windows; fail closed on Restart Manager errors.
/// @tests local_install_receipt::tests::windows_running_application_blocks_removal_until_closed
#[cfg(windows)]
fn refuse_running_application(
    target: &Path,
    record: &InstallRecord,
) -> Result<(), PackageEngineError> {
    let mut paths = Vec::new();
    for item in &record.files {
        if !running_resource(Path::new(&item.path)) {
            continue;
        }
        let full = checked_file_path(target, item)?;
        match fs::symlink_metadata(&full) {
            Ok(metadata) if metadata.is_file() && !is_reparse(&metadata) => paths.push(full),
            Ok(_) => return Err(invalid("installed application contains an unsafe binary")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(PackageEngineError::Io(error)),
        }
    }
    refuse_running_binary_resources(&paths)
}

/// @dev-id TI-WIN-RUNNING-RESOURCES-001
/// @contract Caller supplies validated, existing binary paths under a trusted root.
/// Query only; never terminates or restarts applications.
#[cfg(windows)]
pub fn refuse_running_binary_resources(paths: &[PathBuf]) -> Result<(), PackageEngineError> {
    use std::os::windows::ffi::OsStrExt;

    if paths.is_empty() {
        return Ok(());
    }

    let session = RestartManagerSession::start()?;
    for batch in paths.chunks(WINDOWS_RESTART_MANAGER_RESOURCE_BATCH) {
        let wide_paths = batch
            .iter()
            .map(|path| {
                path.as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect::<Vec<u16>>()
            })
            .collect::<Vec<_>>();
        let pointers = wide_paths
            .iter()
            .map(|path| path.as_ptr())
            .collect::<Vec<_>>();
        let status = unsafe {
            restart_manager_register_resources(
                session.0,
                pointers.len() as u32,
                pointers.as_ptr(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
            )
        };
        if status != 0 {
            return Err(PackageEngineError::Io(io::Error::from_raw_os_error(
                status as i32,
            )));
        }
    }

    // With zero output slots, a process using any registered resource
    // produces ERROR_MORE_DATA. We need no PID or other personal process data.
    let mut needed = 0_u32;
    let mut capacity = 0_u32;
    let mut reboot_reasons = 0_u32;
    let result = unsafe {
        restart_manager_get_list(
            session.0,
            &mut needed,
            &mut capacity,
            std::ptr::null_mut(),
            &mut reboot_reasons,
        )
    };
    if (result == 0 || result == WINDOWS_RESTART_MANAGER_MORE_DATA)
        && (needed > 0 || reboot_reasons != 0)
    {
        return Err(invalid(LOCAL_INSTALL_RUNNING_APPLICATION_ERROR));
    }
    if result != 0 {
        return Err(PackageEngineError::Io(io::Error::from_raw_os_error(
            result as i32,
        )));
    }
    Ok(())
}

#[cfg(windows)]
#[repr(C)]
struct WindowsFileDispositionInfo {
    delete_file: u8,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    #[link_name = "SetFileInformationByHandle"]
    fn set_file_information_by_handle(
        file: *mut std::ffi::c_void,
        information_class: i32,
        information: *const std::ffi::c_void,
        information_size: u32,
    ) -> i32;
}

fn invalid(reason: &'static str) -> PackageEngineError {
    PackageEngineError::InvalidPackage(reason)
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OwnedFile {
    path: String,
    size_bytes: u64,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InstallRecord {
    format_version: u32,
    package_id: String,
    version: String,
    files: Vec<OwnedFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalUninstallSummary {
    pub removed_files: usize,
    pub retained_unknown_files: bool,
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x0400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

fn safe_regular(path: &Path) -> Result<fs::Metadata, PackageEngineError> {
    let metadata = fs::symlink_metadata(path).map_err(PackageEngineError::Io)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || is_reparse(&metadata) {
        return Err(invalid("local install entry is not a regular file"));
    }
    Ok(metadata)
}

fn safe_root(path: &Path) -> Result<(), PackageEngineError> {
    if !path.is_absolute()
        || path.components().count() < 3
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid(
            "local install target must be a non-root absolute path",
        ));
    }
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part.as_os_str());
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(PackageEngineError::Io(e)),
            Err(e) => return Err(PackageEngineError::Io(e)),
        };
        if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse(&meta) {
            return Err(invalid("local install target contains a junction or link"));
        }
    }
    Ok(())
}

fn digest_reader(mut reader: impl Read) -> Result<String, PackageEngineError> {
    let mut hash = Sha256::new();
    let mut block = [0u8; 64 * 1024];
    loop {
        let count = reader.read(&mut block).map_err(PackageEngineError::Io)?;
        if count == 0 {
            break;
        }
        hash.update(&block[..count]);
    }
    Ok(hash
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>())
}

fn digest_file(path: &Path) -> Result<String, PackageEngineError> {
    safe_regular(path)?;
    digest_reader(fs::File::open(path).map_err(PackageEngineError::Io)?)
}

fn relative_name(root: &Path, file: &Path) -> Result<String, PackageEngineError> {
    let relative = file
        .strip_prefix(root)
        .map_err(|_| invalid("owned file escaped local install root"))?;
    let mut parts = Vec::new();
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return Err(invalid("owned file path is not relative"));
        };
        parts.push(
            name.to_str()
                .ok_or(invalid("owned file name must be Unicode"))?,
        );
    }
    let text = parts.join("/");
    validate_archive_path(&text)?;
    if text.eq_ignore_ascii_case(RECORD_NAME) {
        return Err(invalid("payload must not contain reserved install receipt"));
    }
    Ok(text)
}

/// @dev-id BRK-LOCAL-RECEIPT-001
/// @purpose Record a verified package's exact staged files before publishing.
/// @contract Receipt exists only for new installs; no overwrites or foreign files.
pub(crate) fn write_local_install_record(
    stage: &Path,
    package_id: &str,
    version: &str,
) -> Result<(), PackageEngineError> {
    let metadata = fs::symlink_metadata(stage).map_err(PackageEngineError::Io)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() || is_reparse(&metadata) {
        return Err(invalid("local install stage is unsafe"));
    }
    let mut directories = vec![stage.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = directories.pop() {
        for entry in fs::read_dir(dir).map_err(PackageEngineError::Io)? {
            let entry = entry.map_err(PackageEngineError::Io)?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(PackageEngineError::Io)?;
            if meta.file_type().is_symlink() || is_reparse(&meta) {
                return Err(invalid("local install contains a link or junction"));
            }
            if meta.is_dir() {
                directories.push(path);
            } else if meta.is_file() {
                if files.len() >= MAX_OWNED_FILES {
                    return Err(invalid("local install receipt file limit exceeded"));
                }
                let name = relative_name(stage, &path)?;
                files.push(OwnedFile {
                    path: name,
                    size_bytes: meta.len(),
                    sha256: digest_file(&path)?,
                });
            } else {
                return Err(invalid("local install contains a special file"));
            }
        }
    }
    if files.is_empty() {
        return Err(invalid("local install has no regular payload files"));
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let record = InstallRecord {
        format_version: RECORD_VERSION,
        package_id: package_id.to_owned(),
        version: version.to_owned(),
        files,
    };
    let data = serde_json::to_vec(&record)
        .map_err(|_| invalid("local install receipt could not be serialized"))?;
    if data.len() as u64 > MAX_RECORD_BYTES {
        return Err(invalid("local install receipt exceeds size limit"));
    }
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(stage.join(RECORD_NAME))
        .map_err(PackageEngineError::Io)?;
    output.write_all(&data).map_err(PackageEngineError::Io)?;
    output.sync_all().map_err(PackageEngineError::Io)
}

/// @dev-id BRK-LOCAL-RECEIPT-003
/// @purpose Pin a local payload receipt without following Windows reparse links.
/// @contract On Windows, hold a DELETE-capable handle and deny concurrent
/// write/delete access through final receipt disposition. An existing writer
/// refuses the operation before any payload deletion.
/// @tests local_install_receipt::tests::concurrent_receipt_writer_blocks_uninstall
/// @tests local_install_receipt::tests::windows_receipt_handle_stays_pinned_until_deletion
fn open_local_receipt(path: &Path) -> Result<fs::File, PackageEngineError> {
    // Retain the cross-platform no-symlink policy. On Windows, the
    // checked open handle adds protection against replacement after this.
    safe_regular(path)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options
            .access_mode(WINDOWS_GENERIC_READ_ACCESS | WINDOWS_DELETE_ACCESS)
            .share_mode(WINDOWS_FILE_SHARE_READ)
            .custom_flags(WINDOWS_FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(PackageEngineError::Io)?;
    let meta = file.metadata().map_err(PackageEngineError::Io)?;
    if !meta.is_file() || meta.file_type().is_symlink() || is_reparse(&meta) {
        return Err(invalid("local install receipt is not a regular file"));
    }
    Ok(file)
}

fn checked_record(
    target: &Path,
    expected_id: &str,
) -> Result<(InstallRecord, fs::File), PackageEngineError> {
    safe_root(target)?;
    let path = target.join(RECORD_NAME);
    let mut receipt_handle = open_local_receipt(&path)?;
    let metadata = receipt_handle.metadata().map_err(PackageEngineError::Io)?;
    if metadata.len() == 0 || metadata.len() > MAX_RECORD_BYTES {
        return Err(invalid("local install receipt size invalid"));
    }
    let mut raw = Vec::with_capacity(metadata.len() as usize);
    (&mut receipt_handle)
        .take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(PackageEngineError::Io)?;
    if raw.len() as u64 > MAX_RECORD_BYTES {
        return Err(invalid("local install receipt grew during read"));
    }
    let record: InstallRecord =
        serde_json::from_slice(&raw).map_err(|_| invalid("local install receipt JSON invalid"))?;
    if record.format_version != RECORD_VERSION
        || record.package_id != expected_id
        || record.files.is_empty()
        || record.files.len() > MAX_OWNED_FILES
        || record.version.is_empty()
    {
        return Err(invalid(
            "local install receipt identity or version mismatch",
        ));
    }
    let mut seen = HashSet::new();
    for entry in &record.files {
        let relative = validate_archive_path(&entry.path)?;
        if entry.path.eq_ignore_ascii_case(RECORD_NAME)
            || relative.components().count() == 0
            || !seen.insert(entry.path.to_lowercase())
            || entry.sha256.len() != 64
            || !entry.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("local install receipt contains invalid file entry"));
        }
    }
    Ok((record, receipt_handle))
}

fn checked_file_path(target: &Path, item: &OwnedFile) -> Result<PathBuf, PackageEngineError> {
    let relative = validate_archive_path(&item.path)?;
    let full = target.join(relative);
    let mut parent = full.parent();
    while let Some(dir) = parent {
        if dir == target {
            break;
        }
        let meta = fs::symlink_metadata(dir).map_err(PackageEngineError::Io)?;
        if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse(&meta) {
            return Err(invalid("local install receipt traverses a directory link"));
        }
        parent = dir.parent();
    }
    Ok(full)
}

#[cfg(not(windows))]
fn preflight_file(target: &Path, item: &OwnedFile) -> Result<(), PackageEngineError> {
    let full = checked_file_path(target, item)?;
    match fs::symlink_metadata(&full) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(PackageEngineError::Io(error)),
        Ok(meta) => {
            if !meta.is_file() || meta.file_type().is_symlink() || is_reparse(&meta) {
                return Err(invalid(
                    "local install file was replaced with a special file",
                ));
            }
            if meta.len() != item.size_bytes || digest_file(&full)? != item.sha256 {
                return Err(invalid("local install file was changed; uninstall refused"));
            }
            Ok(())
        }
    }
}

/// @dev-id BRK-LOCAL-WIN-DELETE-001
/// @purpose Delete a verified Windows file object, never its replacement path.
/// @contract Open with DELETE+read access and no write sharing; reject reparse
/// files and SHA-256 mismatch; mark only the verified handle for deletion.
/// @tests local_install_receipt::tests::windows_verified_handle_preserves_replacement
#[cfg(windows)]
fn open_verified_windows_file(
    path: &Path,
    item: &OwnedFile,
) -> Result<Option<fs::File>, PackageEngineError> {
    open_verified_windows_file_with_share(
        path,
        item,
        WINDOWS_FILE_SHARE_READ | WINDOWS_FILE_SHARE_DELETE,
    )
}

#[cfg(windows)]
fn open_verified_windows_file_with_share(
    path: &Path,
    item: &OwnedFile,
    share_mode: u32,
) -> Result<Option<fs::File>, PackageEngineError> {
    open_verified_windows_file_with_access(
        path,
        item,
        share_mode,
        WINDOWS_GENERIC_READ_ACCESS | WINDOWS_DELETE_ACCESS,
    )
}

#[cfg(windows)]
fn open_verified_windows_file_with_access(
    path: &Path,
    item: &OwnedFile,
    share_mode: u32,
    access_mode: u32,
) -> Result<Option<fs::File>, PackageEngineError> {
    use std::os::windows::fs::OpenOptionsExt;

    let mut options = fs::OpenOptions::new();
    options
        .access_mode(access_mode)
        .share_mode(share_mode)
        .custom_flags(WINDOWS_FILE_FLAG_OPEN_REPARSE_POINT);
    let mut handle = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(PackageEngineError::Io(error)),
    };
    let meta = handle.metadata().map_err(PackageEngineError::Io)?;
    if !meta.is_file() || meta.file_type().is_symlink() || is_reparse(&meta) {
        return Err(invalid("local install file is not a regular file"));
    }
    if meta.len() != item.size_bytes || digest_reader(&mut handle)? != item.sha256 {
        return Err(invalid("local install file was changed; uninstall refused"));
    }
    Ok(Some(handle))
}

/// A single independently verified file, with its ancestor directories pinned.
/// No path-based deletion or recursive cleanup is exposed.
#[cfg(windows)]
pub struct PreparedWindowsPayloadFile {
    path: PathBuf,
    handle: Option<fs::File>,
    _directories: std::collections::HashMap<PathBuf, fs::File>,
}

#[cfg(windows)]
impl PreparedWindowsPayloadFile {
    pub fn is_present(&self) -> bool {
        self.handle.is_some()
    }

    /// Caller must durably persist the exact file intent first.
    pub fn remove(self) -> Result<(), PackageEngineError> {
        let handle = self
            .handle
            .ok_or(invalid("verified payload file is absent"))?;
        remove_verified_windows_handle(handle)?;
        match fs::symlink_metadata(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(PackageEngineError::Io(error)),
            Ok(_) => Err(invalid("verified payload file removal is not confirmed")),
        }
    }
}

/// @dev-id TI-WIN-SCOPED-PAYLOAD-010
/// Verify the root and exact file object, including content and hard-link
/// count, under live directory handles. An absent file is only an observation;
/// the caller must require a matching durable pending intent before replay.
#[cfg(windows)]
pub fn prepare_verified_windows_payload_file(
    root: &Path,
    root_identity: &str,
    path: &str,
    size_bytes: u64,
    sha256: &str,
    file_identity: &str,
) -> Result<PreparedWindowsPayloadFile, PackageEngineError> {
    if !root.is_absolute() || root.parent().is_none() || root_identity == file_identity {
        return Err(invalid("invalid scoped payload root or identity"));
    }
    let mut directories = std::collections::HashMap::new();
    pin_retention_ancestors(root, &mut directories)?;
    let root_handle = directories
        .get(root)
        .ok_or(invalid("scoped payload root handle is missing"))?;
    if windows_file_identity(root_handle)? != root_identity {
        return Err(invalid("scoped payload root identity changed"));
    }
    let item = OwnedFile {
        path: path.to_owned(),
        size_bytes,
        sha256: sha256.to_owned(),
    };
    let full = checked_file_path(root, &item)?;
    let parent = full
        .parent()
        .ok_or(invalid("scoped payload file has no parent"))?;
    pin_retention_ancestors(parent, &mut directories)?;
    let handle = open_verified_windows_file_with_share(&full, &item, WINDOWS_FILE_SHARE_READ)?;
    if let Some(file) = &handle {
        require_single_windows_link(file)?;
        if windows_file_identity(file)? != file_identity {
            return Err(invalid("scoped payload file identity changed"));
        }
    }
    Ok(PreparedWindowsPayloadFile {
        path: full,
        handle,
        _directories: directories,
    })
}

/// Holds the exact empty directory and all of its parent directory handles.
/// No recursive deletion is provided.
#[cfg(windows)]
pub struct PreparedWindowsCleanupDirectory {
    path: PathBuf,
    handle: Option<fs::File>,
    _parents: std::collections::HashMap<PathBuf, fs::File>,
}

#[cfg(windows)]
impl PreparedWindowsCleanupDirectory {
    pub fn is_present(&self) -> bool {
        self.handle.is_some()
    }

    /// Caller holds package lock and persisted the matching intent.
    /// Windows rejects directory disposition if a child remains.
    pub fn remove(self) -> Result<(), PackageEngineError> {
        let handle = self
            .handle
            .ok_or(invalid("verified cleanup directory is absent"))?;
        if fs::read_dir(&self.path)
            .map_err(PackageEngineError::Io)?
            .next()
            .is_some()
        {
            return Err(invalid("verified cleanup directory is not empty"));
        }
        remove_verified_windows_handle(handle)?;
        match fs::symlink_metadata(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(PackageEngineError::Io(error)),
            Ok(_) => Err(invalid("cleanup directory removal is not confirmed")),
        }
    }
}

/// @dev-id TI-WIN-SCOPED-CLEANUP-DIR-010
/// Open only a non-root absolute directory with DELETE access and deny
/// concurrent renames. An absent observation requires independent journal
/// replay authorization. Never follows junctions or deletes children.
#[cfg(windows)]
pub fn prepare_verified_windows_cleanup_directory(
    path: &Path,
    expected_identity: &str,
) -> Result<PreparedWindowsCleanupDirectory, PackageEngineError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    };

    if !path.is_absolute() {
        return Err(invalid("cleanup directory must be absolute"));
    }
    let parent = path
        .parent()
        .ok_or(invalid("cleanup directory must not be a volume root"))?;
    let mut parents = std::collections::HashMap::new();
    pin_retention_ancestors(parent, &mut parents)?;
    let handle = match fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | WINDOWS_DELETE_ACCESS)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(handle) => Some(handle),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(PackageEngineError::Io(error)),
    };
    if let Some(file) = &handle {
        let metadata = file.metadata().map_err(PackageEngineError::Io)?;
        if !metadata.is_dir()
            || is_reparse(&metadata)
            || metadata.file_type().is_symlink()
            || windows_file_identity(file)? != expected_identity
        {
            return Err(invalid("cleanup directory identity changed"));
        }
        if fs::read_dir(path)
            .map_err(PackageEngineError::Io)?
            .next()
            .is_some()
        {
            return Err(invalid("cleanup directory is not empty"));
        }
    }
    Ok(PreparedWindowsCleanupDirectory {
        path: path.to_path_buf(),
        handle,
        _parents: parents,
    })
}

/// @dev-id TI-WIN-RETENTION-PREFLIGHT-001
/// @purpose Pin and verify all selected files with DELETE access, without deleting.
/// @contract Input must originate from an independently verified package inventory.
/// All handles remain live until the complete bounded check returns.
/// No handle is marked for deletion; this is not a deletion authorization.
#[cfg(windows)]
pub fn preflight_verified_windows_files<'a>(
    root: &Path,
    files: impl IntoIterator<Item = (&'a str, u64, &'a str)>,
) -> Result<usize, PackageEngineError> {
    Ok(capture_verified_windows_file_identities(root, files)?.len())
}

/// @dev-id TI-WIN-RETENTION-IDENTITY-001
/// Observe volume and 128-bit file ID on the same live verified handle.
/// Identities are returned in input order; no disposal or ownership is implied.
#[cfg(windows)]
pub fn capture_verified_windows_file_identities<'a>(
    root: &Path,
    files: impl IntoIterator<Item = (&'a str, u64, &'a str)>,
) -> Result<Vec<String>, PackageEngineError> {
    Ok(pin_verified_windows_retention(root, files)?.identities)
}

/// Owns live file and directory handles until the caller drops this guard.
/// No raw file handle is exposed. Explicit disposition requires the exact
/// verified object identity and a caller-owned durable removal intent.
#[cfg(windows)]
pub struct PinnedWindowsRetention {
    identities: Vec<String>,
    root_identity: String,
    root_path: PathBuf,
    disposition_allowed: bool,
    _files: Vec<fs::File>,
    _directories: std::collections::HashMap<PathBuf, fs::File>,
}

#[cfg(windows)]
impl PinnedWindowsRetention {
    pub fn root_identity(&self) -> &str {
        &self.root_identity
    }

    pub fn file_identities(&self) -> &[String] {
        &self.identities
    }

    /// Dispose only the already pinned object. Caller must persist its exact
    /// removal intent and independently verify the remaining scope afterwards.
    pub fn dispose_verified_file(
        &mut self,
        expected_identity: &str,
    ) -> Result<(), PackageEngineError> {
        if !self.disposition_allowed {
            return Err(invalid("read-only publication guard cannot dispose files"));
        }
        let index = self
            .identities
            .iter()
            .position(|identity| identity == expected_identity)
            .ok_or(invalid("verified disposition identity is missing"))?;
        let file = self
            ._files
            .get(index)
            .ok_or(invalid("verified disposition handle is missing"))?;
        if windows_file_identity(file)? != expected_identity {
            return Err(invalid("verified disposition identity changed"));
        }
        require_single_windows_link(file)?;
        let handle = self._files.remove(index);
        self.identities.remove(index);
        remove_verified_windows_handle(handle)
    }

    /// Pin a directory strictly within this verified root. Returns its exact
    /// object identity, never a deletion-capable handle.
    pub fn pin_cleanup_directory(
        &mut self,
        directory: &Path,
    ) -> Result<String, PackageEngineError> {
        let relative = directory
            .strip_prefix(&self.root_path)
            .map_err(|_| invalid("cleanup directory escaped verified root"))?;
        if relative.as_os_str().is_empty()
            || !relative
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
        {
            return Err(invalid("invalid cleanup directory path"));
        }
        pin_retention_ancestors(directory, &mut self._directories)?;
        let handle = self
            ._directories
            .get(directory)
            .ok_or(invalid("cleanup directory handle missing"))?;
        windows_file_identity(handle)
    }

    /// Keep a protected sibling directory pinned without opening its files.
    /// Running applications in the protected publication need not exit.
    pub fn pin_protected_sibling(
        &mut self,
        directory: &Path,
    ) -> Result<String, PackageEngineError> {
        if directory.parent() != self.root_path.parent() {
            return Err(invalid("protected retention directory must be a sibling"));
        }
        pin_retention_ancestors(directory, &mut self._directories)?;
        let handle = self
            ._directories
            .get(directory)
            .ok_or(invalid("protected retention directory handle is missing"))?;
        let identity = windows_file_identity(handle)?;
        if identity == self.root_identity
            || identity[..16] != self.root_identity[..16]
            || self.identities.contains(&identity)
        {
            return Err(invalid("protected retention directory aliases candidate"));
        }
        Ok(identity)
    }
}

/// @dev-id TI-WIN-RETENTION-IDENTITY-002
/// Hold verified handles across caller-side validation. Never delete files.
#[cfg(windows)]
pub fn pin_verified_windows_retention<'a>(
    root: &Path,
    files: impl IntoIterator<Item = (&'a str, u64, &'a str)>,
) -> Result<PinnedWindowsRetention, PackageEngineError> {
    pin_verified_windows_files(root, files, true)
}

/// Hold independently verified read handles without requesting DELETE access.
/// These handles deny competing writes and deletion, but permit other read
/// guards (for example signed executable target pins) to coexist.
#[cfg(windows)]
pub fn pin_verified_windows_read_only<'a>(
    root: &Path,
    files: impl IntoIterator<Item = (&'a str, u64, &'a str)>,
) -> Result<PinnedWindowsRetention, PackageEngineError> {
    pin_verified_windows_files(root, files, false)
}

#[cfg(windows)]
fn pin_verified_windows_files<'a>(
    root: &Path,
    files: impl IntoIterator<Item = (&'a str, u64, &'a str)>,
    disposition_allowed: bool,
) -> Result<PinnedWindowsRetention, PackageEngineError> {
    const MAX_PINNED_FILES: usize = 1024;
    if !root.is_absolute() || root.parent().is_none() {
        return Err(invalid("retention root must be a non-root absolute path"));
    }
    let mut directories = std::collections::HashMap::new();
    pin_retention_ancestors(root, &mut directories)?;
    let root_handle = directories
        .get(root)
        .ok_or(invalid("retention root directory handle is missing"))?;
    let root_identity = windows_file_identity(root_handle)?;
    let mut handles = Vec::new();
    let mut identities = Vec::new();
    let mut seen = HashSet::new();
    let mut seen_identities = HashSet::new();
    for (path, size_bytes, sha256) in files {
        if handles.len() >= MAX_PINNED_FILES {
            return Err(invalid(
                "retention handle preflight exceeds the 1024-file limit",
            ));
        }
        if !seen.insert(path.to_lowercase())
            || sha256.len() != 64
            || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(invalid(
                "retention handle preflight contains an invalid file entry",
            ));
        }
        let item = OwnedFile {
            path: path.to_owned(),
            size_bytes,
            sha256: sha256.to_owned(),
        };
        let full = checked_file_path(root, &item)?;
        let parent = full
            .parent()
            .ok_or(invalid("retention file has no parent directory"))?;
        pin_retention_ancestors(parent, &mut directories)?;
        let access_mode = if disposition_allowed {
            WINDOWS_GENERIC_READ_ACCESS | WINDOWS_DELETE_ACCESS
        } else {
            WINDOWS_GENERIC_READ_ACCESS
        };
        let handle = open_verified_windows_file_with_access(
            &full,
            &item,
            WINDOWS_FILE_SHARE_READ,
            access_mode,
        )?
        .ok_or(invalid(
            "retention file disappeared during handle preflight",
        ))?;
        require_single_windows_link(&handle)?;
        let identity = windows_file_identity(&handle)?;
        if !seen_identities.insert(identity.clone()) {
            return Err(invalid("retention contains duplicate file identities"));
        }
        identities.push(identity);
        handles.push(handle);
    }
    Ok(PinnedWindowsRetention {
        identities,
        root_identity,
        root_path: root.to_path_buf(),
        disposition_allowed,
        _files: handles,
        _directories: directories,
    })
}

// Pin parents from the volume root down, denying delete sharing so that
// a checked parent cannot normally be renamed while its descendants are opened.
#[cfg(windows)]
pub(super) fn pin_retention_ancestors(
    directory: &Path,
    pins: &mut std::collections::HashMap<PathBuf, fs::File>,
) -> Result<(), PackageEngineError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    const MAX_PINNED_DIRECTORIES: usize = 4096;
    let ancestors: Vec<_> = directory.ancestors().collect();
    for path in ancestors.into_iter().rev() {
        if pins.contains_key(path) {
            continue;
        }
        if pins.len() >= MAX_PINNED_DIRECTORIES {
            return Err(invalid("retention directory handle limit exceeded"));
        }
        let file = fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(PackageEngineError::Io)?;
        let metadata = file.metadata().map_err(PackageEngineError::Io)?;
        if !metadata.is_dir() || is_reparse(&metadata) || metadata.file_type().is_symlink() {
            return Err(invalid("retention root contains a junction or link"));
        }
        pins.insert(path.to_path_buf(), file);
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn windows_file_identity(file: &fs::File) -> Result<String, PackageEngineError> {
    use std::fmt::Write as _;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut info = std::mem::MaybeUninit::<FILE_ID_INFO>::uninit();
    // SAFETY: the handle is live and the output buffer has the required size.
    let result = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            info.as_mut_ptr().cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if result == 0 {
        return Err(PackageEngineError::Io(io::Error::last_os_error()));
    }
    // SAFETY: the successful API call initialized info.
    let info = unsafe { info.assume_init() };
    if info.FileId.Identifier == [0; 16] {
        return Err(invalid("retention file identity is unavailable"));
    }
    let mut identity = format!("{:016x}:", info.VolumeSerialNumber);
    for byte in info.FileId.Identifier {
        // Writing formatted bytes to a String cannot fail.
        write!(&mut identity, "{byte:02x}").expect("String formatting");
    }
    Ok(identity)
}

#[cfg(windows)]
pub(super) fn require_single_windows_link(file: &fs::File) -> Result<(), PackageEngineError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: file owns a live handle; the API initializes the output on success.
    let result = unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) };
    if result == 0 {
        return Err(PackageEngineError::Io(io::Error::last_os_error()));
    }
    // SAFETY: the successful API call initialized info.
    let info = unsafe { info.assume_init() };
    if info.nNumberOfLinks != 1 {
        return Err(invalid("retention file has multiple or unknown hard links"));
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn remove_verified_windows_handle(handle: fs::File) -> Result<(), PackageEngineError> {
    use std::os::windows::io::AsRawHandle;

    let disposition = WindowsFileDispositionInfo { delete_file: 1 };
    // SAFETY: File owns a DELETE-capable handle. The repr(C) buffer
    // is valid for the duration of this synchronous Win32 call.
    let status = unsafe {
        set_file_information_by_handle(
            handle.as_raw_handle(),
            WINDOWS_FILE_DISPOSITION_INFO_CLASS,
            (&raw const disposition).cast(),
            std::mem::size_of::<WindowsFileDispositionInfo>() as u32,
        )
    };
    if status == 0 {
        return Err(PackageEngineError::Io(io::Error::last_os_error()));
    }
    drop(handle);
    Ok(())
}

/// @dev-id BRK-LOCAL-RECEIPT-002
/// @purpose Remove only unchanged package-owned files, preserve everything else.
/// @contract No receipt => no deletion; changed files => abort before deletion;
/// file-by-file check and no symlink traversal. Only empty folders are removed.
/// Note: local unsigned receipt is not cryptographically authenticated.
pub fn uninstall_local_install(
    target: impl AsRef<Path>,
    expected_package_id: &str,
) -> Result<LocalUninstallSummary, PackageEngineError> {
    let target = target.as_ref();
    // Hold the inventory read handle through owned-file removal so Windows
    // writers cannot change the receipt after initial validation.
    let (record, receipt_handle) = checked_record(target, expected_package_id)?;
    // Preflight all entries before any deletion. On Windows, check both
    // payload digest and DELETE access while the verified file handle is open:
    // a locked later file must not strand previously removed owned data.
    for item in &record.files {
        #[cfg(windows)]
        {
            let file = checked_file_path(target, item)?;
            drop(open_verified_windows_file(&file, item)?);
        }
        #[cfg(not(windows))]
        preflight_file(target, item)?;
    }
    #[cfg(windows)]
    refuse_running_application(target, &record)?;
    let mut removed = 0;
    let mut dirs = HashSet::new();
    // Preserve original receipt ordering on non-Windows platforms. On Windows,
    // verify and delete executable resources before unrelated payload files so
    // a late process launch cannot strand an already-removed data file first.
    #[cfg(windows)]
    let removal_items = windows_uninstall_order(&record);
    #[cfg(not(windows))]
    let removal_items = record.files.iter();
    for item in removal_items {
        // Recheck ancestors before opening the exact file object.
        let file = checked_file_path(target, item)?;
        #[cfg(windows)]
        let removed_this = match open_verified_windows_file(&file, item)? {
            Some(handle) => {
                remove_verified_windows_handle(handle)?;
                true
            }
            None => false,
        };
        #[cfg(not(windows))]
        let removed_this = {
            preflight_file(target, item)?;
            match fs::symlink_metadata(&file) {
                Ok(_) => {
                    fs::remove_file(&file).map_err(PackageEngineError::Io)?;
                    true
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(error) => return Err(PackageEngineError::Io(error)),
            }
        };
        if removed_this {
            removed += 1;
        }
        let mut parent = file.parent();
        while let Some(dir) = parent {
            if dir == target {
                break;
            }
            dirs.insert(dir.to_path_buf());
            parent = dir.parent();
        }
    }
    let receipt = target.join(RECORD_NAME);
    safe_regular(&receipt)?;
    // The Windows receipt was opened with DELETE access and without delete
    // sharing. Disposing that same pinned object avoids a drop-then-unlink
    // path swap at the final uninstall step.
    #[cfg(windows)]
    remove_verified_windows_handle(receipt_handle)?;
    #[cfg(not(windows))]
    {
        drop(receipt_handle);
        fs::remove_file(receipt).map_err(PackageEngineError::Io)?;
    }
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
    for dir in dirs {
        let _ = fs::remove_dir(dir); // only empty directories disappear
    }
    let retained_unknown_files = match fs::remove_dir(target) {
        Ok(()) => false,
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => true,
        Err(error) => return Err(PackageEngineError::Io(error)),
    };
    Ok(LocalUninstallSummary {
        removed_files: removed,
        retained_unknown_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn fixture() -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("turkuaz-owned-{}", Uuid::new_v4()));
        let target = base.join("kurulu uygulama");
        fs::create_dir_all(target.join("bin")).expect("create nested test folder");
        fs::write(target.join("bin/hello.txt"), b"trusted contents").expect("fixture");
        write_local_install_record(&target, "qa.native", "1.0.0").expect("inventory");
        (base, target)
    }

    #[test]
    fn records_and_removes_only_owned_files() {
        let (base, target) = fixture();
        fs::write(target.join("user-notes.txt"), b"never delete").expect("user file");
        let result = uninstall_local_install(&target, "qa.native").expect("uninstall");
        assert_eq!(result.removed_files, 1);
        assert!(result.retained_unknown_files);
        assert!(!target.join("bin/hello.txt").exists());
        assert_eq!(
            fs::read(target.join("user-notes.txt")).unwrap(),
            b"never delete"
        );
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn modified_files_and_unknown_installs_cannot_be_removed() {
        let (base, target) = fixture();
        fs::write(target.join("bin/hello.txt"), b"user modified").expect("modify");
        assert!(uninstall_local_install(&target, "qa.native").is_err());
        assert!(target.join("bin/hello.txt").exists());
        assert!(uninstall_local_install(&target, "other.package").is_err());
        assert!(target.join(RECORD_NAME).exists());
        fs::remove_dir_all(base).expect("cleanup");
    }

    // @dev-id TI-LOCAL-UNINSTALL-RETRY-001
    #[test]
    fn local_uninstall_rejects_late_same_size_change_before_removing_any_file() {
        let base = std::env::temp_dir().join(format!("turkuaz-retry-{}", Uuid::new_v4()));
        let target = base.join("installed");
        fs::create_dir_all(target.join("bin")).unwrap();
        let early = target.join("bin/a.txt");
        let late = target.join("bin/z.txt");
        fs::write(&early, b"first").unwrap();
        fs::write(&late, b"valid").unwrap();
        write_local_install_record(&target, "qa.retry", "1.0.0").unwrap();
        let receipt = target.join(RECORD_NAME);
        let original_receipt = fs::read(&receipt).unwrap();
        let user = target.join("bin/user.txt");
        fs::write(&user, b"user data").unwrap();
        fs::write(&late, b"other").unwrap();

        assert!(uninstall_local_install(&target, "qa.retry").is_err());
        assert_eq!(fs::read(&early).unwrap(), b"first");
        assert_eq!(fs::read(&late).unwrap(), b"other");
        assert_eq!(fs::read(&user).unwrap(), b"user data");
        assert_eq!(fs::read(&receipt).unwrap(), original_receipt);

        fs::write(&late, b"valid").unwrap();
        let summary = uninstall_local_install(&target, "qa.retry").unwrap();
        assert_eq!(summary.removed_files, 2);
        assert!(summary.retained_unknown_files);
        assert!(!early.exists());
        assert!(!late.exists());
        assert!(!receipt.exists());
        assert_eq!(fs::read(&user).unwrap(), b"user data");
        fs::remove_dir_all(base).unwrap();
    }

    // @dev-id TI-LOCAL-UNINSTALL-RETRY-002
    #[test]
    fn local_uninstall_retries_missing_payload_without_removing_user_data() {
        let base = std::env::temp_dir().join(format!("turkuaz-retry-{}", Uuid::new_v4()));
        let target = base.join("installed");
        fs::create_dir_all(target.join("bin")).unwrap();
        fs::create_dir_all(target.join("empty-after-removal")).unwrap();
        let early = target.join("bin/a.txt");
        let remaining = target.join("empty-after-removal/z.txt");
        fs::write(&early, b"first").unwrap();
        fs::write(&remaining, b"remaining").unwrap();
        write_local_install_record(&target, "qa.retry", "1.0.0").unwrap();
        let user = target.join("bin/user.txt");
        fs::write(&user, b"user data").unwrap();

        // Model an interrupted payload deletion before receipt disposition.
        // This is a filesystem fixture, not a simulated power-loss test.
        fs::remove_file(&early).unwrap();
        let summary = uninstall_local_install(&target, "qa.retry").unwrap();
        assert_eq!(summary.removed_files, 1);
        assert!(summary.retained_unknown_files);
        assert!(!early.exists());
        assert!(!remaining.exists());
        assert!(!target.join("empty-after-removal").exists());
        assert!(!target.join(RECORD_NAME).exists());
        assert_eq!(fs::read(&user).unwrap(), b"user data");

        // Without a receipt a second call must not treat user data as owned.
        assert!(uninstall_local_install(&target, "qa.retry").is_err());
        assert_eq!(fs::read(&user).unwrap(), b"user data");
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn retention_file_identity_distinguishes_byte_identical_replacement() {
        let (base, target) = fixture();
        let path = target.join("bin/hello.txt");
        let original = base.join("original.txt");
        let digest = format!("{:x}", Sha256::digest(b"trusted contents"));
        let capture = || {
            capture_verified_windows_file_identities(
                &target,
                [("bin/hello.txt", 16, digest.as_str())],
            )
            .unwrap()
        };
        let first = capture();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].len(), 49);
        assert_eq!(capture(), first);
        fs::rename(&path, &original).unwrap();
        fs::copy(&original, &path).unwrap();
        assert_eq!(fs::read(&original).unwrap(), fs::read(&path).unwrap());
        assert_ne!(capture(), first);
        fs::remove_file(&path).unwrap();
        fs::rename(&original, &path).unwrap();
        assert_eq!(capture(), first);
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn scoped_cleanup_directory_preserves_nonempty_and_replacement_objects() {
        let (base, target) = fixture();
        let directory = target.join("empty");
        let moved = target.join("original");
        fs::create_dir(&directory).unwrap();
        let mut guard = pin_verified_windows_retention(&target, []).unwrap();
        let identity = guard.pin_cleanup_directory(&directory).unwrap();
        drop(guard);
        fs::write(directory.join("foreign.txt"), b"preserve").unwrap();
        assert!(prepare_verified_windows_cleanup_directory(&directory, &identity).is_err());
        assert_eq!(
            fs::read(directory.join("foreign.txt")).unwrap(),
            b"preserve"
        );
        fs::remove_file(directory.join("foreign.txt")).unwrap();
        fs::rename(&directory, &moved).unwrap();
        fs::create_dir(&directory).unwrap();
        assert!(prepare_verified_windows_cleanup_directory(&directory, &identity).is_err());
        fs::remove_dir(&directory).unwrap();
        fs::rename(&moved, &directory).unwrap();
        let prepared = prepare_verified_windows_cleanup_directory(&directory, &identity).unwrap();
        assert!(prepared.is_present());
        assert!(fs::rename(&directory, &moved).is_err());
        prepared.remove().unwrap();
        let absent = prepare_verified_windows_cleanup_directory(&directory, &identity).unwrap();
        assert!(!absent.is_present());
        assert!(absent.remove().is_err());
        assert!(target.join("bin/hello.txt").is_file());
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn scoped_payload_removes_only_exact_verified_handle() {
        let (base, target) = fixture();
        let path = target.join("bin/hello.txt");
        let original = base.join("original.txt");
        let foreign = target.join("user-notes.txt");
        fs::write(&foreign, b"preserve").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"trusted contents"));
        let guard =
            pin_verified_windows_retention(&target, [("bin/hello.txt", 16, digest.as_str())])
                .unwrap();
        let root_id = guard.root_identity().to_owned();
        let file_id = guard.file_identities()[0].clone();
        drop(guard);
        let prepare = || {
            prepare_verified_windows_payload_file(
                &target,
                &root_id,
                "bin/hello.txt",
                16,
                &digest,
                &file_id,
            )
        };
        fs::rename(&path, &original).unwrap();
        fs::copy(&original, &path).unwrap();
        assert!(prepare().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"trusted contents");
        fs::remove_file(&path).unwrap();
        fs::rename(&original, &path).unwrap();
        assert!(
            prepare_verified_windows_payload_file(
                &target,
                &file_id,
                "bin/hello.txt",
                16,
                &digest,
                &root_id,
            )
            .is_err()
        );
        let prepared = prepare().unwrap();
        assert!(prepared.is_present());
        assert!(fs::write(&path, b"changed").is_err());
        assert!(fs::rename(&target, base.join("moved")).is_err());
        prepared.remove().unwrap();
        let absent = prepare().unwrap();
        assert!(!absent.is_present());
        assert!(absent.remove().is_err());
        assert_eq!(fs::read(&foreign).unwrap(), b"preserve");
        assert!(target.join("bin").is_dir());
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn read_only_publication_guard_coexists_with_read_pins_and_denies_mutation() {
        use std::os::windows::fs::OpenOptionsExt;

        let (base, target) = fixture();
        let path = target.join("bin/hello.txt");
        let digest = format!("{:x}", Sha256::digest(b"trusted contents"));
        let mut guard =
            pin_verified_windows_read_only(&target, [("bin/hello.txt", 16, digest.as_str())])
                .unwrap();
        let identity = guard.file_identities()[0].clone();
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(WINDOWS_FILE_SHARE_READ)
            .open(&path)
            .unwrap();
        assert!(guard.dispose_verified_file(&identity).is_err());
        assert_eq!(guard.file_identities(), &[identity]);
        assert!(fs::write(&path, b"changed").is_err());
        assert!(fs::remove_file(&path).is_err());
        assert!(fs::rename(&target, base.join("moved")).is_err());
        drop(reader);
        drop(guard);
        assert_eq!(fs::read(&path).unwrap(), b"trusted contents");
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn retention_guard_pins_protected_sibling_without_locking_its_payload() {
        let (base, target) = fixture();
        let protected = base.join("protected");
        let moved = base.join("protected-moved");
        fs::create_dir(&protected).unwrap();
        let data = protected.join("user.txt");
        fs::write(&data, b"original").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"trusted contents"));
        let mut guard =
            pin_verified_windows_retention(&target, [("bin/hello.txt", 16, digest.as_str())])
                .unwrap();
        let identity = guard.pin_protected_sibling(&protected).unwrap();
        assert_ne!(identity, guard.root_identity());
        assert!(guard.pin_protected_sibling(&target).is_err());
        assert!(guard.pin_protected_sibling(&base).is_err());
        assert!(fs::rename(&protected, &moved).is_err());
        fs::write(&data, b"user data").unwrap();
        drop(guard);
        fs::rename(&protected, &moved).unwrap();
        assert_eq!(fs::read(moved.join("user.txt")).unwrap(), b"user data");
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn retention_guard_keeps_verified_file_and_directory_handles_live() {
        let (base, target) = fixture();
        let path = target.join("bin/hello.txt");
        let moved = base.join("moved");
        let digest = format!("{:x}", Sha256::digest(b"trusted contents"));
        let pin = || {
            pin_verified_windows_retention(&target, [("bin/hello.txt", 16, digest.as_str())])
                .unwrap()
        };
        let guard = pin();
        let original_root_id = guard.root_identity().to_owned();
        let original_files = guard.file_identities().to_vec();
        assert_eq!(original_root_id.len(), 49);
        assert_eq!(original_files.len(), 1);
        assert!(fs::rename(&target, &moved).is_err());
        assert!(fs::write(&path, b"changed").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"trusted contents");
        drop(guard);

        fs::rename(&target, &moved).unwrap();
        fs::create_dir_all(target.join("bin")).unwrap();
        fs::copy(moved.join("bin/hello.txt"), &path).unwrap();
        let replacement = pin();
        assert_ne!(replacement.root_identity(), original_root_id);
        assert_ne!(replacement.file_identities(), original_files.as_slice());
        drop(replacement);
        fs::remove_dir_all(&target).unwrap();
        fs::rename(&moved, &target).unwrap();

        let restored = pin();
        assert_eq!(restored.root_identity(), original_root_id);
        assert_eq!(restored.file_identities(), original_files.as_slice());
        drop(restored);
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn retention_directory_pin_blocks_rename_until_released() {
        let (base, target) = fixture();
        let nested = target.join("bin");
        let renamed = target.join("renamed-bin");
        let mut pins = std::collections::HashMap::new();
        pin_retention_ancestors(&nested, &mut pins).expect("pin ancestors");
        assert!(fs::rename(&nested, &renamed).is_err());
        assert!(nested.join("hello.txt").is_file());
        drop(pins);
        fs::rename(&nested, &renamed).expect("rename after releasing pins");
        fs::remove_dir_all(base).expect("cleanup");
    }

    #[cfg(windows)]
    #[test]
    fn windows_locked_later_file_blocks_before_any_deletion() {
        use std::os::windows::fs::OpenOptionsExt;

        let base =
            std::env::temp_dir().join(format!("turkuaz-preflight-locked-{}", Uuid::new_v4()));
        let target = base.join("installed");
        fs::create_dir_all(&target).expect("create isolated target");
        let early = target.join("a-before-locked.txt");
        let later = target.join("z-locked.txt");
        fs::write(&early, b"must survive until full preflight").expect("early payload");
        fs::write(&later, b"another process holds this").expect("later payload");
        write_local_install_record(&target, "qa.locked", "1.0").expect("record both payload files");

        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(WINDOWS_FILE_SHARE_READ)
            .open(&later)
            .expect("hold later file without delete sharing");
        assert!(
            uninstall_local_install(&target, "qa.locked").is_err(),
            "missing DELETE share must stop preflight before any deletion"
        );
        assert_eq!(
            fs::read(&early).expect("early file preserved"),
            b"must survive until full preflight"
        );
        assert_eq!(
            fs::read(&later).expect("locked file preserved"),
            b"another process holds this"
        );
        assert!(target.join(RECORD_NAME).exists(), "receipt preserved");
        drop(locked);

        let summary = uninstall_local_install(&target, "qa.locked")
            .expect("retry after the lock is released");
        assert_eq!(summary.removed_files, 2);
        assert!(!summary.retained_unknown_files);
        assert!(!target.exists());
        fs::remove_dir(base).expect("remove isolated fixture");
    }

    #[cfg(windows)]
    #[test]
    fn windows_receipt_handle_stays_pinned_until_deletion() {
        let (base, target) = fixture();
        let receipt = target.join(RECORD_NAME);
        let (_, pinned) = checked_record(&target, "qa.native")
            .expect("open receipt with exclusive delete sharing policy");
        let replacement_path = target.join("replacement-record.json");
        assert!(
            fs::rename(&receipt, &replacement_path).is_err(),
            "a pinned receipt must not be renamed between verification and deletion"
        );
        assert!(receipt.exists());
        remove_verified_windows_handle(pinned).expect("dispose only verified receipt handle");
        assert!(!receipt.exists(), "verified receipt object removed");
        assert!(!replacement_path.exists(), "no path replacement");
        assert!(target.join("bin/hello.txt").exists(), "payload untouched");
        fs::remove_dir_all(base).expect("cleanup fixture");
    }

    #[cfg(windows)]
    #[test]
    fn windows_verified_handle_preserves_replacement() {
        let (base, target) = fixture();
        let original = target.join("bin/hello.txt");
        let record = checked_record(&target, "qa.native")
            .expect("validated inventory")
            .0;
        let verified = open_verified_windows_file(&original, &record.files[0])
            .expect("verified file open")
            .expect("owned file present");
        let moved = target.join("bin/renamed-owned.txt");
        fs::rename(&original, &moved).expect("rename while verified handle is open");
        fs::write(&original, b"unrelated user data").expect("new path occupant");
        remove_verified_windows_handle(verified).expect("delete only the original file");
        assert!(!moved.exists(), "original object must be deleted");
        assert_eq!(
            fs::read(&original).expect("new occupant preserved"),
            b"unrelated user data"
        );
        fs::remove_dir_all(base).expect("cleanup isolated fixture");
    }

    #[cfg(unix)]
    #[test]
    fn receipt_symlink_is_refused_and_foreign_bytes_survive() {
        use std::os::unix::fs::symlink;

        let (base, target) = fixture();
        let receipt = target.join(RECORD_NAME);
        let original = fs::read(&receipt).expect("read isolated fixture inventory");
        let foreign = base.join("foreign-inventory.json");
        fs::write(&foreign, &original).expect("create external inventory");
        fs::remove_file(&receipt).expect("replace receipt with symlink");
        symlink(&foreign, &receipt).expect("create symlink receipt");
        assert!(
            uninstall_local_install(&target, "qa.native").is_err(),
            "linked receipt must not authorize payload removal"
        );
        assert!(target.join("bin/hello.txt").exists());
        assert_eq!(
            fs::read(&foreign).expect("foreign bytes preserved"),
            original
        );
        fs::remove_dir_all(base).expect("remove isolated fixture");
    }

    #[cfg(windows)]
    #[test]
    fn windows_uninstall_prioritizes_executable_resources() {
        let record = InstallRecord {
            format_version: RECORD_VERSION,
            package_id: "qa.uninstall.order".into(),
            version: "1.0".into(),
            files: [
                "a-first-data.txt",
                "b-library.DLL",
                "c-report.csv",
                "z-last-app.ExE",
            ]
            .iter()
            .map(|name| OwnedFile {
                path: (*name).into(),
                size_bytes: 0,
                sha256: String::new(),
            })
            .collect(),
        };
        let order = windows_uninstall_order(&record)
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            [
                "b-library.DLL",
                "z-last-app.ExE",
                "a-first-data.txt",
                "c-report.csv"
            ]
        );
        assert_eq!(
            order.len(),
            record.files.len(),
            "every owned entry visited once"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_running_fixture_child_waits() {
        if std::env::var_os("TURKUAZ_RUNNING_FIXTURE_CHILD").is_none() {
            return;
        }
        let ready =
            std::env::var_os("TURKUAZ_RUNNING_FIXTURE_READY").expect("child readiness signal");
        fs::write(PathBuf::from(ready), b"ready").expect("child marker");
        std::thread::sleep(std::time::Duration::from_secs(30));
    }

    #[cfg(windows)]
    #[test]
    fn windows_running_application_blocks_removal_until_closed() {
        use std::{
            process::{Command, Stdio},
            thread,
            time::Duration,
        };

        struct ChildCleanup(std::process::Child);
        impl Drop for ChildCleanup {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("test clock")
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "turkuaz-running-uninstall-{}-{nonce}",
            std::process::id()
        ));
        let target = base.join("installed");
        fs::create_dir_all(&target).expect("create isolated install root");
        let first_file = target.join("aaa-before-exe.txt");
        fs::write(&first_file, b"owned early file").expect("write early owned file");
        let exe = target.join("FixtureApp.exe");
        fs::copy(std::env::current_exe().expect("test binary"), &exe)
            .expect("copy executable fixture");
        write_local_install_record(&target, "qa.running", "1.0").expect("create owned receipt");

        let ready = base.join("child-ready");
        let child = Command::new(&exe)
            .args([
                "--exact",
                "local_install_receipt::tests::windows_running_fixture_child_waits",
                "--nocapture",
            ])
            .env("TURKUAZ_RUNNING_FIXTURE_CHILD", "1")
            .env("TURKUAZ_RUNNING_FIXTURE_READY", &ready)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("launch installed executable fixture");
        let mut child = ChildCleanup(child);
        for _ in 0..100 {
            if ready.exists() {
                break;
            }
            assert!(
                child.0.try_wait().expect("poll child").is_none(),
                "test executable quit before becoming ready"
            );
            thread::sleep(Duration::from_millis(100));
        }
        assert!(ready.exists(), "installed executable became ready");

        let error = uninstall_local_install(&target, "qa.running")
            .expect_err("running installed executable must prevent uninstall");
        assert!(
            matches!(error, PackageEngineError::InvalidPackage(text)
                if text == LOCAL_INSTALL_RUNNING_APPLICATION_ERROR),
            "unexpected removal rejection: {error}"
        );
        assert_eq!(fs::read(&first_file).unwrap(), b"owned early file");
        assert!(exe.exists(), "running executable was not deleted");
        assert!(
            target.join(RECORD_NAME).exists(),
            "receipt must remain for a later retry"
        );
        child.0.kill().expect("stop test child");
        child.0.wait().expect("child exit");
        let summary = uninstall_local_install(&target, "qa.running")
            .expect("retry after application is closed");
        assert_eq!(summary.removed_files, 2);
        assert!(!summary.retained_unknown_files);
        fs::remove_file(ready).expect("remove child marker");
        fs::remove_dir(base).expect("cleanup test root");
    }

    #[cfg(windows)]
    #[test]
    fn concurrent_receipt_writer_blocks_uninstall() {
        use std::os::windows::fs::OpenOptionsExt;

        let (base, target) = fixture();
        let receipt = target.join(RECORD_NAME);
        let writer = fs::OpenOptions::new()
            .write(true)
            .share_mode(WINDOWS_FILE_SHARE_ALL)
            .open(&receipt)
            .expect("open writable test receipt");
        assert!(
            uninstall_local_install(&target, "qa.native").is_err(),
            "concurrently writable receipt cannot authorize removal"
        );
        assert!(
            target.join("bin/hello.txt").exists(),
            "payload must survive a contested inventory"
        );
        assert!(receipt.exists(), "receipt must remain");
        drop(writer);
        let removed =
            uninstall_local_install(&target, "qa.native").expect("uninstall after writer closes");
        assert_eq!(removed.removed_files, 1);
        assert!(!removed.retained_unknown_files);
        assert!(!receipt.exists());
        fs::remove_dir(base).expect("remove test root");
    }

    #[test]
    fn forged_escape_in_receipt_is_rejected() {
        let (base, target) = fixture();
        let receipt = target.join(RECORD_NAME);
        let mut record: InstallRecord =
            serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
        record.files[0].path = "../outside.txt".into();
        fs::write(receipt, serde_json::to_vec(&record).unwrap()).expect("test mutation");
        assert!(uninstall_local_install(&target, "qa.native").is_err());
        assert!(target.join("bin/hello.txt").exists());
        fs::remove_dir_all(base).expect("cleanup");
    }
}
