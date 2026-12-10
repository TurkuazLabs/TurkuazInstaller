// Dosya Yolu: REPO_ROOT/rust/crates/package-engine/src/windows_shortcut_folders.rs
// Amac: Signed kisayol hedeflerini Windows Known Folder API ile cozumlemek
// Modul - Rust Windows Adapter
// Version: 0.1.1
// Aciklama: Yalnizca mevcut kullanici, salt okunur klasor ve nesne kaniti
// Bagimli Oldugu Katman: Adapter | Security

use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf, ptr};

use turkuaz_installer_domain::integrations::{WindowsShortcutIntegration, WindowsShortcutLocation};
use windows_sys::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_Desktop, FOLDERID_Programs, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath},
};

use crate::{PackageEngineError, PinnedShortcutObservation, pin_shortcut_observation};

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
