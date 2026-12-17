#![cfg_attr(
    all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")),
    windows_subsystem = "windows"
)]

// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/main.rs
// Amac: Imzali Turkuaz release metadata alarak dogrulanmis full paketi kurmak veya ileri surume guncellemek
// Modul - Rust Binary
// Version: 0.2.60
// Aciklama: HTTPS release intake, package build, install/update/repair/rollback, dogrulama ve kurulu uygulamayi baslatma CLI'sidir; setup acilisinda etkileşimli kurulum akisi sunar
// Bagimli Oldugu Katman: Application | Tool

use std::{
    collections::HashMap,
    error::Error,
    io,
    io::{BufRead, Read},
    path::{Path, PathBuf},
    process,
};

use reqwest::{Client, redirect::Policy};
use sha2::{Digest, Sha256};
use turkuaz_installer_artifact_transfer::DefaultArtifactDownloader;
use turkuaz_installer_artifact_validation::{download_and_verify, verify_staged_artifact};
use turkuaz_installer_deployment_activation::{
    DeploymentActivationOptions, VersionedDeploymentStore,
};
use turkuaz_installer_domain::{
    operation::{InstallerOperationPhase, InstallerOperationType},
    package_id::PackageId,
    semantic_version::SemanticVersion,
};
use turkuaz_installer_install_state_store::{
    JsonInstallStateRepository, JsonInstallStateRepositoryOptions,
};
use turkuaz_installer_install_workflow::{InstallWorkflow, InstallWorkflowOptions};
use turkuaz_installer_manifest_pipeline::read_verified_release;
use turkuaz_installer_manifest_trust_store::YamlManifestTrustPolicyRepository;
use turkuaz_installer_metadata::{MAXIMUM_DETACHED_SIGNATURE_BYTES, MAXIMUM_MANIFEST_BYTES};
use turkuaz_installer_operation_journal::{
    JsonOperationJournalRepository, JsonOperationJournalRepositoryOptions,
};
use turkuaz_installer_operation_lock::FileOperationLockOptions;
use turkuaz_installer_package_engine::{
    MAXIMUM_SETUP_THEME_BYTES, PackageExtractionLimits, SetupThemeConfig, SetupThemePreset,
    build_full_package_with_entry_point, create_self_extracting_setup, create_unsigned_local_setup,
    extract_embedded_setup_bundle, install_unsigned_local_setup, uninstall_local_install,
    write_setup_bundle_with_theme,
};
use url::Url;

#[cfg(all(windows, feature = "setup-gui"))]
mod setup_gui;

mod scoped_removal;
mod shortcut_install_recovery;
mod shortcut_maintenance_cli;
mod verified_bundle;
mod web_setup;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod setup_authoring_gui;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod unsigned_local_gui;

#[cfg(any(
    test,
    all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui"))
))]
mod setup_window_layout;

#[cfg(any(
    test,
    all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui"))
))]
mod setup_appearance;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod windows_elevation;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod wizard_language;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod windows_install_scope;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod windows_local_registration;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod windows_owned_browser_cleanup;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod windows_local_uninstall_gui;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod windows_uninstaller_cleanup;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod windows_cleanup_process;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod windows_shortcuts;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
mod windows_recycle;

#[cfg(all(windows, feature = "setup-authoring-gui"))]
use turkuaz_installer_package_engine::has_unsigned_local_setup;

fn main() {
    // Help and version need neither a runtime nor an install-operation future.
    match std::env::args().nth(1).as_deref() {
        Some("--help" | "-h") => {
            print_root_help();
            return;
        }
        Some("--version" | "-V") => {
            println!("Turkuaz Installer v{}", env!("CARGO_PKG_VERSION"));
            return;
        }
        _ => {}
    }
    if let Err(error) = run_with_runtime() {
        eprintln!("Turkuaz Installer failed: {error}");
        process::exit(1);
    }
}

fn print_root_help() {
    println!(
        "Usage:\n  turkuaz-installer <install|update|repair|rollback> --package-id ID --manifest-url HTTPS_URL --signature-url HTTPS_URL --trust-store FILE --target DIR --data-root DIR\n  turkuaz-installer verify --package-id ID --target DIR --data-root DIR\n  turkuaz-installer retention-plan --package-id ID --target DIR --data-root DIR [--audit-key KEY --audit-version SEMVER]\n  turkuaz-installer list --data-root DIR\n  turkuaz-installer launch --package-id ID --target DIR --data-root DIR --executable RELATIVE_PATH [-- APP_ARGS...]\n  turkuaz-installer recover --package-id ID --target DIR --data-root DIR\n  turkuaz-installer uninstall --package-id ID --target DIR --data-root DIR --confirm-uninstall YES\n  turkuaz-installer build-package --package-id ID --version SEMVER --source DIR --output FILE.tzpkg\n  turkuaz-installer build-setup-bundle --package-id ID --manifest FILE --signature FILE --trust-store FILE --package FILE.tzpkg --output FILE.tzsetup [--theme PRESET | --theme-config FILE.json]\n  turkuaz-installer build-self-extracting-setup --stub FILE.exe --bundle FILE.tzsetup --output FILE.exe\n  turkuaz-installer build-web-setup --stub GUI.exe --package-id ID --manifest-url HTTPS_URL --signature-url HTTPS_URL --trust-store FILE --target DIR --output WebSetup.exe [--theme-config FILE.json]\n  turkuaz-installer web-setup-info --file WebSetup.exe\n  TurkuazSetup.exe install-self --package-id ID --trust-store FILE --target DIR --data-root DIR --operation install|update|repair|rollback\n  turkuaz-installer install-bundle --package-id ID --bundle FILE.tzsetup --trust-store FILE --target DIR --data-root DIR --operation install|update|repair|rollback\n  turkuaz-installer describe-package --package-id ID --version SEMVER --channel stable|beta --package FILE.tzpkg --uri HTTPS_URL --target TARGET --output MANIFEST.yaml\n  turkuaz-installer check-release-source --package-id ID --manifest-url HTTPS_URL --signature-url HTTPS_URL --trust-store POLICY.yaml\n  turkuaz-installer build-native-setup --stub STUDIO.exe --package FILE.tzpkg --output SETUP.exe\n  TurkuazSetup.exe install-local-self --target NEW_DIRECTORY\n  turkuaz-installer uninstall-local --package-id ID --target DIR --confirm-uninstall YES\n  turkuaz-installer --version"
    );
}

#[tokio::main]
async fn run_with_runtime() -> Result<(), Box<dyn Error>> {
    Box::pin(run()).await
}

