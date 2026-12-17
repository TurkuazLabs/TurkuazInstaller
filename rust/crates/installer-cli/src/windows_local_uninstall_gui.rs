// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/windows_local_uninstall_gui.rs
// Amac: Windows yuklu uygulamalar kaydindan cagirilabilen guvenli kaldirma sihirbazi
// Modul - Rust Windows Uninstall Presentation
// Version: 0.1.8
// Aciklama: Acik uygulama uyarisi, kapatip yeniden dene ve korumali kaldirma
// Bagimli Oldugu Katman: Presentation | Application

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Duration,
};

use eframe::egui;
use turkuaz_installer_package_engine::{
    LOCAL_INSTALL_RUNNING_APPLICATION_ERROR, PackageEngineError, uninstall_local_install,
};
use windows::Win32::UI::Shell::FOLDERID_ProgramFiles;

use crate::{
    setup_appearance::{self, Appearance},
    setup_window_layout::{ACTION_HEIGHT, GAP_SM, GAP_XS, configure_compact_style},
    windows_elevation::request_elevated_uninstall,
    windows_install_scope::{
        InstallScope, current_process_is_elevated, known_folder, validate_install_scope,
    },
    windows_local_registration::{
        LocalRegistration, cleanup_after_uninstall, finalize_uninstaller, read_registration,
    },
    windows_shortcuts::uninstall_display_label,
};

const RUNNING_APPLICATION_WARNING: &str = "Uygulama hâlâ çalışıyor. Önce uygulamayı ve açık pencerelerini kapatın, ardından tekrar deneyin. Kaldırma başlatılmadı; kurulum dosyaları ve kayıtları korundu.";

enum UninstallPhase {
    Confirm,
    Running,
    Result,
}

struct UninstallResult {
    message: String,
    _pending_removal: Option<crate::windows_uninstaller_cleanup::PendingUninstallerRemoval>,
}

struct UninstallApp {
    record: LocalRegistration,
    manifest: PathBuf,
    phase: UninstallPhase,
    confirmed: bool,
    appearance: Appearance,
    worker: Option<Receiver<Result<UninstallResult, String>>>,
    result: Option<Result<UninstallResult, String>>,
}

impl UninstallApp {
    fn new(manifest: PathBuf) -> Result<Self, String> {
        let record = read_registration(&manifest)?;
        if record.scope() == InstallScope::AllUsers {
            let program_files = known_folder(&FOLDERID_ProgramFiles)?;
            validate_install_scope(
                InstallScope::AllUsers,
                record.target(),
                &program_files,
                true,
            )?;
        }
        Ok(Self {
            record,
            manifest,
            phase: UninstallPhase::Confirm,
            confirmed: false,
            appearance: setup_appearance::load(),
            worker: None,
            result: None,
        })
    }

