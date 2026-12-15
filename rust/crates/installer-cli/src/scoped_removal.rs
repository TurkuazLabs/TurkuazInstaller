// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/scoped_removal.rs
// Amac: Iki bagimsiz imzali kaynagi kanonik uninstall preflight'ina baglamak
// Modul - Rust Application
// Version: 0.1.3
// Aciklama: Tam kaynak grubu, rezervasyon ve ilerleme kontrollu recovery dispatch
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
pub(super) const RESERVE_OPTION: &str = "reserve-scoped";
pub(super) const RESUME_OPTION: &str = "resume-scoped";
pub(super) const OPERATION_OPTION: &str = "operation-id";
pub(super) const COMPLETE_OPTION: &str = "complete-scoped";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Preview,
    Reserve,
    Resume,
    ResumeAll,
}

fn complete_sources(values: &HashMap<String, String>) -> bool {
    SOURCE_OPTIONS.iter().all(|key| {
        values
            .get(*key)
            .is_some_and(|value| !value.trim().is_empty())
    })
}

fn invalid_options(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub(super) fn uninstall_mode(values: &HashMap<String, String>) -> Result<Option<Mode>, io::Error> {
    if values.contains_key(RESERVE_OPTION) {
        if values.get(RESERVE_OPTION).map(String::as_str) != Some("YES")
            || values.get("confirm-uninstall").map(String::as_str) != Some("YES")
            || values.contains_key(PREVIEW_OPTION)
            || !complete_sources(values)
        {
            return Err(invalid_options(
                "Scoped reservation requires --reserve-scoped YES, --confirm-uninstall YES and all five source options.",
            ));
        }
        return Ok(Some(Mode::Reserve));
    }
    Ok(preview_requested(values)?.then_some(Mode::Preview))
}

pub(super) fn recover_mode(values: &HashMap<String, String>) -> Result<Option<Mode>, io::Error> {
    let any_source = SOURCE_OPTIONS.iter().any(|key| values.contains_key(*key));
    if !any_source
        && !values.contains_key(RESUME_OPTION)
        && !values.contains_key(OPERATION_OPTION)
        && !values.contains_key(COMPLETE_OPTION)
    {
        return Ok(None);
    }
    if values.get(RESUME_OPTION).map(String::as_str) != Some("YES")
        || !complete_sources(values)
        || !values
            .get(OPERATION_OPTION)
            .is_some_and(|value| !value.trim().is_empty())
    {
        return Err(invalid_options(
            "Scoped recovery requires --resume-scoped YES, --operation-id and all five source options.",
        ));
    }
    match values.get(COMPLETE_OPTION).map(String::as_str) {
        None => Ok(Some(Mode::Resume)),
        Some("YES") => Ok(Some(Mode::ResumeAll)),
        _ => Err(invalid_options(
            "Scoped completion requires --complete-scoped YES.",
        )),
    }
}

/// @dev-id TIZ-SCOPED-CLI-010
/// Partial or unexpected scoped options must never fall through to legacy uninstall.
pub(super) fn preview_requested(values: &HashMap<String, String>) -> Result<bool, io::Error> {
    let any_source = SOURCE_OPTIONS.iter().any(|key| values.contains_key(*key));
    let preview = values.get(PREVIEW_OPTION).map(String::as_str);
    if !any_source && preview.is_none() {
        return Ok(false);
    }
    if preview != Some("YES") || !complete_sources(values) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Scoped preview requires --preview-scoped YES and all five source options.",
        ));
    }
    Ok(true)
}

// A cleanup reservation is progress even when its confirmed count is zero.
#[cfg(windows)]
fn checkpoint_progress(
    plan: &turkuaz_installer_operation_journal::ShortcutRemovalPlan,
) -> (usize, usize, bool, usize) {
    (
        plan.confirmed_steps(),
        plan.scoped_payload_confirmed(),
        plan.scoped_cleanup_evidence().is_some(),
        plan.scoped_cleanup_confirmed(),
    )
}