async fn run() -> Result<(), Box<dyn Error>> {
    if std::env::args().nth(1).as_deref() == Some("build-web-setup") {
        return build_web_setup_command();
    }
    if std::env::args().nth(1).as_deref() == Some("web-setup-info") {
        return web_setup_info_command();
    }
    if std::env::args().nth(1).as_deref() == Some("check-release-source") {
        return Box::pin(check_release_source_command()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("build-self-extracting-setup") {
        return build_self_extracting_setup_command();
    }
    if std::env::args().nth(1).as_deref() == Some("build-native-setup") {
        return build_native_setup_command();
    }
    if std::env::args().nth(1).as_deref() == Some("install-self") {
        return Box::pin(install_self_setup_command()).await;
    }
    #[cfg(all(windows, feature = "setup-authoring-gui"))]
    if std::env::args().nth(1).as_deref() == Some("uninstall-local-gui") {
        return windows_local_uninstall_gui::run();
    }
    #[cfg(all(windows, feature = "setup-authoring-gui"))]
    if std::env::args().nth(1).as_deref() == Some("resume-local-wizard") {
        return unsigned_local_gui::run_resumed();
    }
    if std::env::args().nth(1).as_deref() == Some("uninstall-local") {
        let options = parse_setup_bundle_options(&["target", "package-id", "confirm-uninstall"])?;
        if options.is_empty() {
            println!(
                "Usage: turkuaz-installer uninstall-local --package-id ID --target DIR --confirm-uninstall YES"
            );
            return Ok(());
        }
        if required(&options, "confirm-uninstall")? != "YES" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Local uninstall requires --confirm-uninstall YES.",
            )
            .into());
        }
        let id = PackageId::parse(required(&options, "package-id")?)?;
        let target = absolute_path(Path::new(required(&options, "target")?))?;
        let summary = uninstall_local_install(&target, &id.to_string())?;
        println!(
            "Local package removed: {id}; unchanged files removed: {}; unknown user data preserved: {}",
            summary.removed_files, summary.retained_unknown_files
        );
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("install-local-self") {
        let options = parse_setup_bundle_options(&["target"])?;
        if options.is_empty() {
            println!("Usage: TurkuazSetup.exe install-local-self --target NEW_DIRECTORY");
            return Ok(());
        }
        let target = absolute_path(Path::new(required(&options, "target")?))?;
        let identity = install_unsigned_local_setup(std::env::current_exe()?, &target)?;
        println!(
            "Local unsigned package installed: {} v{} at {}",
            identity.package_id,
            identity.version,
            target.display()
        );
        return Ok(());
    }
    if std::env::args().nth(1).is_none() {
        #[cfg(all(windows, feature = "setup-authoring-gui"))]
        if has_unsigned_local_setup(std::env::current_exe()?)? {
            return unsigned_local_gui::run();
        }
        #[cfg(all(windows, feature = "setup-authoring-gui", not(feature = "setup-gui")))]
        {
            setup_authoring_gui::run()?;
            return Ok(());
        }

        let startup_recovery =
            Box::pin(recover_pending_journals_on_startup(&default_data_root())).await;
        #[cfg(all(windows, feature = "setup-gui"))]
        {
            match startup_recovery {
                Ok(recovered_count) => setup_gui::run_with_recovery_summary(recovered_count)?,
                Err(error) => setup_gui::run_with_recovery_error(error.to_string())?,
            }
            return Ok(());
        }
        #[cfg(not(all(windows, feature = "setup-gui")))]
        {
            startup_recovery?;
            return Box::pin(install_self_setup_command()).await;
        }
    }
    if std::env::args().nth(1).as_deref() == Some("build-setup-bundle") {
        return Box::pin(build_setup_bundle_command()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("install-bundle") {
        return Box::pin(install_bundle_command()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("describe-package") {
        return describe_package_command();
    }
    if std::env::args().nth(1).as_deref() == Some("build-package") {
        return build_package_command();
    }
    if std::env::args().nth(1).as_deref() == Some("verify") {
        return Box::pin(verify_command(false)).await;
    }
    if std::env::args().nth(1).as_deref() == Some("retention-plan") {
        return Box::pin(verify_command(true)).await;
    }
    if std::env::args().nth(1).as_deref() == Some("list") {
        return Box::pin(list_command()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("launch") {
        return Box::pin(launch_command()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("recover") {
        return Box::pin(recover_command()).await;
    }
    if std::env::args().nth(1).as_deref() == Some("uninstall") {
        return Box::pin(uninstall_command()).await;
    }
    Box::pin(run_signed_operation()).await
}

// Separate the signed installation state from the small command router.
async fn run_signed_operation() -> Result<(), Box<dyn Error>> {
    let (operation, values) = parse_arguments()?;
    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let manifest_url = parse_https_url(required(&values, "manifest-url")?)?;
    let signature_url = parse_https_url(required(&values, "signature-url")?)?;
    let trust_path = PathBuf::from(required(&values, "trust-store")?);
    let target_path = required(&values, "target")?;
    let data_root = PathBuf::from(required(&values, "data-root")?);
    if target_path.trim().is_empty() || data_root.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Target and data-root must be non-empty.",
        )
        .into());
    }

    let http_client = Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .redirect(Policy::custom(|attempt| {
            if safe_release_redirect(attempt.url(), attempt.previous().len()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| io::Error::other("Could not initialize HTTPS client."))?;
    let (manifest_bytes, manifest_length) =
        read_bounded_https(&http_client, &manifest_url, MAXIMUM_MANIFEST_BYTES).await?;
    let (signature_bytes, signature_length) = read_bounded_https(
        &http_client,
        &signature_url,
        MAXIMUM_DETACHED_SIGNATURE_BYTES,
    )
    .await?;

    let trust_store = YamlManifestTrustPolicyRepository::new(trust_path)?;
    let mut manifest_source = std::io::Cursor::new(manifest_bytes);
    let mut signature_source = std::io::Cursor::new(signature_bytes);
    let release = read_verified_release(
        &mut manifest_source,
        &mut signature_source,
        Some(manifest_length),
        Some(signature_length),
        &package_id,
        &trust_store,
    )
    .await?;

    let data_root = absolute_path(&data_root)?;
    tokio::fs::create_dir_all(&data_root).await?;
    if operation == InstallerOperationType::Rollback {
        let target_directory = absolute_path(Path::new(target_path))?;
        recover_pending_journal(&package_id, &target_directory, &data_root).await?;
        let lock = FileOperationLockOptions::new(data_root.join("locks"))?;
        let journal = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(data_root.join("journal"))?,
        );
        let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
            data_root.join("state"),
        )?);
        let deployment = VersionedDeploymentStore::new(DeploymentActivationOptions::new(
            target_directory.join(".turkuaz-installer"),
        )?);
        let options = InstallWorkflowOptions::new(
            lock,
            Some(journal),
            state,
            deployment,
            data_root.join("staging"),
        )?;
        let active = InstallWorkflow::new(options).rollback(release).await?;
        println!(
            "Rolled back to package directory: {}",
            active.directory().display()
        );
        return Ok(());
    }
    let downloader = DefaultArtifactDownloader::new()
        .map_err(|_| io::Error::other("Could not initialize artifact downloader."))?;
    let verified_artifact =
        download_and_verify(&downloader, release.artifact(), data_root.join("downloads"))
            .await
            .map_err(|_| io::Error::other("Artifact download or integrity validation failed."))?;
    let _downloaded_artifact = DownloadedArtifactGuard(verified_artifact.path().to_path_buf());

    let target_directory = absolute_path(Path::new(target_path))?;
    recover_pending_journal(&package_id, &target_directory, &data_root).await?;
    let lock = FileOperationLockOptions::new(data_root.join("locks"))?;
    let journal = JsonOperationJournalRepository::new(JsonOperationJournalRepositoryOptions::new(
        data_root.join("journal"),
    )?);
    let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
        data_root.join("state"),
    )?);
    let deployment = VersionedDeploymentStore::new(DeploymentActivationOptions::new(
        target_directory.join(".turkuaz-installer"),
    )?);
    let options = InstallWorkflowOptions::new(
        lock,
        Some(journal),
        state,
        deployment,
        data_root.join("staging"),
    )?;
    let workflow = InstallWorkflow::new(options);
    if operation == InstallerOperationType::Repair {
        let active = workflow
            .repair(
                verified_artifact,
                release,
                &target_directory.to_string_lossy(),
                PackageExtractionLimits::default(),
            )
            .await?;
        println!(
            "Repaired package directory: {}",
            active.directory().display()
        );
        return Ok(());
    }

    let active = workflow
        .install_or_update(
            verified_artifact,
            release,
            operation,
            &target_directory.to_string_lossy(),
            PackageExtractionLimits::default(),
        )
        .await?;

    println!("Active package directory: {}", active.directory().display());
    Ok(())
}

fn parse_setup_bundle_options(allowed: &[&str]) -> Result<HashMap<String, String>, Box<dyn Error>> {
    let mut arguments = std::env::args().skip(2).peekable();
    if arguments
        .peek()
        .is_some_and(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        return Ok(HashMap::new());
    }
    let mut values = HashMap::new();
    while let Some(flag) = arguments.next() {
        let Some(key) = flag.strip_prefix("--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Options must use --name value form.",
            )
            .into());
        };
        if !allowed.contains(&key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Unknown setup bundle option.",
            )
            .into());
        }
        let value = arguments.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "An option value is missing.")
        })?;
        if values.insert(key.to_owned(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An option was provided more than once.",
            )
            .into());
        }
    }
    Ok(values)
}

fn read_bounded_local_file(
    path: &Path,
    maximum_bytes: usize,
) -> Result<(Vec<u8>, u64), Box<dyn Error>> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_file()
        || metadata.len() == 0
        || metadata.len() > maximum_bytes as u64
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Input must be a bounded, non-empty regular file.",
        )
        .into());
    }
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(maximum_bytes as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != metadata.len() || bytes.len() > maximum_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Input changed or exceeded its size limit while being read.",
        )
        .into());
    }
    Ok((bytes, metadata.len()))
}

async fn build_setup_bundle_command() -> Result<(), Box<dyn Error>> {
    let values = parse_setup_bundle_options(&[
        "package-id",
        "manifest",
        "signature",
        "trust-store",
        "package",
        "output",
        "theme",
        "theme-config",
    ])?;
    if values.is_empty() {
        println!(
            "Usage: turkuaz-installer build-setup-bundle --package-id ID --manifest FILE.yaml --signature FILE.p7s --trust-store FILE --package FILE.tzpkg --output FILE.tzsetup [--theme turkuaz|ocean|forest|sunset|midnight|high-contrast | --theme-config FILE.json]"
        );
        return Ok(());
    }
    if values.contains_key("theme") && values.contains_key("theme-config") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Choose either --theme or --theme-config, not both.",
        )
        .into());
    }
    let theme_config = if let Some(path) = values.get("theme-config") {
        let path = absolute_path(Path::new(path))?;
        let (bytes, _) = read_bounded_local_file(&path, MAXIMUM_SETUP_THEME_BYTES)?;
        SetupThemeConfig::from_json(&bytes)?
    } else if let Some(preset) = values.get("theme") {
        SetupThemeConfig::for_preset(preset.parse::<SetupThemePreset>()?)
    } else {
        SetupThemeConfig::default()
    };
    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let manifest_path = absolute_path(Path::new(required(&values, "manifest")?))?;
    let signature_path = absolute_path(Path::new(required(&values, "signature")?))?;
    let package_path = absolute_path(Path::new(required(&values, "package")?))?;
    let output_path = absolute_path(Path::new(required(&values, "output")?))?;
    let (manifest, manifest_length) =
        read_bounded_local_file(&manifest_path, MAXIMUM_MANIFEST_BYTES)?;
    let (signature, signature_length) =
        read_bounded_local_file(&signature_path, MAXIMUM_DETACHED_SIGNATURE_BYTES)?;
    let trust_store =
        YamlManifestTrustPolicyRepository::new(PathBuf::from(required(&values, "trust-store")?))?;
    let mut manifest_source = std::io::Cursor::new(manifest.as_slice());
    let mut signature_source = std::io::Cursor::new(signature.as_slice());
    let release = read_verified_release(
        &mut manifest_source,
        &mut signature_source,
        Some(manifest_length),
        Some(signature_length),
        &package_id,
        &trust_store,
    )
    .await?;
    let artifact = verify_staged_artifact(&package_path, release.artifact()).await?;
    write_setup_bundle_with_theme(
        &manifest,
        &signature,
        &release,
        &artifact,
        &theme_config,
        &output_path,
    )?;
    println!(
        "Signed offline setup bundle written with the {} theme: {}",
        theme_config.preset().label(),
        output_path.display()
    );
    Ok(())
}

