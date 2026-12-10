// Dosya Yolu: REPO_ROOT/rust/crates/install-workflow/src/shortcut_completion.rs
// Amac: Signed kisayol journal sonucunu receipt ve release ile eslestirmek
// Modul - Rust Service
// Version: 0.1.4
// Aciklama: Salt okunur tamamlanma kaniti; mutation ve journal silme yetkisi vermez
// Bagimli Oldugu Katman: Service | Repo | Security

use turkuaz_installer_domain::{
    integrations::{WindowsShortcutIntegration, WindowsShortcutLocation},
    operation::{InstallerOperationPhase, InstallerOperationType},
    release::PackageRelease,
};
use turkuaz_installer_operation_journal::{
    JournalEntry, ShortcutCreationPlan, ShortcutPlanIdentity,
};
use turkuaz_installer_package_engine::{
    IntegrationTargetEvidence, ShortcutObservation, ShortcutReceipt, ShortcutReceiptError,
};

/// @dev-id TIZ-SHORTCUT-COMPLETION-010
/// Caller must hold the package lock and independently verify the signed
/// release, live user/root/folder identity and target/object observations.
/// This is only a consistency check; it does not clear a journal or grant
/// permission to create, overwrite or delete a Windows shortcut.
pub fn verify_initial_shortcut_completion(
    journal: &JournalEntry,
    release: &PackageRelease,
    expected_identity: &ShortcutPlanIdentity,
    receipt_bytes: &[u8],
    targets: &[IntegrationTargetEvidence],
) -> Result<ShortcutReceipt, ShortcutReceiptError> {
    if journal.operation != InstallerOperationType::Install
        || journal.phase != InstallerOperationPhase::ApplyingIntegrations
        || journal.operation_id.is_nil()
        || &journal.package_id != release.package_id()
        || journal.version.as_deref() != Some(release.version().to_string().as_str())
        || journal.target_path.trim().is_empty()
        || journal.retention_plan.is_some()
        || journal.pending_prerequisite_id.is_some()
        || journal.failure.is_some()
    {
        return Err(ShortcutReceiptError::Invalid(
            "shortcut journal identity mismatch",
        ));
    }
    let plan = journal
        .shortcut_plan
        .as_ref()
        .ok_or(ShortcutReceiptError::Invalid(
            "shortcut journal plan missing",
        ))?;
    verify_plan_receipt(plan, release, expected_identity, receipt_bytes, targets)
}

/// Verify the current user's actual shortcuts and keep their file and parent
/// directory handles alive. Caller still establishes signed release provenance,
/// user/root identity, target guards and the package lock. No mutation occurs.
#[cfg(windows)]
pub fn verify_initial_shortcut_live_completion(
    journal: &JournalEntry,
    release: &PackageRelease,
    expected_identity: &ShortcutPlanIdentity,
    receipt_bytes: &[u8],
    targets: &[IntegrationTargetEvidence],
) -> Result<
    (
        ShortcutReceipt,
        Vec<turkuaz_installer_package_engine::PinnedShortcutObservation>,
    ),
    ShortcutReceiptError,
> {
    let receipt = verify_initial_shortcut_completion(
        journal,
        release,
        expected_identity,
        receipt_bytes,
        targets,
    )?;
    let plan = journal
        .shortcut_plan
        .as_ref()
        .ok_or(ShortcutReceiptError::Invalid(
            "shortcut journal plan missing",
        ))?;
    let pins = verify_live_objects(
        plan,
        &receipt,
        turkuaz_installer_package_engine::pin_current_user_shortcut,
    )?;
    Ok((receipt, pins))
}

#[cfg(windows)]
fn verify_live_objects(
    plan: &ShortcutCreationPlan,
    receipt: &ShortcutReceipt,
    mut pin: impl FnMut(
        &WindowsShortcutIntegration,
    ) -> Result<
        Option<turkuaz_installer_package_engine::PinnedShortcutObservation>,
        turkuaz_installer_package_engine::PackageEngineError,
    >,
) -> Result<Vec<turkuaz_installer_package_engine::PinnedShortcutObservation>, ShortcutReceiptError>
{
    use turkuaz_installer_package_engine::ShortcutStatus;

    if !plan.is_complete() {
        return Err(ShortcutReceiptError::Invalid("shortcut plan incomplete"));
    }
    let mut pins = Vec::with_capacity(plan.actions().len());
    for (intent, outcome) in plan.actions().iter().zip(plan.outcomes()) {
        let action = intent_action(intent)?;
        let observed = pin(&action)
            .map_err(|error| ShortcutReceiptError::Io(std::io::Error::other(error)))?
            .ok_or(ShortcutReceiptError::Invalid("shortcut object missing"))?;
        if observed.folder_object_id() != intent.folder_object_id
            || observed.object_id() != outcome.object_id
            || observed.observation().sha256 != outcome.sha256
            || observed.observation().size_bytes != outcome.size_bytes
            || observed.classify(receipt.entry(action.id())) != ShortcutStatus::RecordedObjectMatch
        {
            return Err(ShortcutReceiptError::Invalid(
                "live shortcut evidence mismatch",
            ));
        }
        pins.push(observed);
    }
    Ok(pins)
}

