// Dosya Yolu: REPO_ROOT/rust/crates/package-engine/src/integration_preflight.rs
// Amac: Signed Windows integration EXE hedeflerini payload icinde salt okunur dogrulamak
// Modul - Rust Package Service
// Version: 0.1.6
// Aciklama: Protokol hedef kaniti ve sahiplik rezervasyonu; handler yayini kapali
// Bagimli Oldugu Katman: Service | Security

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};
use turkuaz_installer_domain::{integrations::WindowsIntegrationPolicy, release::PackageRelease};

use crate::{PackageEngineError, PackageStage, validate_archive_path};

const MAX_TARGET_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_TOTAL_TARGET_BYTES: u64 = 32 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationTargetEvidence {
    pub relative_path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

fn invalid(message: &'static str) -> PackageEngineError {
    PackageEngineError::InvalidPackage(message)
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x0400 != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

fn require_directory(path: &Path) -> Result<(), PackageEngineError> {
    let metadata = fs::symlink_metadata(path).map_err(PackageEngineError::Io)?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err(invalid(
            "integration target has a linked or non-directory ancestor",
        ));
    }
    Ok(())
}

/// Read-only evidence from a verified stage; not an ownership receipt or
/// permission to publish a shortcut. Callers must revalidate after activation.
pub fn inspect_integration_targets(
    stage: &PackageStage,
    release: &PackageRelease,
) -> Result<Vec<IntegrationTargetEvidence>, PackageEngineError> {
    if stage.package_id() != release.package_id() || stage.version() != release.version() {
        return Err(invalid("integration stage does not match release identity"));
    }
    inspect_policy(
        stage.payload_directory(),
        release.install().windows_integration(),
    )
}

fn inspect_policy(
    root: &Path,
    policy: &WindowsIntegrationPolicy,
) -> Result<Vec<IntegrationTargetEvidence>, PackageEngineError> {
    if !policy.has_actions() {
        return Ok(Vec::new());
    }
    if !root.is_absolute() {
        return Err(invalid("integration payload root must be absolute"));
    }
    for ancestor in root.ancestors() {
        require_directory(ancestor)?;
    }
    let paths = policy
        .shortcuts()
        .iter()
        .map(|action| action.executable_relative_path())
        .chain(
            policy
                .protocols()
                .iter()
                .map(|action| action.executable_relative_path()),
        );
    let mut targets = BTreeMap::new();
    let mut total_bytes = 0_u64;
    for relative in paths {
        if targets.contains_key(relative) {
            continue;
        }
        let path = resolve_exact_file(root, relative)?;
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;

            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            };

            options
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let mut file = options.open(&path).map_err(PackageEngineError::Io)?;
        let metadata = file.metadata().map_err(PackageEngineError::Io)?;
        if !metadata.is_file()
            || is_link(&metadata)
            || metadata.len() == 0
            || metadata.len() > MAX_TARGET_BYTES
        {
            return Err(invalid("integration target file is invalid or oversized"));
        }
        // Match the published-target contract before deployment activation.
        // The later live pin must still independently verify the publication.
        #[cfg(windows)]
        crate::local_install_receipt::require_single_windows_link(&file)?;
        let expected = metadata.len();
        total_bytes = total_bytes
            .checked_add(expected)
            .ok_or(invalid("integration size overflow"))?;
        if total_bytes > MAX_TOTAL_TARGET_BYTES {
            return Err(invalid("integration target total size exceeds limit"));
        }
        let mut digest = Sha256::new();
        let observed = io::copy(&mut Read::by_ref(&mut file).take(expected + 1), &mut digest)
            .map_err(PackageEngineError::Io)?;
        if observed != expected {
            return Err(invalid("integration target size changed while hashing"));
        }
        targets.insert(
            relative.to_owned(),
            IntegrationTargetEvidence {
                relative_path: relative.to_owned(),
                size_bytes: observed,
                sha256: format!("{:x}", digest.finalize()),
            },
        );
    }
    Ok(targets.into_values().collect())
}