// BRK-WEB-RELEASE-CHECK-001
// @purpose Verify a public signed HTTPS release feed and its package endpoint
// without installing or writing any artifact to the local machine.
// @contract Downloads only size-bounded manifest and CMS signature; package uses HEAD.
fn validate_release_probe_url(value: &str) -> Result<Url, io::Error> {
    if value.len() > 2048 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Release URL exceeds the maximum length.",
        ));
    }
    let url = parse_https_url(value)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Release URLs must not contain credentials, query parameters or fragments.",
        ));
    }
    Ok(url)
}

async fn check_release_source_command() -> Result<(), Box<dyn Error>> {
    let values = parse_setup_bundle_options(&[
        "package-id",
        "manifest-url",
        "signature-url",
        "trust-store",
    ])?;
    if values.is_empty() {
        println!(
            "Usage: turkuaz-installer check-release-source --package-id ID --manifest-url HTTPS_URL --signature-url HTTPS_URL --trust-store POLICY.yaml"
        );
        return Ok(());
    }
    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let manifest_url = validate_release_probe_url(required(&values, "manifest-url")?)?;
    let signature_url = validate_release_probe_url(required(&values, "signature-url")?)?;
    if manifest_url == signature_url {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Manifest and detached signature must use different URLs.",
        )
        .into());
    }
    let trust_path = absolute_path(Path::new(required(&values, "trust-store")?))?;
    let _ = read_bounded_local_file(&trust_path, 1024 * 1024)?;

    let http_client = Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .redirect(Policy::custom(|attempt| {
            if safe_release_redirect(attempt.url(), attempt.previous().len()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()?;

    let (manifest, manifest_length) =
        read_bounded_https(&http_client, &manifest_url, MAXIMUM_MANIFEST_BYTES).await?;
    let (signature, signature_length) = read_bounded_https(
        &http_client,
        &signature_url,
        MAXIMUM_DETACHED_SIGNATURE_BYTES,
    )
    .await?;
    let trust_store = YamlManifestTrustPolicyRepository::new(trust_path)?;
    let release = read_verified_release(
        &mut io::Cursor::new(manifest),
        &mut io::Cursor::new(signature),
        Some(manifest_length),
        Some(signature_length),
        &package_id,
        &trust_store,
    )
    .await?;

    let artifact = release.artifact();
    let artifact_url = artifact.uri();
    if artifact_url.scheme() != "https"
        || artifact_url.host_str().is_none()
        || !artifact_url.username().is_empty()
        || artifact_url.password().is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Signed online release must reference an HTTPS application package.",
        )
        .into());
    }
    let response = http_client
        .head(artifact_url.clone())
        .send()
        .await
        .map_err(|_| io::Error::other("Signed package HEAD request failed."))?
        .error_for_status()
        .map_err(|_| io::Error::other("Signed package endpoint is unavailable."))?;
    if response
        .content_length()
        .is_some_and(|size| size != artifact.size_bytes())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Package Content-Length does not match the signed release.",
        )
        .into());
    }
    println!(
        "SIGNED_RELEASE_SOURCE_OK | package={} | manifest_verified=true | signature_verified=true | package_head=true | package_downloaded=false",
        package_id
    );
    Ok(())
}

/// Create a preconfigured HTTPS bootstrap executable. The public signer policy is
/// embedded for verification; no keys, secrets, or package payload are embedded.
fn build_web_setup_command() -> Result<(), Box<dyn Error>> {
    let values = parse_setup_bundle_options(&[
        "stub",
        "package-id",
        "manifest-url",
        "signature-url",
        "trust-store",
        "target",
        "theme-config",
        "output",
    ])?;
    if values.is_empty() {
        println!(
            "Usage: turkuaz-installer build-web-setup --stub GUI.exe --package-id ID --manifest-url HTTPS_URL --signature-url HTTPS_URL --trust-store FILE.yaml --target DIR --output WebSetup.exe [--theme-config FILE.json]"
        );
        return Ok(());
    }
    let trust_path = absolute_path(Path::new(required(&values, "trust-store")?))?;
    let (trust_bytes, _) = read_bounded_local_file(&trust_path, 1024 * 1024)?;
    let trust_policy = String::from_utf8(trust_bytes)?;
    let theme = if let Some(path) = values.get("theme-config") {
        let path = absolute_path(Path::new(path))?;
        let (bytes, _) = read_bounded_local_file(&path, MAXIMUM_SETUP_THEME_BYTES)?;
        SetupThemeConfig::from_json(&bytes)?
    } else {
        SetupThemeConfig::default()
    };
    let theme_json = String::from_utf8(theme.to_json()?)?;
    let config = web_setup::WebSetupConfig {
        schema_version: 1,
        package_id: required(&values, "package-id")?.to_owned(),
        manifest_url: required(&values, "manifest-url")?.to_owned(),
        signature_url: required(&values, "signature-url")?.to_owned(),
        install_target: required(&values, "target")?.to_owned(),
        trust_policy,
        theme_json,
    };
    let stub = absolute_path(Path::new(required(&values, "stub")?))?;
    let output = absolute_path(Path::new(required(&values, "output")?))?;
    web_setup::create_web_setup(&stub, &config, &output)?;
    println!("WebSetup written: {}", output.display());
    println!("The output EXE requires publisher Authenticode signing before release.");
    Ok(())
}

fn web_setup_info_command() -> Result<(), Box<dyn Error>> {
    let values = parse_setup_bundle_options(&["file"])?;
    if values.is_empty() {
        println!("Usage: turkuaz-installer web-setup-info --file WebSetup.exe");
        return Ok(());
    }
    let path = absolute_path(Path::new(required(&values, "file")?))?;
    let config = web_setup::read_web_setup(&path)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "EXE has no WebSetup configuration.",
        )
    })?;
    println!("WebSetup package: {}", config.package_id);
    println!("Signed release URL: {}", config.manifest_url);
    Ok(())
}

// BRK-NATIVE-STANDARD-CLI-001: Unsigned local standalone installer,
// not an alternate code path for signed update/repair/rollback operations.
fn build_native_setup_command() -> Result<(), Box<dyn Error>> {
    let values = parse_setup_bundle_options(&["stub", "package", "output"])?;
    if values.is_empty() {
        println!(
            "Usage: turkuaz-installer build-native-setup --stub STUDIO.exe --package APP.tzpkg --output StandartKurulum.exe"
        );
        return Ok(());
    }
    let stub = absolute_path(Path::new(required(&values, "stub")?))?;
    let package = absolute_path(Path::new(required(&values, "package")?))?;
    let output = absolute_path(Path::new(required(&values, "output")?))?;
    create_unsigned_local_setup(stub, package, &output)?;
    println!("Unsigned native setup built: {}", output.display());
    Ok(())
}

fn build_self_extracting_setup_command() -> Result<(), Box<dyn Error>> {
    let values = parse_setup_bundle_options(&["stub", "bundle", "output"])?;
    if values.is_empty() {
        println!(
            "Usage: turkuaz-installer build-self-extracting-setup --stub FILE.exe --bundle FILE.tzsetup --output TurkuazSetup.exe"
        );
        return Ok(());
    }
    let stub_path = absolute_path(Path::new(required(&values, "stub")?))?;
    let bundle_path = absolute_path(Path::new(required(&values, "bundle")?))?;
    let output_path = absolute_path(Path::new(required(&values, "output")?))?;
    create_self_extracting_setup(stub_path, bundle_path, &output_path)?;
    println!("Self-extracting setup written: {}", output_path.display());
    Ok(())
}

async fn install_self_setup_command() -> Result<(), Box<dyn Error>> {
    let mut values = parse_setup_bundle_options(&[
        "package-id",
        "trust-store",
        "target",
        "data-root",
        "operation",
    ])?;
    if values.is_empty() {
        if std::env::args().nth(2).is_some() {
            println!(
                "Usage: TurkuazSetup.exe install-self --package-id ID --trust-store FILE --target DIR --data-root DIR --operation install|update|repair|rollback"
            );
            return Ok(());
        }
        values = interactive_setup_options()?;
    }
    let data_root = absolute_path(Path::new(required(&values, "data-root")?))?;
    std::fs::create_dir_all(&data_root)?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let embedded_bundle_path =
        data_root.join(format!(".setup-self-{}-{nonce}.tzsetup", process::id()));
    let executable_path = std::env::current_exe()?;
    let executable_for_worker = executable_path.clone();
    let bundle_for_worker = embedded_bundle_path.clone();
    tokio::task::spawn_blocking(move || {
        extract_embedded_setup_bundle(executable_for_worker, bundle_for_worker)
    })
    .await??;
    let _bundle_guard = SetupBundleFileGuard(embedded_bundle_path.clone());
    values.insert(
        "bundle".to_owned(),
        embedded_bundle_path.to_string_lossy().into_owned(),
    );
    install_bundle_with_options(values).await
}

