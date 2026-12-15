// Dosya Yolu: REPO_ROOT/rust/crates/package-engine/src/windows_shortcut_folders.rs
// Amac: Signed kisayol hedeflerini Windows Known Folder API ile cozumlemek
// Modul - Rust Windows Adapter
// Version: 0.1.2
// Aciklama: Yalnizca mevcut kullanici, salt okunur klasor ve nesne kaniti
// Bagimli Oldugu Katman: Adapter | Security

use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf, ptr};

use turkuaz_installer_domain::integrations::{WindowsShortcutIntegration, WindowsShortcutLocation};
use windows_sys::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath},
};

use crate::{PackageEngineError, PinnedShortcutObservation, pin_shortcut_observation};

/// @dev-id TI-SIGNED-USER-SCOPE-010
/// Hash the process token's binary user SID, without logging account data.
/// Refuse impersonating threads rather than mixing process and user folders.
pub fn current_user_sid_sha256() -> Result<String, PackageEngineError> {
    use sha2::{Digest, Sha256};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_NO_TOKEN, GetLastError, HANDLE},
        Security::{
            GetLengthSid, GetTokenInformation, IsValidSid, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        System::Threading::{
            GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
        },
    };

    struct Token(HANDLE);
    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: this guard owns the token handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    let mut thread_token = ptr::null_mut();
    // SAFETY: the pseudo-handle and output pointer are valid.
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut thread_token) } != 0 {
        let _token = Token(thread_token);
        return Err(PackageEngineError::InvalidPackage(
            "impersonating thread cannot publish user shortcuts",
        ));
    }
    // SAFETY: capture the last error from OpenThreadToken immediately.
    let error = unsafe { GetLastError() };
    if error != ERROR_NO_TOKEN {
        return Err(PackageEngineError::Io(io::Error::from_raw_os_error(
            error as i32,
        )));
    }
    let mut process_token = ptr::null_mut();
    // SAFETY: the pseudo-handle and output pointer are valid.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut process_token) } == 0 {
        return Err(PackageEngineError::Io(io::Error::last_os_error()));
    }
    let token = Token(process_token);
    // TOKEN_USER contains a pointer and a bounded binary SID. Use an aligned
    // fixed buffer large enough for the documented maximum SID size.
    let mut buffer = [0usize; 128];
    let capacity = std::mem::size_of_val(&buffer);
    let mut written = 0u32;
    // SAFETY: the live token and writable aligned buffer are valid.
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            capacity as u32,
            &mut written,
        )
    } == 0
    {
        return Err(PackageEngineError::Io(io::Error::last_os_error()));
    }
    let written = written as usize;
    if written < std::mem::size_of::<TOKEN_USER>() || written > capacity {
        return Err(PackageEngineError::InvalidPackage(
            "invalid user token information length",
        ));
    }
    // SAFETY: the successful API initialized an aligned TOKEN_USER.
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    let sid = user.User.Sid;
    let start = buffer.as_ptr() as usize;
    let offset = (sid as usize)
        .checked_sub(start)
        .ok_or(PackageEngineError::InvalidPackage(
            "user SID is outside the token buffer",
        ))?;
    // A SID has an eight-byte header and at most 15 four-byte subauthorities.
    if offset < std::mem::size_of::<TOKEN_USER>() || offset > written.saturating_sub(8) {
        return Err(PackageEngineError::InvalidPackage(
            "user SID is outside the token buffer",
        ));
    }
    // SAFETY: the eight-byte SID header lies inside the initialized buffer.
    let subauthorities = unsafe { *sid.cast::<u8>().add(1) } as usize;
    let sid_len = 8 + 4 * subauthorities;
    if subauthorities > 15 || sid_len > written - offset {
        return Err(PackageEngineError::InvalidPackage(
            "invalid user SID length",
        ));
    }
    // SAFETY: the full SID buffer was bounds-checked above.
    if unsafe { IsValidSid(sid) } == 0 || unsafe { GetLengthSid(sid) } as usize != sid_len {
        return Err(PackageEngineError::InvalidPackage("invalid user SID"));
    }
    // SAFETY: the SID bytes are within the live token information buffer.
    let bytes = unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), sid_len) };
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

struct KnownFolderBuffer(*mut u16);

impl Drop for KnownFolderBuffer {
    fn drop(&mut self) {
        // SAFETY: the pointer is null or allocated by SHGetKnownFolderPath.
        unsafe { CoTaskMemFree(self.0.cast()) };
    }
}

