// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_publication.rs
// Amac: Ilk signed kisayol olusturma islemini durable journal ile koordine etmek
// Modul - Rust Windows Service
// Version: 0.1.0
// Aciklama: Guard, intent, no-clobber adapter, outcome ve receipt akisi
// Bagimli Oldugu Katman: Service | Repo | Adapter | Security

use std::{fs, io, path::PathBuf};

use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest,
    integrations::{WindowsShortcutIntegration, WindowsShortcutLocation},
    operation::{InstallerOperationPhase, InstallerOperationType},
    release::PackageRelease,
};
use turkuaz_installer_operation_context::InstallerOperationContext;
use turkuaz_installer_operation_journal::{
    ShortcutCreationPlan, ShortcutIntent, ShortcutOutcome, ShortcutPlanIdentity,
};
use turkuaz_installer_package_engine::{
    IntegrationTargetEvidence, PinnedIntegrationTarget, PinnedShortcutFolder,
    PinnedShortcutObservation, ShortcutReceipt, ShortcutReceiptError, pin_shortcut_observation,
    publish_initial_shortcut_receipt,
};

use crate::shortcut_completion::verify_initial_shortcut_completion;

pub struct PreparedShortcut<'a> {
    pub target: &'a PinnedIntegrationTarget,
    pub folder: &'a PinnedShortcutFolder,
}

pub struct InitialShortcutPublication {
    pub receipt: ShortcutReceipt,
    pub receipt_path: PathBuf,
    pub links: Vec<PinnedShortcutObservation>,
}

fn invalid(message: &'static str) -> ShortcutReceiptError {
    ShortcutReceiptError::Invalid(message)
}

/// @dev-id TIZ-SHORTCUT-PUBLICATION-010
/// Caller holds the package lock, establishes signed provenance, effective
/// user identity, current-user Known Folders and a private receipt directory.
/// The adapter must publish a new object without replacement and return a
/// pinned observation of that exact object, not claim an existing link.
/// A failed mutation or outcome write leaves the durable intent pending;
/// never retry or delete automatically. This service cannot clear the journal.
pub async fn publish_initial_shortcuts(
    context: &mut InstallerOperationContext,
    release: &PackageRelease,
    identity: ShortcutPlanIdentity,
    prepared: &[PreparedShortcut<'_>],
    receipt_folder: &PinnedShortcutFolder,
    mut publish: impl FnMut(
        &WindowsShortcutIntegration,
        &PreparedShortcut<'_>,
    ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
) -> Result<InitialShortcutPublication, ShortcutReceiptError> {
    let journal = context.entry();
    let install = release.install();
    let policy = install.windows_integration();
    if journal.operation != InstallerOperationType::Install
        || journal.phase != InstallerOperationPhase::Applying
        || journal.shortcut_plan.is_some()
        || &journal.package_id != release.package_id()
        || journal.version.as_deref() != Some(release.version().to_string().as_str())
        || identity.artifact_sha256 != release.artifact().digest().as_str()
        || !install.prerequisites().is_empty()
        || !install.preserve_paths().is_empty()
        || !policy.protocols().is_empty()
        || policy.shortcuts().is_empty()
        || prepared.len() != policy.shortcuts().len()
    {
        return Err(invalid("unsupported initial shortcut publication"));
    }
    let receipt_path = receipt_folder
        .path()
        .join(format!("shortcut-{}.json", release.package_id().as_str()));
    match fs::symlink_metadata(&receipt_path) {
        Ok(_) => return Err(invalid("shortcut receipt already exists")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(ShortcutReceiptError::Io(error)),
    }
    let mut actions = Vec::with_capacity(prepared.len());
    let mut targets: Vec<IntegrationTargetEvidence> = Vec::new();
    for (action, item) in policy.shortcuts().iter().zip(prepared) {
        let evidence = item.target.evidence();
        if evidence.relative_path != action.executable_relative_path()
            || item.target.root_object_id() != identity.publication_root_id
            || item.folder.object_id() == receipt_folder.object_id()
        {
            return Err(invalid("shortcut publication guard mismatch"));
        }
        if pin_shortcut_observation(item.folder.path(), action)
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?
            .is_some()
        {
            return Err(invalid("shortcut destination already exists"));
        }
        if let Some(previous) = targets
            .iter()
            .find(|target| target.relative_path == evidence.relative_path)
        {
            if previous != evidence {
                return Err(invalid("inconsistent shortcut target evidence"));
            }
        } else {
            targets.push(evidence.clone());
        }
        actions.push(ShortcutIntent {
            action_id: action.id().to_owned(),
            name: action.name().to_owned(),
            desktop: action.location() == WindowsShortcutLocation::Desktop,
            executable_relative_path: action.executable_relative_path().to_owned(),
            target_sha256: evidence.sha256.clone(),
            folder_object_id: item.folder.object_id().to_owned(),
        });
    }
    let mut plan = ShortcutCreationPlan::new(identity.clone(), actions)
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    context
        .checkpoint_shortcuts_required(plan.clone())
        .await
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;

    let mut links = Vec::with_capacity(prepared.len());
    let mut records = Vec::with_capacity(prepared.len());
    for (action, item) in policy.shortcuts().iter().zip(prepared) {
        plan.begin_next()
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
        context
            .checkpoint_shortcuts_required(plan.clone())
            .await
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;

        let link = publish(action, item)?;
        if link.folder_object_id() != item.folder.object_id() {
            return Err(invalid("published shortcut folder changed"));
        }
        let target_digest = ArtifactDigest::parse_sha256(&item.target.evidence().sha256)
            .map_err(|_| invalid("invalid shortcut target digest"))?;
        let record = link.record(action, &target_digest)?;
        plan.confirm_next(ShortcutOutcome {
            object_id: link.object_id().to_owned(),
            sha256: link.observation().sha256.clone(),
            size_bytes: link.observation().size_bytes,
        })
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
        context
            .checkpoint_shortcuts_required(plan.clone())
            .await
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
        records.push(record);
        links.push(link);
    }
    let receipt = ShortcutReceipt::new(
        release.package_id(),
        release.version(),
        release.artifact().digest(),
        policy,
        records,
    )?;
    verify_initial_shortcut_completion(
        context.entry(),
        release,
        &identity,
        &receipt.encode()?,
        &targets,
    )?;
    let receipt_path =
        publish_initial_shortcut_receipt(receipt_folder.path(), release, &receipt, &targets)?;
    Ok(InitialShortcutPublication {
        receipt,
        receipt_path,
        links,
    })
}