fn interactive_setup_options() -> Result<HashMap<String, String>, Box<dyn Error>> {
    println!("Turkuaz Installer - interactive setup");
    println!(
        "Use the signer trust policy supplied by the publisher. Do not use the example policy."
    );
    println!();

    let package_id = prompt_setup_value("Package ID", None)?;
    PackageId::parse(&package_id)?;
    let executable = std::env::current_exe()?;
    let sidecar_trust = executable
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("manifest-trust.yaml");
    let sidecar_trust_text = sidecar_trust.to_string_lossy().into_owned();
    let trust_store = prompt_setup_value("Publisher trust policy file", Some(&sidecar_trust_text))?;

    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or(std::env::current_dir()?);
    let default_target = local_app_data
        .join("Programs")
        .join("TurkuazLabs")
        .join(&package_id)
        .to_string_lossy()
        .into_owned();
    let target = prompt_setup_value("Install directory", Some(&default_target))?;
    let default_data_root = local_app_data
        .join("TurkuazInstaller")
        .to_string_lossy()
        .into_owned();
    let data_root = prompt_setup_value("Installer data directory", Some(&default_data_root))?;

    println!();
    println!("Operation: [1] Install (default)  [2] Update  [3] Repair  [4] Rollback");
    let selected_operation = prompt_setup_value("Select 1-4", Some("1"))?;
    let operation = match selected_operation.as_str() {
        "1" => "install",
        "2" => "update",
        "3" => "repair",
        "4" => "rollback",
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Choose operation 1, 2, 3, or 4.",
            )
            .into());
        }
    };

    let mut values = HashMap::new();
    values.insert("package-id".to_owned(), package_id);
    values.insert("trust-store".to_owned(), trust_store);
    values.insert("target".to_owned(), target);
    values.insert("data-root".to_owned(), data_root);
    values.insert("operation".to_owned(), operation.to_owned());
    Ok(values)
}

fn prompt_setup_value(label: &str, default: Option<&str>) -> Result<String, io::Error> {
    match default {
        Some(value) => println!("{label} [{value}]:"),
        None => println!("{label}:"),
    }
    let mut input = String::new();
    io::stdin().lock().read_line(&mut input)?;
    let input = input.trim();
    let value = if input.is_empty() {
        default.unwrap_or_default()
    } else {
        input
    }
    .trim_matches('"')
    .trim();
    if value.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} is required."),
        ));
    }
    Ok(value.to_owned())
}

struct SetupBundleFileGuard(PathBuf);

impl Drop for SetupBundleFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn install_bundle_command() -> Result<(), Box<dyn Error>> {
    let values = parse_setup_bundle_options(&[
        "package-id",
        "bundle",
        "trust-store",
        "target",
        "data-root",
        "operation",
        "preview-shortcuts",
        "current-bundle",
        "current-trust-store",
        "receipt-folder",
    ])?;
    if values.is_empty() {
        println!(
            "Usage: turkuaz-installer install-bundle --package-id ID --bundle FILE.tzsetup --trust-store FILE --target DIR --data-root DIR --operation install|update|repair|rollback"
        );
        println!(
            "Read-only update/repair preview: --preview-shortcuts YES --current-bundle FILE --current-trust-store POLICY --receipt-folder DIR"
        );
        return Ok(());
    }
    if shortcut_maintenance_cli::requested(&values)? {
        return shortcut_maintenance_cli::preview(&values).await;
    }
    install_bundle_with_options(values).await
}

async fn install_bundle_with_options(
    values: HashMap<String, String>,
) -> Result<(), Box<dyn Error>> {
    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let operation = match required(&values, "operation")? {
        "install" => InstallerOperationType::Install,
        "update" => InstallerOperationType::Update,
        "repair" => InstallerOperationType::Repair,
        "rollback" => InstallerOperationType::Rollback,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Bundle operation must be install, update, repair, or rollback.",
            )
            .into());
        }
    };
    let bundle_path = absolute_path(Path::new(required(&values, "bundle")?))?;
    let trust_path = absolute_path(Path::new(required(&values, "trust-store")?))?;
    let target_directory = absolute_path(Path::new(required(&values, "target")?))?;
    let data_root = absolute_path(Path::new(required(&values, "data-root")?))?;
    std::fs::create_dir_all(&data_root)?;
    let bundle =
        verified_bundle::load(bundle_path, &trust_path, &data_root, &package_id, None).await?;
    let release = bundle.release;
    let verified_artifact = bundle.artifact;

    recover_pending_journal(&package_id, &target_directory, &data_root).await?;

    let lock = FileOperationLockOptions::new(data_root.join("locks"))?;
    let journal = JsonOperationJournalRepository::new(JsonOperationJournalRepositoryOptions::new(
        data_root.join("journal"),
    )?);
    let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
        data_root.join("state"),
    )?);
    let deployment = VersionedDeploymentStore::new(DeploymentActivationOptions::new(
        target_directory.join(".turkuaz-installer"),
    )?);
    let workflow = InstallWorkflow::new(InstallWorkflowOptions::new(
        lock,
        Some(journal),
        state,
        deployment,
        data_root.join("staging"),
    )?);
    if operation == InstallerOperationType::Rollback {
        let active = workflow.rollback(release).await?;
        println!(
            "Rolled back to package directory: {}",
            active.directory().display()
        );
    } else if operation == InstallerOperationType::Repair {
        let active = workflow
            .repair(
                verified_artifact,
                release,
                &target_directory.to_string_lossy(),
                PackageExtractionLimits::default(),
            )
            .await?;
        println!(
            "Repaired package directory: {}",
            active.directory().display()
        );
    } else {
        let active = workflow
            .install_or_update(
                verified_artifact,
                release,
                operation,
                &target_directory.to_string_lossy(),
                PackageExtractionLimits::default(),
            )
            .await?;
        println!("Active package directory: {}", active.directory().display());
    }
    Ok(())
}

async fn recover_pending_journal(
    package_id: &PackageId,
    target_directory: &Path,
    data_root: &Path,
) -> Result<(), Box<dyn Error>> {
    let journal = JsonOperationJournalRepository::new(JsonOperationJournalRepositoryOptions::new(
        data_root.join("journal"),
    )?);
    if journal.get(package_id).await?.is_some() {
        run_startup_recovery(package_id, target_directory, data_root)?;
    } else {
        let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
            data_root.join("state"),
        )?);
        if state
            .get_shortcut_removal_anchor(package_id)
            .await?
            .is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Shortcut removal anchor has no recovery journal. No package files were changed.",
            )
            .into());
        }
    }
    Ok(())
}

async fn recover_pending_journals_on_startup(data_root: &Path) -> Result<usize, Box<dyn Error>> {
    let journal = JsonOperationJournalRepository::new(JsonOperationJournalRepositoryOptions::new(
        data_root.join("journal"),
    )?);
    let entries = journal.list().await?;
    for entry in &entries {
        let target_directory = absolute_path(Path::new(entry.target_path.trim()))?;
        run_startup_recovery(&entry.package_id, &target_directory, data_root)?;
    }
    Ok(entries.len())
}

fn run_startup_recovery(
    package_id: &PackageId,
    target_directory: &Path,
    data_root: &Path,
) -> Result<(), Box<dyn Error>> {
    let output = process::Command::new(std::env::current_exe()?)
        .arg("recover")
        .arg("--package-id")
        .arg(package_id.to_string())
        .arg("--target")
        .arg(target_directory)
        .arg("--data-root")
        .arg(data_root)
        .output()?;
    if output.status.success() {
        let detail = String::from_utf8_lossy(&output.stdout);
        if !detail.trim().is_empty() {
            print!("{detail}");
        }
        return Ok(());
    }

    let detail = String::from_utf8_lossy(&output.stderr)
        .lines()
        .last()
        .filter(|line| !line.trim().is_empty())
        .unwrap_or("Recovery could not prove a safe package state.")
        .to_owned();
    let target = target_directory.to_string_lossy();
    let data_root = data_root.to_string_lossy();
    let command = if cfg!(windows) {
        format!(
            ".\\turkuaz-installer.exe recover --package-id {package_id} --target {} --data-root {}",
            quote_recovery_argument(&target),
            quote_recovery_argument(&data_root)
        )
    } else {
        format!(
            "./turkuaz-installer recover --package-id {package_id} --target {} --data-root {}",
            quote_recovery_argument(&target),
            quote_recovery_argument(&data_root)
        )
    };
    Err(io::Error::other(format!(
        "Automatic recovery failed for package {package_id}; setup stopped safely. Use the console CLI artifact in {} to run: {command}. Keep the journal and deployment files intact if recovery still fails: {detail}",
        if cfg!(windows) { "PowerShell" } else { "a terminal" }
    ))
    .into())
}