    fn begin(&mut self, context: &egui::Context) {
        if !self.confirmed || self.worker.is_some() {
            return;
        }
        if self.record.scope() == InstallScope::AllUsers && !current_process_is_elevated() {
            match request_elevated_uninstall(
                &std::env::current_exe().unwrap_or_default(),
                &self.manifest,
            ) {
                Ok(()) => context.send_viewport_cmd(egui::ViewportCommand::Close),
                Err(error) => self.result = Some(Err(error)),
            }
            return;
        }
        let record = self.record.clone();
        let manifest = self.manifest.clone();
        let (sender, receiver) = mpsc::channel();
        self.worker = Some(receiver);
        self.phase = UninstallPhase::Running;
        thread::spawn(move || {
            let result = read_registration(&manifest).and_then(|latest| {
                if latest.package_id() != record.package_id()
                    || latest.target() != record.target()
                    || latest.scope() != record.scope()
                    || !latest.same_uninstaller(&record)
                {
                    return Err("Kaldırma envanteri işlem sırasında değişti.".into());
                }
                if latest.scope() == InstallScope::AllUsers && !current_process_is_elevated() {
                    return Err("Tüm kullanıcılar kaldırması yönetici yetkisi gerektirir.".into());
                }
                // HKCU belongs to the account running the uninstaller. For
                // all-users installations UAC may switch to an administrator
                // account, so its HKCU cannot represent other users' browsers.
                let native_host = if latest.scope() == InstallScope::CurrentUser {
                    crate::windows_owned_browser_cleanup::preflight(
                        latest.package_id(),
                        latest.target(),
                    )?
                } else {
                    None
                };
                let summary = uninstall_local_install(latest.target(), latest.package_id())
                    .map_err(|error| match error {
                        PackageEngineError::InvalidPackage(reason)
                            if reason == LOCAL_INSTALL_RUNNING_APPLICATION_ERROR =>
                        {
                            RUNNING_APPLICATION_WARNING.to_owned()
                        }
                        other => format!("Dosyalar güvenli biçimde kaldırılamadı: {other}"),
                    })?;
                let native_warnings = native_host
                    .map(crate::windows_owned_browser_cleanup::remove_verified)
                    .unwrap_or_default();
                let cleanup = cleanup_after_uninstall(&latest);
                let mut warnings = cleanup.warnings;
                warnings.extend(native_warnings);
                if latest.scope() == InstallScope::AllUsers
                    && latest.package_id() == "com.turkuazlabs.passwordmanager"
                {
                    warnings.push("Tum kullanicilar kurulumunda diger hesaplarin HKCU Native Messaging kayitlari otomatik kaldirilmaz.".into());
                }
                let pending_removal = if cleanup.registry_removed {
                    let (pending, cleanup_warnings) = finalize_uninstaller(&latest, &manifest);
                    warnings.extend(cleanup_warnings);
                    pending
                } else {
                    None
                };
                let mut message = format!(
                    "{}: {} uygulama dosyası kaldırıldı.",
                    latest.display_name(),
                    summary.removed_files
                );
                if summary.retained_unknown_files {
                    message.push_str("\nKullanıcıya ait veya tanınmayan diğer dosyalar korundu.");
                }
                if !warnings.is_empty() {
                    message.push_str("\nWindows bütünleşmesi uyarıları: ");
                    message.push_str(&warnings.join("; "));
                }
                if pending_removal.is_some() {
                    message.push_str("\nKaldırıcı bu pencere kapandığında temizlenecek.");
                }
                Ok(UninstallResult {
                    message,
                    _pending_removal: pending_removal,
                })
            });
            let _ = sender.send(result);
        });
    }

    fn poll(&mut self, context: &egui::Context) {
        let Some(receiver) = &self.worker else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                self.result = Some(result);
                self.worker = None;
                self.phase = UninstallPhase::Result;
            }
            Err(TryRecvError::Disconnected) => {
                self.result = Some(Err("Kaldırma işlemi beklenmedik biçimde durdu.".into()));
                self.worker = None;
                self.phase = UninstallPhase::Result;
            }
            Err(TryRecvError::Empty) => {
                context.request_repaint_after(Duration::from_millis(100));
            }
        }
    }
}

