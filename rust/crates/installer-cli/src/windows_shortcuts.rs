// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/windows_shortcuts.rs
// Amac: Yerel Rust setup icin kullaniciya ait Windows kisayollari olusturmak
// Modul - Rust Windows Shell Adapter
// Version: 0.1.70
// Aciklama: Urun adi + Kaldir kisayolu, eski LNK uyumu ve yabanci kisayol korumasi
// Bagimli Oldugu Katman: Adapter | Security

use std::{
    ffi::OsStr,
    fs, io,
    os::windows::ffi::OsStrExt,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::windows_install_scope::{InstallScope, known_folder};

use windows::{
    Win32::{
        Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, IPersistFile,
        },
        UI::Shell::{
            FOLDERID_CommonPrograms, FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_PublicDesktop,
            IShellLinkW, SHCNE_CREATE, SHCNE_DELETE, SHCNE_MKDIR, SHCNE_RMDIR, SHCNE_UPDATEDIR,
            SHCNF_PATHW, SHChangeNotify, ShellLink,
        },
    },
    core::{Interface, PCWSTR},
};

pub(super) fn resolve_installed_executable(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let path = Path::new(relative);
    if relative.is_empty()
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        || !path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err("Kısayol için pakette tanımlı güvenli bir EXE giriş noktası gerekli.".into());
    }
    let root = fs::canonicalize(root).map_err(|e| format!("Kurulum klasörü okunamadı: {e}"))?;
    let file = root.join(path);
    let meta = fs::symlink_metadata(&file).map_err(|e| format!("Ana EXE bulunamadı: {e}"))?;
    if !meta.is_file() || meta.file_type().is_symlink() || windows_reparse(&meta) {
        return Err("Ana EXE normal bir dosya değil; kısayol oluşturulmadı.".into());
    }
    let resolved = fs::canonicalize(&file).map_err(|e| format!("EXE yolu doğrulanamadı: {e}"))?;
    if !resolved.starts_with(&root) {
        return Err("Ana EXE kurulum kökünün dışına çıkıyor.".into());
    }
    Ok(resolved)
}