fn quote_recovery_argument(value: &str) -> String {
    if cfg!(windows) {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn describe_package_command() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(2).peekable();
    if arguments
        .peek()
        .is_some_and(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!(
            "Usage: turkuaz-installer describe-package --package-id ID --version SEMVER --channel stable|beta --package FILE.tzpkg --uri HTTPS_URL --target TARGET --output MANIFEST.yaml"
        );
        return Ok(());
    }
    let mut values = HashMap::new();
    while let Some(flag) = arguments.next() {
        let Some(key) = flag.strip_prefix("--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Package description options must use --name value form.",
            )
            .into());
        };
        let value = arguments.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "An option value is missing.")
        })?;
        if values.insert(key.to_owned(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An option was provided more than once.",
            )
            .into());
        }
    }
    let allowed = [
        "package-id",
        "version",
        "channel",
        "package",
        "uri",
        "target",
        "output",
    ];
    if values.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An unknown package description option was provided.",
        )
        .into());
    }
    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let version = SemanticVersion::parse(required(&values, "version")?)?;
    let channel = required(&values, "channel")?.trim().to_ascii_lowercase();
    if !matches!(channel.as_str(), "stable" | "beta") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Channel must be stable or beta.",
        )
        .into());
    }
    let artifact_uri = Url::parse(required(&values, "uri")?)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Artifact URI is invalid."))?;
    if !matches!(artifact_uri.scheme(), "https" | "file")
        || (artifact_uri.scheme() == "https" && artifact_uri.host_str().is_none())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Artifact URI must use HTTPS or file scheme.",
        )
        .into());
    }
    let package_path = absolute_path(Path::new(required(&values, "package")?))?;
    let metadata = std::fs::symlink_metadata(&package_path)?;
    if !metadata.file_type().is_file() || metadata.len() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Package must be a non-empty regular file, not a symlink.",
        )
        .into());
    }
    let mut file = std::fs::File::open(&package_path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut actual_size = 0_u64;
    loop {
        use std::io::Read;
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        actual_size = actual_size.checked_add(count as u64).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "Package size overflowed.")
        })?;
        hasher.update(&buffer[..count]);
    }
    if actual_size != metadata.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Package changed while its descriptor was being generated.",
        )
        .into());
    }
    let digest = encode_sha256(&hasher.finalize());
    let target = required(&values, "target")?;
    if target.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Target must not contain control characters.",
        )
        .into());
    }
    let output = absolute_path(Path::new(required(&values, "output")?))?;
    let manifest = format!(
        "schema_version: 1\npackage:\n  id: {}\n  version: {}\n  channel: {}\nartifact:\n  uri: {}\n  sha256: {}\n  size_bytes: {}\ninstall:\n  mode: full\n  target: {}\nrollback:\n  supported: false\n  previous_version_required: true\n",
        package_id,
        version,
        channel,
        quote_yaml(artifact_uri.as_str())?,
        digest,
        actual_size,
        quote_yaml(target)?
    );
    turkuaz_installer_manifest_parser::parse_manifest(&manifest).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Generated manifest draft failed schema validation.",
        )
    })?;
    let mut output_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&output)?;
    use std::io::Write;
    output_file.write_all(manifest.as_bytes())?;
    output_file.sync_all()?;
    println!("Manifest draft written: {} (not signed)", output.display());
    Ok(())
}

fn encode_sha256(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn quote_yaml(value: &str) -> Result<String, io::Error> {
    if value.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Manifest scalar must not contain control characters.",
        ));
    }
    Ok(format!("'{}'", value.replace("'", "''")))
}

fn build_package_command() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(2).peekable();
    if arguments
        .peek()
        .is_some_and(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!(
            "Usage: turkuaz-installer build-package --package-id ID --version SEMVER --source DIR --output FILE.tzpkg [--executable RELATIVE_PATH]"
        );
        return Ok(());
    }
    let mut values = HashMap::new();
    while let Some(flag) = arguments.next() {
        let Some(key) = flag.strip_prefix("--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Package options must use --name value form.",
            )
            .into());
        };
        let value = arguments.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "An option value is missing.")
        })?;
        if values.insert(key.to_owned(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An option was provided more than once.",
            )
            .into());
        }
    }
    let allowed = ["package-id", "version", "source", "output", "executable"];
    if values.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An unknown package option was provided.",
        )
        .into());
    }
    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let version = SemanticVersion::parse(required(&values, "version")?)?;
    let source = absolute_path(Path::new(required(&values, "source")?))?;
    let output = absolute_path(Path::new(required(&values, "output")?))?;
    build_full_package_with_entry_point(
        source,
        &package_id,
        &version,
        &output,
        values.get("executable").map(String::as_str),
        PackageExtractionLimits::default(),
    )?;
    println!("Built package: {}", output.display());
    Ok(())
}

async fn recover_command() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(2).peekable();
    if arguments
        .peek()
        .is_some_and(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!("Usage: turkuaz-installer recover --package-id ID --target DIR --data-root DIR");
        println!(
            "Scoped checkpoint: --resume-scoped YES --operation-id UUID --current-bundle FILE --current-trust-store POLICY --previous-bundle FILE --previous-trust-store POLICY --receipt-folder DIR"
        );
        println!("Optional: --complete-scoped YES advances all remaining checkpoints.");
        println!(
            "Confirmed install recovery: --resume-install YES --operation-id UUID --install-bundle FILE --install-trust-store POLICY --receipt-folder DIR"
        );
        return Ok(());
    }

    let mut values = HashMap::new();
    while let Some(flag) = arguments.next() {
        let Some(key) = flag.strip_prefix("--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Recover options must use --name value form.",
            )
            .into());
        };
        let value = arguments.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "An option value is missing.")
        })?;
        if values.insert(key.to_owned(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An option was provided more than once.",
            )
            .into());
        }
    }
    let allowed = ["package-id", "target", "data-root"];
    if values.keys().any(|key| {
        !allowed.contains(&key.as_str())
            && !scoped_removal::SOURCE_OPTIONS.contains(&key.as_str())
            && key != scoped_removal::RESUME_OPTION
            && key != scoped_removal::OPERATION_OPTION
            && key != scoped_removal::COMPLETE_OPTION
            && !shortcut_install_recovery::OPTIONS.contains(&key.as_str())
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An unknown recover option was provided.",
        )
        .into());
    }
    if shortcut_install_recovery::requested(&values)? {
        return shortcut_install_recovery::run(&values).await;
    }
    if let Some(mode) = scoped_removal::recover_mode(&values)? {
        return scoped_removal::run(&values, mode).await;
    }

    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let target_directory = absolute_path(Path::new(required(&values, "target")?.trim()))?;
    let target_argument = target_directory.to_string_lossy().into_owned();
    let data_root = absolute_path(Path::new(required(&values, "data-root")?))?;
    let lock = FileOperationLockOptions::new(data_root.join("locks"))?;
    let _lock_lease = turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package_id)
        .map_err(|_| io::Error::other("Could not acquire package operation lock."))?;

    let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
        data_root.join("state"),
    )?);
    let journal = JsonOperationJournalRepository::new(JsonOperationJournalRepositoryOptions::new(
        data_root.join("journal"),
    )?);
    let deployment = VersionedDeploymentStore::new(DeploymentActivationOptions::new(
        target_directory.join(".turkuaz-installer"),
    )?);
    let installed = state.get(&package_id).await?;
    let active = deployment.current(&package_id)?;
    let has_quarantine = deployment.has_uninstall_quarantine(&package_id)?;
    let anchor = state.get_shortcut_removal_anchor(&package_id).await?;
    let Some(entry) = journal.get(&package_id).await? else {
        if anchor.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Shortcut removal anchor has no recovery journal. Manual recovery is required.",
            )
            .into());
        }
        if has_quarantine {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Uninstall quarantine has no recovery journal. Manual recovery is required.",
            )
            .into());
        }
        match (installed.as_ref(), active.as_ref()) {
            (None, None) => println!("No installed package or pending operation."),
            (Some(installed), Some(active))
                if installed.version() == active.version()
                    && installed
                        .target_path()
                        .eq_ignore_ascii_case(&target_argument) =>
            {
                deployment.verify_current(&package_id)?.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "Active deployment is missing.")
                })?;
                println!(
                    "Installed state and active deployment are consistent; no journal exists."
                );
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "State and active deployment disagree, but no recovery journal exists. Manual recovery is required.",
                )
                .into());
            }
        }
        return Ok(());
    };

    if !entry
        .target_path
        .trim()
        .eq_ignore_ascii_case(&target_argument)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Recovery target does not match the operation journal.",
        )
        .into());
    }

    // Scoped removal can outlive both the installed state and active record.
    // Never let the legacy recovery path interpret those absences as success.
    if let Some(plan) = entry
        .shortcut_removal_plan
        .as_ref()
        .filter(|plan| plan.publication_scope().is_some())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Scoped removal requires both independently verified release sources. No files or state were changed. Operation: {}; removal steps: {}/{}; payload files confirmed: {}; payload pending: {}; cleanup objects confirmed: {}; cleanup pending: {}.",
                entry.operation_id,
                plan.confirmed_steps(),
                plan.items().len() + 4,
                plan.scoped_payload_confirmed(),
                plan.scoped_payload_pending(),
                plan.scoped_cleanup_confirmed(),
                plan.scoped_cleanup_pending()
            ),
        )
        .into());
    }
    if anchor.is_some() && entry.shortcut_removal_plan.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Shortcut removal anchor conflicts with the recovery journal. No files or state were changed.",
        )
        .into());
    }

    // A consistent active version is not evidence that an interrupted
    // retention cleanup completed. Never clear or replay this journal through
    // the legacy install/update/repair/uninstall recovery paths.
    if entry.operation == InstallerOperationType::RetentionCleanup {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Retention cleanup journal requires dedicated recovery. No files or state were changed.",
        )
        .into());
    }

    // Matching installed and active versions do not prove that a shortcut
    // or registry operation finished. Preserve the reserved checkpoint.
    if entry.phase == InstallerOperationPhase::ApplyingIntegrations {
        let detail = match entry.shortcut_plan.as_ref() {
            Some(plan) => format!(
                " Recorded shortcut outcomes: {}/{}; pending intent: {}; receipt checkpoint: {}.",
                plan.outcomes().len(),
                plan.actions().len(),
                plan.pending(),
                plan.receipt_sha256().is_some()
            ),
            None => match entry.shortcut_removal_plan.as_ref() {
                Some(plan) => format!(
                    " Confirmed removal steps: {}/{}; pending intent: {}.",
                    plan.confirmed_steps(),
                    plan.items().len() + 4,
                    plan.pending()
                ),
                None => match entry.shortcut_maintenance_plan.as_ref() {
                    Some(plan) => format!(
                        " Confirmed maintenance steps: {}; pending intent: {}.",
                        plan.confirmed_steps(),
                        plan.pending()
                    ),
                    None => " No typed shortcut plan is available.".to_owned(),
                },
            },
        };
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Integration checkpoint requires dedicated recovery. No files or state were changed.{detail}"
            ),
        )
        .into());
    }

    if installed
        .as_ref()
        .is_some_and(|state| state.shortcut_evidence().is_some())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Recorded shortcut installation requires dedicated recovery. No files or state were changed.",
        )
        .into());
    }

    if has_quarantine && entry.operation != InstallerOperationType::Uninstall {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Uninstall quarantine conflicts with the operation journal. No files or state were changed.",
        )
        .into());
    }

    if entry.operation == InstallerOperationType::Repair {
        match (installed.as_ref(), active.as_ref()) {
            (Some(installed), Some(active))
                if installed.version() == active.version()
                    && installed
                        .target_path()
                        .eq_ignore_ascii_case(&target_argument) =>
            {
                journal.delete(&package_id).await?;
                println!(
                    "Cleared interrupted repair record; run repair again if deployment files remain damaged."
                );
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Interrupted repair state is ambiguous; no files or state were changed.",
                )
                .into());
            }
        }
        return Ok(());
    }

    if entry.operation == InstallerOperationType::Uninstall {
        if has_quarantine
            && !matches!(
                entry.phase,
                InstallerOperationPhase::Applying
                    | InstallerOperationPhase::SavingState
                    | InstallerOperationPhase::Failed
            )
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Uninstall journal phase does not authorize quarantine cleanup. No files or state were changed.",
            )
            .into());
        }
        match (installed.as_ref(), active.as_ref(), has_quarantine) {
            (Some(installed), Some(active), false)
                if installed.version() == active.version()
                    && installed
                        .target_path()
                        .eq_ignore_ascii_case(&target_argument) =>
            {
                deployment.verify_current(&package_id)?.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "Active deployment is missing.")
                })?;
                journal.delete(&package_id).await?;
                println!("Uninstall did not move the managed deployment; pending record cleared.");
            }
            (Some(installed), None, true)
                if installed
                    .target_path()
                    .eq_ignore_ascii_case(&target_argument) =>
            {
                state.delete(&package_id).await?;
                deployment.finish_uninstall(&package_id)?;
                journal.delete(&package_id).await?;
                println!("Recovered interrupted uninstall and removed managed package files.");
            }
            (None, None, true) => {
                deployment.finish_uninstall(&package_id)?;
                journal.delete(&package_id).await?;
                println!("Recovered uninstall cleanup and removed the pending record.");
            }
            (None, None, false) => {
                journal.delete(&package_id).await?;
                println!("Package is already absent; stale uninstall record removed.");
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Interrupted uninstall state is ambiguous; no files or state were changed.",
                )
                .into());
            }
        }
        return Ok(());
    }

    match (installed, active) {
        (Some(installed), Some(active)) => {
            if !installed
                .target_path()
                .eq_ignore_ascii_case(&target_argument)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Recovery target does not match installed package state.",
                )
                .into());
            }
            if installed.version() == active.version() {
                deployment.verify_current(&package_id)?.ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "Active deployment is missing.")
                })?;
                journal.delete(&package_id).await?;
                println!(
                    "Package state is consistent at version {}; stale journal removed.",
                    installed.version()
                );
                return Ok(());
            }

            let recoverable_phase = matches!(
                entry.phase,
                InstallerOperationPhase::Applying
                    | InstallerOperationPhase::SavingState
                    | InstallerOperationPhase::Failed
            );
            let target_version = entry
                .version
                .as_deref()
                .map(SemanticVersion::parse)
                .transpose()?;
            if !recoverable_phase
                || !matches!(
                    entry.operation,
                    InstallerOperationType::Update | InstallerOperationType::Rollback
                )
                || target_version.as_ref() != Some(active.version())
                || active.previous_version() != Some(installed.version())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "The journal does not prove a safe update/rollback recovery. No files or state were changed.",
                )
                .into());
            }

            let report = deployment.verify_current(&package_id)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Active deployment is missing.")
            })?;
            if report.active().version() != active.version() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Active deployment changed during recovery.",
                )
                .into());
            }
            let recovered_state = turkuaz_installer_domain::state::InstalledPackageState::new(
                package_id.clone(),
                active.version().clone(),
                installed.channel(),
                installed.target_path(),
            );
            state.save(&recovered_state).await?;
            journal.delete(&package_id).await?;
            println!(
                "Recovered operation by completing activation: package={} version={}",
                package_id,
                active.version()
            );
        }
        (None, None) if entry.operation == InstallerOperationType::Install => {
            journal.delete(&package_id).await?;
            println!(
                "Install did not activate a deployment; stale journal removed. Any abandoned staging directory was left untouched."
            );
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "This interrupted operation cannot be recovered safely from its current state. No files or state were changed.",
            )
            .into());
        }
    }
    Ok(())
}

