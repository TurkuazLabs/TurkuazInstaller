// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/shortcut_install_recovery.rs
// Amac: Tamamlanmis signed shortcut install checkpoint recovery CLI adapter'i
// Modul - Rust Application
// Version: 0.1.2
// Aciklama: Explicit UUID, independent signed bundle ve private receipt folder
// Bagimli Oldugu Katman: Application | Service | Security

use std::{collections::HashMap, error::Error, io};

pub(super) const OPTIONS: [&str; 3] = ["resume-install", "install-bundle", "install-trust-store"];

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// @dev-id TIZ-SHORTCUT-INSTALL-RECOVER-CLI-010
/// Never combine initial-install recovery with a scoped removal operation.
pub(super) fn requested(values: &HashMap<String, String>) -> Result<bool, io::Error> {
    if !OPTIONS.iter().any(|key| values.contains_key(*key)) {
        return Ok(false);
    }
    if values.get(OPTIONS[0]).map(String::as_str) != Some("YES")
        || [OPTIONS[1], OPTIONS[2], "receipt-folder", "operation-id"]
            .iter()
            .any(|key| {
                !values
                    .get(*key)
                    .is_some_and(|value| !value.trim().is_empty())
            })
    {
        return Err(invalid(
            "Install recovery requires --resume-install YES, --install-bundle, --install-trust-store, --receipt-folder and --operation-id.",
        ));
    }
    if super::scoped_removal::SOURCE_OPTIONS[..4]
        .iter()
        .any(|key| values.contains_key(*key))
        || values.contains_key(super::scoped_removal::RESUME_OPTION)
        || values.contains_key(super::scoped_removal::COMPLETE_OPTION)
    {
        return Err(invalid(
            "Install and scoped removal recovery options cannot be combined.",
        ));
    }
    Ok(true)
}

#[cfg(windows)]
pub(super) async fn run(values: &HashMap<String, String>) -> Result<(), Box<dyn Error>> {
    use std::path::Path;

    use turkuaz_installer_deployment_activation::{
        DeploymentActivationOptions, VersionedDeploymentStore,
    };
    use turkuaz_installer_domain::package_id::PackageId;
    use turkuaz_installer_install_state_store::{
        JsonInstallStateRepository, JsonInstallStateRepositoryOptions,
    };
    use turkuaz_installer_install_workflow::{InstallWorkflow, InstallWorkflowOptions};
    use turkuaz_installer_operation_journal::{
        JsonOperationJournalRepository, JsonOperationJournalRepositoryOptions,
    };
    use turkuaz_installer_operation_lock::FileOperationLockOptions;
    use turkuaz_installer_package_engine::{PackageExtractionLimits, pin_shortcut_folder};

    use super::{absolute_path, required, verified_bundle};

    let package = PackageId::parse(required(values, "package-id")?)?;
    let target = absolute_path(Path::new(required(values, "target")?.trim()))?;
    let data_root = absolute_path(Path::new(required(values, "data-root")?))?;
    let receipt_path = absolute_path(Path::new(required(values, "receipt-folder")?))?;
    let journal = JsonOperationJournalRepository::new(JsonOperationJournalRepositoryOptions::new(
        data_root.join("journal"),
    )?);
    // Routing hint only. The service validates all evidence and the UUID
    // again while holding the package lock, before any state commit.
    let entry = journal
        .get(&package)
        .await?
        .ok_or_else(|| invalid("Install recovery journal is missing."))?;
    if entry.operation_id.to_string() != required(values, "operation-id")?
        || entry.target_path != target.to_string_lossy().as_ref()
        || !entry
            .shortcut_plan
            .as_ref()
            .is_some_and(|plan| !plan.pending())
    {
        return Err(invalid("Install recovery checkpoint identity mismatch.").into());
    }
    let prefix = entry
        .shortcut_plan
        .as_ref()
        .is_some_and(|plan| plan.receipt_sha256().is_none());
    #[cfg(not(feature = "setup-authoring-gui"))]
    if prefix {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Shortcut prefix recovery requires the Windows shell adapter.",
        )
        .into());
    }
    let bundle = verified_bundle::load(
        absolute_path(Path::new(required(values, OPTIONS[1])?))?,
        &absolute_path(Path::new(required(values, OPTIONS[2])?))?,
        &data_root,
        &package,
        None,
    )
    .await?;
    let source = bundle.shortcut_source()?;
    let receipt_folder = pin_shortcut_folder(&receipt_path)?;
    let workflow = InstallWorkflow::new(InstallWorkflowOptions::new(
        FileOperationLockOptions::new(data_root.join("locks"))?,
        Some(journal),
        JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
            data_root.join("state"),
        )?),
        VersionedDeploymentStore::new(DeploymentActivationOptions::new(
            target.join(".turkuaz-installer"),
        )?),
        data_root.join("staging"),
    )?);
    #[cfg(feature = "setup-authoring-gui")]
    if prefix {
        workflow
            .recover_shortcut_install_prefix(
                bundle.artifact,
                &bundle.release,
                source,
                entry.operation_id,
                &target.to_string_lossy(),
                PackageExtractionLimits::default(),
                &receipt_folder,
                |action, item| {
                    super::windows_shortcuts::create_signed_link(item.target, item.folder, action)
                        .map_err(|error| {
                            turkuaz_installer_package_engine::ShortcutReceiptError::Io(
                                io::Error::other(error),
                            )
                        })
                },
            )
            .await?;
        println!(
            "Install recovery complete: operation={}",
            entry.operation_id
        );
        return Ok(());
    }
    workflow
        .recover_confirmed_shortcut_install(
            bundle.artifact,
            &bundle.release,
            source,
            entry.operation_id,
            &target.to_string_lossy(),
            PackageExtractionLimits::default(),
            &receipt_folder,
        )
        .await?;
    println!(
        "Install recovery complete: operation={}",
        entry.operation_id
    );
    Ok(())
}

#[cfg(not(windows))]
pub(super) async fn run(_values: &HashMap<String, String>) -> Result<(), Box<dyn Error>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Shortcut install recovery is supported only on Windows.",
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_install_recovery_requires_exclusive_complete_options() {
        let mut values = HashMap::new();
        assert!(!requested(&values).unwrap());
        values.insert(OPTIONS[0].to_owned(), "YES".to_owned());
        assert!(requested(&values).is_err());
        for key in [OPTIONS[1], OPTIONS[2], "receipt-folder", "operation-id"] {
            values.insert(key.to_owned(), "source".to_owned());
        }
        assert!(requested(&values).unwrap());
        for key in [
            "current-bundle",
            "previous-trust-store",
            "resume-scoped",
            "complete-scoped",
        ] {
            values.insert(key.to_owned(), "YES".to_owned());
            assert!(requested(&values).is_err());
            values.remove(key);
        }
        values.insert(OPTIONS[2].to_owned(), " ".to_owned());
        assert!(requested(&values).is_err());
    }
}
