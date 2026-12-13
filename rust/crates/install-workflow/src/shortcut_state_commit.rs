// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_state_commit.rs
// Amac: Tamamlanmis ilk signed kisayol kurulumunun state ve journal gecisini yapmak
// Modul - Rust Windows Service
// Version: 0.1.6
// Aciklama: Package lock, aktif root, kullanici, EXE ve receipt kaniti
// Bagimli Oldugu Katman: Service | Repo | Security

use std::{
    fs, io,
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
};

use turkuaz_installer_artifact_validation::VerifiedArtifact;
use turkuaz_installer_deployment_activation::ActiveDeployment;
use turkuaz_installer_domain::{
    artifact_digest::ArtifactDigest,
    integrations::WindowsShortcutIntegration,
    release::PackageRelease,
    state::{InstalledPackageState, InstalledShortcutEvidence},
};
use turkuaz_installer_operation_context::{InstallerOperationContext, RequiredJournalError};
use turkuaz_installer_operation_journal::ShortcutPlanIdentity;
use turkuaz_installer_operation_lock::acquire_package_lock;
use turkuaz_installer_package_engine::{
    PackageExtractionLimits, PinnedIntegrationTarget, PinnedShortcutFolder,
    PinnedShortcutObservation, ShortcutReceiptError, current_user_sid_sha256,
    inspect_integration_targets, pin_published_integration_target, pin_shortcut_folder,
    stage_full_package,
};
use uuid::Uuid;

use crate::{
    InstallWorkflow, InstallWorkflowError, VerifiedShortcutSource,
    shortcut_completion::verify_initial_shortcut_live_completion,
    shortcut_publication::{PreparedShortcut, resume_current_user_initial_shortcuts},
};

type RecoveryPublisher<'a> = dyn FnMut(
        &WindowsShortcutIntegration,
        &PreparedShortcut<'_>,
    ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>
    + 'a;

const MAX_RECEIPT_BYTES: u64 = 128 * 1024;
const FILE_SHARE_READ: u32 = 1;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

fn invalid(message: &'static str) -> InstallWorkflowError {
    InstallWorkflowError::Io(io::Error::new(io::ErrorKind::InvalidData, message))
}

fn evidence_error(error: ShortcutReceiptError) -> InstallWorkflowError {
    InstallWorkflowError::Io(io::Error::other(error))
}

impl InstallWorkflow {
    /// @dev-id TIZ-SHORTCUT-STATE-COMMIT-010
    /// Dedicated first-install finalization, not generic recovery. The caller
    /// independently establishes signed manifest/trust provenance and target
    /// guards from the verified payload, plus the private receipt directory.
    /// Never infer those values from the journal or receipt. No link mutation,
    /// automatic replay or incomplete transaction cleanup is performed.
    pub async fn finish_confirmed_shortcut_install(
        &self,
        release: &PackageRelease,
        identity: &ShortcutPlanIdentity,
        target_path: &str,
        targets: &[PinnedIntegrationTarget],
        receipt_folder: &PinnedShortcutFolder,
    ) -> Result<ActiveDeployment, InstallWorkflowError> {
        let _lease = acquire_package_lock(&self.options.lock, release.package_id())
            .map_err(InstallWorkflowError::Lock)?;
        self.finish_confirmed_shortcut_install_locked(
            release,
            identity,
            target_path,
            targets,
            receipt_folder,
        )
        .await
    }

    /// @dev-id TIZ-SHORTCUT-STATE-RECOVERY-010
    /// Reconstruct terminal install evidence from a verified artifact and
    /// independent source digests. Never republish links or resume a partial
    /// plan. The explicit operation ID is checked under the package lock.
    pub async fn recover_confirmed_shortcut_install(
        &self,
        artifact: VerifiedArtifact,
        release: &PackageRelease,
        source: VerifiedShortcutSource,
        operation_id: Uuid,
        target_path: &str,
        limits: PackageExtractionLimits,
        receipt_folder: &PinnedShortcutFolder,
    ) -> Result<ActiveDeployment, InstallWorkflowError> {
        self.recover_shortcut_install_inner(
            artifact,
            release,
            source,
            operation_id,
            target_path,
            limits,
            receipt_folder,
            None,
        )
        .await
    }