async fn uninstall_command() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(2).peekable();
    if arguments
        .peek()
        .is_some_and(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!(
            "Usage: turkuaz-installer uninstall --package-id ID --target DIR --data-root DIR --confirm-uninstall YES"
        );
        println!(
            "Read-only scoped preview: --preview-scoped YES --current-bundle FILE --current-trust-store POLICY --previous-bundle FILE --previous-trust-store POLICY --receipt-folder DIR"
        );
        println!(
            "Reserve without deletion: --reserve-scoped YES --confirm-uninstall YES and the same five source options."
        );
        return Ok(());
    }
    let mut values = HashMap::new();
    while let Some(flag) = arguments.next() {
        let Some(key) = flag.strip_prefix("--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Uninstall options must use --name value form.",
            )
            .into());
        };
        let value = arguments.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "An option value is missing.")
        })?;
        if values.insert(key.to_owned(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An option was provided more than once.",
            )
            .into());
        }
    }
    let allowed = ["package-id", "target", "data-root", "confirm-uninstall"];
    if values.keys().any(|key| {
        !allowed.contains(&key.as_str())
            && !scoped_removal::SOURCE_OPTIONS.contains(&key.as_str())
            && key != scoped_removal::PREVIEW_OPTION
            && key != scoped_removal::RESERVE_OPTION
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An unknown uninstall option was provided.",
        )
        .into());
    }
    if let Some(mode) = scoped_removal::uninstall_mode(&values)? {
        return scoped_removal::run(&values, mode).await;
    }
    if required(&values, "confirm-uninstall")? != "YES" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Uninstall requires --confirm-uninstall YES.",
        )
        .into());
    }

    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let target_directory = absolute_path(Path::new(required(&values, "target")?.trim()))?;
    let target_path = target_directory.to_string_lossy().into_owned();
    let data_root = absolute_path(Path::new(required(&values, "data-root")?))?;
    let journal = JsonOperationJournalRepository::new(JsonOperationJournalRepositoryOptions::new(
        data_root.join("journal"),
    )?);
    let interrupted_uninstall = journal
        .get(&package_id)
        .await?
        .is_some_and(|entry| entry.operation == InstallerOperationType::Uninstall);
    recover_pending_journal(&package_id, &target_directory, &data_root).await?;
    if interrupted_uninstall {
        let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
            data_root.join("state"),
        )?);
        if state.get(&package_id).await?.is_none() {
            println!("Recovered interrupted uninstall; package={package_id} is removed.");
            return Ok(());
        }
    }
    let lock = FileOperationLockOptions::new(data_root.join("locks"))?;
    let journal = JsonOperationJournalRepository::new(JsonOperationJournalRepositoryOptions::new(
        data_root.join("journal"),
    )?);
    let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
        data_root.join("state"),
    )?);
    let deployment = VersionedDeploymentStore::new(DeploymentActivationOptions::new(
        target_directory.join(".turkuaz-installer"),
    )?);
    let workflow = InstallWorkflow::new(InstallWorkflowOptions::new(
        lock,
        Some(journal),
        state,
        deployment,
        data_root.join("staging"),
    )?);
    workflow.uninstall(&package_id, &target_path).await?;
    println!("Uninstalled package={package_id}");
    Ok(())
}