#[cfg(windows)]
pub(super) async fn run(
    values: &HashMap<String, String>,
    mode: Mode,
) -> Result<(), Box<dyn Error>> {
    use std::path::Path;

    use turkuaz_installer_artifact_validation::verify_staged_artifact;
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
    let journal = JsonOperationJournalRepository::new(JsonOperationJournalRepositoryOptions::new(
        data_root.join("journal"),
    )?);
    // This unlocked read is a routing hint only. The service reacquires the
    // package lock and validates the exact operation before every mutation.
    let resume = matches!(mode, Mode::Resume | Mode::ResumeAll);
    let recovery = if resume {
        let expected = required(values, OPERATION_OPTION)?;
        let entry = journal
            .get(&package)
            .await?
            .ok_or_else(|| invalid_options("Reserved scoped removal journal is missing."))?;
        if entry.operation_id.to_string() != expected
            || entry.target_path != target.to_string_lossy().as_ref()
            || !entry
                .shortcut_removal_plan
                .as_ref()
                .is_some_and(|plan| plan.publication_scope().is_some())
        {
            return Err(invalid_options("Reserved scoped removal identity mismatch.").into());
        }
        let plan = entry
            .shortcut_removal_plan
            .as_ref()
            .ok_or_else(|| invalid_options("Scoped removal checkpoint missing."))?;
        Some((entry.operation_id, checkpoint_progress(plan)))
    } else {
        None
    };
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
    let target_path = target.to_string_lossy();
    // Keep both independently verified bundle extractions alive for this
    // invocation. The workflow consumes artifact tokens, so acquire fresh
    // tokens from the same staged files for each checkpoint.
    let request = async || {
        let current_artifact =
            verify_staged_artifact(current.artifact.path(), current.release.artifact()).await?;
        let previous_artifact =
            verify_staged_artifact(previous.artifact.path(), previous.release.artifact()).await?;
        Ok::<_, Box<dyn Error>>(UpdatedShortcutRemovalRequest {
            current_release: &current.release,
            previous_release: &previous.release,
            current_artifact,
            previous_artifact,
            current_source: current.shortcut_source()?,
            previous_source: previous.shortcut_source()?,
            target_path: &target_path,
            limits: PackageExtractionLimits::default(),
            receipt_folder: &receipt_folder,
        })
    };
    match mode {
        Mode::Preview => {
            let plan = workflow
                .preflight_updated_shortcut_removal_candidate(request().await?)
                .await?;
            println!(
                "Scoped removal preview: current={} previous={} shortcuts={}",
                current.release.version(),
                previous.release.version(),
                plan.items().len()
            );
            println!("Preview only; no removal journal or deletion was created.");
        }
        Mode::Reserve => {
            let entry = workflow
                .reserve_updated_shortcut_removal_candidate(request().await?)
                .await?;
            println!("Scoped removal reserved: operation={}", entry.operation_id);
            println!("No deletion performed; explicit scoped recovery is required.");
        }
        Mode::Resume | Mode::ResumeAll => {
            let (operation_id, mut progress) = recovery
                .ok_or_else(|| invalid_options("Reserved scoped removal identity missing."))?;
            loop {
                let entry = workflow
                    .advance_reserved_updated_shortcut_removal(request().await?, operation_id)
                    .await?;
                let plan = entry
                    .shortcut_removal_plan
                    .as_ref()
                    .ok_or_else(|| invalid_options("Scoped removal checkpoint missing."))?;
                // Terminal replay may retire the journal without changing
                // its already-complete plan. Only the service can do that.
                if plan.is_complete() {
                    println!("Scoped removal complete: operation={operation_id}");
                    break;
                }
                let next = checkpoint_progress(plan);
                if next <= progress {
                    return Err(io::Error::other(
                        "Scoped removal did not advance; recovery stopped.",
                    )
                    .into());
                }
                progress = next;
                println!(
                    "Scoped removal checkpoint: operation={operation_id}; steps={}/{}; payload={}; cleanup={}",
                    plan.confirmed_steps(),
                    plan.items().len() + 4,
                    plan.scoped_payload_confirmed(),
                    plan.scoped_cleanup_confirmed()
                );
                if mode == Mode::Resume {
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub(super) async fn run(
    _values: &HashMap<String, String>,
    _mode: Mode,
) -> Result<(), Box<dyn Error>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Scoped shortcut removal is supported only on Windows.",
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_reservation_and_recovery_require_explicit_complete_options() {
        let mut values = HashMap::new();
        assert_eq!(uninstall_mode(&values).unwrap(), None);
        assert_eq!(recover_mode(&values).unwrap(), None);
        values.insert(RESERVE_OPTION.to_owned(), "YES".to_owned());
        for key in SOURCE_OPTIONS {
            values.insert(key.to_owned(), "source".to_owned());
        }
        assert!(uninstall_mode(&values).is_err());
        values.insert("confirm-uninstall".to_owned(), "YES".to_owned());
        assert_eq!(uninstall_mode(&values).unwrap(), Some(Mode::Reserve));
        values.insert(PREVIEW_OPTION.to_owned(), "YES".to_owned());
        assert!(uninstall_mode(&values).is_err());
        values.remove(PREVIEW_OPTION);
        values.remove(RESERVE_OPTION);
        assert!(recover_mode(&values).is_err());
        values.insert(RESUME_OPTION.to_owned(), "YES".to_owned());
        assert!(recover_mode(&values).is_err());
        values.insert(OPERATION_OPTION.to_owned(), "operation".to_owned());
        assert_eq!(recover_mode(&values).unwrap(), Some(Mode::Resume));
        values.insert(COMPLETE_OPTION.to_owned(), "NO".to_owned());
        assert!(recover_mode(&values).is_err());
        values.insert(COMPLETE_OPTION.to_owned(), "YES".to_owned());
        assert_eq!(recover_mode(&values).unwrap(), Some(Mode::ResumeAll));
        values.remove(RESUME_OPTION);
        assert!(recover_mode(&values).is_err());
        values.insert(RESUME_OPTION.to_owned(), "YES".to_owned());
        values.remove(SOURCE_OPTIONS[0]);
        assert!(recover_mode(&values).is_err());
    }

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
