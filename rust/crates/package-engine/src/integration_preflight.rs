// Dosya Yolu: REPO_ROOT/rust/crates/package-engine/src/integration_preflight.rs
// Amac: Signed Windows integration EXE hedeflerini payload icinde salt okunur dogrulamak
// Modul - Rust Package Service
// Version: 0.1.0
// Aciklama: Tam path, normal dosya ve SHA-256 kaniti; yazma yetkisi vermez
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
        let mut file = fs::File::open(&path).map_err(PackageEngineError::Io)?;
        let metadata = file.metadata().map_err(PackageEngineError::Io)?;
        if !metadata.is_file() || is_link(&metadata) || metadata.len() > MAX_TARGET_BYTES {
            return Err(invalid("integration target file is invalid or oversized"));
        }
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
