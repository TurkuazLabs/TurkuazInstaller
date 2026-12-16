// Dosya Yolu: REPO_ROOT/rust/crates/package-engine/src/integration_preflight.rs
// Amac: Signed Windows integration EXE hedeflerini payload icinde salt okunur dogrulamak
// Modul - Rust Package Service
// Version: 0.1.4
// Aciklama: Salt okunur hedef kaniti, protokol cakisma ve komut hazirligi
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
    let status =
        unsafe { RegOpenKeyExW(hive, wide.as_ptr(), 0, KEY_QUERY_VALUE | view, &mut key) };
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
    let target = pin_published_integration_target(root, expected)?;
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
        preflight_new_protocol_registration(&protocol).unwrap();
        fs::remove_dir_all(root).unwrap();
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