fn intent_action(
    intent: &turkuaz_installer_operation_journal::ShortcutIntent,
) -> Result<WindowsShortcutIntegration, ShortcutReceiptError> {
    let location = if intent.desktop {
        WindowsShortcutLocation::Desktop
    } else {
        WindowsShortcutLocation::StartMenu
    };
    WindowsShortcutIntegration::new(
        &intent.action_id,
        &intent.name,
        location,
        &intent.executable_relative_path,
    )
    .map_err(|_| ShortcutReceiptError::Invalid("invalid shortcut action"))
}

fn verify_plan_receipt(
    plan: &ShortcutCreationPlan,
    release: &PackageRelease,
    expected_identity: &ShortcutPlanIdentity,
    receipt_bytes: &[u8],
    targets: &[IntegrationTargetEvidence],
) -> Result<ShortcutReceipt, ShortcutReceiptError> {
    plan.verify_completion_identity(expected_identity)
        .map_err(|_| ShortcutReceiptError::Invalid("shortcut plan incomplete or changed"))?;
    plan.verify_receipt_bytes(receipt_bytes)
        .map_err(|_| ShortcutReceiptError::Invalid("shortcut receipt checkpoint mismatch"))?;
    let policy = release.install().windows_integration();
    if expected_identity.artifact_sha256 != release.artifact().digest().as_str()
        || !policy.protocols().is_empty()
        || plan.actions().len() != policy.shortcuts().len()
    {
        return Err(ShortcutReceiptError::Invalid(
            "shortcut release policy mismatch",
        ));
    }
    let receipt = ShortcutReceipt::decode(
        receipt_bytes,
        release.package_id(),
        release.version(),
        release.artifact().digest(),
        policy,
    )?;
    receipt.verify_target_evidence(targets)?;
    for (intent, outcome) in plan.actions().iter().zip(plan.outcomes()) {
        let action = intent_action(intent)?;
        receipt.verify_confirmed_outcome(
            &action,
            &intent.target_sha256,
            &outcome.object_id,
            &ShortcutObservation {
                size_bytes: outcome.size_bytes,
                sha256: outcome.sha256.clone(),
            },
        )?;
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use turkuaz_installer_domain::{
        artifact_digest::ArtifactDigest,
        artifacts::ArtifactDescriptor,
        integrations::WindowsIntegrationPolicy,
        package_id::PackageId,
        package_policy::{PackageInstallMode, PackageRollbackPolicy},
        release::PackageInstallPolicy,
        release_channel::ReleaseChannel,
        semantic_version::SemanticVersion,
    };
    use turkuaz_installer_operation_journal::{ShortcutIntent, ShortcutOutcome};
    use turkuaz_installer_package_engine::RecordedShortcut;

    fn object_id(value: &str) -> String {
        format!("{}:{}", "1".repeat(16), value.repeat(32))
    }

    #[cfg(windows)]
    #[test]
    fn live_completion_holds_exact_folder_and_link_identity() {
        use std::fs;
        use turkuaz_installer_package_engine::pin_shortcut_observation;

        let root =
            std::env::temp_dir().join(format!("shortcut-completion-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "app.exe",
        )
        .unwrap();
        let path = root.join("Turkuaz.lnk");
        fs::write(&path, b"fixture link").unwrap();
        let pin = pin_shortcut_observation(&root, &action).unwrap().unwrap();
        let digest = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        let target = ArtifactDigest::parse_sha256(&"e".repeat(64)).unwrap();
        let folder_id = pin.folder_object_id().to_owned();
        let identity = ShortcutPlanIdentity {
            artifact_sha256: digest.to_string(),
            manifest_sha256: "b".repeat(64),
            trust_policy_sha256: "c".repeat(64),
            user_sid_sha256: "d".repeat(64),
            publication_root_id: object_id("1"),
        };
        let mut plan = ShortcutCreationPlan::new(
            identity,
            vec![ShortcutIntent {
                action_id: action.id().to_owned(),
                name: action.name().to_owned(),
                desktop: true,
                executable_relative_path: action.executable_relative_path().to_owned(),
                target_sha256: target.to_string(),
                folder_object_id: folder_id,
            }],
        )
        .unwrap();
        plan.begin_next().unwrap();
        plan.confirm_next(ShortcutOutcome {
            object_id: pin.object_id().to_owned(),
            sha256: pin.observation().sha256.clone(),
            size_bytes: pin.observation().size_bytes,
        })
        .unwrap();
        let receipt = ShortcutReceipt::new(
            &PackageId::parse("qa.shortcuts").unwrap(),
            &SemanticVersion::parse("1.0.0").unwrap(),
            &digest,
            &WindowsIntegrationPolicy::new(vec![action.clone()], vec![]).unwrap(),
            vec![pin.record(&action, &target).unwrap()],
        )
        .unwrap();
        drop(pin);

        let observe = |action: &WindowsShortcutIntegration| pin_shortcut_observation(&root, action);
        let pins = verify_live_objects(&plan, &receipt, observe).unwrap();
        assert!(fs::write(&path, b"changed").is_err());
        drop(pins);
        let moved = root.join("original.lnk");
        fs::rename(&path, &moved).unwrap();
        fs::copy(&moved, &path).unwrap();
        assert!(verify_live_objects(&plan, &receipt, observe).is_err());
        fs::remove_file(&path).unwrap();
        assert!(verify_live_objects(&plan, &receipt, observe).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn completed_plan_requires_exact_receipt_and_independent_identity() {
        let digest = ArtifactDigest::parse_sha256(&"a".repeat(64)).unwrap();
        let target = ArtifactDigest::parse_sha256(&"e".repeat(64)).unwrap();
        let identity = ShortcutPlanIdentity {
            artifact_sha256: digest.to_string(),
            manifest_sha256: "b".repeat(64),
            trust_policy_sha256: "c".repeat(64),
            user_sid_sha256: "d".repeat(64),
            publication_root_id: object_id("1"),
        };
        let action = WindowsShortcutIntegration::new(
            "launch",
            "Turkuaz",
            WindowsShortcutLocation::Desktop,
            "app.exe",
        )
        .unwrap();
        let policy = WindowsIntegrationPolicy::new(vec![action.clone()], vec![]).unwrap();
        let package = PackageId::parse("qa.shortcuts").unwrap();
        let version = SemanticVersion::parse("1.0.0").unwrap();
        let release = PackageRelease::new(
            package.clone(),
            version.clone(),
            ReleaseChannel::Stable,
            ArtifactDescriptor::new("https://example.invalid/app.tzpkg", digest.clone(), 1, None)
                .unwrap(),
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
        let mut plan = ShortcutCreationPlan::new(
            identity.clone(),
            vec![ShortcutIntent {
                action_id: action.id().to_owned(),
                name: action.name().to_owned(),
                desktop: true,
                executable_relative_path: action.executable_relative_path().to_owned(),
                target_sha256: target.to_string(),
                folder_object_id: object_id("2"),
            }],
        )
        .unwrap();
        let link = ShortcutObservation {
            size_bytes: 100,
            sha256: "f".repeat(64),
        };
        let outcome = ShortcutOutcome {
            object_id: object_id("3"),
            sha256: link.sha256.clone(),
            size_bytes: link.size_bytes,
        };
        let entry = RecordedShortcut::new(&action, &target, &link).unwrap();
        let legacy = ShortcutReceipt::new(&package, &version, &digest, &policy, vec![entry])
            .unwrap()
            .encode()
            .unwrap();
        let with_object = String::from_utf8(legacy.clone()).unwrap().replace(
            "\"LinkSizeBytes\":100",
            &format!(
                "\"LinkSizeBytes\":100,\"WindowsObjectId\":\"{}\"",
                outcome.object_id
            ),
        );
        let targets = [IntegrationTargetEvidence {
            relative_path: "app.exe".to_owned(),
            size_bytes: 42,
            sha256: target.to_string(),
        }];
        let verify =
            |plan: &ShortcutCreationPlan, identity: &ShortcutPlanIdentity, bytes: &[u8]| {
                verify_plan_receipt(plan, &release, identity, bytes, &targets)
            };
        assert!(verify(&plan, &identity, with_object.as_bytes()).is_err());
        plan.begin_next().unwrap();
        assert!(verify(&plan, &identity, with_object.as_bytes()).is_err());
        plan.confirm_next(outcome).unwrap();
        assert!(verify(&plan, &identity, with_object.as_bytes()).is_ok());
        plan.confirm_receipt(with_object.as_bytes()).unwrap();
        assert!(verify(&plan, &identity, with_object.as_bytes()).is_ok());
        let equivalent_json = format!(" {with_object}");
        assert!(verify(&plan, &identity, equivalent_json.as_bytes()).is_err());
        assert!(verify(&plan, &identity, &legacy).is_err());
        let replaced = with_object.replace(&object_id("3"), &object_id("4"));
        assert!(verify(&plan, &identity, replaced.as_bytes()).is_err());
        let changed_bytes = with_object.replace(&"f".repeat(64), &"9".repeat(64));
        assert!(verify(&plan, &identity, changed_bytes.as_bytes()).is_err());
        let mut other_identity = identity.clone();
        other_identity.user_sid_sha256 = "9".repeat(64);
        assert!(verify(&plan, &other_identity, with_object.as_bytes()).is_err());
        assert!(
            verify_plan_receipt(&plan, &release, &identity, with_object.as_bytes(), &[]).is_err()
        );
    }
}
