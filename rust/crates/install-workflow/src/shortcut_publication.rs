// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_publication.rs
// Amac: Ilk signed kisayol olusturma islemini durable journal ile koordine etmek
// Modul - Rust Windows Service
// Version: 0.1.4
// Aciklama: Guard, intent, no-clobber adapter, outcome ve receipt akisi
// Bagimli Oldugu Katman: Service | Repo | Adapter | Security

use std::{fs, io, io::Read, os::windows::fs::OpenOptionsExt, path::PathBuf};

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
    PinnedShortcutObservation, ShortcutReceipt, ShortcutReceiptError, current_user_sid_sha256,
    pin_current_user_shortcut_folder, pin_shortcut_observation, publish_initial_shortcut_receipt,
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
    _receipt_file: fs::File,
}

fn invalid(message: &'static str) -> ShortcutReceiptError {
    ShortcutReceiptError::Invalid(message)
}

/// @dev-id TIZ-SHORTCUT-CURRENT-USER-010
/// Bind production preparation to the actual Windows user and Known Folders.
/// The existing package lock and verified release provenance remain required.
/// No alternative destination or automatic elevation is accepted.
pub async fn publish_current_user_initial_shortcuts(
    context: &mut InstallerOperationContext,
    release: &PackageRelease,
    identity: ShortcutPlanIdentity,
    targets: &[PinnedIntegrationTarget],
    receipt_folder: &PinnedShortcutFolder,
    publish: impl FnMut(
        &WindowsShortcutIntegration,
        &PreparedShortcut<'_>,
    ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
) -> Result<InitialShortcutPublication, ShortcutReceiptError> {
    publish_current_user_shortcuts(
        context,
        release,
        identity,
        targets,
        receipt_folder,
        false,
        publish,
    )
    .await
}

/// Reopen only the confirmed prefix in the actual current user's Known Folders.
pub(super) async fn resume_current_user_initial_shortcuts(
    context: &mut InstallerOperationContext,
    release: &PackageRelease,
    identity: ShortcutPlanIdentity,
    targets: &[PinnedIntegrationTarget],
    receipt_folder: &PinnedShortcutFolder,
    publish: impl FnMut(
        &WindowsShortcutIntegration,
        &PreparedShortcut<'_>,
    ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
) -> Result<InitialShortcutPublication, ShortcutReceiptError> {
    publish_current_user_shortcuts(
        context,
        release,
        identity,
        targets,
        receipt_folder,
        true,
        publish,
    )
    .await
}

async fn publish_current_user_shortcuts(
    context: &mut InstallerOperationContext,
    release: &PackageRelease,
    identity: ShortcutPlanIdentity,
    targets: &[PinnedIntegrationTarget],
    receipt_folder: &PinnedShortcutFolder,
    resume: bool,
    mut publish: impl FnMut(
        &WindowsShortcutIntegration,
        &PreparedShortcut<'_>,
    ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
) -> Result<InitialShortcutPublication, ShortcutReceiptError> {
    fn require_user(expected: &str) -> Result<(), ShortcutReceiptError> {
        let actual = current_user_sid_sha256()
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
        if actual != expected {
            return Err(invalid("shortcut publication user identity changed"));
        }
        Ok(())
    }

    require_user(&identity.user_sid_sha256)?;
    let mut folders = Vec::new();
    for action in release.install().windows_integration().shortcuts() {
        let folder = pin_current_user_shortcut_folder(action.location())
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
        folders.push(folder);
    }
    let mut prepared = Vec::new();
    for (action, folder) in release
        .install()
        .windows_integration()
        .shortcuts()
        .iter()
        .zip(&folders)
    {
        let mut matching = targets
            .iter()
            .filter(|target| target.evidence().relative_path == action.executable_relative_path());
        let target = matching
            .next()
            .ok_or(invalid("shortcut target guard missing"))?;
        if matching.next().is_some() {
            return Err(invalid("duplicate shortcut target guard"));
        }
        prepared.push(PreparedShortcut { target, folder });
    }
    let expected_user = identity.user_sid_sha256.clone();
    let result = publish_shortcuts(
        context,
        release,
        identity,
        &prepared,
        receipt_folder,
        resume,
        |action, item| {
            require_user(&expected_user)?;
            let current_folder = pin_current_user_shortcut_folder(action.location())
                .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
            if current_folder.object_id() != item.folder.object_id() {
                return Err(invalid("shortcut Known Folder changed"));
            }
            let observed = publish(action, item)?;
            require_user(&expected_user)?;
            Ok(observed)
        },
    )
    .await?;
    require_user(&expected_user)?;
    Ok(result)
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
    publish: impl FnMut(
        &WindowsShortcutIntegration,
        &PreparedShortcut<'_>,
    ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
) -> Result<InitialShortcutPublication, ShortcutReceiptError> {
    publish_shortcuts(
        context,
        release,
        identity,
        prepared,
        receipt_folder,
        false,
        publish,
    )
    .await
}

/// @dev-id TIZ-SHORTCUT-CREATION-PREFIX-010
/// Resume only an independently verified, non-pending creation checkpoint.
/// Caller holds the package lock and independently pins the signed payload,
/// effective user, Known Folders and private receipt directory.
/// Never adopt a replacement object or replay an ambiguous pending intent.
pub async fn resume_initial_shortcuts(
    context: &mut InstallerOperationContext,
    release: &PackageRelease,
    identity: ShortcutPlanIdentity,
    prepared: &[PreparedShortcut<'_>],
    receipt_folder: &PinnedShortcutFolder,
    publish: impl FnMut(
        &WindowsShortcutIntegration,
        &PreparedShortcut<'_>,
    ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
) -> Result<InitialShortcutPublication, ShortcutReceiptError> {
    publish_shortcuts(
        context,
        release,
        identity,
        prepared,
        receipt_folder,
        true,
        publish,
    )
    .await
}

async fn publish_shortcuts(
    context: &mut InstallerOperationContext,
    release: &PackageRelease,
    identity: ShortcutPlanIdentity,
    prepared: &[PreparedShortcut<'_>],
    receipt_folder: &PinnedShortcutFolder,
    resume: bool,
    mut publish: impl FnMut(
        &WindowsShortcutIntegration,
        &PreparedShortcut<'_>,
    ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
) -> Result<InitialShortcutPublication, ShortcutReceiptError> {
    let journal = context.entry();
    let install = release.install();
    let policy = install.windows_integration();
    let expected_phase = if resume {
        InstallerOperationPhase::ApplyingIntegrations
    } else {
        InstallerOperationPhase::Applying
    };
    if journal.operation != InstallerOperationType::Install
        || journal.phase != expected_phase
        || journal.shortcut_plan.is_some() != resume
        || journal.shortcut_removal_plan.is_some()
        || journal.shortcut_maintenance_plan.is_some()
        || journal.retention_plan.is_some()
        || journal.pending_prerequisite_id.is_some()
        || journal.failure.is_some()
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
    let mut plan = if let Some(existing) = &journal.shortcut_plan {
        existing
            .verify_resumable_identity(&identity, &actions)
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
        existing.clone()
    } else {
        ShortcutCreationPlan::new(identity.clone(), actions)
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?
    };
    // Preflight every destination before any new intent or publication.
    // Confirmed links must be the exact recorded objects and remain pinned.
    let confirmed = plan.outcomes().len();
    let mut links = Vec::with_capacity(prepared.len());
    let mut records = Vec::with_capacity(prepared.len());
    for (index, (action, item)) in policy.shortcuts().iter().zip(prepared).enumerate() {
        let observed = pin_shortcut_observation(item.folder.path(), action)
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
        match (plan.outcomes().get(index), observed) {
            (Some(outcome), Some(link))
                if link.folder_object_id() == item.folder.object_id()
                    && link.object_id() == outcome.object_id
                    && link.observation().sha256 == outcome.sha256
                    && link.observation().size_bytes == outcome.size_bytes =>
            {
                let digest = ArtifactDigest::parse_sha256(&item.target.evidence().sha256)
                    .map_err(|_| invalid("invalid shortcut target digest"))?;
                records.push(link.record(action, &digest)?);
                links.push(link);
            }
            (None, None) => {}
            (None, Some(_)) => return Err(invalid("shortcut destination already exists")),
            (Some(_), _) => return Err(invalid("confirmed shortcut object changed or missing")),
        }
    }
    if !resume {
        context
            .checkpoint_shortcuts_required(plan.clone())
            .await
            .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    }
    for (action, item) in policy.shortcuts().iter().zip(prepared).skip(confirmed) {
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
    let expected_bytes = receipt.encode()?;
    verify_initial_shortcut_completion(
        context.entry(),
        release,
        &identity,
        &expected_bytes,
        &targets,
    )?;
    let receipt_path =
        publish_initial_shortcut_receipt(receipt_folder.path(), release, &receipt, &targets)?;
    // Keep the exact read-back record stable while writing its checkpoint.
    const FILE_SHARE_READ: u32 = 1;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let mut receipt_file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&receipt_path)
        .map_err(ShortcutReceiptError::Io)?;
    use std::os::windows::fs::MetadataExt;
    let metadata = receipt_file.metadata().map_err(ShortcutReceiptError::Io)?;
    if !metadata.is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.len() != expected_bytes.len() as u64
    {
        return Err(invalid("published shortcut receipt is invalid"));
    }
    let mut actual_bytes = Vec::with_capacity(expected_bytes.len());
    Read::by_ref(&mut receipt_file)
        .take(expected_bytes.len() as u64 + 1)
        .read_to_end(&mut actual_bytes)
        .map_err(ShortcutReceiptError::Io)?;
    if actual_bytes != expected_bytes {
        return Err(invalid("published shortcut receipt changed"));
    }
    plan.confirm_receipt(&actual_bytes)
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    context
        .checkpoint_shortcuts_required(plan)
        .await
        .map_err(|error| ShortcutReceiptError::Io(io::Error::other(error)))?;
    Ok(InitialShortcutPublication {
        receipt,
        receipt_path,
        links,
        _receipt_file: receipt_file,
    })
}