impl eframe::App for UninstallApp {
    fn ui(&mut self, root_ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let context = &root_ui.ctx().clone();
        self.poll(context);
        setup_appearance::apply(context, self.appearance, None);
        root_ui.reset_style();
        if self.worker.is_some() && context.input(|input| input.viewport().close_requested()) {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }

        egui::TopBottomPanel::top("uninstall_header").show_inside(root_ui, |ui| {
            ui.add_space(GAP_SM);
            ui.heading(uninstall_display_label(self.record.display_name()));
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{} · {}",
                    self.record.package_id(),
                    self.record.display_version()
                ));
                ui.separator();
                setup_appearance::choose(ui, &mut self.appearance, false);
            });
            ui.add_space(GAP_XS);
            ui.separator();
        });
        egui::TopBottomPanel::bottom("uninstall_actions").show_inside(root_ui, |ui| {
            ui.separator();
            ui.add_space(GAP_XS);
            // Limit the footer to a button row; the body needs the remaining height.
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), ACTION_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| match self.phase {
                    UninstallPhase::Confirm => {
                        if ui
                            .add_enabled(
                                self.confirmed,
                                egui::Button::new("Uygulamayı kaldır")
                                    .min_size(egui::vec2(175.0, ACTION_HEIGHT)),
                            )
                            .clicked()
                        {
                            self.begin(context);
                        }
                        if ui
                            .add_sized([95.0, ACTION_HEIGHT], egui::Button::new("Vazgeç"))
                            .clicked()
                        {
                            context.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    UninstallPhase::Running => {
                        ui.label("Güvenli kaldırma sürüyor…");
                    }
                    UninstallPhase::Result => {
                        if ui
                            .add_sized([110.0, ACTION_HEIGHT], egui::Button::new("Kapat"))
                            .clicked()
                        {
                            context.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if matches!(
                            &self.result,
                            Some(Err(error)) if error == RUNNING_APPLICATION_WARNING
                        ) && ui
                            .add_sized([150.0, ACTION_HEIGHT], egui::Button::new("Tekrar dene"))
                            .clicked()
                        {
                            self.result = None;
                            self.confirmed = false;
                            self.phase = UninstallPhase::Confirm;
                        }
                    }
                },
            );
        });
        egui::CentralPanel::default().show_inside(root_ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("uninstall_page")
                .auto_shrink([false, false])
                .show(ui, |ui| {
            ui.add_space(GAP_SM);
            match self.phase {
                UninstallPhase::Confirm => {
                    egui::Frame::group(ui.style())
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.strong("Kaldırılacak uygulama");
                            ui.label(self.record.display_name());
                            ui.add_space(GAP_XS);
                            ui.strong("Kurulum konumu");
                            ui.label(self.record.target().display().to_string());
                        });
                    ui.add_space(GAP_SM);
                    ui.label("Yalnızca kurulum envanterinde kayıtlı ve değiştirilmemiş uygulama dosyaları kaldırılır.");
                    ui.label("Kullanıcı dosyaları, değiştirilmiş dosyalar ve yabancı kısayollar korunur.");
                    ui.label("Uygulama açıkken kaldırma başlatılmaz; uygulamayı kapatıp yeniden deneyebilirsiniz.");
                    if self.record.scope() == InstallScope::AllUsers {
                        ui.colored_label(
                            setup_appearance::warning(ui),
                            "Tüm kullanıcılar kurulumu Windows yönetici onayı gerektirir.",
                        );
                    }
                    ui.add_space(GAP_SM);
                    ui.checkbox(&mut self.confirmed, "Bu uygulamayı kaldırmayı onaylıyorum.");
                    if let Some(Err(error)) = &self.result {
                        ui.colored_label(setup_appearance::error(ui), error);
                    }
                }
                UninstallPhase::Running => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Dosyalar ve kısayol sahipliği doğrulanıyor, uygulama kaldırılıyor…");
                    });
                }
                UninstallPhase::Result => {
                    match &self.result {
                        Some(Ok(result)) => {
                            ui.heading("Kaldırma tamamlandı");
                            ui.add_space(GAP_SM);
                            ui.label(&result.message);
                        }
                        Some(Err(message)) => {
                            ui.heading("Kaldırma tamamlanamadı");
                            ui.add_space(GAP_SM);
                            ui.colored_label(setup_appearance::error(ui), message);
                            if message == RUNNING_APPLICATION_WARNING {
                                ui.label("Uygulama kapandıktan sonra 'Tekrar dene' seçeneğini kullanabilirsiniz.");
                            } else {
                                ui.label("Hata nedeniyle kaldırma tamamlanmamış olabilir; kurulum dosyalarını ve kayıtlarını kontrol edin.");
                            }
                        }
                        None => {}
                    }
                }
            }
                });
        });
    }
}

/// @dev-id BRK-WIN-UNINSTALL-GUI-001
/// @purpose Dedicated removal UI invoked from registered Windows Apps
/// entry, never from the signed installation lifecycle.
pub(super) fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args_os().collect::<Vec<_>>();
    if args.len() != 4 || args[1] != "uninstall-local-gui" || args[2] != "--registration" {
        return Err("Kaldırıcı parametreleri eksik veya geçersiz.".into());
    }
    let manifest = Path::new(&args[3]).to_path_buf();
    let app = UninstallApp::new(manifest)?;
    let window_title = uninstall_display_label(app.record.display_name());
    eframe::run_native(
        &window_title,
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([640.0, 460.0])
                .with_min_inner_size([560.0, 420.0]),
            ..Default::default()
        },
        Box::new(move |creation| {
            configure_compact_style(&creation.egui_ctx);
            setup_appearance::apply(&creation.egui_ctx, app.appearance, None);
            if let Err(error) = crate::setup_window_layout::center_on_work_area(creation) {
                eprintln!("TI-GUI-001: uninstall window placement failed: {error}");
            }
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}