/// @dev-id TI-PROTOCOL-PREFLIGHT-001
/// Check for existing protocol/class registrations before a new HKCU install.
/// This is a read-only conflict check, not a reservation or ownership proof.
/// A future writer must recheck under its operation lock and refuse existing
/// keys atomically; this does not enable protocol actions in the workflow.
#[cfg(windows)]
pub fn preflight_new_protocol_registration(
    protocol: &turkuaz_installer_domain::integrations::WindowsProtocolIntegration,
) -> Result<(), PackageEngineError> {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    };

    let classes = format!(r"Software\Classes\{}", protocol.scheme());
    let association = format!(
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\{}",
        protocol.scheme()
    );
    for view in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
        for (hive, path) in [
            (HKEY_CURRENT_USER, classes.as_str()),
            (HKEY_LOCAL_MACHINE, classes.as_str()),
            (HKEY_CURRENT_USER, association.as_str()),
        ] {
            if protocol_registry_key_exists(hive, path, view)? {
                return Err(invalid(
                    "protocol registration conflicts with an existing key",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn protocol_registry_key_exists(
    hive: windows_sys::Win32::System::Registry::HKEY,
    path: &str,
    view: windows_sys::Win32::System::Registry::REG_SAM_FLAGS,
) -> Result<bool, PackageEngineError> {
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{KEY_QUERY_VALUE, RegCloseKey, RegOpenKeyExW},
    };

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut key = std::ptr::null_mut();
    // SAFETY: the path is NUL-terminated and the output handle is writable.
    // Only query access is requested; no registry key is created or changed.
    let status = unsafe { RegOpenKeyExW(hive, wide.as_ptr(), 0, KEY_QUERY_VALUE | view, &mut key) };
    match status {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
        ERROR_SUCCESS => {
            // SAFETY: the successful open returned an owned registry handle.
            let closed = unsafe { RegCloseKey(key) };
            if closed != ERROR_SUCCESS {
                return Err(PackageEngineError::Io(io::Error::from_raw_os_error(
                    closed as i32,
                )));
            }
            Ok(true)
        }
        error => Err(PackageEngineError::Io(io::Error::from_raw_os_error(
            error as i32,
        ))),
    }
}

/// Windows evidence for a published integration target, retaining read-only
/// file and ancestor handles. The caller supplies independently verified
/// staged evidence and must establish the trusted publication root.
#[cfg(windows)]
pub struct PinnedIntegrationTarget {
    path: PathBuf,
    root_object_id: String,
    evidence: IntegrationTargetEvidence,
    _file: fs::File,
    _directories: std::collections::HashMap<PathBuf, fs::File>,
}

#[cfg(windows)]
impl PinnedIntegrationTarget {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn root_object_id(&self) -> &str {
        &self.root_object_id
    }

    pub fn evidence(&self) -> &IntegrationTargetEvidence {
        &self.evidence
    }
}

/// @dev-id TI-SIGNED-TARGET-PIN-001
/// Check the exact executable against staged evidence on its retained handle.
/// Does not authenticate a caller-provided stage digest or grant write access.
#[cfg(windows)]
pub fn pin_published_integration_target(
    root: &Path,
    expected: &IntegrationTargetEvidence,
) -> Result<PinnedIntegrationTarget, PackageEngineError> {
    use std::{collections::HashMap, os::windows::fs::OpenOptionsExt};

    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

    use crate::local_install_receipt::{
        pin_retention_ancestors, require_single_windows_link, windows_file_identity,
    };

    if !root.is_absolute()
        || root.parent().is_none()
        || expected.size_bytes == 0
        || expected.size_bytes > MAX_TARGET_BYTES
    {
        return Err(invalid("invalid published integration target evidence"));
    }
    let mut directories = HashMap::new();
    pin_retention_ancestors(root, &mut directories)?;
    let root_object_id = windows_file_identity(
        directories
            .get(root)
            .ok_or(invalid("publication root pin missing"))?,
    )?;
    let path = resolve_exact_file(root, &expected.relative_path)?;
    let parent = path
        .parent()
        .ok_or(invalid("integration target parent missing"))?;
    pin_retention_ancestors(parent, &mut directories)?;
    if resolve_exact_file(root, &expected.relative_path)? != path {
        return Err(invalid("integration target path changed"));
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .map_err(PackageEngineError::Io)?;
    let metadata = file.metadata().map_err(PackageEngineError::Io)?;
    if !metadata.is_file() || is_link(&metadata) || metadata.len() != expected.size_bytes {
        return Err(invalid("published integration target size or type changed"));
    }
    require_single_windows_link(&file)?;
    let mut digest = Sha256::new();
    let observed = io::copy(
        &mut Read::by_ref(&mut file).take(expected.size_bytes + 1),
        &mut digest,
    )
    .map_err(PackageEngineError::Io)?;
    if observed != expected.size_bytes || format!("{:x}", digest.finalize()) != expected.sha256 {
        return Err(invalid("published integration target digest changed"));
    }
    Ok(PinnedIntegrationTarget {
        path,
        root_object_id,
        evidence: expected.clone(),
        _file: file,
        _directories: directories,
    })
}

/// Read-only protocol preparation. Retain the verified executable and its
/// ancestors until the caller finishes using this evidence. This does not
/// establish registry ownership or authorize registry changes.
#[cfg(windows)]
pub struct PreparedProtocolRegistration {
    scheme: String,
    command: String,
    target: PinnedIntegrationTarget,
}

#[cfg(windows)]
impl PreparedProtocolRegistration {
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    pub fn target(&self) -> &PinnedIntegrationTarget {
        &self.target
    }
}

/// @dev-id TI-PROTOCOL-COMMAND-001
/// Bind a typed protocol action to the exact verified publication target.
/// No manifest-provided command or argument string is accepted. The handler
/// itself must validate untrusted URI input and reject unexpected arguments;
/// quoting the Windows shell placeholder alone cannot enforce that contract.
#[cfg(windows)]
pub fn prepare_protocol_registration(
    root: &Path,
    protocol: &turkuaz_installer_domain::integrations::WindowsProtocolIntegration,
    expected: &IntegrationTargetEvidence,
) -> Result<PreparedProtocolRegistration, PackageEngineError> {
    if protocol.executable_relative_path() != expected.relative_path {
        return Err(invalid("protocol target does not match staged evidence"));
    }
    use crate::local_install_receipt::windows_file_identity;

    // Windows may expose a short or verbatim path even for a normal local
    // installation. Resolve the already pinned root, not a manifest command,
    // and retain a second set of pins for the exact canonical DOS spelling.
    let original = pin_published_integration_target(root, expected)?;
    let canonical = fs::canonicalize(root).map_err(PackageEngineError::Io)?;
    let canonical = canonical
        .to_str()
        .ok_or(invalid("protocol root path must be Unicode"))?;
    let ordinary = canonical.strip_prefix(r"\\?\").unwrap_or(canonical);
    let bytes = ordinary.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || bytes[2] != b'\\'
    {
        return Err(invalid("protocol root is not an ordinary drive path"));
    }
    let target = pin_published_integration_target(Path::new(ordinary), expected)?;
    if target.root_object_id() != original.root_object_id()
        || windows_file_identity(&target._file)? != windows_file_identity(&original._file)?
    {
        return Err(invalid("canonical protocol target identity changed"));
    }
    let executable = target
        .path()
        .to_str()
        .ok_or(invalid("protocol executable path must be Unicode"))?;
    let command = protocol_command(executable)?;
    preflight_new_protocol_registration(protocol)?;
    Ok(PreparedProtocolRegistration {
        scheme: protocol.scheme().to_owned(),
        command,
        target,
    })
}

/// @dev-id TI-PROTOCOL-OWNER-001
/// Build an exact marker for a future durable registration intent. The
/// caller must independently verify the signed manifest and trust policy;
/// a marker is a correlation value, not authentication or authorization.
#[cfg(windows)]
pub fn protocol_reservation_marker(
    prepared: &PreparedProtocolRegistration,
    release: &PackageRelease,
    operation: uuid::Uuid,
    manifest: &turkuaz_installer_domain::artifact_digest::ArtifactDigest,
    trust_policy: &turkuaz_installer_domain::artifact_digest::ArtifactDigest,
) -> Result<String, PackageEngineError> {
    if operation.is_nil()
        || !release
            .install()
            .windows_integration()
            .protocols()
            .iter()
            .any(|action| {
                action.scheme() == prepared.scheme()
                    && action.executable_relative_path()
                        == prepared.target().evidence().relative_path
            })
    {
        return Err(invalid(
            "protocol reservation release or operation mismatch",
        ));
    }
    let user = crate::current_user_sid_sha256()?;
    let version = release.version().to_string();
    let operation = operation.to_string();
    let size = prepared.target().evidence().size_bytes.to_string();
    let mut hash = Sha256::new();
    for field in [
        "turkuaz-protocol-reservation-v1",
        release.package_id().as_str(),
        version.as_str(),
        release.artifact().digest().as_str(),
        manifest.as_str(),
        trust_policy.as_str(),
        operation.as_str(),
        user.as_str(),
        prepared.scheme(),
        prepared.target().root_object_id(),
        prepared.target().evidence().relative_path.as_str(),
        prepared.target().evidence().sha256.as_str(),
        size.as_str(),
        prepared.command(),
    ] {
        // Length framing prevents two different field sequences from aliasing.
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field.as_bytes());
    }
    Ok(format!("{:x}", hash.finalize()))
}

// The reservation primitive is deliberately test-only until the signed
// workflow has a durable protocol intent and a trusted HKCU parent handle.
// Never create a command/default/URL Protocol value at this boundary.
#[cfg(all(windows, test))]
fn reserve_protocol_key(
    parent: windows_sys::Win32::System::Registry::HKEY,
    protocol: &turkuaz_installer_domain::integrations::WindowsProtocolIntegration,
    marker: &str,
) -> Result<(), PackageEngineError> {
    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{
            KEY_QUERY_VALUE, KEY_SET_VALUE, REG_CREATED_NEW_KEY, REG_OPTION_VOLATILE, REG_SZ,
            RegCloseKey, RegCreateKeyExW, RegSetValueExW,
        },
    };

    if marker.len() != 64
        || !marker
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        return Err(invalid("invalid protocol reservation marker"));
    }
    let name: Vec<u16> = protocol
        .scheme()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut key = std::ptr::null_mut();
    let mut disposition = 0;
    // SAFETY: the test owns the live parent handle; the typed scheme is a
    // single NUL-terminated segment, and both output pointers are writable.
    let status = unsafe {
        RegCreateKeyExW(
            parent,
            name.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_VOLATILE,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            &mut disposition,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(PackageEngineError::Io(io::Error::from_raw_os_error(
            status as i32,
        )));
    }
    let result = if disposition == REG_CREATED_NEW_KEY {
        let name: Vec<u16> = "TurkuazInstallerReservation"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let value: Vec<u16> = marker.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: both strings are NUL-terminated; the byte length includes
        // the terminator and is bounded by the validated marker length.
        let status = unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            // Fail closed: never delete a possibly modified key on failure.
            Err(PackageEngineError::Io(io::Error::from_raw_os_error(
                status as i32,
            )))
        }
    } else {
        Err(invalid("protocol reservation already exists"))
    };
    // SAFETY: a successful create/open returned an owned handle.
    let closed = unsafe { RegCloseKey(key) };
    result?;
    if closed != ERROR_SUCCESS {
        return Err(PackageEngineError::Io(io::Error::from_raw_os_error(
            closed as i32,
        )));
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn protocol_command(executable: &str) -> Result<String, PackageEngineError> {
    // Only ordinary absolute local drive paths. Reject device/UNC paths,
    // relative paths, percent substitutions, and ambiguous path syntax.
    let bytes = executable.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || bytes[2] != b'\\'
        || executable.contains(['%', '/', '~'])
        || executable.chars().any(char::is_control)
        || !executable.to_ascii_lowercase().ends_with(".exe")
    {
        return Err(invalid("unsafe protocol executable path"));
    }
    let relative = executable[3..].replace('\\', "/");
    validate_archive_path(&relative)?;
    if relative.split('/').any(|segment| {
        segment.starts_with(' ')
            || matches!(
                segment
                    .split('.')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_uppercase()
                    .as_str(),
                "CONIN$" | "CONOUT$"
            )
    }) {
        return Err(invalid("ambiguous protocol executable path"));
    }

    // REG_SZ command template, not a shell script. The only placeholder is
    // the operating system's URI argument; the executable is always quoted.
    let command = format!("\"{executable}\" \"%1\"");
    if command.encode_utf16().count() >= 32_767 {
        return Err(invalid("protocol command exceeds Windows command limit"));
    }
    Ok(command)
}

// Resolve exact stored names rather than accepting case-folded aliases or
// filesystem short names. No mutation. A later live-handle adapter is required
// to close path/open races in an installed publication.
fn resolve_exact_file(root: &Path, relative: &str) -> Result<PathBuf, PackageEngineError> {
    let path = validate_archive_path(relative)?;
    let mut current = root.to_path_buf();
    let mut components = path.components().peekable();
    while let Some(component) = components.next() {
        let name = component.as_os_str();
        let mut exact = None;
        for entry in fs::read_dir(&current).map_err(PackageEngineError::Io)? {
            let entry = entry.map_err(PackageEngineError::Io)?;
            if entry.file_name() == name {
                exact = Some(entry.path());
                break;
            }
        }
        current = exact.ok_or(invalid(
            "integration target is absent from exact payload paths",
        ))?;
        if components.peek().is_some() {
            require_directory(&current)?;
        } else {
            let metadata = fs::symlink_metadata(&current).map_err(PackageEngineError::Io)?;
            if !metadata.is_file() || is_link(&metadata) {
                return Err(invalid("integration target is not a regular file"));
            }
        }
    }
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use turkuaz_installer_domain::integrations::{
        WindowsProtocolIntegration, WindowsShortcutIntegration, WindowsShortcutLocation,
    };
    use uuid::Uuid;

    fn fixture() -> PathBuf {
        let root = std::env::temp_dir().join(format!("turkuaz-integration-{}", Uuid::new_v4()));
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::write(root.join("bin/app.exe"), b"fixture").unwrap();
        root
    }

    fn policy(path: &str) -> WindowsIntegrationPolicy {
        WindowsIntegrationPolicy::new(
            vec![
                WindowsShortcutIntegration::new(
                    "launch",
                    "Turkuaz",
                    WindowsShortcutLocation::Desktop,
                    path,
                )
                .unwrap(),
            ],
            vec![WindowsProtocolIntegration::new("turkuaz-app", path).unwrap()],
        )
        .unwrap()
    }

    #[test]
    fn shared_exact_target_is_hashed_once() {
        let root = fixture();
        let result = inspect_policy(&root, &policy("bin/app.exe")).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].size_bytes, 7);
        assert_eq!(
            result[0].sha256,
            format!("{:x}", Sha256::digest(b"fixture"))
        );
        assert!(inspect_policy(&root, &policy("bin/APP.exe")).is_err());
        assert!(inspect_policy(&root, &policy("missing.exe")).is_err());
        fs::create_dir(root.join("folder.exe")).unwrap();
        assert!(inspect_policy(&root, &policy("folder.exe")).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    // @dev-id TI-INTEGRATION-PREFLIGHT-EMPTY-001
    #[test]
    fn empty_executable_is_rejected_without_changing_stage() {
        let root = fixture();
        let target = root.join("bin/app.exe");
        fs::write(&target, b"").unwrap();
        assert!(inspect_policy(&root, &policy("bin/app.exe")).is_err());
        assert_eq!(fs::metadata(&target).unwrap().len(), 0);

        fs::write(&target, b"fixture").unwrap();
        let evidence = inspect_policy(&root, &policy("bin/app.exe")).unwrap();
        assert_eq!(evidence[0].size_bytes, 7);
        fs::remove_dir_all(root).unwrap();
    }

    // @dev-id TI-INTEGRATION-PREFLIGHT-LINK-001
    #[cfg(windows)]
    #[test]
    fn staged_hard_link_is_rejected_before_published_target_pin() {
        let root = fixture();
        let target = root.join("bin/app.exe");
        let alias = root.join("alias.exe");
        fs::hard_link(&target, &alias).unwrap();

        assert!(inspect_policy(&root, &policy("bin/app.exe")).is_err());
        assert!(inspect_policy(&root, &policy("alias.exe")).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"fixture");
        assert_eq!(fs::read(&alias).unwrap(), b"fixture");

        fs::remove_file(&alias).unwrap();
        let evidence = inspect_policy(&root, &policy("bin/app.exe")).unwrap();
        let pin = pin_published_integration_target(&root, &evidence[0]).unwrap();
        assert_eq!(pin.evidence(), &evidence[0]);
        drop(pin);
        fs::remove_dir_all(root).unwrap();
    }

    // @dev-id TI-PROTOCOL-PREFLIGHT-TEST-001
    #[cfg(windows)]
    #[test]
    fn existing_http_registration_is_never_claimed_by_new_protocol() {
        let protocol = WindowsProtocolIntegration::new("http", "bin/app.exe").unwrap();
        assert!(preflight_new_protocol_registration(&protocol).is_err());
    }

    // @dev-id TI-PROTOCOL-PREFLIGHT-TEST-002
    #[cfg(windows)]
    #[test]
    fn unused_protocol_probe_does_not_create_registration() {
        let id = Uuid::new_v4().simple().to_string();
        let scheme = format!("tz-{}", &id[..24]);
        let protocol = WindowsProtocolIntegration::new(&scheme, "bin/app.exe").unwrap();

        preflight_new_protocol_registration(&protocol).unwrap();
        preflight_new_protocol_registration(&protocol).unwrap();
    }

    #[test]
    fn protocol_command_uses_only_quoted_executable_and_fixed_uri_placeholder() {
        assert_eq!(
            protocol_command(r"C:\Program Files\Turkuaz\Uygulama.EXE").unwrap(),
            r#""C:\Program Files\Turkuaz\Uygulama.EXE" "%1""#
        );
        assert_eq!(
            protocol_command(r"D:\Türkçe klasör\uygulama.exe").unwrap(),
            r#""D:\Türkçe klasör\uygulama.exe" "%1""#
        );
        for path in [
            r"bin\app.exe",
            r"C:app.exe",
            r"\\server\share\app.exe",
            r"\\?\C:\app.exe",
            r"C:\bin\..\app.exe",
            r"C:\bin.\app.exe",
            r"C:\bin\ app.exe",
            r"C:\bin\app%1.exe",
            r"C:\bin\app%PATH%.exe",
            r"C:\PROGRA~1\app.exe",
            r"C:\bin\app.exe:stream",
            r"C:\bin\CONIN$.exe",
            r#"C:\bin\app".exe"#,
            "C:\\bin\\app\n.exe",
            r"C:\bin\app.cmd",
        ] {
            assert!(protocol_command(path).is_err(), "{path:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn protocol_preparation_binds_exact_target_and_retains_verified_handle() {
        let root = fixture();
        let id = Uuid::new_v4().simple().to_string();
        let scheme = format!("tz-{}", &id[..24]);
        let protocol = WindowsProtocolIntegration::new(&scheme, "bin/app.exe").unwrap();
        let evidence = inspect_policy(&root, &policy("bin/app.exe")).unwrap();
        let mut wrong = evidence[0].clone();
        wrong.relative_path = "bin/APP.exe".to_owned();
        assert!(prepare_protocol_registration(&root, &protocol, &wrong).is_err());
        let mut wrong = evidence[0].clone();
        wrong.sha256 = "0".repeat(64);
        assert!(prepare_protocol_registration(&root, &protocol, &wrong).is_err());

        let prepared = prepare_protocol_registration(&root, &protocol, &evidence[0]).unwrap();
        assert_eq!(prepared.scheme(), scheme);
        assert_eq!(prepared.target().evidence(), &evidence[0]);
        assert_eq!(
            prepared.command(),
            protocol_command(prepared.target().path().to_str().unwrap()).unwrap()
        );
        assert!(fs::write(root.join("bin/app.exe"), b"changed").is_err());
        drop(prepared);
        assert_eq!(fs::read(root.join("bin/app.exe")).unwrap(), b"fixture");

        // canonicalize on Windows returns a verbatim spelling. It is accepted
        // only through verified preparation, never as a raw shell command.
        let canonical = fs::canonicalize(&root).unwrap();
        let canonical_prepared =
            prepare_protocol_registration(&canonical, &protocol, &evidence[0]).unwrap();
        assert_eq!(canonical_prepared.target().evidence(), &evidence[0]);
        assert_eq!(
            canonical_prepared.command(),
            protocol_command(canonical_prepared.target().path().to_str().unwrap()).unwrap()
        );
        drop(canonical_prepared);
        preflight_new_protocol_registration(&protocol).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    // A volatile, uniquely named HKCU fixture, NOT Software\Classes.
    // Never register an active URI handler, even in the hosted test.
    #[cfg(windows)]
    #[test]
    fn protocol_reservation_refuses_existing_key_and_preserves_marker() {
        use windows_sys::Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::{
                HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_QUERY_VALUE, REG_CREATED_NEW_KEY,
                REG_OPTION_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW,
                RegOpenKeyExW, RegQueryValueExW,
            },
        };

        let name = format!(r"Software\TurkuazInstaller-QA-{}", Uuid::new_v4());
        let wide = |value: &str| {
            value
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect::<Vec<_>>()
        };
        let path = wide(&name);
        let mut parent = std::ptr::null_mut();
        let mut disposition = 0;
        assert_eq!(
            unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    path.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_VOLATILE,
                    KEY_ALL_ACCESS,
                    std::ptr::null(),
                    &mut parent,
                    &mut disposition,
                )
            },
            ERROR_SUCCESS
        );
        assert_eq!(disposition, REG_CREATED_NEW_KEY);
        let protocol = WindowsProtocolIntegration::new("tz-test", "bin/app.exe").unwrap();
        assert!(reserve_protocol_key(parent, &protocol, "bad").is_err());
        reserve_protocol_key(parent, &protocol, &"a".repeat(64)).unwrap();
        assert!(reserve_protocol_key(parent, &protocol, &"b".repeat(64)).is_err());

        let child = wide(protocol.scheme());
        let mut key = std::ptr::null_mut();
        assert_eq!(
            unsafe { RegOpenKeyExW(parent, child.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) },
            ERROR_SUCCESS
        );
        let marker_name = wide("TurkuazInstallerReservation");
        let mut kind = 0;
        let mut value = [0_u16; 65];
        let mut bytes = (value.len() * 2) as u32;
        assert_eq!(
            unsafe {
                RegQueryValueExW(
                    key,
                    marker_name.as_ptr(),
                    std::ptr::null(),
                    &mut kind,
                    value.as_mut_ptr().cast(),
                    &mut bytes,
                )
            },
            ERROR_SUCCESS
        );
        assert_eq!(kind, REG_SZ);
        assert_eq!(bytes, 130);
        assert_eq!(value.as_slice(), wide(&"a".repeat(64)).as_slice());

        let url_protocol = wide("URL Protocol");
        assert_eq!(
            unsafe {
                RegQueryValueExW(
                    key,
                    url_protocol.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            ERROR_FILE_NOT_FOUND
        );
        assert_eq!(unsafe { RegCloseKey(key) }, ERROR_SUCCESS);
        assert_eq!(
            unsafe { RegDeleteKeyW(parent, child.as_ptr()) },
            ERROR_SUCCESS
        );
        assert_eq!(unsafe { RegCloseKey(parent) }, ERROR_SUCCESS);
        assert_eq!(
            unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, path.as_ptr()) },
            ERROR_SUCCESS
        );
    }

    #[cfg(unix)]
    #[test]
    fn linked_file_and_parent_are_rejected_even_inside_payload() {
        use std::os::unix::fs::symlink;

        let root = fixture();
        symlink(root.join("bin/app.exe"), root.join("alias.exe")).unwrap();
        symlink(root.join("bin"), root.join("alias-bin")).unwrap();
        assert!(inspect_policy(&root, &policy("alias.exe")).is_err());
        assert!(inspect_policy(&root, &policy("alias-bin/app.exe")).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
