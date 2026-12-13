// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/scoped_removal.rs
// Amac: Iki bagimsiz imzali kaynagi kanonik uninstall preflight'ina baglamak
// Modul - Rust Application
// Version: 0.1.0
// Aciklama: Tam kaynak grubu, surum sirasi ve salt okunur removal plan dogrulamasi
// Bagimli Oldugu Katman: Application | Security | Service

use std::{collections::HashMap, error::Error, io};

pub(super) const SOURCE_OPTIONS: [&str; 5] = [
    "current-bundle",
    "current-trust-store",
    "previous-bundle",
    "previous-trust-store",
    "receipt-folder",
];
pub(super) const PREVIEW_OPTION: &str = "preview-scoped";

/// @dev-id TIZ-SCOPED-CLI-010
/// Partial or unexpected scoped options must never fall through to legacy uninstall.
pub(super) fn preview_requested(values: &HashMap<String, String>) -> Result<bool, io::Error> {
    let any_source = SOURCE_OPTIONS.iter().any(|key| values.contains_key(*key));
    let preview = values.get(PREVIEW_OPTION).map(String::as_str);
    if !any_source && preview.is_none() {
        return Ok(false);
    }
    if preview != Some("YES")
        || SOURCE_OPTIONS
            .iter()
            .any(|key| !values.get(*key).is_some_and(|value| !value.trim().is_empty()))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Scoped preview requires --preview-scoped YES and all five source options.",
        ));
    }
    Ok(true)
}

#[cfg(windows)]
pub(super) async fn preview(values: &HashMap<String, String>) -> Result<(), Box<dyn Error>> {
    use std::path::Path;

    use turkuaz_installer_deployment_activation::{
        DeploymentActivationOptions, VersionedDeploymentStore,
    };
    use turkuaz_installer_domain::package_id::PackageId;
    use turkuaz_installer_install_state_store::{
        JsonInstallStateRepository, JsonInstallStateRepositoryOptions,
    };
    use turkuaz_installer_install_workflow::{
        InstallWorkflow, InstallWorkflowOptions, UpdatedShortcutRemovalRequest,
    };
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
    let current = verified_bundle::load(
        absolute_path(Path::new(required(values, "current-bundle")?))?,
        &absolute_path(Path::new(required(values, "current-trust-store")?))?,
        &data_root,
        &package,
        None,
    )
    .await?;
    let previous = verified_bundle::load(
        absolute_path(Path::new(required(values, "previous-bundle")?))?,
        &absolute_path(Path::new(required(values, "previous-trust-store")?))?,
        &data_root,
        &package,
        None,
    )
    .await?;
    if previous
        .release
        .version()
        .compare_precedence(current.release.version())
        .is_ge()
        || previous.release.channel() != current.release.channel()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Scoped release pair requires an older previous version in the same channel.",
        )
        .into());
    }
    let current_source = current.shortcut_source()?;
    let previous_source = previous.shortcut_source()?;
    let receipt_folder = pin_shortcut_folder(&receipt_path)?;
    let workflow = InstallWorkflow::new(InstallWorkflowOptions::new(
        FileOperationLockOptions::new(data_root.join("locks"))?,
        Some(JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(data_root.join("journal"))?,
        )),
        JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
            data_root.join("state"),
        )?),
        VersionedDeploymentStore::new(DeploymentActivationOptions::new(
            target.join(".turkuaz-installer"),
        )?),
        data_root.join("staging"),
    )?);
    let target_path = target.to_string_lossy();
    let plan = workflow
        .preflight_updated_shortcut_removal_candidate(UpdatedShortcutRemovalRequest {
            current_release: &current.release,
            previous_release: &previous.release,
            current_artifact: current.artifact,
            previous_artifact: previous.artifact,
            current_source,
            previous_source,
            target_path: &target_path,
            limits: PackageExtractionLimits::default(),
            receipt_folder: &receipt_folder,
        })
        .await?;
    println!(
        "Scoped removal preview: current={} previous={} shortcuts={}",
        current.release.version(),
        previous.release.version(),
        plan.items().len()
    );
    println!("Preview only; no removal journal or deletion was created.");
    Ok(())
}

#[cfg(not(windows))]
pub(super) async fn preview(_values: &HashMap<String, String>) -> Result<(), Box<dyn Error>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Scoped shortcut removal preview is supported only on Windows.",
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_preview_options_never_fall_back_to_legacy_uninstall() {
        let mut values = HashMap::new();
        assert!(!preview_requested(&values).unwrap());
        values.insert(SOURCE_OPTIONS[0].to_owned(), "source".to_owned());
        assert!(preview_requested(&values).is_err());
        values.insert(PREVIEW_OPTION.to_owned(), "YES".to_owned());
        assert!(preview_requested(&values).is_err());
        for key in SOURCE_OPTIONS {
            values.insert(key.to_owned(), "source".to_owned());
        }
        assert!(preview_requested(&values).unwrap());
        values.insert(SOURCE_OPTIONS[4].to_owned(), " ".to_owned());
        assert!(preview_requested(&values).is_err());
        values.insert(SOURCE_OPTIONS[4].to_owned(), "source".to_owned());
        values.insert(PREVIEW_OPTION.to_owned(), "NO".to_owned());
        assert!(preview_requested(&values).is_err());
    }
}