    /// @dev-id TIZ-SHORTCUT-PREFIX-RECOVERY-010
    /// Resume a confirmed prefix without adopting any pending object.
    /// An installed state or removal anchor blocks prefix publication.
    pub async fn recover_shortcut_install_prefix(
        &self,
        artifact: VerifiedArtifact,
        release: &PackageRelease,
        source: VerifiedShortcutSource,
        operation_id: Uuid,
        target_path: &str,
        limits: PackageExtractionLimits,
        receipt_folder: &PinnedShortcutFolder,
        mut publisher: impl FnMut(
            &WindowsShortcutIntegration,
            &PreparedShortcut<'_>,
        ) -> Result<PinnedShortcutObservation, ShortcutReceiptError>,
    ) -> Result<ActiveDeployment, InstallWorkflowError> {
        self.recover_shortcut_install_inner(
            artifact,
            release,
            source,
            operation_id,
            target_path,
            limits,
            receipt_folder,
            Some(&mut publisher),
        )
        .await
    }

    async fn recover_shortcut_install_inner(
        &self,
        artifact: VerifiedArtifact,
        release: &PackageRelease,
        source: VerifiedShortcutSource,
        operation_id: Uuid,
        target_path: &str,
        limits: PackageExtractionLimits,
        receipt_folder: &PinnedShortcutFolder,
        publisher: Option<&mut RecoveryPublisher<'_>>,
    ) -> Result<ActiveDeployment, InstallWorkflowError> {
        let package = release.package_id();
        let _lease = acquire_package_lock(&self.options.lock, package)
            .map_err(InstallWorkflowError::Lock)?;
        self.require_no_uninstall_quarantine(package)?;
        let journal = self
            .options
            .journal
            .as_ref()
            .ok_or(InstallWorkflowError::Journal(
                RequiredJournalError::MissingRepository,
            ))?;
        let entry = journal
            .get(package)
            .await
            .map_err(|error| InstallWorkflowError::Journal(RequiredJournalError::Storage(error)))?
            .ok_or_else(|| invalid("shortcut recovery journal missing"))?;
        let plan = entry
            .shortcut_plan
            .as_ref()
            .ok_or_else(|| invalid("shortcut recovery plan missing"))?;
        if operation_id.is_nil()
            || entry.operation_id != operation_id
            || entry.target_path != target_path
            || entry.version.as_deref() != Some(release.version().to_string().as_str())
            || plan.pending()
            || artifact.descriptor() != release.artifact()
            || (publisher.is_none() && (!plan.is_complete() || plan.receipt_sha256().is_none()))
            || (publisher.is_some() && plan.receipt_sha256().is_some())
        {
            return Err(invalid("shortcut recovery checkpoint identity mismatch"));
        }
        if self
            .options
            .state
            .get_shortcut_removal_anchor(package)
            .await
            .map_err(InstallWorkflowError::State)?
            .is_some()
            || (publisher.is_some()
                && self
                    .options
                    .state
                    .get(package)
                    .await
                    .map_err(InstallWorkflowError::State)?
                    .is_some())
        {
            return Err(invalid(
                "shortcut recovery conflicts with installed state or removal anchor",
            ));
        }
        let active = self
            .options
            .deployment
            .current(package)
            .map_err(InstallWorkflowError::Activation)?
            .ok_or(InstallWorkflowError::ActiveAndInstalledStateMismatch)?;
        if active.version() != release.version() || active.previous_version().is_some() {
            return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch);
        }
        fs::create_dir_all(&self.options.staging_root).map_err(InstallWorkflowError::Io)?;
        let workspace = self
            .options
            .staging_root
            .join(format!("shortcut-recover-{}", Uuid::new_v4()));
        fs::create_dir(&workspace).map_err(InstallWorkflowError::Io)?;
        let result = async {
            let stage = stage_full_package(artifact, release, workspace.join("package"), limits)
                .await
                .map_err(InstallWorkflowError::Package)?;
            let audit = self
                .options
                .deployment
                .pin_current_signed_publication(&stage, &active)
                .map_err(InstallWorkflowError::Activation)?;
            let evidence = inspect_integration_targets(&stage, release)
                .map_err(InstallWorkflowError::Package)?;
            let mut targets = Vec::with_capacity(evidence.len());
            for expected in &evidence {
                targets.push(
                    pin_published_integration_target(active.directory(), expected)
                        .map_err(InstallWorkflowError::Package)?,
                );
            }
            let identity = ShortcutPlanIdentity {
                artifact_sha256: release.artifact().digest().to_string(),
                manifest_sha256: source.manifest_sha256.to_string(),
                trust_policy_sha256: source.trust_policy_sha256.to_string(),
                user_sid_sha256: current_user_sid_sha256()
                    .map_err(InstallWorkflowError::Package)?,
                publication_root_id: audit
                    .windows_root_identity
                    .clone()
                    .ok_or_else(|| invalid("shortcut recovery root identity missing"))?,
            };
            // Clean the temporary extraction before any new publication.
            // Keep the active payload and target guards through retirement.
            fs::remove_dir_all(&workspace).map_err(InstallWorkflowError::Io)?;
            let _publication = if let Some(publish) = publisher {
                let mut context = InstallerOperationContext::resume_shortcut_creation_required(
                    package,
                    operation_id,
                    journal.clone(),
                )
                .await
                .map_err(InstallWorkflowError::Journal)?;
                if context.entry().shortcut_plan.as_ref() != Some(plan)
                    || context.entry().target_path != target_path
                {
                    return Err(invalid("shortcut recovery checkpoint changed"));
                }
                Some(
                    resume_current_user_initial_shortcuts(
                        &mut context,
                        release,
                        identity.clone(),
                        &targets,
                        receipt_folder,
                        publish,
                    )
                    .await
                    .map_err(evidence_error)?,
                )
            } else {
                plan.verify_completion_identity(&identity)
                    .map_err(|error| {
                        InstallWorkflowError::Journal(RequiredJournalError::Storage(error))
                    })?;
                None
            };
            let active = self
                .finish_confirmed_shortcut_install_locked(
                    release,
                    &identity,
                    target_path,
                    &targets,
                    receipt_folder,
                )
                .await?;
            drop(audit);
            Ok(active)
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_dir_all(&workspace);
        }
        result
    }

    /// Internal transaction continuation; the package lock is already held.
    pub(super) async fn finish_confirmed_shortcut_install_locked(
        &self,
        release: &PackageRelease,
        identity: &ShortcutPlanIdentity,
        target_path: &str,
        targets: &[PinnedIntegrationTarget],
        receipt_folder: &PinnedShortcutFolder,
    ) -> Result<ActiveDeployment, InstallWorkflowError> {
        let policy = release.install();
        if !policy.prerequisites().is_empty()
            || !policy.preserve_paths().is_empty()
            || !policy.windows_integration().protocols().is_empty()
            || policy.windows_integration().shortcuts().is_empty()
        {
            return Err(InstallWorkflowError::UnsupportedWindowsIntegrations);
        }
        let package = release.package_id();
        self.require_no_uninstall_quarantine(package)?;
        let journal = self
            .options
            .journal
            .as_ref()
            .ok_or(InstallWorkflowError::Journal(
                RequiredJournalError::MissingRepository,
            ))?;
        let entry = journal
            .get(package)
            .await
            .map_err(|error| InstallWorkflowError::Journal(RequiredJournalError::Storage(error)))?
            .ok_or_else(|| invalid("shortcut checkpoint missing"))?;
        if entry.target_path != target_path || target_path.trim().is_empty() {
            return Err(InstallWorkflowError::TargetPathChanged);
        }
        let plan = entry
            .shortcut_plan
            .as_ref()
            .ok_or_else(|| invalid("shortcut plan missing"))?;
        if !plan.is_complete() || plan.receipt_sha256().is_none() {
            return Err(invalid("shortcut receipt is not durably confirmed"));
        }
        let user = current_user_sid_sha256().map_err(InstallWorkflowError::Package)?;
        if user != identity.user_sid_sha256 {
            return Err(invalid("shortcut user identity changed"));
        }
        let active = self
            .options
            .deployment
            .current(package)
            .map_err(InstallWorkflowError::Activation)?
            .ok_or(InstallWorkflowError::ActiveAndInstalledStateMismatch)?;
        if active.version() != release.version() || active.previous_version().is_some() {
            return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch);
        }
        let root =
            pin_shortcut_folder(active.directory()).map_err(InstallWorkflowError::Package)?;
        if root.object_id() != identity.publication_root_id {
            return Err(invalid("shortcut active root identity changed"));
        }
        let mut evidence = Vec::with_capacity(targets.len());
        for target in targets {
            if target.root_object_id() != root.object_id() {
                return Err(invalid(
                    "shortcut target belongs to a different publication",
                ));
            }
            evidence.push(target.evidence().clone());
        }
        let path = receipt_folder
            .path()
            .join(format!("shortcut-{}.json", package.as_str()));
        let mut file = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(InstallWorkflowError::Io)?;
        let metadata = file.metadata().map_err(InstallWorkflowError::Io)?;
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || !(1..=MAX_RECEIPT_BYTES).contains(&metadata.len())
        {
            return Err(invalid("shortcut receipt object is invalid"));
        }
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        Read::by_ref(&mut file)
            .take(MAX_RECEIPT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(InstallWorkflowError::Io)?;
        if bytes.len() as u64 != metadata.len() {
            return Err(invalid("shortcut receipt size changed"));
        }
        let (_receipt, _links) =
            verify_initial_shortcut_live_completion(&entry, release, identity, &bytes, &evidence)
                .map_err(evidence_error)?;
        let receipt_digest = ArtifactDigest::parse_sha256(
            plan.receipt_sha256()
                .ok_or_else(|| invalid("shortcut receipt digest missing"))?,
        )
        .map_err(|_| invalid("shortcut receipt digest invalid"))?;
        let user_digest = ArtifactDigest::parse_sha256(&identity.user_sid_sha256)
            .map_err(|_| invalid("shortcut user digest invalid"))?;
        let expected = InstalledPackageState::new(
            package.clone(),
            release.version().clone(),
            release.channel(),
            target_path,
        )
        .with_shortcut_evidence(InstalledShortcutEvidence::new(
            receipt_digest,
            user_digest,
            release.artifact().digest().clone(),
        ));
        match self
            .options
            .state
            .get(package)
            .await
            .map_err(InstallWorkflowError::State)?
        {
            Some(current) if current == expected => {}
            Some(_) => return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch),
            None => self
                .options
                .state
                .save(&expected)
                .await
                .map_err(InstallWorkflowError::State)?,
        }
        let durable = self
            .options
            .state
            .get(package)
            .await
            .map_err(InstallWorkflowError::State)?;
        if durable.as_ref() != Some(&expected) {
            return Err(InstallWorkflowError::ActiveAndInstalledStateMismatch);
        }
        if current_user_sid_sha256().map_err(InstallWorkflowError::Package)?
            != identity.user_sid_sha256
        {
            return Err(invalid("shortcut user identity changed"));
        }
        journal
            .finish_shortcut_checkpoint(&entry, &bytes)
            .await
            .map_err(|error| {
                InstallWorkflowError::CommittedJournalCleanup(RequiredJournalError::Storage(error))
            })?;
        Ok(active)
    }
}