async fn launch_command() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(2).peekable();
    if arguments
        .peek()
        .is_some_and(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!(
            "Usage: turkuaz-installer launch --package-id ID --target DIR --data-root DIR [--executable RELATIVE_PATH] [-- APP_ARGS...]"
        );
        return Ok(());
    }

    let mut values = HashMap::new();
    let mut application_arguments = Vec::new();
    while let Some(flag) = arguments.next() {
        if flag == "--" {
            application_arguments.extend(arguments);
            break;
        }
        let Some(key) = flag.strip_prefix("--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Launch options must use --name value form; use -- before application arguments.",
            )
            .into());
        };
        let value = arguments.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "An option value is missing.")
        })?;
        if values.insert(key.to_owned(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An option was provided more than once.",
            )
            .into());
        }
    }
    let allowed = ["package-id", "target", "data-root", "executable"];
    if values.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An unknown launch option was provided.",
        )
        .into());
    }

    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let target_directory = absolute_path(Path::new(required(&values, "target")?.trim()))?;
    let target_argument = target_directory.to_string_lossy().into_owned();
    let data_root = absolute_path(Path::new(required(&values, "data-root")?))?;
    recover_pending_journal(&package_id, &target_directory, &data_root).await?;
    let lock = FileOperationLockOptions::new(data_root.join("locks"))?;
    let _lock_lease = turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package_id)
        .map_err(|_| io::Error::other("Could not acquire package operation lock."))?;
    let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
        data_root.join("state"),
    )?);
    let installed = state
        .get(&package_id)
        .await?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Package is not installed."))?;
    if !installed
        .target_path()
        .eq_ignore_ascii_case(&target_argument)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Target path does not match the installed package state.",
        )
        .into());
    }

    let deployment = VersionedDeploymentStore::new(DeploymentActivationOptions::new(
        target_directory.join(".turkuaz-installer"),
    )?);
    let report = deployment
        .verify_current(&package_id)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Active deployment is missing."))?;
    if report.active().version() != installed.version() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Installed state and active deployment version do not match.",
        )
        .into());
    }

    let executable_relative = values
        .get("executable")
        .map(String::as_str)
        .or(report.active().entry_point())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Package has no declared entry point; provide --executable RELATIVE_PATH.",
            )
        })?;
    let executable_relative_path = Path::new(executable_relative);
    if executable_relative_path.is_absolute()
        || executable_relative.starts_with('/')
        || executable_relative.starts_with('\\')
        || executable_relative.contains(':')
        || executable_relative.contains('\\')
        || executable_relative_path
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Executable must be a safe relative path using forward slashes.",
        )
        .into());
    }

    let canonical_deployment = std::fs::canonicalize(report.active().directory())?;
    let executable_path = report.active().directory().join(executable_relative_path);
    let canonical_executable = std::fs::canonicalize(&executable_path)?;
    if !canonical_executable.starts_with(&canonical_deployment)
        || !std::fs::metadata(&canonical_executable)?.is_file()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Executable must resolve to a regular file inside the active deployment.",
        )
        .into());
    }

    let child = process::Command::new(&canonical_executable)
        .args(application_arguments)
        .current_dir(&canonical_deployment)
        .spawn()?;
    println!(
        "Started package={} version={} pid={}",
        package_id,
        report.active().version(),
        child.id()
    );
    Ok(())
}

async fn list_command() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(2).peekable();
    if arguments
        .peek()
        .is_some_and(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        println!("Usage: turkuaz-installer list --data-root DIR");
        return Ok(());
    }

    let mut values = HashMap::new();
    while let Some(flag) = arguments.next() {
        let Some(key) = flag.strip_prefix("--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "List options must use --name value form.",
            )
            .into());
        };
        let value = arguments.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "An option value is missing.")
        })?;
        if values.insert(key.to_owned(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An option was provided more than once.",
            )
            .into());
        }
    }
    if values.keys().any(|key| key != "data-root") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An unknown list option was provided.",
        )
        .into());
    }

    let data_root = absolute_path(Path::new(required(&values, "data-root")?))?;
    let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
        data_root.join("state"),
    )?);
    let lock = FileOperationLockOptions::new(data_root.join("locks"))?;
    let mut installed = state.list().await?;
    installed.sort_by(|left, right| left.package_id().as_str().cmp(right.package_id().as_str()));

    if installed.is_empty() {
        println!("No installed packages.");
        return Ok(());
    }
    for package in installed {
        let package_id = package.package_id().clone();
        let recovery_target = absolute_path(Path::new(package.target_path()))?;
        recover_pending_journal(&package_id, &recovery_target, &data_root).await?;
        let _lock_lease =
            turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package_id)
                .map_err(|_| io::Error::other("Could not acquire package operation lock."))?;
        let Some(package) = state.get(&package_id).await? else {
            continue;
        };
        let target_directory = absolute_path(Path::new(package.target_path()))?;
        let deployment = VersionedDeploymentStore::new(DeploymentActivationOptions::new(
            target_directory.join(".turkuaz-installer"),
        )?);
        let active = deployment.current(package.package_id())?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Installed state exists but active deployment is missing for package {}.",
                    package.package_id()
                ),
            )
        })?;
        if active.version() != package.version() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "Installed state and active deployment disagree for package {}.",
                    package.package_id()
                ),
            )
            .into());
        }
        println!(
            "{}\t{}\t{:?}\t{}",
            package.package_id(),
            package.version(),
            package.channel(),
            package.target_path()
        );
    }
    Ok(())
}

async fn verify_command(retention_only: bool) -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args().skip(2).peekable();
    if arguments
        .peek()
        .is_some_and(|argument| matches!(argument.as_str(), "--help" | "-h"))
    {
        let command = if retention_only {
            "retention-plan"
        } else {
            "verify"
        };
        println!("Usage: turkuaz-installer {command} --package-id ID --target DIR --data-root DIR");
        if retention_only {
            println!("Optional: --audit-key DIRECTORY_KEY --audit-version SEMVER");
            println!("Signed audit: --audit-bundle FILE.tzsetup --audit-trust-store POLICY.yaml");
            println!("Read-only cleanup preview: --preview-cleanup YES (requires signed audit)");
        }
        return Ok(());
    }

    let mut values = HashMap::new();
    while let Some(flag) = arguments.next() {
        let Some(key) = flag.strip_prefix("--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Verify options must use --name value form.",
            )
            .into());
        };
        let value = arguments.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "An option value is missing.")
        })?;
        if values.insert(key.to_owned(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An option was provided more than once.",
            )
            .into());
        }
    }
    let allowed: &[&str] = if retention_only {
        &[
            "package-id",
            "target",
            "data-root",
            "audit-key",
            "audit-version",
            "audit-bundle",
            "audit-trust-store",
            "preview-cleanup",
        ]
    } else {
        &["package-id", "target", "data-root"]
    };
    if values.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An unknown verify option was provided.",
        )
        .into());
    }

    let audit = match (values.get("audit-key"), values.get("audit-version")) {
        (Some(key), Some(version)) => Some((key, SemanticVersion::parse(version)?)),
        (None, None) => None,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Retention audit requires both --audit-key and --audit-version.",
            )
            .into());
        }
    };
    let signed_audit = match (values.get("audit-bundle"), values.get("audit-trust-store")) {
        (Some(bundle), Some(trust)) if audit.is_some() => Some((bundle, trust)),
        (None, None) => None,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Signed audit requires audit key, version, bundle and trust store.",
            )
            .into());
        }
    };
    let preview_cleanup = match values.get("preview-cleanup").map(String::as_str) {
        None => false,
        Some("YES") if signed_audit.is_some() => true,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Cleanup preview requires --preview-cleanup YES and signed audit options.",
            )
            .into());
        }
    };
    let package_id = PackageId::parse(required(&values, "package-id")?)?;
    let target_directory = absolute_path(Path::new(required(&values, "target")?.trim()))?;
    let target_argument = target_directory.to_string_lossy().into_owned();
    let data_root = absolute_path(Path::new(required(&values, "data-root")?))?;
    if !retention_only {
        recover_pending_journal(&package_id, &target_directory, &data_root).await?;
    }
    let lock = FileOperationLockOptions::new(data_root.join("locks"))?;
    let _lock_lease = turkuaz_installer_operation_lock::acquire_package_lock(&lock, &package_id)
        .map_err(|_| io::Error::other("Could not acquire package operation lock."))?;

    if retention_only {
        let journal = JsonOperationJournalRepository::new(
            JsonOperationJournalRepositoryOptions::new(data_root.join("journal"))?,
        );
        if journal.get(&package_id).await?.is_some() {
            return Err(io::Error::other(
                "Pending journal requires explicit recovery before retention planning.",
            )
            .into());
        }
    }

    let state = JsonInstallStateRepository::new(JsonInstallStateRepositoryOptions::new(
        data_root.join("state"),
    )?);
    let installed = state.get(&package_id).await?;
    if installed.as_ref().is_some_and(|installed| {
        !installed
            .target_path()
            .eq_ignore_ascii_case(&target_argument)
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Target path does not match the installed package state.",
        )
        .into());
    }
    let deployment = VersionedDeploymentStore::new(DeploymentActivationOptions::new(
        target_directory.join(".turkuaz-installer"),
    )?);
    let report = deployment.verify_current(&package_id)?;

    let (installed, report) = match (installed, report) {
        (Some(installed), Some(report)) => (installed, report),
        (None, None) => {
            return Err(
                io::Error::new(io::ErrorKind::NotFound, "Package is not installed.").into(),
            );
        }
        (Some(_), None) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Installed state exists but the active deployment is missing.",
            )
            .into());
        }
        (None, Some(_)) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "An active deployment exists without installed state.",
            )
            .into());
        }
    };
    if report.active().version() != installed.version() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Installed state and verified active deployment version do not match.",
        )
        .into());
    }

    if retention_only {
        if let Some((key, version)) = audit {
            let count = if let Some((bundle, trust)) = signed_audit {
                let bundle_path = absolute_path(Path::new(bundle))?;
                let trust_path = absolute_path(Path::new(trust))?;
                let bundle = verified_bundle::load(
                    bundle_path,
                    &trust_path,
                    &data_root,
                    &package_id,
                    Some(&version),
                )
                .await?;
                let stage_path = bundle.extraction_root().join("audit-payload");
                let release = bundle.release;
                let stage = turkuaz_installer_package_engine::stage_full_package(
                    bundle.artifact,
                    &release,
                    stage_path,
                    PackageExtractionLimits::default(),
                )
                .await?;
                let mut audited = deployment.audit_inactive_signed_pinned(key, &stage)?;
                let count = audited.files.len();
                if preview_cleanup {
                    use turkuaz_installer_operation_journal::{
                        RetentionCleanupPlan, RetentionFile, RetentionIdentity,
                    };
                    let windows_active_identity =
                        audited.pin_protected_directory(report.active().directory())?;
                    let windows_rollback_identity = match report.active().previous_directory() {
                        Some(directory) => audited.pin_protected_directory(directory)?,
                        None => None,
                    };
                    let current = deployment.current(&package_id)?;
                    if current.as_ref() != Some(report.active()) {
                        return Err(io::Error::other(
                            "Protected deployment changed during cleanup preview.",
                        )
                        .into());
                    }
                    let active_key = report
                        .active()
                        .directory()
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or_else(|| io::Error::other("Invalid active directory key"))?
                        .to_owned();
                    let rollback_key = report
                        .active()
                        .previous_directory()
                        .map(|directory| {
                            directory
                                .file_name()
                                .and_then(|name| name.to_str())
                                .map(str::to_owned)
                                .ok_or_else(|| io::Error::other("Invalid rollback directory key"))
                        })
                        .transpose()?;
                    let files: Vec<_> = audited
                        .files
                        .iter()
                        .map(|file| RetentionFile {
                            path: file.path.clone(),
                            size_bytes: file.size_bytes,
                            sha256: file.sha256.clone(),
                            windows_file_identity: file.windows_file_identity.clone(),
                        })
                        .collect();
                    let inventory_sha256 = RetentionCleanupPlan::inventory_sha256(&files)?;
                    let plan = RetentionCleanupPlan::new(
                        RetentionIdentity {
                            directory_key: key.clone(),
                            windows_root_identity: audited.windows_root_identity.clone(),
                            active_key,
                            windows_active_identity,
                            rollback_key,
                            windows_rollback_identity,
                            artifact_sha256: release.artifact().digest().to_string(),
                            trust_policy_sha256: bundle.trust_policy_sha256,
                            inventory_sha256,
                        },
                        files,
                    )?;
                    let encoded = serde_json::to_vec(&plan)?;
                    if encoded.len() > 900 * 1024 {
                        return Err(
                            io::Error::other("Cleanup preview exceeds plan size limit.").into()
                        );
                    }
                    println!(
                        "Cleanup preview: files={} plan-sha256={:x}",
                        plan.files().len(),
                        Sha256::digest(&encoded)
                    );
                    println!("Preview only; no cleanup journal or deletion was created.");
                }
                // The audit result owns the verified handles until this point.
                drop(audited);
                println!("Inactive publication matches verified signed package.");
                if cfg!(windows) {
                    println!(
                        "Windows handle preflight: verified DELETE access, no deletion performed."
                    );
                }
                count
            } else {
                deployment.audit_inactive_publication(&package_id, key, &version)?
            };
            println!(
                "Inactive publication matches local inventory: key={key} version={version} files={count}"
            );
            if cfg!(windows) {
                println!("Running binary check: no use reported at query time.");
            } else {
                println!("Running binary check: unavailable on this platform.");
            }
            println!("Read-only audit; no deletion authority granted.");
            return Ok(());
        }
        for entry in deployment.retention_plan(&package_id)? {
            println!(
                "role={} directory={:?}",
                entry.role.as_str(),
                entry.directory
            );
        }
        println!("Read-only retention plan; no deployment files were deleted.");
        return Ok(());
    }

    println!(
        "Deployment files match the recorded inventory: package={} version={} files={} directory={}",
        package_id,
        report.active().version(),
        report.verified_file_count(),
        report.active().directory().display()
    );
    Ok(())
}

