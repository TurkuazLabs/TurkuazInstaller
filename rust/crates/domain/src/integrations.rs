// Dosya Yolu: REPO_ROOT/rust/crates/domain/src/integrations.rs
// Amac: Signed manifest shortcut ve URL protocol eylemlerini guvenli typed domain modelleri olarak temsil etmek
// Modul - Rust Domain
// Version: 0.2.1
// Aciklama: Relative EXE path, Windows isim kurallari, scheme formatlari ve duplicate action kontrollerini uygular
// Bagimli Oldugu Katman: Model | Service | Tool

use std::collections::HashSet;

use crate::DomainError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum WindowsShortcutLocation {
    Desktop = 0,
    StartMenu = 1,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsShortcutIntegration {
    id: String,
    name: String,
    location: WindowsShortcutLocation,
    executable_relative_path: String,
}

impl WindowsShortcutIntegration {
    pub fn new(
        id: &str,
        name: &str,
        location: WindowsShortcutLocation,
        executable_relative_path: &str,
    ) -> Result<Self, DomainError> {
        let id = normalize_identifier(id, 64)?;
        let name = name.trim();
        if name.len() > 100 || !valid_windows_segment(name) {
            return Err(DomainError::InvalidWindowsIntegration);
        }
        Ok(Self {
            id,
            name: name.to_owned(),
            location,
            executable_relative_path: validate_relative_exe(executable_relative_path)?,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub const fn location(&self) -> WindowsShortcutLocation {
        self.location
    }
    pub fn executable_relative_path(&self) -> &str {
        &self.executable_relative_path
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsProtocolIntegration {
    scheme: String,
    executable_relative_path: String,
}

impl WindowsProtocolIntegration {
    pub fn new(scheme: &str, executable_relative_path: &str) -> Result<Self, DomainError> {
        let scheme = scheme.trim().to_lowercase();
        if !(2..=32).contains(&scheme.len())
            || !scheme
                .bytes()
                .next()
                .is_some_and(|byte| byte.is_ascii_alphabetic())
            || !scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
        {
            return Err(DomainError::InvalidWindowsIntegration);
        }
        Ok(Self {
            scheme,
            executable_relative_path: validate_relative_exe(executable_relative_path)?,
        })
    }

    pub fn scheme(&self) -> &str {
        &self.scheme
    }
    pub fn executable_relative_path(&self) -> &str {
        &self.executable_relative_path
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsIntegrationPolicy {
    shortcuts: Vec<WindowsShortcutIntegration>,
    protocols: Vec<WindowsProtocolIntegration>,
}

impl WindowsIntegrationPolicy {
    pub const MAXIMUM_ACTIONS_PER_TYPE: usize = 32;

    pub fn new(
        shortcuts: Vec<WindowsShortcutIntegration>,
        protocols: Vec<WindowsProtocolIntegration>,
    ) -> Result<Self, DomainError> {
        if shortcuts.len() > Self::MAXIMUM_ACTIONS_PER_TYPE
            || protocols.len() > Self::MAXIMUM_ACTIONS_PER_TYPE
        {
            return Err(DomainError::InvalidWindowsIntegration);
        }
        let mut shortcut_ids = HashSet::new();
        let mut shortcut_destinations = HashSet::new();
        if !shortcuts.iter().all(|item| {
            shortcut_ids.insert(item.id.to_lowercase())
                && shortcut_destinations.insert((item.location, item.name.to_lowercase()))
        }) {
            return Err(DomainError::InvalidWindowsIntegration);
        }
        let mut schemes = HashSet::new();
        if !protocols
            .iter()
            .all(|item| schemes.insert(item.scheme.to_lowercase()))
        {
            return Err(DomainError::InvalidWindowsIntegration);
        }
        Ok(Self {
            shortcuts,
            protocols,
        })
    }

    pub fn empty() -> Self {
        Self {
            shortcuts: Vec::new(),
            protocols: Vec::new(),
        }
    }

    pub fn shortcuts(&self) -> &[WindowsShortcutIntegration] {
        &self.shortcuts
    }
    pub fn protocols(&self) -> &[WindowsProtocolIntegration] {
        &self.protocols
    }
    pub fn has_actions(&self) -> bool {
        !self.shortcuts.is_empty() || !self.protocols.is_empty()
    }
}

fn normalize_identifier(value: &str, maximum: usize) -> Result<String, DomainError> {
    let normalized = value.trim().to_lowercase();
    if normalized.is_empty()
        || normalized.len() > maximum
        || !normalized.chars().next().is_some_and(char::is_alphanumeric)
        || !normalized
            .chars()
            .all(|character| character.is_alphanumeric() || matches!(character, '.' | '_' | '-'))
    {
        return Err(DomainError::InvalidWindowsIntegration);
    }
    Ok(normalized)
}

// Conservative shared Windows lexical validation; filesystem identity and
// reparse checks remain mandatory in the eventual runtime adapter.
fn valid_windows_segment(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 255
        || value.ends_with('.')
        || value.ends_with(' ')
        || value.starts_with(' ')
        || value.chars().any(|character| {
            character.is_control()
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '~'
                )
        })
    {
        return false;
    }
    let stem = value
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn validate_relative_exe(value: &str) -> Result<String, DomainError> {
    let normalized = value.replace('\\', "/");
    if normalized.len() > 1024
        || !normalized.to_ascii_lowercase().ends_with(".exe")
        || !normalized.split('/').all(valid_windows_segment)
    {
        return Err(DomainError::InvalidWindowsIntegration);
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integration_targets_reject_ambiguous_windows_paths() {
        for path in [
            "/app.exe",
            "C:/app.exe",
            "bin//app.exe",
            "bin/../app.exe",
            "bin/./app.exe",
            "bin./app.exe",
            "bin /app.exe",
            "CON.exe",
            "COM1 .exe",
            "LPT².exe",
            "PROGRA~1/app.exe",
            "bin/app.exe:stream",
            "bin/app.exe ",
            "bin/ app.exe",
            "bin/app\n.exe",
        ] {
            assert!(
                WindowsProtocolIntegration::new("turkuaz-app", path).is_err(),
                "{path:?}"
            );
            assert!(
                WindowsShortcutIntegration::new(
                    "launch",
                    "Turkuaz App",
                    WindowsShortcutLocation::Desktop,
                    path,
                )
                .is_err(),
                "{path:?}"
            );
        }
        let protocol = WindowsProtocolIntegration::new("Turkuaz-App", r"bin\Uygulama.EXE").unwrap();
        assert_eq!(protocol.scheme(), "turkuaz-app");
        assert_eq!(protocol.executable_relative_path(), "bin/Uygulama.EXE");
    }

    #[test]
    fn integration_names_and_scheme_collisions_are_rejected() {
        for name in ["CON", "NUL.txt", "COM1 .lnk", "App.", "APP~1"] {
            assert!(
                WindowsShortcutIntegration::new(
                    "launch",
                    name,
                    WindowsShortcutLocation::Desktop,
                    "app.exe",
                )
                .is_err()
            );
        }
        assert!(WindowsProtocolIntegration::new("türkçe", "app.exe").is_err());
        assert!(WindowsProtocolIntegration::new("a b", "app.exe").is_err());
        let shortcut = |id, name, location| {
            WindowsShortcutIntegration::new(id, name, location, "app.exe").unwrap()
        };
        let desktop = shortcut("desktop", "Turkuaz App", WindowsShortcutLocation::Desktop);
        let duplicate = shortcut("other", "TURKUAZ APP", WindowsShortcutLocation::Desktop);
        assert!(WindowsIntegrationPolicy::new(vec![desktop.clone(), duplicate], vec![]).is_err());
        let start = shortcut("start", "Turkuaz App", WindowsShortcutLocation::StartMenu);
        assert!(WindowsIntegrationPolicy::new(vec![desktop, start], vec![]).is_ok());
    }
}