/// @dev-id BRK-WIN-SHORTCUT-005
/// @purpose Reject Windows device aliases before creating Start/desktop paths.
/// @reason DOS device names remain reserved even when followed by an extension;
/// allowing them or normalized whitespace can target a different shell path.
/// @contract Case-insensitive reserved stems are rejected; no filesystem writes.
/// @tests windows_shortcuts::tests::display_name_rejects_windows_path_syntax
fn windows_reserved_device_name(value: &str) -> bool {
    let stem = value
        .split('.')
        .next()
        .unwrap_or(value)
        .trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    ["COM", "LPT"].iter().any(|prefix| {
        upper.strip_prefix(*prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

pub(super) fn valid_display_name(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= 128
        && value != "."
        && value != ".."
        && !value.ends_with([' ', '.'])
        && !windows_reserved_device_name(value)
        && !value
            .chars()
            .any(|character| character.is_control() || r#"<>:"/\|?*"#.contains(character))
}

fn windows_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x0400 != 0
}

// BRK-WIN-SHORTCUT-001: Common and per-user paths are supplied by
// the OS known-folder adapter, never by the process environment.
// BRK-WIN-SHORTCUT-004: fs::canonicalize returns Win32 verbatim paths;
// keep those for security validation, but pass ordinary paths to ShellLink.
// The Shell API may reject the "\\?\" prefix with E_INVALIDARG.
fn shell_path(path: &Path) -> Result<PathBuf, String> {
    let text = path
        .to_str()
        .ok_or("Kısayol yolu geçerli Unicode içermiyor.")?;
    let ordinary = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        // Reject opaque device namespaces; canonicalized disk paths only.
        if rest.len() < 3
            || !rest.as_bytes()[0].is_ascii_alphabetic()
            || rest.as_bytes()[1] != b':'
            || rest.as_bytes()[2] != b'\\'
        {
            return Err("Windows Shell için desteklenmeyen aygıt yolu.".into());
        }
        rest.to_owned()
    } else {
        text.to_owned()
    };
    // Windows ShellLink has limited support for long paths. Never silently
    // truncate a target or change the validated destination.
    if ordinary.encode_utf16().count() >= 260 {
        return Err("Kısayol hedef yolu Windows Shell sınırını aşıyor.".into());
    }
    Ok(PathBuf::from(ordinary))
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

fn notify_shell_created(path: &Path) {
    let path_w = wide(path.as_os_str());
    unsafe {
        SHChangeNotify(
            SHCNE_CREATE,
            SHCNF_PATHW,
            Some(path_w.as_ptr().cast()),
            None,
        );
    }
    if let Some(parent) = path.parent() {
        let parent_w = wide(parent.as_os_str());
        unsafe {
            SHChangeNotify(
                SHCNE_UPDATEDIR,
                SHCNF_PATHW,
                Some(parent_w.as_ptr().cast()),
                None,
            );
        }
    }
}

fn notify_shell_directory_created(path: &Path) {
    notify_shell_path(path, SHCNE_MKDIR);
}

pub(super) fn notify_shell_directory_removed(path: &Path) {
    notify_shell_path(path, SHCNE_RMDIR);
}

fn notify_shell_path(path: &Path, event: windows::Win32::UI::Shell::SHCNE_ID) {
    let path_w = wide(path.as_os_str());
    unsafe {
        SHChangeNotify(event, SHCNF_PATHW, Some(path_w.as_ptr().cast()), None);
    }
    if let Some(parent) = path.parent() {
        let parent_w = wide(parent.as_os_str());
        unsafe {
            SHChangeNotify(
                SHCNE_UPDATEDIR,
                SHCNF_PATHW,
                Some(parent_w.as_ptr().cast()),
                None,
            );
        }
    }
}

pub(super) fn notify_shell_removed(path: &Path) {
    let path_w = wide(path.as_os_str());
    unsafe {
        SHChangeNotify(
            SHCNE_DELETE,
            SHCNF_PATHW,
            Some(path_w.as_ptr().cast()),
            None,
        );
    }
    if let Some(parent) = path.parent() {
        let parent_w = wide(parent.as_os_str());
        unsafe {
            SHChangeNotify(
                SHCNE_UPDATEDIR,
                SHCNF_PATHW,
                Some(parent_w.as_ptr().cast()),
                None,
            );
        }
    }
}

struct ComApartment;
impl ComApartment {
    fn enter() -> Result<Self, String> {
        // All COM objects remain on the background install worker thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|e| format!("Windows kısayol servisi başlatılamadı: {e}"))?;
        Ok(Self)
    }
}
impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct TemporaryShortcut(Option<PathBuf>);
impl Drop for TemporaryShortcut {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

/// Publish a same-directory staging file with no overwrite and no copy fallback.
/// The staged path disappears as part of the successful move, rather than
/// requiring a best-effort second hard-link cleanup before ownership capture.
fn publish_local_staged_shortcut(staged: &Path, destination: &Path) -> Result<(), String> {
    let source_w = wide(staged.as_os_str());
    let destination_w = wide(destination.as_os_str());
    // SAFETY: both path buffers are NUL-terminated and live for the call.
    // Neither REPLACE_EXISTING nor COPY_ALLOWED is supplied.
    unsafe {
        MoveFileExW(
            PCWSTR(source_w.as_ptr()),
            PCWSTR(destination_w.as_ptr()),
            MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|error| format!("Kısayol güvenli yayımlanamadı: {error}"))
}

/// @dev-id BRK-WIN-SHORTCUT-002
/// @purpose Persist a shell link and atomically publish it only if no
/// existing shortcut occupies the requested path.
/// @contract Never replace third-party links, even after a failed save.
fn create_link_file(
    target: &Path,
    destination: &Path,
    name: &str,
    args: Option<&str>,
    icon: Option<&Path>,
) -> Result<(), String> {
    create_link_file_inner(target, destination, name, args, icon, None).map(|_| ())
}

pub(super) fn create_signed_link(
    target: &turkuaz_installer_package_engine::PinnedIntegrationTarget,
    folder: &turkuaz_installer_package_engine::PinnedShortcutFolder,
    action: &turkuaz_installer_domain::integrations::WindowsShortcutIntegration,
) -> Result<turkuaz_installer_package_engine::PinnedShortcutObservation, String> {
    let _com = ComApartment::enter()?;
    let destination = folder.path().join(format!("{}.lnk", action.name()));
    create_link_file_inner(
        target.path(),
        &destination,
        action.name(),
        None,
        None,
        Some((folder, action)),
    )?
    .ok_or_else(|| "İmzalı kısayol oluşturma kanıtı eksik.".to_owned())
}

fn create_link_file_inner(
    target: &Path,
    destination: &Path,
    name: &str,
    args: Option<&str>,
    icon: Option<&Path>,
    signed: Option<(
        &turkuaz_installer_package_engine::PinnedShortcutFolder,
        &turkuaz_installer_domain::integrations::WindowsShortcutIntegration,
    )>,
) -> Result<Option<turkuaz_installer_package_engine::PinnedShortcutObservation>, String> {
    let parent = destination
        .parent()
        .ok_or("Kısayol hedef klasörü bulunamadı.")?;
    if fs::symlink_metadata(destination).is_ok() {
        return Err("Bu adda kısayol zaten var; mevcut dosya korunuyor.".into());
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let staged = parent.join(format!(".turkuaz-link-{}-{nonce}.lnk", std::process::id()));
    let reserved = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .map_err(|e| format!("Geçici kısayol dosyası açılamadı: {e}"))?;
    drop(reserved);
    let mut cleanup = TemporaryShortcut(Some(staged.clone()));

    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("Windows ShellLink oluşturulamadı: {e}"))?;
    let shell_target = shell_path(target)?;
    let shell_working = shell_path(
        target
            .parent()
            .ok_or("Uygulama çalışma klasörü bulunamadı.")?,
    )?;
    let target_w = wide(shell_target.as_os_str());
    let working_w = wide(shell_working.as_os_str());
    let description = format!("{name} uygulamasını aç");
    let description_w = wide(OsStr::new(&description));
    let arguments_w = args.map(|args| wide(OsStr::new(args)));
    let icon_path = icon.map(shell_path).transpose()?;
    let icon_w = icon_path.as_ref().map(|path| wide(path.as_os_str()));
    unsafe {
        link.SetPath(PCWSTR(target_w.as_ptr()))
            .map_err(|e| format!("Kısayol EXE hedefi atanamadı: {e}"))?;
        link.SetWorkingDirectory(PCWSTR(working_w.as_ptr()))
            .map_err(|e| format!("Kısayol çalışma klasörü atanamadı: {e}"))?;
        link.SetDescription(PCWSTR(description_w.as_ptr()))
            .map_err(|e| format!("Kısayol açıklaması atanamadı: {e}"))?;
        if let Some(arguments) = &arguments_w {
            link.SetArguments(PCWSTR(arguments.as_ptr()))
                .map_err(|e| format!("Kısayol parametresi atanamadı: {e}"))?;
        }
        if let Some(icon) = &icon_w {
            link.SetIconLocation(PCWSTR(icon.as_ptr()), 0)
                .map_err(|e| format!("Kısayol ikonu atanamadı: {e}"))?;
        }
    }
    let persist: IPersistFile = link
        .cast()
        .map_err(|e| format!("ShellLink kayıt arayüzü açılamadı: {e}"))?;
    let staged_w = wide(staged.as_os_str());
    unsafe { persist.Save(PCWSTR(staged_w.as_ptr()), true) }
        .map_err(|e| format!("Kısayol kaydedilemedi: {e}"))?;

    if let Some((folder, action)) = signed {
        // Release COM state before the guarded filesystem publication.
        drop(persist);
        drop(link);
        let observed =
            turkuaz_installer_package_engine::publish_staged_shortcut(&staged, folder, action)
                .map_err(|error| error.to_string())?;
        cleanup.0 = None;
        notify_shell_created(destination);
        return Ok(Some(observed));
    }

    // Release the COM object before moving its staged file.
    drop(persist);
    drop(link);
    publish_local_staged_shortcut(&staged, destination)?;
    cleanup.0 = None;
    notify_shell_created(destination);
    Ok(None)
}

#[derive(Default)]
pub(super) struct ShortcutReport {
    pub(super) created: Vec<PathBuf>,
}

/// @dev-id BRK-WIN-SHORTCUT-003
/// @purpose Create the required product Start menu link and the selected
/// Desktop link.
/// @contract Every executable application gets a Start menu application link;
/// Desktop is created only when selected. There is no elevation, overwrite or
/// guessed EXE path. A selected partial pair is rolled back on error.
pub(super) fn create_installed_shortcuts(
    install_root: &Path,
    entry_point: &str,
    display_name: &str,
    scope: InstallScope,
    create_desktop: bool,
) -> Result<ShortcutReport, String> {
    if !valid_display_name(display_name) {
        return Err("Kısayol için güvenli bir uygulama adı gerekli.".into());
    }
    let exe = resolve_installed_executable(install_root, entry_point)?;
    let _apartment = ComApartment::enter()?;
    let mut report = ShortcutReport::default();
    let folder = match scope {
        InstallScope::CurrentUser => &FOLDERID_Programs,
        InstallScope::AllUsers => &FOLDERID_CommonPrograms,
    };
    let parent = known_folder(folder)?;
    let group = parent.join(display_name);
    let created_group = match fs::create_dir(&group) {
        Ok(()) => {
            notify_shell_directory_created(&group);
            true
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(&group).map_err(|e| e.to_string())?;
            if !metadata.is_dir() || metadata.file_type().is_symlink() || windows_reparse(&metadata)
            {
                return Err("Başlat menüsü uygulama grubu güvenli bir klasör değil.".into());
            }
            if fs::read_dir(&group)
                .map_err(|e| e.to_string())?
                .next()
                .is_some()
            {
                return Err(
                    "Başlat menüsü uygulama grubunda mevcut dosyalar var; üzerine yazılmadı."
                        .into(),
                );
            }
            false
        }
        Err(error) => return Err(format!("Başlat menüsü uygulama grubu: {error}")),
    };
    let application_shortcut = group.join(format!("{display_name}.lnk"));
    if let Err(error) =
        create_link_file(&exe, &application_shortcut, display_name, None, Some(&exe))
    {
        if created_group && fs::remove_dir(&group).is_ok() {
            notify_shell_directory_removed(&group);
        }
        return Err(format!("Başlat menüsü uygulama kısayolu: {error}"));
    }
    report.created.push(application_shortcut.clone());
    if !create_desktop {
        return Ok(report);
    }
    let desktop_result = (|| {
        let folder = match scope {
            InstallScope::CurrentUser => &FOLDERID_Desktop,
            InstallScope::AllUsers => &FOLDERID_PublicDesktop,
        };
        let parent = known_folder(folder)?;
        let shortcut = parent.join(format!("{display_name}.lnk"));
        create_link_file(&exe, &shortcut, display_name, None, Some(&exe))
            .map_err(|error| format!("Masaüstü uygulama kısayolu: {error}"))?;
        Ok::<PathBuf, String>(shortcut)
    })();
    match desktop_result {
        Ok(shortcut) => report.created.push(shortcut),
        Err(error) => {
            if fs::remove_file(&application_shortcut).is_ok() {
                notify_shell_removed(&application_shortcut);
            }
            if created_group && fs::remove_dir(&group).is_ok() {
                notify_shell_directory_removed(&group);
            }
            return Err(error);
        }
    }
    Ok(report)
}

/// @dev-id BRK-WIN-UNINSTALL-NAME-001
/// @purpose Name each uninstall entry after the installed product.
/// @contract New visible labels are "<display_name> Kaldır"; existing
/// legacy "Kaldır.lnk" files remain eligible for owned cleanup only.
/// @tests windows_shortcuts::tests::uninstall_label_uses_product_name_and_legacy_cleanup
pub(super) fn uninstall_display_label(display_name: &str) -> String {
    format!("{display_name} Kaldır")
}

/// @dev-id BRK-WIN-UNINSTALL-LNK-001
/// @purpose Verify that a shortcut belongs to the expected Windows shell
/// locations without accepting arbitrary file paths from JSON.
pub(super) fn shortcut_location_is_owned(
    path: &Path,
    scope: InstallScope,
    display_name: &str,
    allow_uninstall: bool,
) -> Result<bool, String> {
    let programs = match scope {
        InstallScope::CurrentUser => &FOLDERID_Programs,
        InstallScope::AllUsers => &FOLDERID_CommonPrograms,
    };
    let desktop = match scope {
        InstallScope::CurrentUser => &FOLDERID_Desktop,
        InstallScope::AllUsers => &FOLDERID_PublicDesktop,
    };
    let start_dir = known_folder(programs)?.join(display_name);
    let app_link = start_dir.join(format!("{display_name}.lnk"));
    let desktop_link = known_folder(desktop)?.join(format!("{display_name}.lnk"));
    let uninstall_link = start_dir.join(format!("{}.lnk", uninstall_display_label(display_name)));
    // v0.2.24 and older builds created a generic Start menu link.
    // Keep it removable only when an owned inventory contains its identity.
    let legacy_uninstall_link = start_dir.join("Kaldır.lnk");
    Ok(path == app_link
        || path == desktop_link
        || (allow_uninstall && (path == uninstall_link || path == legacy_uninstall_link)))
}

/// @dev-id BRK-WIN-UNINSTALL-LNK-002
/// @purpose Provide a no-overwrite Start menu uninstall shortcut pointing to
/// the independent registered uninstaller, never to an installed payload EXE.
pub(super) fn create_owned_uninstaller_link(
    executable: &Path,
    manifest: &Path,
    display_name: &str,
    display_icon: &Path,
    scope: InstallScope,
    owns_existing_group: bool,
) -> Result<PathBuf, String> {
    let metadata = fs::symlink_metadata(executable).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || windows_reparse(&metadata) {
        return Err("Kaldırıcı EXE normal bir dosya değil.".into());
    }
    let programs = match scope {
        InstallScope::CurrentUser => &FOLDERID_Programs,
        InstallScope::AllUsers => &FOLDERID_CommonPrograms,
    };
    if !valid_display_name(display_name) {
        return Err("Kaldır kısayolu için güvenli bir uygulama adı gerekli.".into());
    }
    let directory = known_folder(programs)?.join(display_name);
    match fs::create_dir(&directory) {
        Ok(()) => notify_shell_directory_created(&directory),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && owns_existing_group => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err("Başlat menüsündeki mevcut yabancı gruba dokunulmadı.".into());
        }
        Err(error) => return Err(format!("Kaldır kısayolu klasörü: {error}")),
    }
    let folder_meta = fs::symlink_metadata(&directory).map_err(|e| e.to_string())?;
    if !folder_meta.is_dir()
        || folder_meta.file_type().is_symlink()
        || windows_reparse(&folder_meta)
    {
        return Err("Kaldır kısayolu klasörü bir bağlantı veya junction içeriyor.".into());
    }
    let link = directory.join(format!("{}.lnk", uninstall_display_label(display_name)));
    let arguments = format!(
        "uninstall-local-gui --registration \"{}\"",
        manifest.display()
    );
    if manifest.to_string_lossy().contains('"') {
        return Err("Kaldırıcı parametre yolu geçersiz.".into());
    }
    let _com = ComApartment::enter()?;
    create_link_file(
        executable,
        &link,
        &format!("{display_name} uygulamasını kaldır"),
        Some(&arguments),
        Some(display_icon),
    )?;
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ShortcutTestCleanup {
        root: PathBuf,
        desktop_link: PathBuf,
        start_group: PathBuf,
    }

    impl Drop for ShortcutTestCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.desktop_link);
            let _ = fs::remove_dir_all(&self.start_group);
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn reject_missing_exe_and_escaping_paths() {
        let root = std::env::temp_dir();
        for relative in [
            "../escape.exe",
            "C:\\escape.exe",
            "app.bat",
            "",
            "/absolute.exe",
        ] {
            assert!(
                resolve_installed_executable(&root, relative).is_err(),
                "{relative}"
            );
        }
    }

    #[test]
    fn converts_only_known_verbatim_prefixes_for_shell() {
        assert_eq!(
            shell_path(Path::new(r"\\?\C:\Program Files\Uygulama.exe")).expect("disk"),
            PathBuf::from(r"C:\Program Files\Uygulama.exe")
        );
        assert_eq!(
            shell_path(Path::new(r"\\?\UNC\host\share\uygulama.exe")).expect("UNC"),
            PathBuf::from(r"\\host\share\uygulama.exe")
        );
        assert!(shell_path(Path::new(r"\\?\GLOBALROOT\Device\Harddisk")).is_err());
    }

    #[test]
    fn creates_shell_link_without_overwriting_foreign_file() {
        let root =
            std::env::temp_dir().join(format!("turkuaz-shortcut-test-{}", std::process::id()));
        fs::create_dir(&root).expect("fixture");
        let exe = std::env::current_exe().expect("running Windows test executable");
        let _com = ComApartment::enter().expect("COM");
        let link = root.join("Kisayol.lnk");
        create_link_file(&exe, &link, "Test", None, None).expect("create shell link");
        let bytes = fs::read(&link).expect("read LNK");
        assert!(bytes.len() > 76);
        assert_eq!(&bytes[..4], &[0x4c, 0x00, 0x00, 0x00]);
        assert!(create_link_file(&exe, &link, "Test", None, None).is_err());
        assert_eq!(fs::read(&link).expect("unchanged"), bytes);
        fs::remove_dir_all(&root).expect("fixture cleanup");
    }

    #[test]
    fn local_staging_move_is_no_clobber_and_leaves_no_second_link() {
        use turkuaz_installer_domain::integrations::{
            WindowsShortcutIntegration, WindowsShortcutLocation,
        };
        use turkuaz_installer_package_engine::pin_shortcut_observation;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("ti-local-link-move-{nonce}"));
        fs::create_dir(&root).unwrap();
        let staged = root.join("staged.lnk");
        let destination = root.join("Turkuaz.lnk");
        fs::write(&staged, b"fixture link").unwrap();
        fs::write(&destination, b"foreign link").unwrap();
        assert!(publish_local_staged_shortcut(&staged, &destination).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"foreign link");
        assert_eq!(fs::read(&staged).unwrap(), b"fixture link");
        fs::remove_file(&destination).unwrap();
        publish_local_staged_shortcut(&staged, &destination).unwrap();
        assert!(!staged.exists());
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "App.exe",
        )
        .unwrap();
        // The engine rejects reparse points and multiple hard links.
        let observation = pin_shortcut_observation(&root, &action).unwrap().unwrap();
        assert_eq!(observation.observation().size_bytes, 12);
        drop(observation);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn real_shell_link_roundtrips_signed_action_evidence_without_overwrite() {
        use sha2::{Digest, Sha256};
        use turkuaz_installer_domain::{
            artifact_digest::ArtifactDigest,
            integrations::{WindowsShortcutIntegration, WindowsShortcutLocation},
        };
        use turkuaz_installer_package_engine::{
            IntegrationTargetEvidence, ShortcutStatus, pin_published_integration_target,
            pin_shortcut_folder, pin_shortcut_observation,
        };

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("turkuaz-signed-link-{nonce}"));
        fs::create_dir(&root).unwrap();
        let target = root.join("App.exe");
        let exe = std::env::current_exe().unwrap();
        fs::copy(exe, &target).unwrap();
        let target_hash = format!("{:x}", Sha256::digest(fs::read(&target).unwrap()));
        let digest = ArtifactDigest::parse_sha256(&target_hash).unwrap();
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz QA",
            WindowsShortcutLocation::Desktop,
            "App.exe",
        )
        .unwrap();
        let path = root.join("Turkuaz QA.lnk");
        let _com = ComApartment::enter().unwrap();

        // Existing unrelated file is never overwritten.
        fs::write(&path, b"foreign link").unwrap();
        let foreign = pin_shortcut_observation(&root, &action).unwrap().unwrap();
        assert_eq!(foreign.classify(None), ShortcutStatus::Foreign);
        drop(foreign);
        assert!(create_link_file(&target, &path, action.name(), None, None).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"foreign link");
        fs::remove_file(&path).unwrap();

        // Exercise actual Windows COM ShellLink creation in an isolated fixture
        // with the same target and parent guards required by signed publication.
        let evidence = IntegrationTargetEvidence {
            relative_path: action.executable_relative_path().to_owned(),
            size_bytes: fs::metadata(&target).unwrap().len(),
            sha256: target_hash,
        };
        let mut wrong = evidence.clone();
        wrong.sha256 = "0".repeat(64);
        assert!(pin_published_integration_target(&root, &wrong).is_err());
        let guarded_target = pin_published_integration_target(&root, &evidence).unwrap();
        let guarded_folder = pin_shortcut_folder(&root).unwrap();
        assert_eq!(guarded_target.root_object_id(), guarded_folder.object_id());
        assert_eq!(guarded_target.evidence(), &evidence);
        assert!(fs::write(&target, b"changed").is_err());
        let destination = guarded_folder.path().join(format!("{}.lnk", action.name()));
        create_link_file(
            guarded_target.path(),
            &destination,
            action.name(),
            None,
            None,
        )
        .unwrap();
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.len() > 76);
        assert_eq!(&bytes[..4], &[0x4c, 0x00, 0x00, 0x00]);
        let pinned = pin_shortcut_observation(&root, &action).unwrap().unwrap();
        assert_eq!(pinned.folder_object_id(), guarded_folder.object_id());
        let recorded = pinned.record(&action, &digest).unwrap();
        assert_eq!(
            pinned.classify(Some(&recorded)),
            ShortcutStatus::RecordedObjectMatch
        );
        assert!(create_link_file(&target, &path, action.name(), None, None).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        drop(pinned);
        drop(guarded_folder);
        drop(guarded_target);
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn signed_shell_link_publication_persists_intent_outcome_and_receipt() {
        signed_shell_link_publication_fixture(false).await;
    }

    #[tokio::test]
    async fn signed_shell_link_resume_preserves_confirmed_prefix() {
        signed_shell_link_publication_fixture(true).await;
    }

    async fn signed_shell_link_publication_fixture(resume: bool) {
        use sha2::{Digest, Sha256};
        use turkuaz_installer_domain::{
            artifact_digest::ArtifactDigest,
            artifacts::ArtifactDescriptor,
            integrations::{
                WindowsIntegrationPolicy, WindowsShortcutIntegration, WindowsShortcutLocation,
            },
            operation::{InstallerOperationPhase, InstallerOperationType},
            package_id::PackageId,
            package_policy::{PackageInstallMode, PackageRollbackPolicy},
            release::{PackageInstallPolicy, PackageRelease},
            release_channel::ReleaseChannel,
            semantic_version::SemanticVersion,
        };
        use turkuaz_installer_install_workflow::shortcut_publication::{
            PreparedShortcut, publish_initial_shortcuts, resume_initial_shortcuts,
        };
        use turkuaz_installer_operation_context::InstallerOperationContext;
        use turkuaz_installer_operation_journal::{
            JsonOperationJournalRepository, JsonOperationJournalRepositoryOptions,
            ShortcutCreationPlan, ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity,
        };
        use turkuaz_installer_package_engine::{
            IntegrationTargetEvidence, ShortcutReceiptError, pin_published_integration_target,
            pin_shortcut_folder,
        };

        let nonce = uuid::Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("turkuaz-publication-{nonce}"));
        let payload = root.join("payload");
        let desktop = root.join("desktop");
        let programs = root.join("programs");
        let receipts = root.join("receipts");
        let journal_dir = root.join("journal");
        for folder in [&payload, &desktop, &programs, &receipts, &journal_dir] {
            fs::create_dir_all(folder).unwrap();
        }
        let target = payload.join("App.exe");
        fs::copy(std::env::current_exe().unwrap(), &target).unwrap();
        let evidence = IntegrationTargetEvidence {
            relative_path: "App.exe".to_owned(),
            size_bytes: fs::metadata(&target).unwrap().len(),
            sha256: format!("{:x}", Sha256::digest(fs::read(&target).unwrap())),
        };
        let target = pin_published_integration_target(&payload, &evidence).unwrap();
        let desktop = pin_shortcut_folder(&desktop).unwrap();
        let programs = pin_shortcut_folder(&programs).unwrap();
        let receipts = pin_shortcut_folder(&receipts).unwrap();
        let prepared = [
            PreparedShortcut {
                target: &target,
                folder: &desktop,
            },
            PreparedShortcut {
                target: &target,
                folder: &programs,
            },
        ];
        let package = PackageId::parse("qa.shortcuts").unwrap();
        let version = SemanticVersion::parse("1.0.0").unwrap();
        let digest = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        let identity = ShortcutPlanIdentity {
            artifact_sha256: digest.to_string(),
            manifest_sha256: "b".repeat(64),
            trust_policy_sha256: "c".repeat(64),
            user_sid_sha256: "d".repeat(64),
            publication_root_id: target.root_object_id().to_owned(),
        };
        let actions = [
            WindowsShortcutIntegration::new(
                "desktop",
                "Turkuaz QA",
                WindowsShortcutLocation::Desktop,
                "App.exe",
            )
            .unwrap(),
            WindowsShortcutIntegration::new(
                "programs",
                "Turkuaz QA",
                WindowsShortcutLocation::StartMenu,
                "App.exe",
            )
            .unwrap(),
        ];
        let release = PackageRelease::new(
            package.clone(),
            version.clone(),
            ReleaseChannel::Stable,
            ArtifactDescriptor::new("https://example.invalid/app.tzpkg", digest, 1, None).unwrap(),
            PackageInstallPolicy::new(
                PackageInstallMode::Full,
                None,
                vec![],
                vec![],
                Some(WindowsIntegrationPolicy::new(actions.to_vec(), vec![]).unwrap()),
            ),
            PackageRollbackPolicy::DISABLED,
            None,
        )
        .unwrap();
        let repository = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(&journal_dir).unwrap(),
        );
        let mut context = InstallerOperationContext::start_required(
            package.clone(),
            InstallerOperationType::Install,
            Some(version.to_string()),
            root.to_string_lossy().into_owned(),
            Some(repository.clone()),
        )
        .await
        .unwrap();
        context
            .checkpoint_required(InstallerOperationPhase::Applying)
            .await
            .unwrap();
        let foreign = programs.path().join("Turkuaz QA.lnk");
        fs::write(&foreign, b"foreign").unwrap();
        assert!(
            publish_initial_shortcuts(
                &mut context,
                &release,
                identity.clone(),
                &prepared,
                &receipts,
                |_, _| panic!("preflight must refuse collision"),
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
        assert_eq!(context.entry().phase, InstallerOperationPhase::Applying);
        fs::remove_file(&foreign).unwrap();

        let mut calls = 0;
        let mut confirmed = None;
        if resume {
            let intents = actions
                .iter()
                .zip(&prepared)
                .map(|(action, item)| ShortcutIntent {
                    action_id: action.id().to_owned(),
                    name: action.name().to_owned(),
                    desktop: action.location() == WindowsShortcutLocation::Desktop,
                    executable_relative_path: action.executable_relative_path().to_owned(),
                    target_sha256: item.target.evidence().sha256.clone(),
                    folder_object_id: item.folder.object_id().to_owned(),
                })
                .collect();
            let mut plan = ShortcutCreationPlan::new(identity.clone(), intents).unwrap();
            context
                .checkpoint_shortcuts_required(plan.clone())
                .await
                .unwrap();
            plan.begin_next().unwrap();
            context
                .checkpoint_shortcuts_required(plan.clone())
                .await
                .unwrap();
            let link = create_signed_link(prepared[0].target, &desktop, &actions[0]).unwrap();
            let outcome = ShortcutOutcome {
                object_id: link.object_id().to_owned(),
                sha256: link.observation().sha256.clone(),
                size_bytes: link.observation().size_bytes,
            };
            plan.confirm_next(outcome.clone()).unwrap();
            context.checkpoint_shortcuts_required(plan).await.unwrap();
            drop(link);
            let operation_id = context.entry().operation_id;
            drop(context);
            context = InstallerOperationContext::resume_shortcut_creation_required(
                &package,
                operation_id,
                repository.clone(),
            )
            .await
            .unwrap();
            let first_path = desktop.path().join("Turkuaz QA.lnk");
            let original = desktop.path().join("original.lnk");
            let journal_path = journal_dir.join("qa.shortcuts.json");
            let before = fs::read(&journal_path).unwrap();
            fs::rename(&first_path, &original).unwrap();
            fs::copy(&original, &first_path).unwrap();
            assert!(
                resume_initial_shortcuts(
                    &mut context,
                    &release,
                    identity.clone(),
                    &prepared,
                    &receipts,
                    |_, _| panic!("replacement object must block recovery"),
                )
                .await
                .is_err()
            );
            assert_eq!(fs::read(&journal_path).unwrap(), before);
            assert!(!foreign.exists());
            fs::remove_file(&first_path).unwrap();
            fs::rename(&original, &first_path).unwrap();
            confirmed = Some(outcome);
            calls = 1;
        }
        let mut publisher = |action: &WindowsShortcutIntegration, item: &PreparedShortcut<'_>| {
            let journal = fs::read(journal_dir.join("qa.shortcuts.json"))
                .map_err(ShortcutReceiptError::Io)?;
            let value: serde_json::Value =
                serde_json::from_slice(&journal).map_err(ShortcutReceiptError::Json)?;
            assert_eq!(value["ShortcutPlan"]["Pending"], true);
            assert_eq!(
                value["ShortcutPlan"]["Outcomes"].as_array().unwrap().len(),
                calls
            );
            let observed = create_signed_link(item.target, item.folder, action)
                .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
            calls += 1;
            Ok(observed)
        };
        let published = if resume {
            resume_initial_shortcuts(
                &mut context,
                &release,
                identity,
                &prepared,
                &receipts,
                &mut publisher,
            )
            .await
            .unwrap()
        } else {
            publish_initial_shortcuts(
                &mut context,
                &release,
                identity,
                &prepared,
                &receipts,
                &mut publisher,
            )
            .await
            .unwrap()
        };
        assert_eq!(calls, 2);
        if let Some(outcome) = confirmed {
            assert_eq!(published.links[0].object_id(), outcome.object_id);
            assert_eq!(published.links[0].observation().sha256, outcome.sha256);
        }
        assert_eq!(published.links.len(), 2);
        assert_eq!(
            fs::read(&published.receipt_path).unwrap(),
            published.receipt.encode().unwrap()
        );
        assert!(context.complete_required().await.is_err());
        let durable = repository.get(&package).await.unwrap().unwrap();
        let durable_plan = durable.shortcut_plan.unwrap();
        assert!(durable_plan.is_complete());
        assert!(durable_plan.receipt_sha256().is_some());
        let bytes = fs::read(&published.receipt_path).unwrap();
        assert!(durable_plan.verify_receipt_bytes(&bytes).is_ok());
        assert!(durable_plan.verify_receipt_bytes(b"foreign").is_err());
        assert!(fs::write(&published.receipt_path, b"foreign").is_err());
        for folder in [&desktop, &programs] {
            let path = folder.path().join("Turkuaz QA.lnk");
            assert_eq!(&fs::read(path).unwrap()[..4], &[0x4c, 0, 0, 0]);
        }
        drop(published);
        drop(receipts);
        drop(programs);
        drop(desktop);
        drop(target);
        fs::remove_dir_all(root).unwrap();
    }

    // Explicit CI-only acceptance: touches uniquely named test links in
    // the runner's real current-user Desktop and Programs Known Folders.
    #[tokio::test]
    #[ignore = "uses actual Windows current-user Known Folders"]
    async fn first_install_candidate_acceptance_uses_real_known_folders() {
        first_install_acceptance_fixture(RemovalBoundary::Normal).await;
    }

    #[tokio::test]
    #[ignore = "uses actual Windows current-user Known Folders"]
    async fn first_install_candidate_acceptance_uses_real_known_folders_after_interruption() {
        first_install_acceptance_fixture(RemovalBoundary::Link).await;
    }

    #[tokio::test]
    #[ignore = "uses actual Windows current-user Known Folders"]
    async fn first_install_candidate_acceptance_uses_real_known_folders_after_quarantine() {
        first_install_acceptance_fixture(RemovalBoundary::Quarantine).await;
    }

    #[tokio::test]
    #[ignore = "uses actual Windows current-user Known Folders"]
    async fn first_install_candidate_acceptance_uses_real_known_folders_after_state_removal() {
        first_install_acceptance_fixture(RemovalBoundary::InstalledState).await;
    }

    #[tokio::test]
    #[ignore = "uses actual Windows current-user Known Folders"]
    async fn first_install_candidate_acceptance_uses_real_known_folders_after_payload_removal() {
        first_install_acceptance_fixture(RemovalBoundary::Payload).await;
    }

    #[tokio::test]
    #[ignore = "uses actual Windows current-user Known Folders"]
    async fn first_install_candidate_acceptance_uses_real_known_folders_after_receipt_removal() {
        first_install_acceptance_fixture(RemovalBoundary::Receipt).await;
    }

    #[tokio::test]
    #[ignore = "uses actual Windows current-user Known Folders"]
    async fn first_install_candidate_acceptance_uses_real_known_folders_prepare_update() {
        first_install_acceptance_fixture(RemovalBoundary::Maintenance).await;
    }

    #[tokio::test]
    #[ignore = "uses actual Windows current-user Known Folders"]
    async fn first_install_candidate_acceptance_uses_real_known_folders_terminal_replay() {
        first_install_acceptance_fixture(RemovalBoundary::MaintenanceTerminal).await;
    }

    #[tokio::test]
    #[ignore = "uses actual Windows Known Folders and signed CLI fixture"]
    async fn first_install_candidate_acceptance_uses_real_known_folders_signed_cli() {
        first_install_acceptance_fixture(RemovalBoundary::MaintenanceSignedCli).await;
    }

    #[tokio::test]
    #[ignore = "uses actual Windows Known Folders and signed CLI fixture"]
    async fn first_install_candidate_acceptance_uses_real_known_folders_signed_prefix() {
        first_install_acceptance_fixture(RemovalBoundary::MaintenanceSignedPrefix).await;
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum RemovalBoundary {
        Normal,
        Maintenance,
        MaintenanceTerminal,
        MaintenanceSignedCli,
        MaintenanceSignedPrefix,
        Link,
        Quarantine,
        InstalledState,
        Payload,
        Receipt,
    }

    async fn prepare_signed_fixture_release(
        root: &Path,
        name: &str,
        package: &turkuaz_installer_domain::package_id::PackageId,
        version: &str,
    ) -> crate::verified_bundle::VerifiedBundle {
        let cli = std::env::var_os("TURKUAZ_SCOPED_TEST_CLI")
            .expect("signed CLI fixture requires the development CLI path");
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/windows-scoped-removal-fixture.ps1");
        let output = std::process::Command::new("pwsh")
            .args(["-NoProfile", "-NonInteractive", "-File"])
            .arg(script)
            .arg("-InstallerPath")
            .arg(cli)
            .arg("-FixtureRoot")
            .arg(root)
            .arg("-ShortcutName")
            .arg(name)
            .args(["-Mode", "Prepare", "-Version", version])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let expected =
            turkuaz_installer_domain::semantic_version::SemanticVersion::parse(version).unwrap();
        Box::pin(crate::verified_bundle::load(
            root.join(format!("scoped-{version}.tzsetup")),
            &root.join(format!("scoped-{version}-trust.yaml")),
            root,
            package,
            Some(&expected),
        ))
        .await
        .unwrap()
    }

    async fn first_install_acceptance_fixture(boundary: RemovalBoundary) {
        let prefix_recovery = boundary == RemovalBoundary::MaintenanceSignedPrefix;
        let signed_cli = boundary == RemovalBoundary::MaintenanceSignedCli || prefix_recovery;
        let interrupted = !matches!(
            boundary,
            RemovalBoundary::Normal
                | RemovalBoundary::Maintenance
                | RemovalBoundary::MaintenanceTerminal
                | RemovalBoundary::MaintenanceSignedCli
                | RemovalBoundary::MaintenanceSignedPrefix
        );
        let quarantined = interrupted && boundary != RemovalBoundary::Link;
        let state_removed = matches!(
            boundary,
            RemovalBoundary::InstalledState | RemovalBoundary::Payload | RemovalBoundary::Receipt
        );
        let payload_removed = matches!(
            boundary,
            RemovalBoundary::Payload | RemovalBoundary::Receipt
        );
        let receipt_removed = boundary == RemovalBoundary::Receipt;
        use std::io::Write;

        use sha2::{Digest, Sha256};
        use turkuaz_installer_artifact_validation::verify_staged_artifact;
        use turkuaz_installer_deployment_activation::{
            DeploymentActivationOptions, VersionedDeploymentStore,
        };
        use turkuaz_installer_domain::{
            artifact_digest::ArtifactDigest,
            artifacts::ArtifactDescriptor,
            integrations::{
                WindowsIntegrationPolicy, WindowsShortcutIntegration, WindowsShortcutLocation,
            },
            package_id::PackageId,
            package_policy::{PackageInstallMode, PackageRollbackPolicy},
            release::{PackageInstallPolicy, PackageRelease},
            release_channel::ReleaseChannel,
            semantic_version::SemanticVersion,
        };
        use turkuaz_installer_install_state_store::{
            JsonInstallStateRepository, JsonInstallStateRepositoryOptions,
        };
        use turkuaz_installer_install_workflow::{
            InstallWorkflow, InstallWorkflowError, InstallWorkflowOptions, VerifiedShortcutSource,
        };
        use turkuaz_installer_operation_journal::{
            JsonOperationJournalRepository, JsonOperationJournalRepositoryOptions,
        };
        use turkuaz_installer_operation_lock::FileOperationLockOptions;
        use turkuaz_installer_package_engine::{
            IntegrationTargetEvidence, PackageExtractionLimits, ShortcutReceipt,
            ShortcutReceiptError, ShortcutStatus, build_full_package_with_entry_point,
            pin_current_user_shortcut, pin_published_integration_target, pin_shortcut_folder,
            resolve_current_user_shortcut_folder,
        };

        // Windows wall-clock resolution is not a uniqueness guarantee.
        // Parallel acceptance fixtures must never share files or shell links.
        let nonce = uuid::Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("ti-accept-{nonce}"));
        fs::create_dir(&root).expect("exclusive acceptance fixture directory");
        let payload = root.join("source");
        let target = root.join("target");
        let receipt_dir = root.join("receipts");
        for folder in [&payload, &target, &receipt_dir] {
            fs::create_dir_all(folder).unwrap();
        }
        let fixture_exe = payload.join("App.exe");
        fs::copy(std::env::current_exe().unwrap(), &fixture_exe).unwrap();
        let package = PackageId::parse("qa.shortcut-acceptance").unwrap();
        let version = SemanticVersion::parse("1.0.0").unwrap();
        let archive = root.join("app.tzpkg");
        let limits = PackageExtractionLimits::default();
        build_full_package_with_entry_point(
            &payload,
            &package,
            &version,
            &archive,
            Some("App.exe"),
            limits,
        )
        .unwrap();
        let archive_bytes = fs::read(&archive).unwrap();
        let digest =
            ArtifactDigest::parse_sha256(&format!("{:x}", Sha256::digest(&archive_bytes))).unwrap();
        let descriptor = ArtifactDescriptor::new(
            "https://example.invalid/app.tzpkg",
            digest,
            archive_bytes.len() as u64,
            None,
        )
        .unwrap();
        drop(archive_bytes);

        let name = format!("Turkuaz QA {nonce}");
        let actions = [
            WindowsShortcutIntegration::new(
                "desktop",
                &name,
                WindowsShortcutLocation::Desktop,
                "App.exe",
            )
            .unwrap(),
            WindowsShortcutIntegration::new(
                "programs",
                &name,
                WindowsShortcutLocation::StartMenu,
                "App.exe",
            )
            .unwrap(),
        ];
        let policy = WindowsIntegrationPolicy::new(actions.to_vec(), vec![]).unwrap();
        let release = PackageRelease::new(
            package.clone(),
            version.clone(),
            ReleaseChannel::Stable,
            descriptor.clone(),
            PackageInstallPolicy::new(
                PackageInstallMode::Full,
                None,
                vec![],
                vec![],
                Some(policy.clone()),
            ),
            PackageRollbackPolicy::DISABLED,
            None,
        )
        .unwrap();
        let signed_previous = if signed_cli {
            Some(prepare_signed_fixture_release(&root, &name, &package, "1.0.0").await)
        } else {
            None
        };
        let release = signed_previous
            .as_ref()
            .map_or(release, |bundle| bundle.release.clone());
        let descriptor = release.artifact().clone();
        let source = || {
            if let Some(bundle) = &signed_previous {
                return bundle.shortcut_source().unwrap();
            }
            // Synthetic identity for the service-only fixture variants.
            VerifiedShortcutSource {
                manifest_sha256: ArtifactDigest::parse_sha256(&"b".repeat(64)).unwrap(),
                trust_policy_sha256: ArtifactDigest::parse_sha256(&"c".repeat(64)).unwrap(),
            }
        };
        let journal = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(root.join("journal")).unwrap(),
        );
        let state = JsonInstallStateRepository::new(
            JsonInstallStateRepositoryOptions::new(root.join("state")).unwrap(),
        );
        let deployment = VersionedDeploymentStore::new(
            DeploymentActivationOptions::new(target.join(".turkuaz-installer")).unwrap(),
        );
        let workflow = InstallWorkflow::new(
            InstallWorkflowOptions::new(
                FileOperationLockOptions::new(root.join("locks")).unwrap(),
                Some(journal.clone()),
                state.clone(),
                deployment.clone(),
                root.join("staging"),
            )
            .unwrap(),
        );
        let receipts = pin_shortcut_folder(&receipt_dir).unwrap();
        let target_text = target.to_string_lossy();
        for action in &actions {
            assert!(pin_current_user_shortcut(action).unwrap().is_none());
        }

        // Terminal recovery is not an alternative install path.
        assert!(
            workflow
                .recover_confirmed_shortcut_install(
                    verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                    &release,
                    source(),
                    uuid::Uuid::new_v4(),
                    &target_text,
                    limits,
                    &receipts,
                )
                .await
                .is_err()
        );
        assert!(journal.get(&package).await.unwrap().is_none());
        assert!(state.get(&package).await.unwrap().is_none());
        assert!(deployment.current(&package).unwrap().is_none());

        // A foreign Start Menu link must stop the entire transaction before
        // activation, journal creation, installed state or desktop writes.
        let programs =
            resolve_current_user_shortcut_folder(WindowsShortcutLocation::StartMenu).unwrap();
        let collision = programs.join(format!("{name}.lnk"));
        let mut foreign = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&collision)
            .unwrap();
        foreign.write_all(b"foreign QA link").unwrap();
        drop(foreign);
        let blocked = workflow
            .install_initial_shortcuts_candidate(
                verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                release.clone(),
                source(),
                &target_text,
                limits,
                &receipts,
                |_, _| panic!("collision must prevent any publication"),
            )
            .await;
        assert!(blocked.is_err());
        assert_eq!(fs::read(&collision).unwrap(), b"foreign QA link");
        fs::remove_file(&collision).unwrap();
        assert!(pin_current_user_shortcut(&actions[0]).unwrap().is_none());
        assert!(journal.get(&package).await.unwrap().is_none());
        assert!(state.get(&package).await.unwrap().is_none());
        assert!(deployment.current(&package).unwrap().is_none());

        let active = if signed_cli {
            use turkuaz_installer_domain::operation::{
                InstallerOperationPhase, InstallerOperationType,
            };
            use turkuaz_installer_install_workflow::shortcut_publication::publish_current_user_initial_shortcuts;
            use turkuaz_installer_operation_context::InstallerOperationContext;
            use turkuaz_installer_operation_journal::{
                ShortcutCreationPlan, ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity,
            };
            use turkuaz_installer_operation_lock::acquire_package_lock;
            use turkuaz_installer_package_engine::{
                current_user_sid_sha256, inspect_integration_targets,
                pin_current_user_shortcut_folder, stage_full_package,
            };

            // Persist a real terminal or confirmed-prefix checkpoint, then
            // release the operation guards without committing installed state.
            // The recovery CLI must continue without replacing confirmed links.
            let (active, operation, outcomes, receipt_bytes) = {
                let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                let _lease = acquire_package_lock(&lock, &package).unwrap();
                let mut context = InstallerOperationContext::start_required(
                    package.clone(),
                    InstallerOperationType::Install,
                    Some(version.to_string()),
                    target_text.to_string(),
                    Some(journal.clone()),
                )
                .await
                .unwrap();
                for phase in [
                    InstallerOperationPhase::Verifying,
                    InstallerOperationPhase::Staging,
                ] {
                    context.checkpoint_required(phase).await.unwrap();
                }
                let stage = stage_full_package(
                    verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                    &release,
                    root.join("staging").join("terminal-fixture"),
                    limits,
                )
                .await
                .unwrap();
                let evidence = inspect_integration_targets(&stage, &release).unwrap();
                context
                    .checkpoint_required(InstallerOperationPhase::Applying)
                    .await
                    .unwrap();
                let active = deployment.publish_and_activate(stage).unwrap();
                let targets: Vec<_> = evidence
                    .iter()
                    .map(|item| pin_published_integration_target(active.directory(), item).unwrap())
                    .collect();
                let signed = source();
                let identity = ShortcutPlanIdentity {
                    artifact_sha256: descriptor.digest().to_string(),
                    manifest_sha256: signed.manifest_sha256.to_string(),
                    trust_policy_sha256: signed.trust_policy_sha256.to_string(),
                    user_sid_sha256: current_user_sid_sha256().unwrap(),
                    publication_root_id: targets[0].root_object_id().to_owned(),
                };
                let bytes = if prefix_recovery {
                    let folders: Vec<_> = actions
                        .iter()
                        .map(|action| pin_current_user_shortcut_folder(action.location()).unwrap())
                        .collect();
                    let intents = actions
                        .iter()
                        .zip(&folders)
                        .map(|(action, folder)| ShortcutIntent {
                            action_id: action.id().to_owned(),
                            name: action.name().to_owned(),
                            desktop: action.location() == WindowsShortcutLocation::Desktop,
                            executable_relative_path: action.executable_relative_path().to_owned(),
                            target_sha256: targets[0].evidence().sha256.clone(),
                            folder_object_id: folder.object_id().to_owned(),
                        })
                        .collect();
                    let mut plan = ShortcutCreationPlan::new(identity, intents).unwrap();
                    context
                        .checkpoint_shortcuts_required(plan.clone())
                        .await
                        .unwrap();
                    plan.begin_next().unwrap();
                    context
                        .checkpoint_shortcuts_required(plan.clone())
                        .await
                        .unwrap();
                    let link = create_signed_link(&targets[0], &folders[0], &actions[0]).unwrap();
                    plan.confirm_next(ShortcutOutcome {
                        object_id: link.object_id().to_owned(),
                        sha256: link.observation().sha256.clone(),
                        size_bytes: link.observation().size_bytes,
                    })
                    .unwrap();
                    context.checkpoint_shortcuts_required(plan).await.unwrap();
                    assert!(pin_current_user_shortcut(&actions[1]).unwrap().is_none());
                    None
                } else {
                    let publication = publish_current_user_initial_shortcuts(
                        &mut context,
                        &release,
                        identity,
                        &targets,
                        &receipts,
                        |action, item| {
                            create_signed_link(item.target, item.folder, action)
                                .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))
                        },
                    )
                    .await
                    .unwrap();
                    Some(fs::read(&publication.receipt_path).unwrap())
                };
                let entry = journal.get(&package).await.unwrap().unwrap();
                let plan = entry.shortcut_plan.as_ref().unwrap();
                assert!(!plan.pending());
                assert!(state.get(&package).await.unwrap().is_none());
                if let Some(bytes) = &bytes {
                    assert!(plan.is_complete());
                    assert!(plan.receipt_sha256().is_some());
                    plan.verify_receipt_bytes(bytes).unwrap();
                } else {
                    assert_eq!(plan.outcomes().len(), 1);
                    assert!(plan.receipt_sha256().is_none());
                    assert!(
                        !receipt_dir
                            .join(format!("shortcut-{package}.json"))
                            .exists()
                    );
                }
                (active, entry.operation_id, plan.outcomes().to_vec(), bytes)
            };
            let cli = std::env::var_os("TURKUAZ_SCOPED_TEST_CLI").unwrap();
            let script = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../scripts/windows-scoped-removal-fixture.ps1");
            let output = std::process::Command::new("pwsh")
                .args(["-NoProfile", "-NonInteractive", "-File"])
                .arg(script)
                .arg("-InstallerPath")
                .arg(cli)
                .arg("-FixtureRoot")
                .arg(&root)
                .arg("-ShortcutName")
                .arg(&name)
                .args(["-Mode", "RecoverInstall", "-OperationId"])
                .arg(operation.to_string())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(journal.get(&package).await.unwrap().is_none());
            assert_eq!(deployment.current(&package).unwrap().unwrap(), active);
            let recovered_bytes =
                fs::read(receipt_dir.join(format!("shortcut-{package}.json"))).unwrap();
            if let Some(receipt_bytes) = receipt_bytes {
                assert_eq!(recovered_bytes, receipt_bytes);
            }
            assert!(pin_current_user_shortcut(&actions[1]).unwrap().is_some());
            for (action, outcome) in actions.iter().zip(&outcomes) {
                let link = pin_current_user_shortcut(action).unwrap().unwrap();
                assert_eq!(link.object_id(), outcome.object_id);
                assert_eq!(link.observation().sha256, outcome.sha256);
                assert_eq!(link.observation().size_bytes, outcome.size_bytes);
            }
            active
        } else {
            workflow
                .install_initial_shortcuts_candidate(
                    verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                    release.clone(),
                    source(),
                    &target_text,
                    limits,
                    &receipts,
                    |action, item| {
                        create_signed_link(item.target, item.folder, action)
                            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))
                    },
                )
                .await
                .unwrap()
        };
        let installed = state.get(&package).await.unwrap().unwrap();
        let binding = installed.shortcut_evidence().unwrap();
        assert_eq!(binding.artifact_sha256(), descriptor.digest());
        assert_eq!(installed.version(), &version);
        assert_eq!(installed.target_path(), target_text.as_ref());
        assert_eq!(
            deployment.current(&package).unwrap().unwrap().directory(),
            active.directory()
        );
        assert!(journal.get(&package).await.unwrap().is_none());
        assert_eq!(
            fs::read(active.directory().join("App.exe")).unwrap(),
            fs::read(&fixture_exe).unwrap()
        );
        let bytes =
            fs::read(receipt_dir.join(format!("shortcut-{}.json", package.as_str()))).unwrap();
        let receipt =
            ShortcutReceipt::decode(&bytes, &package, &version, descriptor.digest(), &policy)
                .unwrap();
        assert_eq!(
            binding.receipt_sha256().as_str(),
            format!("{:x}", Sha256::digest(&bytes))
        );
        assert!(matches!(
            workflow.uninstall(&package, &target_text).await,
            Err(InstallWorkflowError::UnsupportedWindowsIntegrations)
        ));
        assert!(deployment.current(&package).unwrap().is_some());
        assert_eq!(state.get(&package).await.unwrap().unwrap(), installed);
        for action in &actions {
            let link = pin_current_user_shortcut(action).unwrap().unwrap();
            assert_eq!(
                link.classify(receipt.entry(action.id())),
                ShortcutStatus::RecordedObjectMatch
            );
        }

        // Repeat install must not recreate links or change committed state.
        let repeated = workflow
            .install_initial_shortcuts_candidate(
                verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                release.clone(),
                source(),
                &target_text,
                limits,
                &receipts,
                |_, _| panic!("installed package must not republish links"),
            )
            .await;
        assert!(matches!(
            repeated,
            Err(InstallWorkflowError::AlreadyInstalled)
        ));
        assert_eq!(state.get(&package).await.unwrap().unwrap(), installed);
        assert!(journal.get(&package).await.unwrap().is_none());

        // Maintenance preflight is read-only for live deployment and links.
        use turkuaz_installer_install_workflow::{
            ShortcutMaintenanceKind, ShortcutMaintenanceRequest,
        };
        let check = workflow
            .preflight_shortcut_maintenance_candidate(ShortcutMaintenanceRequest {
                kind: ShortcutMaintenanceKind::Repair,
                current_release: &release,
                desired_release: &release,
                current_artifact: verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                desired_artifact: verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                target_path: &target_text,
                limits,
                receipt_folder: &receipts,
            })
            .await
            .unwrap();
        assert_eq!(check.owned_action_ids.len(), actions.len());
        assert!(check.missing_action_ids.is_empty());
        assert_eq!(check.current_targets, check.desired_targets);
        if !interrupted {
            let next_version = SemanticVersion::parse("1.1.0").unwrap();
            let next_archive = root.join("next.tzpkg");
            let next_payload = root.join("next-source");
            fs::create_dir(&next_payload).unwrap();
            fs::copy(&fixture_exe, next_payload.join("App.exe")).unwrap();
            // Distinct executable bytes exercise target digest replacement.
            // This synthetic PE is never executed by the acceptance fixture.
            fs::OpenOptions::new()
                .append(true)
                .open(next_payload.join("App.exe"))
                .unwrap()
                .write_all(b"Turkuaz QA updated payload")
                .unwrap();
            build_full_package_with_entry_point(
                &next_payload,
                &package,
                &next_version,
                &next_archive,
                Some("App.exe"),
                limits,
            )
            .unwrap();
            let next_bytes = fs::read(&next_archive).unwrap();
            let next_descriptor = ArtifactDescriptor::new(
                "https://example.invalid/next.tzpkg",
                ArtifactDigest::parse_sha256(&format!("{:x}", Sha256::digest(&next_bytes)))
                    .unwrap(),
                next_bytes.len() as u64,
                None,
            )
            .unwrap();
            let next_release = PackageRelease::new(
                package.clone(),
                next_version,
                ReleaseChannel::Stable,
                next_descriptor.clone(),
                release.install().clone(),
                PackageRollbackPolicy::DISABLED,
                None,
            )
            .unwrap();
            let signed_current = if signed_cli {
                Some(prepare_signed_fixture_release(&root, &name, &package, "1.1.0").await)
            } else {
                None
            };
            let next_release = signed_current
                .as_ref()
                .map_or(next_release, |bundle| bundle.release.clone());
            let next_descriptor = next_release.artifact().clone();
            let next_source = || {
                signed_current
                    .as_ref()
                    .map_or_else(&source, |bundle| bundle.shortcut_source().unwrap())
            };
            if signed_cli {
                let cli = std::env::var_os("TURKUAZ_SCOPED_TEST_CLI").unwrap();
                let script = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../scripts/windows-scoped-removal-fixture.ps1");
                let output = std::process::Command::new("pwsh")
                    .args(["-NoProfile", "-NonInteractive", "-File"])
                    .arg(script)
                    .arg("-InstallerPath")
                    .arg(cli)
                    .arg("-FixtureRoot")
                    .arg(&root)
                    .arg("-ShortcutName")
                    .arg(&name)
                    .args(["-Mode", "PreviewUpdate"])
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(state.get(&package).await.unwrap().unwrap(), installed);
                assert_eq!(deployment.current(&package).unwrap().unwrap(), active);
                assert!(journal.get(&package).await.unwrap().is_none());
            }
            let update = workflow
                .preflight_shortcut_maintenance_candidate(ShortcutMaintenanceRequest {
                    kind: ShortcutMaintenanceKind::Update,
                    current_release: &release,
                    desired_release: &next_release,
                    current_artifact: verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                    desired_artifact: verify_staged_artifact(&next_archive, &next_descriptor)
                        .await
                        .unwrap(),
                    target_path: &target_text,
                    limits,
                    receipt_folder: &receipts,
                })
                .await
                .unwrap();
            assert_eq!(update.owned_action_ids, check.owned_action_ids);
            assert_ne!(update.current_targets, update.desired_targets);
            if signed_cli {
                // A locally consistent inventory must not authorize an
                // active publication with bytes from a different release.
                let wrong_stage = turkuaz_installer_package_engine::stage_full_package(
                    verify_staged_artifact(&next_archive, &next_descriptor)
                        .await
                        .unwrap(),
                    &next_release,
                    root.join("wrong-signed-active-stage"),
                    limits,
                )
                .await
                .unwrap();
                assert!(
                    deployment
                        .pin_current_signed_publication(&wrong_stage, &active)
                        .is_err()
                );
                assert_eq!(deployment.current(&package).unwrap().unwrap(), active);
                assert!(journal.get(&package).await.unwrap().is_none());
            }
            if matches!(
                boundary,
                RemovalBoundary::Maintenance
                    | RemovalBoundary::MaintenanceTerminal
                    | RemovalBoundary::MaintenanceSignedCli
                    | RemovalBoundary::MaintenanceSignedPrefix
            ) {
                let entry = workflow
                    .prepare_shortcut_maintenance_candidate(
                        ShortcutMaintenanceRequest {
                            kind: ShortcutMaintenanceKind::Update,
                            current_release: &release,
                            desired_release: &next_release,
                            current_artifact: verify_staged_artifact(&archive, &descriptor)
                                .await
                                .unwrap(),
                            desired_artifact: verify_staged_artifact(
                                &next_archive,
                                &next_descriptor,
                            )
                            .await
                            .unwrap(),
                            target_path: &target_text,
                            limits,
                            receipt_folder: &receipts,
                        },
                        source(),
                        next_source(),
                    )
                    .await
                    .unwrap();
                let plan = entry.shortcut_maintenance_plan.as_ref().unwrap();
                assert_eq!(plan.confirmed_steps(), 1);
                assert!(!plan.pending());
                assert_eq!(
                    journal
                        .get(&package)
                        .await
                        .unwrap()
                        .unwrap()
                        .shortcut_maintenance_plan
                        .as_ref(),
                    Some(plan)
                );
                assert!(journal.delete(&package).await.is_err());
                assert_eq!(state.get(&package).await.unwrap().unwrap(), installed);
                assert_eq!(deployment.current(&package).unwrap().unwrap(), active);
                assert_eq!(
                    fs::read(receipt_dir.join(format!("shortcut-{}.json", package.as_str())))
                        .unwrap(),
                    bytes
                );
                let candidate = active
                    .directory()
                    .parent()
                    .unwrap()
                    .join(format!("maintenance-{}", entry.operation_id));
                assert!(candidate.join("App.exe").is_file());
                let request = async || ShortcutMaintenanceRequest {
                    kind: ShortcutMaintenanceKind::Update,
                    current_release: &release,
                    desired_release: &next_release,
                    current_artifact: verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                    desired_artifact: verify_staged_artifact(&next_archive, &next_descriptor)
                        .await
                        .unwrap(),
                    target_path: &target_text,
                    limits,
                    receipt_folder: &receipts,
                };
                let mut wrong_source = next_source();
                wrong_source.manifest_sha256 =
                    ArtifactDigest::parse_sha256(&"d".repeat(64)).unwrap();
                assert!(
                    workflow
                        .resume_shortcut_maintenance_preparation_candidate(
                            request().await,
                            source(),
                            wrong_source,
                        )
                        .await
                        .is_err()
                );
                let resumed = workflow
                    .resume_shortcut_maintenance_preparation_candidate(
                        request().await,
                        source(),
                        next_source(),
                    )
                    .await
                    .unwrap();
                assert_eq!(resumed.operation_id, entry.operation_id);
                assert_eq!(resumed.shortcut_maintenance_plan.as_ref(), Some(plan));
                fs::write(candidate.join("unexpected.txt"), b"foreign").unwrap();
                assert!(
                    workflow
                        .resume_shortcut_maintenance_preparation_candidate(
                            request().await,
                            source(),
                            next_source(),
                        )
                        .await
                        .is_err()
                );
                assert_eq!(state.get(&package).await.unwrap().unwrap(), installed);
                assert_eq!(deployment.current(&package).unwrap().unwrap(), active);
                fs::remove_file(candidate.join("unexpected.txt")).unwrap();
                let transferred = if signed_cli {
                    use turkuaz_installer_operation_context::InstallerOperationContext;
                    use turkuaz_installer_operation_journal::{
                        MaintenanceEvidence, MaintenanceStep, ShortcutOutcome,
                    };
                    use turkuaz_installer_operation_lock::acquire_package_lock;
                    use turkuaz_installer_package_engine::{
                        inspect_integration_targets, pin_current_user_shortcut_folder,
                        prepare_recorded_shortcut_removal, stage_full_package,
                    };

                    // Persist an actual completed removal. In the prefix
                    // variant also publish and confirm its replacement.
                    // All guards are released before the recovery service.
                    let confirmed = {
                        let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                        let _lease = acquire_package_lock(&lock, &package).unwrap();
                        let mut context =
                            InstallerOperationContext::resume_shortcut_maintenance_required(
                                resumed.clone(),
                                journal.clone(),
                            )
                            .await
                            .unwrap();
                        let mut progress = plan.clone();
                        let action = &actions[0];
                        let folder = pin_current_user_shortcut_folder(action.location()).unwrap();
                        let record = receipt.entry(action.id()).unwrap();
                        let removal = prepare_recorded_shortcut_removal(&folder, action, record)
                            .unwrap()
                            .unwrap();
                        assert_eq!(
                            progress.begin_next().unwrap(),
                            MaintenanceStep::RemoveOldLink(0)
                        );
                        context
                            .checkpoint_shortcut_maintenance_required(progress.clone())
                            .await
                            .unwrap();
                        removal.remove().unwrap();
                        assert!(pin_current_user_shortcut(action).unwrap().is_none());
                        progress
                            .confirm_next(MaintenanceEvidence::VerifiedPostcondition)
                            .unwrap();
                        context
                            .checkpoint_shortcut_maintenance_required(progress.clone())
                            .await
                            .unwrap();
                        if prefix_recovery {
                            let stage = stage_full_package(
                                verify_staged_artifact(&next_archive, &next_descriptor)
                                    .await
                                    .unwrap(),
                                &next_release,
                                root.join("transfer-recovery-fixture"),
                                limits,
                            )
                            .await
                            .unwrap();
                            let evidence =
                                inspect_integration_targets(&stage, &next_release).unwrap();
                            let target =
                                pin_published_integration_target(&candidate, &evidence[0]).unwrap();
                            assert_eq!(
                                progress.begin_next().unwrap(),
                                MaintenanceStep::PublishNewLink(0)
                            );
                            context
                                .checkpoint_shortcut_maintenance_required(progress.clone())
                                .await
                                .unwrap();
                            let link = create_signed_link(&target, &folder, action).unwrap();
                            let outcome = ShortcutOutcome {
                                object_id: link.object_id().to_owned(),
                                sha256: link.observation().sha256.clone(),
                                size_bytes: link.observation().size_bytes,
                            };
                            progress
                                .confirm_next(MaintenanceEvidence::Link(outcome.clone()))
                                .unwrap();
                            context
                                .checkpoint_shortcut_maintenance_required(progress)
                                .await
                                .unwrap();
                            Some(outcome)
                        } else {
                            None
                        }
                    };
                    let before = journal.get(&package).await.unwrap().unwrap();
                    assert_eq!(
                        before
                            .shortcut_maintenance_plan
                            .as_ref()
                            .unwrap()
                            .confirmed_steps(),
                        if prefix_recovery { 3 } else { 2 }
                    );
                    assert_eq!(state.get(&package).await.unwrap().unwrap(), installed);
                    assert_eq!(deployment.current(&package).unwrap().unwrap(), active);
                    assert!(
                        workflow
                            .resume_confirmed_shortcut_maintenance_transfer(
                                request().await,
                                source(),
                                next_source(),
                                uuid::Uuid::new_v4(),
                                |_, _| panic!("wrong operation must not publish"),
                            )
                            .await
                            .is_err()
                    );
                    assert_eq!(
                        journal
                            .get(&package)
                            .await
                            .unwrap()
                            .unwrap()
                            .shortcut_maintenance_plan,
                        before.shortcut_maintenance_plan
                    );
                    let mut published = Vec::new();
                    let result = workflow
                        .resume_confirmed_shortcut_maintenance_transfer(
                            request().await,
                            source(),
                            next_source(),
                            entry.operation_id,
                            |action, item| {
                                published.push(action.id().to_owned());
                                create_signed_link(item.target, item.folder, action).map_err(
                                    |error| ShortcutReceiptError::Io(io::Error::other(error)),
                                )
                            },
                        )
                        .await
                        .unwrap();
                    assert_eq!(
                        published,
                        if prefix_recovery {
                            vec![actions[1].id().to_owned()]
                        } else {
                            actions
                                .iter()
                                .map(|action| action.id().to_owned())
                                .collect::<Vec<_>>()
                        }
                    );
                    if let Some(outcome) = confirmed {
                        let link = pin_current_user_shortcut(&actions[0]).unwrap().unwrap();
                        assert_eq!(link.object_id(), outcome.object_id);
                        assert_eq!(link.observation().sha256, outcome.sha256);
                        assert_eq!(link.observation().size_bytes, outcome.size_bytes);
                    }
                    result
                } else {
                    workflow
                        .transfer_prepared_shortcut_maintenance_candidate(
                            request().await,
                            source(),
                            next_source(),
                            |action, item| {
                                create_signed_link(item.target, item.folder, action).map_err(
                                    |error| ShortcutReceiptError::Io(io::Error::other(error)),
                                )
                            },
                        )
                        .await
                        .unwrap()
                };
                let transferred_plan = transferred.shortcut_maintenance_plan.as_ref().unwrap();
                assert!(journal.get(&package).await.unwrap().is_none());
                assert!(transferred_plan.is_complete());
                assert_eq!(transferred_plan.new_links().len(), actions.len());
                assert_eq!(transferred.operation_id, entry.operation_id);
                assert_eq!(transferred_plan.confirmed_steps(), 4 + 2 * actions.len());
                assert!(!transferred_plan.pending());
                assert!(transferred_plan.replacement_receipt_sha256().is_some());
                assert_ne!(
                    transferred_plan.replacement_receipt_sha256(),
                    Some(binding.receipt_sha256().as_str())
                );
                let updated_state = state.get(&package).await.unwrap().unwrap();
                let updated_active = deployment.current(&package).unwrap().unwrap();
                assert_eq!(updated_state.version(), next_release.version());
                assert_eq!(updated_active.version(), next_release.version());
                assert_eq!(updated_active.directory(), candidate.as_path());
                assert_eq!(
                    updated_active.previous_directory(),
                    Some(active.directory())
                );
                let updated_binding = updated_state.shortcut_evidence().unwrap();
                assert_eq!(updated_binding.artifact_sha256(), next_descriptor.digest());
                assert_eq!(updated_binding.user_sid_sha256(), binding.user_sid_sha256());
                assert_eq!(
                    Some(updated_binding.receipt_sha256().as_str()),
                    transferred_plan.replacement_receipt_sha256()
                );
                assert!(active.directory().is_dir());
                assert_eq!(
                    fs::read(active.directory().join("App.exe")).unwrap(),
                    fs::read(&fixture_exe).unwrap()
                );
                assert_eq!(
                    fs::read(updated_active.directory().join("App.exe")).unwrap(),
                    fs::read(next_payload.join("App.exe")).unwrap()
                );
                let replacement_bytes =
                    fs::read(receipt_dir.join(format!("shortcut-{}.json", package.as_str())))
                        .unwrap();
                assert_ne!(replacement_bytes, bytes);
                transferred_plan
                    .verify_replacement_receipt(&replacement_bytes)
                    .unwrap();
                let replacement_receipt = ShortcutReceipt::decode(
                    &replacement_bytes,
                    &package,
                    next_release.version(),
                    next_descriptor.digest(),
                    &policy,
                )
                .unwrap();
                assert!(
                    ShortcutReceipt::decode(
                        &replacement_bytes,
                        &package,
                        &version,
                        descriptor.digest(),
                        &policy,
                    )
                    .is_err()
                );
                // Replaying a completed transfer must not call the adapter.
                assert!(
                    workflow
                        .transfer_prepared_shortcut_maintenance_candidate(
                            request().await,
                            source(),
                            next_source(),
                            |_, _| panic!("completed transfer must not publish again"),
                        )
                        .await
                        .is_err()
                );
                if signed_cli {
                    // Installation and maintenance consumed the same independently
                    // signed releases that the CLI must now verify again.
                    let sentinel = target.join("unmanaged.txt");
                    fs::write(&sentinel, b"preserve unrelated file").unwrap();
                    drop(receipts);
                    let cli = std::env::var_os("TURKUAZ_SCOPED_TEST_CLI")
                        .expect("signed CLI fixture requires the development CLI path");
                    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../scripts/windows-scoped-removal-fixture.ps1");
                    let output = std::process::Command::new("pwsh")
                        .args(["-NoProfile", "-NonInteractive", "-File"])
                        .arg(script)
                        .arg("-InstallerPath")
                        .arg(cli)
                        .arg("-FixtureRoot")
                        .arg(&root)
                        .arg("-ShortcutName")
                        .arg(&name)
                        .args(["-Mode", "Remove"])
                        .output()
                        .unwrap();
                    assert!(
                        output.status.success(),
                        "{}\n{}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    );
                    assert!(journal.get(&package).await.unwrap().is_none());
                    assert!(state.get(&package).await.unwrap().is_none());
                    assert!(
                        state
                            .get_shortcut_removal_anchor(&package)
                            .await
                            .unwrap()
                            .is_none()
                    );
                    assert!(deployment.uninstall_roots_absent(&package).unwrap());
                    assert!(
                        !receipt_dir
                            .join(format!("shortcut-{package}.json"))
                            .exists()
                    );
                    for action in &actions {
                        assert!(pin_current_user_shortcut(action).unwrap().is_none());
                    }
                    assert_eq!(fs::read(sentinel).unwrap(), b"preserve unrelated file");
                    fs::remove_dir_all(root).unwrap();
                    return;
                }
                // Independently stage both artifacts, rather than trusting
                // the locally recorded inventory to authorize removal.
                use turkuaz_installer_package_engine::stage_full_package;
                let previous_stage = stage_full_package(
                    verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                    &release,
                    root.join("uninstall-old-stage"),
                    limits,
                )
                .await
                .unwrap();
                let active_stage = stage_full_package(
                    verify_staged_artifact(&next_archive, &next_descriptor)
                        .await
                        .unwrap(),
                    &next_release,
                    root.join("uninstall-new-stage"),
                    limits,
                )
                .await
                .unwrap();
                {
                    use turkuaz_installer_operation_lock::acquire_package_lock;
                    let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                    let _lease = acquire_package_lock(&lock, &package).unwrap();
                    assert_eq!(
                        deployment
                            .verify_two_publication_uninstall_scope(&active_stage, &previous_stage)
                            .unwrap(),
                        (1, 1)
                    );
                    assert!(
                        deployment
                            .verify_two_publication_uninstall_scope(&previous_stage, &active_stage)
                            .is_err()
                    );
                    let (current_pin, previous_pin) = deployment
                        .pin_two_publication_uninstall_scope(&active_stage, &previous_stage)
                        .unwrap();
                    assert!(current_pin.windows_root_identity.is_some());
                    assert!(previous_pin.windows_root_identity.is_some());
                    assert_ne!(
                        current_pin.windows_root_identity,
                        previous_pin.windows_root_identity
                    );
                    assert_eq!(current_pin.files.len(), 1);
                    assert_eq!(previous_pin.files.len(), 1);
                    assert!(current_pin.files[0].windows_file_identity.is_some());
                    assert!(previous_pin.files[0].windows_file_identity.is_some());
                    assert_ne!(
                        current_pin.files[0].windows_file_identity,
                        previous_pin.files[0].windows_file_identity
                    );
                    for publication in [&updated_active, &active] {
                        assert!(
                            fs::OpenOptions::new()
                                .write(true)
                                .open(publication.directory().join("App.exe"))
                                .is_err()
                        );
                        let renamed = publication.directory().with_extension("qa-rename");
                        assert!(fs::rename(publication.directory(), renamed).is_err());
                    }
                    drop((current_pin, previous_pin));
                    for publication in [&updated_active, &active] {
                        assert!(
                            fs::OpenOptions::new()
                                .write(true)
                                .open(publication.directory().join("App.exe"))
                                .is_ok()
                        );
                    }
                    let extra = active.directory().join("foreign.txt");
                    fs::write(&extra, b"foreign old publication file").unwrap();
                    assert!(
                        deployment
                            .verify_two_publication_uninstall_scope(&active_stage, &previous_stage)
                            .is_err()
                    );
                    assert_eq!(fs::read(&extra).unwrap(), b"foreign old publication file");
                    fs::remove_file(extra).unwrap();
                    let unknown = active.directory().parent().unwrap().join("unclassified");
                    fs::create_dir(&unknown).unwrap();
                    assert!(
                        deployment
                            .verify_two_publication_uninstall_scope(&active_stage, &previous_stage)
                            .is_err()
                    );
                    fs::remove_dir(unknown).unwrap();
                    assert_eq!(
                        deployment
                            .verify_two_publication_uninstall_scope(&active_stage, &previous_stage)
                            .unwrap(),
                        (1, 1)
                    );
                }
                use turkuaz_installer_install_workflow::UpdatedShortcutRemovalRequest;
                let removal_request = async || UpdatedShortcutRemovalRequest {
                    current_release: &next_release,
                    previous_release: &release,
                    current_artifact: verify_staged_artifact(&next_archive, &next_descriptor)
                        .await
                        .unwrap(),
                    previous_artifact: verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                    current_source: source(),
                    previous_source: source(),
                    target_path: &target_text,
                    limits,
                    receipt_folder: &receipts,
                };
                let mut candidate = workflow
                    .preflight_updated_shortcut_removal_candidate(removal_request().await)
                    .await
                    .unwrap();
                let scope = candidate.publication_scope().unwrap();
                assert_eq!(
                    scope.current.release.version,
                    next_release.version().to_string()
                );
                assert_eq!(
                    scope.previous.release.version,
                    release.version().to_string()
                );
                assert_eq!(scope.current.files.len(), 1);
                assert_eq!(scope.previous.files.len(), 1);
                assert!(candidate.begin_next().is_err());
                let repeated = workflow
                    .preflight_updated_shortcut_removal_candidate(removal_request().await)
                    .await
                    .unwrap();
                candidate.verify_initial_evidence(&repeated).unwrap();
                assert!(journal.get(&package).await.unwrap().is_none());
                let foreign = active.directory().join("preflight-foreign.txt");
                fs::write(&foreign, b"preserve").unwrap();
                assert!(
                    workflow
                        .preflight_updated_shortcut_removal_candidate(removal_request().await)
                        .await
                        .is_err()
                );
                assert_eq!(fs::read(&foreign).unwrap(), b"preserve");
                fs::remove_file(&foreign).unwrap();
                let reservation = workflow
                    .reserve_updated_shortcut_removal_candidate(removal_request().await)
                    .await
                    .unwrap();
                let stored = journal.get(&package).await.unwrap().unwrap();
                assert_eq!(stored.operation_id, reservation.operation_id);
                assert_eq!(stored.shortcut_removal_plan.as_ref(), Some(&candidate));
                assert!(
                    workflow
                        .reserve_updated_shortcut_removal_candidate(removal_request().await)
                        .await
                        .is_err()
                );
                assert!(
                    workflow
                        .cancel_updated_shortcut_removal_candidate(
                            removal_request().await,
                            uuid::Uuid::new_v4(),
                        )
                        .await
                        .is_err()
                );
                fs::write(&foreign, b"preserve").unwrap();
                assert!(
                    workflow
                        .cancel_updated_shortcut_removal_candidate(
                            removal_request().await,
                            reservation.operation_id,
                        )
                        .await
                        .is_err()
                );
                assert_eq!(
                    journal.get(&package).await.unwrap().unwrap().operation_id,
                    reservation.operation_id
                );
                assert_eq!(fs::read(&foreign).unwrap(), b"preserve");
                fs::remove_file(&foreign).unwrap();
                workflow
                    .cancel_updated_shortcut_removal_candidate(
                        removal_request().await,
                        reservation.operation_id,
                    )
                    .await
                    .unwrap();
                assert!(journal.get(&package).await.unwrap().is_none());
                // The scoped plan is not executable until recovery and
                // disposition are implemented. Legacy removal stays blocked.
                let foreign_path = target.join("unrelated.txt");
                fs::write(&foreign_path, b"preserve unrelated file").unwrap();
                let update_guards = update
                    .desired_targets
                    .iter()
                    .map(|evidence| {
                        pin_published_integration_target(updated_active.directory(), evidence)
                            .unwrap()
                    })
                    .collect();
                let removal = workflow
                    .uninstall_initial_shortcuts_candidate(
                        &next_release,
                        source(),
                        &target_text,
                        update_guards,
                        &receipts,
                    )
                    .await;
                assert!(matches!(
                    removal,
                    Err(InstallWorkflowError::ActiveAndInstalledStateMismatch)
                ));
                assert!(journal.get(&package).await.unwrap().is_none());
                assert_eq!(state.get(&package).await.unwrap(), Some(updated_state));
                assert_eq!(deployment.current(&package).unwrap(), Some(updated_active));
                assert!(!deployment.has_uninstall_quarantine(&package).unwrap());
                assert_eq!(fs::read(&foreign_path).unwrap(), b"preserve unrelated file");
                assert_eq!(
                    fs::read(receipt_dir.join(format!("shortcut-{}.json", package.as_str())))
                        .unwrap(),
                    replacement_bytes
                );
                assert!(active.directory().is_dir());
                // Verify exact ownership before exercising the real scoped link phase.
                use turkuaz_installer_package_engine::{
                    pin_current_user_shortcut_folder, prepare_recorded_shortcut_removal,
                };
                for (action, outcome) in actions.iter().zip(transferred_plan.new_links()) {
                    let folder = pin_current_user_shortcut_folder(action.location()).unwrap();
                    let link = pin_current_user_shortcut(action).unwrap().unwrap();
                    let old = receipt.entry(action.id()).unwrap();
                    assert_ne!(link.object_id(), old.windows_object_id().unwrap());
                    assert_eq!(link.object_id(), outcome.object_id);
                    assert_eq!(link.folder_object_id(), folder.object_id());
                    assert_eq!(link.observation().sha256, outcome.sha256);
                    assert_eq!(link.observation().size_bytes, outcome.size_bytes);
                    let recorded = replacement_receipt.entry(action.id()).unwrap();
                    assert_eq!(
                        link.classify(Some(recorded)),
                        ShortcutStatus::RecordedObjectMatch
                    );
                }
                let reserved = workflow
                    .reserve_updated_shortcut_removal_candidate(removal_request().await)
                    .await
                    .unwrap();
                let first = workflow
                    .advance_reserved_updated_shortcut_removal(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    first
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .confirmed_steps(),
                    1
                );
                assert!(pin_current_user_shortcut(&actions[0]).unwrap().is_none());
                assert!(pin_current_user_shortcut(&actions[1]).unwrap().is_some());
                assert!(
                    workflow
                        .cancel_updated_shortcut_removal_candidate(
                            removal_request().await,
                            reserved.operation_id,
                        )
                        .await
                        .is_err()
                );
                // Simulate interruption after the next durable intent and
                // exact link disposition but before confirmation.
                let mut pending = first.clone();
                pending
                    .shortcut_removal_plan
                    .as_mut()
                    .unwrap()
                    .begin_scoped_link()
                    .unwrap();
                {
                    let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                    let _lease =
                        turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package)
                            .unwrap();
                    journal
                        .save_shortcut_removal_checkpoint(&pending)
                        .await
                        .unwrap();
                    let action = &actions[1];
                    let folder = pin_current_user_shortcut_folder(action.location()).unwrap();
                    let recorded = replacement_receipt.entry(action.id()).unwrap();
                    prepare_recorded_shortcut_removal(&folder, action, recorded)
                        .unwrap()
                        .unwrap()
                        .remove()
                        .unwrap();
                }
                let finished_links = workflow
                    .advance_updated_shortcut_removal_link_candidate(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    finished_links
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .confirmed_steps(),
                    actions.len()
                );
                assert!(
                    !finished_links
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .is_complete()
                );
                for action in &actions {
                    assert!(pin_current_user_shortcut(action).unwrap().is_none());
                    let folder = pin_current_user_shortcut_folder(action.location()).unwrap();
                    notify_shell_removed(&folder.path().join(format!("{name}.lnk")));
                }
                assert!(deployment.current(&package).unwrap().is_some());
                assert!(active.directory().is_dir());
                assert!(state.get(&package).await.unwrap().is_some());
                assert!(!deployment.has_uninstall_quarantine(&package).unwrap());
                assert_eq!(
                    fs::read(receipt_dir.join(format!("shortcut-{}.json", package.as_str())))
                        .unwrap(),
                    replacement_bytes
                );
                let quarantined = workflow
                    .advance_reserved_updated_shortcut_removal(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                let quarantine_plan = quarantined.shortcut_removal_plan.as_ref().unwrap();
                assert_eq!(quarantine_plan.confirmed_steps(), actions.len() + 1);
                assert!(!quarantine_plan.pending());
                assert!(deployment.current(&package).unwrap().is_none());
                assert!(deployment.has_uninstall_quarantine(&package).unwrap());
                assert!(state.get(&package).await.unwrap().is_some());
                let moved = deployment
                    .verify_uninstall_quarantine(&package)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    fs::read(moved.active().directory().join("App.exe")).unwrap(),
                    fs::read(next_payload.join("App.exe")).unwrap()
                );
                assert_eq!(
                    fs::read(moved.active().previous_directory().unwrap().join("App.exe")).unwrap(),
                    fs::read(&fixture_exe).unwrap()
                );
                let replay = workflow
                    .quarantine_updated_shortcut_removal_candidate(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    replay.shortcut_removal_plan,
                    quarantined.shortcut_removal_plan
                );
                assert_eq!(fs::read(&foreign_path).unwrap(), b"preserve unrelated file");
                let quarantined_foreign = moved.active().directory().join("state-foreign.txt");
                fs::write(&quarantined_foreign, b"preserve").unwrap();
                assert!(
                    workflow
                        .remove_updated_shortcut_installed_state_candidate(
                            removal_request().await,
                            reserved.operation_id,
                        )
                        .await
                        .is_err()
                );
                assert!(state.get(&package).await.unwrap().is_some());
                assert!(
                    state
                        .get_shortcut_removal_anchor(&package)
                        .await
                        .unwrap()
                        .is_none()
                );
                fs::remove_file(&quarantined_foreign).unwrap();
                // Simulate interruption after durable state intent and
                // anchor creation, before the installed-state deletion.
                let mut state_pending = quarantined.clone();
                state_pending
                    .shortcut_removal_plan
                    .as_mut()
                    .unwrap()
                    .begin_scoped_state_removal()
                    .unwrap();
                let removal_anchor = turkuaz_installer_install_state_store::ShortcutRemovalAnchor {
                    state: state.get(&package).await.unwrap().unwrap(),
                    operation_id: reserved.operation_id,
                    plan_sha256:
                        turkuaz_installer_domain::artifact_digest::ArtifactDigest::parse_sha256(
                            quarantine_plan.plan_sha256(),
                        )
                        .unwrap(),
                };
                {
                    let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                    let _lease =
                        turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package)
                            .unwrap();
                    journal
                        .save_shortcut_removal_checkpoint(&state_pending)
                        .await
                        .unwrap();
                    state
                        .retain_shortcut_removal_anchor(&removal_anchor)
                        .await
                        .unwrap();
                }
                let removed_state = workflow
                    .advance_reserved_updated_shortcut_removal(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    removed_state
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .confirmed_steps(),
                    actions.len() + 2
                );
                assert!(state.get(&package).await.unwrap().is_none());
                assert_eq!(
                    state.get_shortcut_removal_anchor(&package).await.unwrap(),
                    Some(removal_anchor)
                );
                let state_replay = workflow
                    .remove_updated_shortcut_installed_state_candidate(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    state_replay.shortcut_removal_plan,
                    removed_state.shortcut_removal_plan
                );
                assert!(moved.active().directory().is_dir());
                assert!(moved.active().previous_directory().unwrap().is_dir());
                assert_eq!(
                    fs::read(receipt_dir.join(format!("shortcut-{}.json", package.as_str())))
                        .unwrap(),
                    replacement_bytes
                );
                assert_eq!(fs::read(&foreign_path).unwrap(), b"preserve unrelated file");
                // Exercise the partial validator and simulate interruption
                // after exact handle disposition, before journal confirmation.
                use turkuaz_installer_deployment_activation::{
                    AuditedRetentionFile, PartialPublicationEvidence,
                };
                use turkuaz_installer_package_engine::prepare_verified_windows_payload_file;
                let plan = removed_state.shortcut_removal_plan.as_ref().unwrap();
                let scope = plan.publication_scope().unwrap();
                let convert = |files: &[turkuaz_installer_operation_journal::RetentionFile]| {
                    files
                        .iter()
                        .map(|file| AuditedRetentionFile {
                            path: file.path.clone(),
                            size_bytes: file.size_bytes,
                            sha256: file.sha256.clone(),
                            windows_file_identity: file.windows_file_identity.clone(),
                        })
                        .collect::<Vec<_>>()
                };
                let current_files = convert(&scope.current.files);
                let previous_files = convert(&scope.previous.files);
                let audit = |confirmed, pending| {
                    deployment.pin_partial_uninstall_quarantine(
                        [
                            PartialPublicationEvidence {
                                stage: &active_stage,
                                directory_key: &scope.current.directory_key,
                                root_identity: &scope.current.root_id,
                                files: &current_files,
                            },
                            PartialPublicationEvidence {
                                stage: &previous_stage,
                                directory_key: &scope.previous.directory_key,
                                root_identity: &scope.previous.root_id,
                                files: &previous_files,
                            },
                        ],
                        confirmed,
                        pending,
                    )
                };
                {
                    let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                    let _lease =
                        turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package)
                            .unwrap();
                    assert_eq!(audit(0, false).unwrap().remaining_files(), 2);
                    assert!(audit(1, false).is_err());
                    assert!(audit(0, true).unwrap().pending_file_present());
                    let unknown = moved.active().directory().join("foreign-empty");
                    fs::create_dir(&unknown).unwrap();
                    assert!(audit(0, false).is_err());
                    fs::remove_dir(unknown).unwrap();
                    let mut pending_entry = removed_state.clone();
                    pending_entry
                        .shortcut_removal_plan
                        .as_mut()
                        .unwrap()
                        .begin_scoped_payload_file()
                        .unwrap();
                    journal
                        .save_shortcut_removal_checkpoint(&pending_entry)
                        .await
                        .unwrap();
                    let file = &scope.current.files[0];
                    prepare_verified_windows_payload_file(
                        moved.active().directory(),
                        &scope.current.root_id,
                        &file.path,
                        file.size_bytes,
                        &file.sha256,
                        file.windows_file_identity.as_deref().unwrap(),
                    )
                    .unwrap()
                    .remove()
                    .unwrap();
                    assert!(audit(0, false).is_err());
                    let observed = audit(0, true).unwrap();
                    assert!(!observed.pending_file_present());
                    assert_eq!(observed.remaining_files(), 1);
                    drop(observed);
                    assert_eq!(audit(1, false).unwrap().remaining_files(), 1);
                    assert!(audit(2, false).is_err());
                    let reappeared = moved.active().directory().join(&file.path);
                    fs::copy(
                        active_stage.payload_directory().join(&file.path),
                        &reappeared,
                    )
                    .unwrap();
                    assert!(audit(1, false).is_err());
                    fs::remove_file(reappeared).unwrap();
                    assert_eq!(audit(1, false).unwrap().remaining_files(), 1);
                }
                let replayed = workflow
                    .advance_reserved_updated_shortcut_removal(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    replayed
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .scoped_payload_confirmed(),
                    1
                );
                let unknown = moved
                    .active()
                    .previous_directory()
                    .unwrap()
                    .join("foreign.txt");
                fs::write(&unknown, b"preserve").unwrap();
                assert!(
                    workflow
                        .advance_updated_shortcut_payload_removal_candidate(
                            removal_request().await,
                            reserved.operation_id,
                        )
                        .await
                        .is_err()
                );
                assert_eq!(fs::read(&unknown).unwrap(), b"preserve");
                fs::remove_file(unknown).unwrap();
                let completed_files = workflow
                    .advance_reserved_updated_shortcut_removal(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                let file_plan = completed_files.shortcut_removal_plan.as_ref().unwrap();
                assert_eq!(file_plan.scoped_payload_confirmed(), 2);
                assert!(!file_plan.scoped_payload_pending());
                assert!(!file_plan.is_complete());
                {
                    let empty = audit(2, false).unwrap();
                    assert_eq!(empty.remaining_files(), 0);
                    let (root_id, metadata) = empty.empty_payload_metadata().unwrap();
                    assert_eq!(root_id.len(), 49);
                    assert_eq!(metadata.len(), 3);
                    assert!(metadata.iter().all(|file| {
                        file.windows_file_identity.is_some() && file.sha256.len() == 64
                    }));
                    let quarantine_root = moved
                        .active()
                        .directory()
                        .parent()
                        .unwrap()
                        .parent()
                        .unwrap();
                    let active_record = quarantine_root.join("active.json");
                    let active_bytes = fs::read(&active_record).unwrap();
                    assert!(fs::write(&active_record, &active_bytes).is_err());
                    assert_eq!(fs::read(&active_record).unwrap(), active_bytes);
                    let first_evidence = metadata.to_vec();
                    drop(empty);
                    let replayed = audit(2, false).unwrap();
                    assert_eq!(
                        replayed.empty_payload_metadata().unwrap().1,
                        first_evidence.as_slice()
                    );
                }
                let replay = workflow
                    .advance_updated_shortcut_payload_removal_candidate(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                let cleanup = replay.shortcut_removal_plan.as_ref().unwrap();
                let cleanup_evidence = cleanup.scoped_cleanup_evidence().unwrap();
                assert_eq!(cleanup_evidence.metadata.len(), 3);
                assert_eq!(cleanup_evidence.directories.len(), 4);
                assert_eq!(cleanup.plan_sha256(), file_plan.plan_sha256());
                let repeated_cleanup = workflow
                    .advance_updated_shortcut_payload_removal_candidate(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    repeated_cleanup.shortcut_removal_plan,
                    replay.shortcut_removal_plan
                );
                assert_eq!(
                    journal
                        .get(&package)
                        .await
                        .unwrap()
                        .unwrap()
                        .shortcut_removal_plan,
                    replay.shortcut_removal_plan
                );
                assert!(moved.active().directory().is_dir());
                assert!(state.get(&package).await.unwrap().is_none());
                assert!(
                    state
                        .get_shortcut_removal_anchor(&package)
                        .await
                        .unwrap()
                        .is_some()
                );
                assert_eq!(
                    fs::read(receipt_dir.join(format!("shortcut-{}.json", package.as_str())))
                        .unwrap(),
                    replacement_bytes
                );
                assert_eq!(fs::read(&foreign_path).unwrap(), b"preserve unrelated file");
                let metadata_first = workflow
                    .advance_reserved_updated_shortcut_removal(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    metadata_first
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .scoped_cleanup_confirmed(),
                    1
                );
                let quarantine_root = moved
                    .active()
                    .directory()
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap();
                assert!(!quarantine_root.join("active.json").exists());
                let extra = quarantine_root.join("foreign-empty");
                fs::create_dir(&extra).unwrap();
                assert!(
                    workflow
                        .advance_updated_shortcut_cleanup_candidate(
                            removal_request().await,
                            reserved.operation_id,
                        )
                        .await
                        .is_err()
                );
                fs::remove_dir(extra).unwrap();
                // Simulate interruption after durable intent and metadata
                // disposition, but before its confirmation.
                let mut pending_metadata = metadata_first.clone();
                pending_metadata
                    .shortcut_removal_plan
                    .as_mut()
                    .unwrap()
                    .begin_scoped_cleanup_step()
                    .unwrap();
                {
                    let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                    let _lease =
                        turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package)
                            .unwrap();
                    journal
                        .save_shortcut_removal_checkpoint(&pending_metadata)
                        .await
                        .unwrap();
                    let file = &cleanup_evidence.metadata[1];
                    prepare_verified_windows_payload_file(
                        quarantine_root,
                        &cleanup_evidence.root_id,
                        &file.path,
                        file.size_bytes,
                        &file.sha256,
                        file.windows_file_identity.as_deref().unwrap(),
                    )
                    .unwrap()
                    .remove()
                    .unwrap();
                }
                let metadata_replay = workflow
                    .advance_reserved_updated_shortcut_removal(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    metadata_replay
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .scoped_cleanup_confirmed(),
                    2
                );
                let metadata_done = workflow
                    .advance_reserved_updated_shortcut_removal(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    metadata_done
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .scoped_cleanup_confirmed(),
                    3
                );
                use turkuaz_installer_operation_journal::ScopedCleanupStep;
                let mut directory_progress = metadata_done;
                let step = directory_progress
                    .shortcut_removal_plan
                    .as_ref()
                    .unwrap()
                    .next_scoped_cleanup_step()
                    .unwrap();
                let ScopedCleanupStep::Directory(first_directory) = step else {
                    panic!("expected directory cleanup");
                };
                let first_path = quarantine_root.join(&first_directory.path);
                let foreign = first_path.join("foreign.txt");
                fs::write(&foreign, b"preserve").unwrap();
                assert!(
                    workflow
                        .advance_updated_shortcut_cleanup_candidate(
                            removal_request().await,
                            reserved.operation_id,
                        )
                        .await
                        .is_err()
                );
                assert_eq!(fs::read(&foreign).unwrap(), b"preserve");
                fs::remove_file(foreign).unwrap();
                directory_progress = workflow
                    .advance_updated_shortcut_cleanup_candidate(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert!(!first_path.exists());
                // Simulate a crash after a directory is disposed, before
                // the durable confirmation.
                let step = directory_progress
                    .shortcut_removal_plan
                    .as_ref()
                    .unwrap()
                    .next_scoped_cleanup_step()
                    .unwrap();
                let ScopedCleanupStep::Directory(directory) = step else {
                    panic!("expected second directory cleanup");
                };
                let directory_path = quarantine_root.join(&directory.path);
                let directory_id = directory.object_id.clone();
                let mut interrupted = directory_progress.clone();
                interrupted
                    .shortcut_removal_plan
                    .as_mut()
                    .unwrap()
                    .begin_scoped_cleanup_step()
                    .unwrap();
                {
                    let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                    let _lease =
                        turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package)
                            .unwrap();
                    journal
                        .save_shortcut_removal_checkpoint(&interrupted)
                        .await
                        .unwrap();
                    turkuaz_installer_package_engine::prepare_verified_windows_cleanup_directory(
                        &directory_path,
                        &directory_id,
                    )
                    .unwrap()
                    .remove()
                    .unwrap();
                }
                directory_progress = workflow
                    .advance_updated_shortcut_cleanup_candidate(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    directory_progress
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .scoped_cleanup_confirmed(),
                    5
                );
                // Finish the remaining registered directories and root.
                for _ in 0..3 {
                    directory_progress = workflow
                        .advance_updated_shortcut_cleanup_candidate(
                            removal_request().await,
                            reserved.operation_id,
                        )
                        .await
                        .unwrap();
                }
                let cleaned = directory_progress.shortcut_removal_plan.as_ref().unwrap();
                assert_eq!(cleaned.scoped_cleanup_confirmed(), 8);
                assert!(cleaned.next_scoped_cleanup_step().is_none());
                assert!(!cleaned.is_complete());
                assert!(!quarantine_root.exists());
                // The dedicated cleanup replay is idempotent at its boundary.
                // The dispatcher advances to receipt retirement at this point.
                let replayed = workflow
                    .advance_updated_shortcut_cleanup_candidate(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    replayed.shortcut_removal_plan,
                    directory_progress.shortcut_removal_plan
                );
                assert!(state.get(&package).await.unwrap().is_none());
                assert!(
                    state
                        .get_shortcut_removal_anchor(&package)
                        .await
                        .unwrap()
                        .is_some()
                );
                assert_eq!(
                    fs::read(receipt_dir.join(format!("shortcut-{}.json", package.as_str())))
                        .unwrap(),
                    replacement_bytes
                );
                assert_eq!(fs::read(&foreign_path).unwrap(), b"preserve unrelated file");
                // Simulate interruption after receipt disposition but before
                // its durable confirmation, retaining the exact anchor.
                let receipt_path = receipt_dir.join(format!("shortcut-{}.json", package.as_str()));
                assert!(
                    workflow
                        .finish_updated_shortcut_removal_candidate(
                            removal_request().await,
                            uuid::Uuid::new_v4(),
                        )
                        .await
                        .is_err()
                );
                assert!(receipt_path.is_file());
                let mut pending_receipt = directory_progress.clone();
                {
                    let plan = pending_receipt.shortcut_removal_plan.as_mut().unwrap();
                    plan.confirm_scoped_cleanup_boundary().unwrap();
                }
                {
                    let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                    let _lease =
                        turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package)
                            .unwrap();
                    journal
                        .save_shortcut_removal_checkpoint(&pending_receipt)
                        .await
                        .unwrap();
                    pending_receipt
                        .shortcut_removal_plan
                        .as_mut()
                        .unwrap()
                        .begin_scoped_receipt_removal()
                        .unwrap();
                    journal
                        .save_shortcut_removal_checkpoint(&pending_receipt)
                        .await
                        .unwrap();
                    let digest =
                        turkuaz_installer_domain::artifact_digest::ArtifactDigest::parse_sha256(
                            cleaned.receipt_sha256(),
                        )
                        .unwrap();
                    turkuaz_installer_package_engine::prepare_bound_shortcut_receipt_removal(
                        &receipts,
                        &next_release,
                        &digest,
                    )
                    .unwrap()
                    .remove()
                    .unwrap();
                }
                if boundary == RemovalBoundary::MaintenanceTerminal {
                    // Simulate the precise terminal interruption: receipt
                    // confirmation is durable and the anchor is removed,
                    // but the completed journal has not been retired.
                    let mut terminal = pending_receipt.clone();
                    terminal
                        .shortcut_removal_plan
                        .as_mut()
                        .unwrap()
                        .confirm_scoped_receipt_removal()
                        .unwrap();
                    {
                        let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
                        let _lease =
                            turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package)
                                .unwrap();
                        journal
                            .save_shortcut_removal_checkpoint(&terminal)
                            .await
                            .unwrap();
                        let anchor = state
                            .get_shortcut_removal_anchor(&package)
                            .await
                            .unwrap()
                            .unwrap();
                        state.clear_shortcut_removal_anchor(&anchor).await.unwrap();
                    }
                    // No further deletion is authorized by a complete
                    // journal. A reappeared receipt must be preserved.
                    fs::write(&receipt_path, &replacement_bytes).unwrap();
                    assert!(
                        workflow
                            .finish_updated_shortcut_removal_candidate(
                                removal_request().await,
                                reserved.operation_id,
                            )
                            .await
                            .is_err()
                    );
                    assert_eq!(fs::read(&receipt_path).unwrap(), replacement_bytes);
                    assert!(journal.get(&package).await.unwrap().is_some());
                    fs::remove_file(&receipt_path).unwrap();
                    assert!(
                        workflow
                            .finish_updated_shortcut_removal_candidate(
                                removal_request().await,
                                uuid::Uuid::new_v4(),
                            )
                            .await
                            .is_err()
                    );
                    assert!(journal.get(&package).await.unwrap().is_some());
                }
                let finished = workflow
                    .advance_reserved_updated_shortcut_removal(
                        removal_request().await,
                        reserved.operation_id,
                    )
                    .await
                    .unwrap();
                assert!(
                    finished
                        .shortcut_removal_plan
                        .as_ref()
                        .unwrap()
                        .is_complete()
                );
                assert!(!receipt_path.exists());
                assert!(journal.get(&package).await.unwrap().is_none());
                assert!(
                    state
                        .get_shortcut_removal_anchor(&package)
                        .await
                        .unwrap()
                        .is_none()
                );
                assert_eq!(fs::read(&foreign_path).unwrap(), b"preserve unrelated file");
                // Test-only disposal of isolated fixture, not product removal.
                drop(receipts);
                fs::remove_dir_all(root).unwrap();
                return;
            }

            // Separate deployment root: exercise publication without
            // changing the live shortcut lifecycle fixture.
            use turkuaz_installer_package_engine::stage_full_package;
            use uuid::Uuid;
            let isolated = VersionedDeploymentStore::new(
                DeploymentActivationOptions::new(root.join("maintenance-test")).unwrap(),
            );
            let old_stage = stage_full_package(
                verify_staged_artifact(&archive, &descriptor).await.unwrap(),
                &release,
                root.join("maintenance-old-stage"),
                limits,
            )
            .await
            .unwrap();
            let old_active = isolated.publish_and_activate(old_stage).unwrap();
            let new_stage = stage_full_package(
                verify_staged_artifact(&next_archive, &next_descriptor)
                    .await
                    .unwrap(),
                &next_release,
                root.join("maintenance-new-stage"),
                limits,
            )
            .await
            .unwrap();
            let operation_id = Uuid::new_v4();
            let prepared = isolated
                .prepare_maintenance_publication(&new_stage, &old_active, operation_id)
                .unwrap();
            assert_ne!(prepared.directory(), old_active.directory());
            assert_eq!(prepared.version(), next_release.version());
            assert_eq!(prepared.operation_id(), operation_id);
            assert_eq!(prepared.entry_point(), Some("App.exe"));
            assert_eq!(prepared.previous_active(), &old_active);
            assert_eq!(
                isolated.current(&package).unwrap(),
                Some(old_active.clone())
            );
            assert_eq!(
                isolated
                    .verify_maintenance_publication(&new_stage, &old_active, operation_id)
                    .unwrap(),
                prepared
            );
            assert!(
                isolated
                    .prepare_maintenance_publication(&new_stage, &old_active, operation_id)
                    .is_err()
            );
            assert!(
                isolated
                    .verify_maintenance_publication(&new_stage, &old_active, Uuid::new_v4())
                    .is_err()
            );
            fs::write(prepared.directory().join("unexpected.txt"), b"foreign").unwrap();
            assert!(
                isolated
                    .verify_maintenance_publication(&new_stage, &old_active, operation_id)
                    .is_err()
            );
            assert_eq!(isolated.current(&package).unwrap(), Some(old_active));
        }
        assert_eq!(state.get(&package).await.unwrap().unwrap(), installed);
        assert_eq!(deployment.current(&package).unwrap().unwrap(), active);
        assert!(journal.get(&package).await.unwrap().is_none());

        // Exercise the complete journaled uninstall, not path-based cleanup.
        let evidence = IntegrationTargetEvidence {
            relative_path: "App.exe".to_owned(),
            size_bytes: fs::metadata(&fixture_exe).unwrap().len(),
            sha256: format!("{:x}", Sha256::digest(fs::read(&fixture_exe).unwrap())),
        };
        let guards = || {
            let directory = if deployment.has_uninstall_quarantine(&package).unwrap() {
                deployment
                    .verify_uninstall_quarantine(&package)
                    .unwrap()
                    .unwrap()
                    .active()
                    .directory()
                    .to_path_buf()
            } else {
                active.directory().to_path_buf()
            };
            vec![pin_published_integration_target(&directory, &evidence).unwrap()]
        };
        let foreign_path = target.join("unrelated.txt");
        fs::write(&foreign_path, b"preserve unrelated file").unwrap();
        // An active-only inventory must not authorize deleting unrelated
        // root files, an unclassified publication, or orphan inventory.
        if boundary == RemovalBoundary::Normal {
            let versions = active.directory().parent().unwrap();
            let package_root = versions.parent().unwrap();
            let inactive = versions.join("repair-unclassified");
            let inactive_file = inactive.join("foreign.txt");
            let root_file = package_root.join("foreign.txt");
            let inventory_file = package_root.join("integrity").join("orphan.json");
            for unexpected in [&inactive_file, &root_file, &inventory_file] {
                if unexpected == &inactive_file {
                    fs::create_dir(&inactive).unwrap();
                }
                fs::write(unexpected, b"preserve unclassified bytes").unwrap();
                assert!(
                    workflow
                        .uninstall_initial_shortcuts_candidate(
                            &release,
                            source(),
                            &target_text,
                            guards(),
                            &receipts,
                        )
                        .await
                        .is_err()
                );
                assert!(journal.get(&package).await.unwrap().is_none());
                assert_eq!(
                    state.get(&package).await.unwrap().as_ref(),
                    Some(&installed)
                );
                assert_eq!(
                    deployment.current(&package).unwrap().as_ref(),
                    Some(&active)
                );
                assert_eq!(
                    fs::read(unexpected).unwrap(),
                    b"preserve unclassified bytes"
                );
                for action in &actions {
                    assert!(pin_current_user_shortcut(action).unwrap().is_some());
                }
                fs::remove_file(unexpected).unwrap();
                if unexpected == &inactive_file {
                    fs::remove_dir(&inactive).unwrap();
                }
            }
        }
        // A tampered receipt must stop before any link or journal changes.
        let receipt_path = receipt_dir.join(format!("shortcut-{}.json", package.as_str()));
        fs::write(&receipt_path, b"changed receipt").unwrap();
        assert!(
            workflow
                .uninstall_initial_shortcuts_candidate(
                    &release,
                    source(),
                    &target_text,
                    guards(),
                    &receipts,
                )
                .await
                .is_err()
        );
        assert!(journal.get(&package).await.unwrap().is_none());
        for action in &actions {
            assert!(pin_current_user_shortcut(action).unwrap().is_some());
        }
        fs::write(&receipt_path, &bytes).unwrap();
        let removal = if interrupted {
            use turkuaz_installer_operation_context::InstallerOperationContext;
            use turkuaz_installer_operation_journal::{
                ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity, ShortcutRemovalItem,
                ShortcutRemovalPlan, ShortcutRemovalStep,
            };
            use turkuaz_installer_operation_lock::acquire_package_lock;
            use turkuaz_installer_package_engine::{
                current_user_sid_sha256, pin_current_user_shortcut_folder,
                prepare_recorded_shortcut_removal,
            };

            // Simulate a process interruption after the first real DELETE
            // but before its result checkpoint. Retain the original journal.
            let lock = FileOperationLockOptions::new(root.join("locks")).unwrap();
            {
                let _lease = acquire_package_lock(&lock, &package).unwrap();
                let root_guard = pin_shortcut_folder(active.directory()).unwrap();
                let mut items = Vec::new();
                for action in &actions {
                    let folder = pin_current_user_shortcut_folder(action.location()).unwrap();
                    let record = receipt.entry(action.id()).unwrap();
                    let link = record.link_observation();
                    items.push(ShortcutRemovalItem {
                        intent: ShortcutIntent {
                            action_id: action.id().to_owned(),
                            name: action.name().to_owned(),
                            desktop: action.location() == WindowsShortcutLocation::Desktop,
                            executable_relative_path: action.executable_relative_path().to_owned(),
                            target_sha256: record.target_sha256().to_owned(),
                            folder_object_id: folder.object_id().to_owned(),
                        },
                        recorded: ShortcutOutcome {
                            object_id: record.windows_object_id().unwrap().to_owned(),
                            sha256: link.sha256,
                            size_bytes: link.size_bytes,
                        },
                    });
                }
                let mut plan = ShortcutRemovalPlan::new(
                    ShortcutPlanIdentity {
                        artifact_sha256: descriptor.digest().to_string(),
                        manifest_sha256: source().manifest_sha256.to_string(),
                        trust_policy_sha256: source().trust_policy_sha256.to_string(),
                        user_sid_sha256: current_user_sid_sha256().unwrap(),
                        publication_root_id: root_guard.object_id().to_owned(),
                    },
                    binding.receipt_sha256().to_string(),
                    receipts.object_id().to_owned(),
                    items,
                )
                .unwrap();
                let mut context = InstallerOperationContext::start_shortcut_removal_required(
                    package.clone(),
                    version.to_string(),
                    target_text.to_string(),
                    Some(journal.clone()),
                    plan.clone(),
                )
                .await
                .unwrap();
                let count = if quarantined { actions.len() } else { 1 };
                for (index, action) in actions.iter().take(count).enumerate() {
                    assert_eq!(plan.begin_next().unwrap(), ShortcutRemovalStep::Link(index));
                    context
                        .checkpoint_shortcut_removal_required(plan.clone())
                        .await
                        .unwrap();
                    let folder = pin_current_user_shortcut_folder(action.location()).unwrap();
                    // Keep a failing acceptance gate actionable without logging
                    // actual Known Folder paths or relaxing handle verification.
                    let prepared = prepare_recorded_shortcut_removal(
                        &folder,
                        action,
                        receipt.entry(action.id()).unwrap(),
                    )
                    .unwrap_or_else(|error| {
                        panic!(
                            "boundary {boundary:?}, action {} ({index}): preflight failed: {error:?}",
                            action.id()
                        )
                    })
                    .unwrap_or_else(|| {
                        panic!(
                            "boundary {boundary:?}, action {} ({index}): recorded link absent",
                            action.id()
                        )
                    });
                    prepared.remove().unwrap_or_else(|error| {
                        use std::os::windows::fs::MetadataExt;

                        // Diagnostic observation only, after the failed handle
                        // operation. Never use this path for deletion or retry.
                        let link_path = folder.path().join(format!("{}.lnk", action.name()));
                        let attributes = fs::symlink_metadata(link_path)
                            .map(|metadata| metadata.file_attributes())
                            .map_err(|error| error.raw_os_error());
                        panic!(
                            "boundary {boundary:?}, action {} ({index}): verified handle disposition failed: {error:?}; post-failure attributes: {attributes:?}",
                            action.id()
                        )
                    });
                    if quarantined {
                        plan.confirm_next().unwrap();
                        context
                            .checkpoint_shortcut_removal_required(plan.clone())
                            .await
                            .unwrap();
                    }
                }
                if quarantined {
                    assert_eq!(
                        plan.begin_next().unwrap(),
                        ShortcutRemovalStep::QuarantinePayload
                    );
                    context
                        .checkpoint_shortcut_removal_required(plan.clone())
                        .await
                        .unwrap();
                    drop(root_guard);
                    deployment.begin_uninstall(&package, &version).unwrap();
                    if state_removed {
                        use turkuaz_installer_install_state_store::ShortcutRemovalAnchor;
                        plan.confirm_next().unwrap();
                        context
                            .checkpoint_shortcut_removal_required(plan.clone())
                            .await
                            .unwrap();
                        assert_eq!(
                            plan.begin_next().unwrap(),
                            ShortcutRemovalStep::RemoveInstalledState
                        );
                        context
                            .checkpoint_shortcut_removal_required(plan.clone())
                            .await
                            .unwrap();
                        state
                            .retain_shortcut_removal_anchor(&ShortcutRemovalAnchor {
                                state: installed.clone(),
                                operation_id: context.entry().operation_id,
                                plan_sha256: ArtifactDigest::parse_sha256(plan.plan_sha256())
                                    .unwrap(),
                            })
                            .await
                            .unwrap();
                        state.delete_bound_shortcut_state(&installed).await.unwrap();
                        if payload_removed {
                            plan.confirm_next().unwrap();
                            context
                                .checkpoint_shortcut_removal_required(plan.clone())
                                .await
                                .unwrap();
                            assert_eq!(
                                plan.begin_next().unwrap(),
                                ShortcutRemovalStep::RemovePayload
                            );
                            context
                                .checkpoint_shortcut_removal_required(plan.clone())
                                .await
                                .unwrap();
                            deployment.finish_uninstall(&package).unwrap();
                            if receipt_removed {
                                plan.confirm_next().unwrap();
                                context
                                    .checkpoint_shortcut_removal_required(plan.clone())
                                    .await
                                    .unwrap();
                                assert_eq!(
                                    plan.begin_next().unwrap(),
                                    ShortcutRemovalStep::RemoveReceipt
                                );
                                context
                                    .checkpoint_shortcut_removal_required(plan)
                                    .await
                                    .unwrap();
                                turkuaz_installer_package_engine::prepare_bound_shortcut_receipt_removal(
                                    &receipts,
                                    &release,
                                    binding.receipt_sha256(),
                                )
                                .unwrap()
                                .remove()
                                .unwrap();
                            }
                        }
                    }
                }
            }
            assert!(pin_current_user_shortcut(&actions[0]).unwrap().is_none());
            assert_eq!(
                pin_current_user_shortcut(&actions[1]).unwrap().is_none(),
                quarantined
            );
            if state_removed {
                assert!(state.get(&package).await.unwrap().is_none());
                assert!(
                    state
                        .get_shortcut_removal_anchor(&package)
                        .await
                        .unwrap()
                        .is_some()
                );
            }
            if quarantined && !payload_removed {
                let audit = deployment
                    .verify_uninstall_quarantine(&package)
                    .unwrap()
                    .unwrap();
                assert_eq!(audit.active().version(), &version);
                let extra = audit.active().directory().join("foreign.txt");
                fs::write(&extra, b"unexpected payload file").unwrap();
                assert!(deployment.verify_uninstall_quarantine(&package).is_err());
                fs::remove_file(extra).unwrap();
            }
            if payload_removed {
                assert!(deployment.uninstall_roots_absent(&package).unwrap());
                assert!(state.get(&package).await.unwrap().is_none());
                let mut wrong_source = source();
                wrong_source.manifest_sha256 =
                    ArtifactDigest::parse_sha256(&"d".repeat(64)).unwrap();
                assert!(
                    workflow
                        .finish_removed_shortcut_payload_candidate(
                            &release,
                            wrong_source,
                            &target_text,
                            &receipts,
                        )
                        .await
                        .is_err()
                );
                assert_eq!(receipt_path.exists(), !receipt_removed);
                assert!(
                    state
                        .get_shortcut_removal_anchor(&package)
                        .await
                        .unwrap()
                        .is_some()
                );
                workflow
                    .finish_removed_shortcut_payload_candidate(
                        &release,
                        source(),
                        &target_text,
                        &receipts,
                    )
                    .await
                    .unwrap()
            } else {
                assert!(
                    workflow
                        .uninstall_initial_shortcuts_candidate(
                            &release,
                            source(),
                            &target_text,
                            guards(),
                            &receipts,
                        )
                        .await
                        .is_err()
                );
                let mut wrong_source = source();
                wrong_source.manifest_sha256 =
                    ArtifactDigest::parse_sha256(&"d".repeat(64)).unwrap();
                assert!(
                    workflow
                        .resume_initial_shortcuts_uninstall_candidate(
                            &release,
                            wrong_source,
                            &target_text,
                            guards(),
                            &receipts,
                        )
                        .await
                        .is_err()
                );
                assert_eq!(
                    pin_current_user_shortcut(&actions[1]).unwrap().is_none(),
                    quarantined
                );
                assert!(
                    journal
                        .get(&package)
                        .await
                        .unwrap()
                        .unwrap()
                        .shortcut_removal_plan
                        .unwrap()
                        .pending()
                );
                workflow
                    .resume_initial_shortcuts_uninstall_candidate(
                        &release,
                        source(),
                        &target_text,
                        guards(),
                        &receipts,
                    )
                    .await
                    .unwrap()
            }
        } else {
            workflow
                .uninstall_initial_shortcuts_candidate(
                    &release,
                    source(),
                    &target_text,
                    guards(),
                    &receipts,
                )
                .await
                .unwrap()
        };
        let plan = removal.shortcut_removal_plan.as_ref().unwrap();
        assert_eq!(plan.confirmed_steps(), actions.len() + 4);
        assert!(!plan.pending());
        assert!(plan.is_complete());
        assert!(journal.get(&package).await.unwrap().is_none());
        assert!(state.get(&package).await.unwrap().is_none());
        assert!(
            state
                .get_shortcut_removal_anchor(&package)
                .await
                .unwrap()
                .is_none()
        );
        assert!(deployment.current(&package).unwrap().is_none());
        assert!(!deployment.has_uninstall_quarantine(&package).unwrap());
        assert!(!active.directory().exists());
        assert!(!receipt_path.exists());
        assert_eq!(fs::read(&foreign_path).unwrap(), b"preserve unrelated file");
        for action in &actions {
            assert!(pin_current_user_shortcut(action).unwrap().is_none());
            let folder = resolve_current_user_shortcut_folder(action.location()).unwrap();
            notify_shell_removed(&folder.join(format!("{name}.lnk")));
        }
        // Only the isolated test source and unrelated fixture remain here.
        drop(receipts);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selected_desktop_collision_rolls_back_start_link_without_overwrite() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("test clock")
            .as_nanos();
        let display_name = format!("QA Mandatory Desktop {} {unique}", std::process::id());
        let root = std::env::temp_dir().join(format!("turkuaz-shortcut-pair-{unique}"));
        fs::create_dir(&root).expect("fixture root");
        fs::write(root.join("App.exe"), b"MZ fixture").expect("fixture executable");
        let desktop_link = known_folder(&FOLDERID_Desktop)
            .expect("Desktop")
            .join(format!("{display_name}.lnk"));
        let start_group = known_folder(&FOLDERID_Programs)
            .expect("Programs")
            .join(&display_name);
        let _cleanup = ShortcutTestCleanup {
            root: root.clone(),
            desktop_link: desktop_link.clone(),
            start_group: start_group.clone(),
        };
        let foreign = b"foreign desktop shortcut";
        fs::write(&desktop_link, foreign).expect("foreign Desktop fixture");

        let error = create_installed_shortcuts(
            &root,
            "App.exe",
            &display_name,
            InstallScope::CurrentUser,
            true,
        )
        .err()
        .expect("selected Desktop collision must fail");

        assert!(error.contains("Masaüstü"));
        assert_eq!(
            fs::read(&desktop_link).expect("foreign link preserved"),
            foreign
        );
        assert!(
            !start_group.exists(),
            "partial Start menu group survived selected Desktop failure"
        );
    }

    #[test]
    fn desktop_opt_out_creates_start_link_without_touching_foreign_desktop_file() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("test clock")
            .as_nanos();
        let display_name = format!("QA Optional Desktop {} {unique}", std::process::id());
        let root = std::env::temp_dir().join(format!("turkuaz-shortcut-opt-out-{unique}"));
        fs::create_dir(&root).expect("fixture root");
        fs::write(root.join("App.exe"), b"MZ fixture").expect("fixture executable");
        let desktop_link = known_folder(&FOLDERID_Desktop)
            .expect("Desktop")
            .join(format!("{display_name}.lnk"));
        let start_group = known_folder(&FOLDERID_Programs)
            .expect("Programs")
            .join(&display_name);
        let _cleanup = ShortcutTestCleanup {
            root: root.clone(),
            desktop_link: desktop_link.clone(),
            start_group: start_group.clone(),
        };
        let foreign = b"foreign desktop shortcut";
        fs::write(&desktop_link, foreign).expect("foreign Desktop fixture");

        let report = create_installed_shortcuts(
            &root,
            "App.exe",
            &display_name,
            InstallScope::CurrentUser,
            false,
        )
        .expect("Desktop opt-out");

        assert_eq!(report.created.len(), 1);
        assert!(report.created[0].starts_with(&start_group));
        assert_eq!(
            fs::read(&desktop_link).expect("foreign link preserved"),
            foreign
        );
    }

    #[test]
    fn uninstall_label_uses_product_name_and_legacy_cleanup() {
        let display_name = "Türkçe Uygulama 2.0";
        assert_eq!(
            uninstall_display_label(display_name),
            "Türkçe Uygulama 2.0 Kaldır"
        );
        let root = known_folder(&FOLDERID_Programs)
            .expect("CurrentUser Start menu folder")
            .join(display_name);
        let named = root.join("Türkçe Uygulama 2.0 Kaldır.lnk");
        let legacy = root.join("Kaldır.lnk");
        let unrelated = root.join("Yabancı Kaldır.lnk");
        for path in [&named, &legacy] {
            assert!(
                shortcut_location_is_owned(path, InstallScope::CurrentUser, display_name, true)
                    .expect("eligible owned uninstall shortcut"),
                "{path:?}"
            );
            assert!(
                !shortcut_location_is_owned(path, InstallScope::CurrentUser, display_name, false)
                    .expect("not a normal application shortcut"),
                "{path:?}"
            );
        }
        assert!(
            !shortcut_location_is_owned(&unrelated, InstallScope::CurrentUser, display_name, true)
                .expect("foreign link must not be owned")
        );
    }

    #[test]
    fn display_name_rejects_windows_path_syntax() {
        assert!(valid_display_name("PixelTone"));
        assert!(valid_display_name("Türkçe Uygulama 2.0"));
        for name in [
            "",
            ".",
            "..",
            "Bad/Name",
            "Bad\\Name",
            "Bad:",
            "Bad. ",
            " Leading",
            "Trailing ",
            "\tTab",
            "CON",
            "con.txt",
            "PRN.txt",
            "NUL",
            "nul.log",
            "AUX",
            "CONIN$",
            "CONOUT$",
            "COM1",
            "Com9.log",
            "LPT1",
            "lpt3.txt",
            "LPT¹",
            "COM².dat",
        ] {
            assert!(!valid_display_name(name), "{name:?}");
        }
    }
}
