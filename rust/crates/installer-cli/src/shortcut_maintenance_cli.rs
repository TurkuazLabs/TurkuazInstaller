// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/shortcut_maintenance_cli.rs
// Amac: Signed shortcut maintenance preflight'i mevcut install-bundle komutuna baglamak
// Modul - Rust Application
// Version: 0.1.1
// Aciklama: Bagimsiz current/desired kaynaklar ve salt okunur update/repair kontrolu
// Bagimli Oldugu Katman: Application | Security | Service

use std::{collections::HashMap, error::Error, io};

const PREVIEW_OPTION: &str = "preview-shortcuts";
const SOURCE_OPTIONS: [&str; 3] = ["current-bundle", "current-trust-store", "receipt-folder"];

/// @dev-id TIZ-MAINTENANCE-CLI-010
/// A partial source group cannot silently select the ordinary install path.
pub(super) fn requested(values: &HashMap<String, String>) -> Result<bool, io::Error> {
    if !values.contains_key(PREVIEW_OPTION)
        && !SOURCE_OPTIONS.iter().any(|key| values.contains_key(*key))
    {
        return Ok(false);
    }
    if values.get(PREVIEW_OPTION).map(String::as_str) != Some("YES")
        || SOURCE_OPTIONS.iter().any(|key| {
            !values
                .get(*key)
                .is_some_and(|value| !value.trim().is_empty())
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Shortcut maintenance preview requires --preview-shortcuts YES and all three source options.",
        ));
    }
    if !matches!(
        values.get("operation").map(String::as_str),
        Some("update" | "repair")
    ) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Shortcut maintenance preview requires update or repair.",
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
        InstallWorkflow, InstallWorkflowOptions, ShortcutMaintenanceKind,
        ShortcutMaintenanceRequest,
    };
    use turkuaz_installer_operation_journal::{
        JsonOperationJournalRepository, JsonOperationJournalRepositoryOptions,
    };
    use turkuaz_installer_operation_lock::FileOperationLockOptions;
    use turkuaz_installer_package_engine::{PackageExtractionLimits, pin_shortcut_folder};

    use super::{absolute_path, required, verified_bundle};

    let kind = match required(values, "operation")? {
        "update" => ShortcutMaintenanceKind::Update,
        "repair" => ShortcutMaintenanceKind::Repair,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Shortcut maintenance preview requires update or repair.",
            )
            .into());
        }
    };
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
    let desired = verified_bundle::load(
        absolute_path(Path::new(required(values, "bundle")?))?,
        &absolute_path(Path::new(required(values, "trust-store")?))?,
        &data_root,
        &package,
        None,
    )
    .await?;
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
    let check = workflow
        .preflight_shortcut_maintenance_candidate(ShortcutMaintenanceRequest {
            kind,
            current_release: &current.release,
            desired_release: &desired.release,
            current_artifact: current.artifact,
            desired_artifact: desired.artifact,
            target_path: &target_path,
            limits: PackageExtractionLimits::default(),
            receipt_folder: &receipt_folder,
        })
        .await?;
    println!(
        "Shortcut maintenance preview: current={} desired={} owned={} missing={}",
        current.release.version(),
        desired.release.version(),
        check.owned_action_ids.len(),
        check.missing_action_ids.len()
    );
    println!("Preview only; no maintenance reservation or activation was created.");
    Ok(())
}

#[cfg(not(windows))]
pub(super) async fn preview(_values: &HashMap<String, String>) -> Result<(), Box<dyn Error>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Shortcut maintenance preview is supported only on Windows.",
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_shortcut_maintenance_options_do_not_select_ordinary_install() {
        let mut values = HashMap::new();
        assert!(!requested(&values).unwrap());
        values.insert(SOURCE_OPTIONS[0].to_owned(), "source".to_owned());
        assert!(requested(&values).is_err());
        values.insert(PREVIEW_OPTION.to_owned(), "YES".to_owned());
        for key in SOURCE_OPTIONS {
            values.insert(key.to_owned(), "source".to_owned());
        }
        assert!(requested(&values).is_err());
        values.insert("operation".to_owned(), "install".to_owned());
        assert!(requested(&values).is_err());
        values.insert("operation".to_owned(), "update".to_owned());
        assert!(requested(&values).unwrap());
        values.insert("operation".to_owned(), "repair".to_owned());
        assert!(requested(&values).unwrap());
        values.insert(PREVIEW_OPTION.to_owned(), "NO".to_owned());
        assert!(requested(&values).is_err());
    }
}