/// @dev-id TI-SIGNED-KNOWN-FOLDER-001
/// Resolve the effective user's current folder, never the common folder,
/// environment variables, or a manifest-supplied absolute destination.
/// No directory is created, including when the OS folder is missing.
pub fn resolve_current_user_shortcut_folder(
    location: WindowsShortcutLocation,
) -> Result<PathBuf, PackageEngineError> {
    let id = match location {
        WindowsShortcutLocation::Desktop => &FOLDERID_Desktop,
        WindowsShortcutLocation::StartMenu => &FOLDERID_Programs,
    };
    let mut buffer = KnownFolderBuffer(ptr::null_mut());
    // SAFETY: id and output pointer are valid; a null token selects the
    // current user. The returned allocation is released by the guard.
    let result = unsafe {
        SHGetKnownFolderPath(
            id,
            KF_FLAG_DONT_VERIFY as u32,
            ptr::null_mut(),
            &mut buffer.0,
        )
    };
    if result < 0 {
        return Err(PackageEngineError::Io(io::Error::other(format!(
            "Windows Known Folder lookup failed: 0x{:08x}",
            result as u32
        ))));
    }
    if buffer.0.is_null() {
        return Err(PackageEngineError::InvalidPackage(
            "Windows Known Folder returned no path",
        ));
    }
    // SAFETY: the successful API returns a NUL-terminated UTF-16 string.
    // Bound the scan to the Windows extended path length limit.
    let mut length = 0;
    while length < 32768 && unsafe { *buffer.0.add(length) } != 0 {
        length += 1;
    }
    if length == 0 || length == 32768 {
        return Err(PackageEngineError::InvalidPackage(
            "Windows Known Folder path length is invalid",
        ));
    }
    // SAFETY: length was measured within the live API allocation.
    let path = PathBuf::from(OsString::from_wide(unsafe {
        std::slice::from_raw_parts(buffer.0, length)
    }));
    if !path.is_absolute() || path.parent().is_none() {
        return Err(PackageEngineError::InvalidPackage(
            "Windows Known Folder path is not an absolute non-root directory",
        ));
    }
    Ok(path)
}

/// A retained folder handle and its ancestors. This is not an exclusive
/// reservation of a child filename and cannot authorize an overwrite.
pub struct PinnedShortcutFolder {
    path: PathBuf,
    object_id: String,
    _directories: std::collections::HashMap<PathBuf, std::fs::File>,
}

impl PinnedShortcutFolder {
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn object_id(&self) -> &str {
        &self.object_id
    }
}

/// Pin an already resolved directory; production callers must use the
/// current user's OS Known Folder, not a manifest-supplied absolute path.
pub fn pin_shortcut_folder(
    folder: &std::path::Path,
) -> Result<PinnedShortcutFolder, PackageEngineError> {
    use crate::local_install_receipt::{pin_retention_ancestors, windows_file_identity};

    if !folder.is_absolute() || folder.parent().is_none() {
        return Err(PackageEngineError::InvalidPackage(
            "shortcut folder must be an absolute non-root directory",
        ));
    }
    let mut directories = std::collections::HashMap::new();
    pin_retention_ancestors(folder, &mut directories)?;
    let handle = directories
        .get(folder)
        .ok_or(PackageEngineError::InvalidPackage(
            "shortcut folder pin missing",
        ))?;
    let object_id = windows_file_identity(handle)?;
    Ok(PinnedShortcutFolder {
        path: folder.to_path_buf(),
        object_id,
        _directories: directories,
    })
}

pub fn pin_current_user_shortcut_folder(
    location: WindowsShortcutLocation,
) -> Result<PinnedShortcutFolder, PackageEngineError> {
    let folder = resolve_current_user_shortcut_folder(location)?;
    pin_shortcut_folder(&folder)
}

/// Resolve the logical shortcut location using Windows and then retain the
/// read-only file observation. Missing folders, reparse ancestors, and
/// unsupported filesystem evidence fail closed in the existing primitive.
/// An absent shortcut is not a reserved path and confers no write permission.
pub fn pin_current_user_shortcut(
    action: &WindowsShortcutIntegration,
) -> Result<Option<PinnedShortcutObservation>, PackageEngineError> {
    let folder = resolve_current_user_shortcut_folder(action.location())?;
    pin_shortcut_observation(&folder, action)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_user_sid_digest_is_stable() {
        let first = current_user_sid_sha256().unwrap();
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(first, current_user_sid_sha256().unwrap());
    }

    #[test]
    fn current_user_desktop_and_programs_resolve_without_creating_folders() {
        for location in [
            WindowsShortcutLocation::Desktop,
            WindowsShortcutLocation::StartMenu,
        ] {
            let folder = resolve_current_user_shortcut_folder(location).unwrap();
            assert!(folder.is_absolute());
            assert!(folder.parent().is_some());
        }
    }
}