fn parse_arguments() -> Result<(InstallerOperationType, HashMap<String, String>), io::Error> {
    let mut arguments = std::env::args().skip(1);
    let operation = match arguments.next().as_deref() {
        Some("install") => InstallerOperationType::Install,
        Some("update") => InstallerOperationType::Update,
        Some("repair") => InstallerOperationType::Repair,
        Some("rollback") => InstallerOperationType::Rollback,
        Some("--help" | "-h") => {
            print_root_help();
            process::exit(0);
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected install, update, repair, or rollback command. Use --help for usage.",
            ));
        }
    };

    let mut values = HashMap::new();
    while let Some(flag) = arguments.next() {
        let Some(key) = flag.strip_prefix("--") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Arguments after the command must use --name value form.",
            ));
        };
        let value = arguments.next().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "An option value is missing.")
        })?;
        if values.insert(key.to_owned(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "An option was provided more than once.",
            ));
        }
    }

    let allowed = [
        "package-id",
        "manifest-url",
        "signature-url",
        "trust-store",
        "target",
        "data-root",
    ];
    if values.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "An unknown option was provided.",
        ));
    }
    for key in allowed {
        required(&values, key)?;
    }
    Ok((operation, values))
}

fn required<'a>(values: &'a HashMap<String, String>, key: &str) -> Result<&'a str, io::Error> {
    values
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Required option --{key} is missing."),
            )
        })
}

/// @dev-id BRK-CLI-RELEASE-URL-001
/// @purpose Reject URL userinfo and fragments before fetching signed metadata.
/// @contract Query parameters remain supported by online install commands.
/// check-release-source deliberately has a stricter query-free contract.
fn parse_https_url(value: &str) -> Result<Url, io::Error> {
    let url = Url::parse(value)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "A source URL is invalid."))?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Manifest and signature URLs must use HTTPS.",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Manifest and signature URLs must not contain credentials or fragments.",
        ));
    }
    Ok(url)
}

/// @dev-id BRK-CLI-HTTPS-REDIRECT-001
/// @purpose Prevent signed metadata downloads from following credentialed
/// or downgraded redirect URLs, with the existing ten-hop limit.
/// @contract Other HTTPS redirects, including query strings, remain supported.
fn safe_release_redirect(url: &Url, previous_hops: usize) -> bool {
    previous_hops < 10
        && url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

async fn read_bounded_https(
    client: &Client,
    url: &Url,
    maximum_bytes: usize,
) -> Result<(Vec<u8>, u64), io::Error> {
    let mut response = client
        .get(url.clone())
        .send()
        .await
        .map_err(|_| io::Error::other("HTTPS source request failed."))?
        .error_for_status()
        .map_err(|_| io::Error::other("HTTPS source returned an unsuccessful status."))?;
    if response
        .content_length()
        .is_some_and(|length| length > maximum_bytes as u64)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTPS source exceeds its configured size limit.",
        ));
    }
    let declared_length = response.content_length();
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| io::Error::other("HTTPS source response could not be read."))?
    {
        let next_length = (bytes.len() as u64)
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Source size overflowed."))?;
        if next_length > maximum_bytes as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTPS source exceeds its configured size limit.",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let actual_length = bytes.len() as u64;
    if declared_length.is_some_and(|length| length != actual_length) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "HTTPS source length does not match its Content-Length.",
        ));
    }
    Ok((bytes, actual_length))
}

fn default_data_root() -> PathBuf {
    let local_app_data = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    local_app_data.join("TurkuazInstaller")
}

fn absolute_path(path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "A configured path cannot be empty.",
        ));
    }
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}
struct DownloadedArtifactGuard(PathBuf);

impl Drop for DownloadedArtifactGuard {
    fn drop(&mut self) {
        if let Some(download_directory) = self.0.parent() {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_dir(download_directory);
        }
    }
}

#[cfg(test)]
mod web_release_source_tests {
    use super::*;

    #[test]
    fn online_manifest_url_validation_rejects_credentials_and_fragments() {
        for invalid in [
            "http://updates.example.test/channel.yaml",
            "file:///tmp/channel.yaml",
            "https://user@updates.example.test/channel.yaml",
            "https://user:password@updates.example.test/channel.yaml",
            "https://updates.example.test/channel.yaml#fragment",
        ] {
            assert!(parse_https_url(invalid).is_err(), "accepted {invalid}");
        }

        assert!(parse_https_url("https://updates.example.test/channel.yaml").is_ok());
        // Do not silently break existing online releases with query-based URLs.
        assert!(parse_https_url("https://updates.example.test/channel.yaml?version=2").is_ok());
    }

    #[test]
    fn signed_metadata_redirect_policy_stays_https_and_credential_free() {
        for rejected in [
            "http://updates.example.test/next.yaml",
            "https://user@updates.example.test/next.yaml",
            "https://user:password@updates.example.test/next.yaml",
            "https://updates.example.test/next.yaml#fragment",
        ] {
            let url = Url::parse(rejected).expect("parse test URL");
            assert!(!safe_release_redirect(&url, 0), "followed {rejected}");
        }
        let safe = Url::parse("https://updates.example.test/next.yaml?version=2")
            .expect("parse safe test URL");
        assert!(safe_release_redirect(&safe, 0));
        assert!(safe_release_redirect(&safe, 9));
        assert!(!safe_release_redirect(&safe, 10));
    }

    #[test]
    fn check_release_source_rejects_unsafe_urls_without_network_io() {
        assert!(validate_release_probe_url("https://updates.example.test/stable.yaml").is_ok());
        for invalid in [
            "",
            "http://updates.example.test/stable.yaml",
            "file:///tmp/stable.yaml",
            "https://user:password@updates.example.test/stable.yaml",
            "https://updates.example.test/stable.yaml?token=secret",
            "https://updates.example.test/stable.yaml#fragment",
        ] {
            assert!(validate_release_probe_url(invalid).is_err());
        }
    }
}
