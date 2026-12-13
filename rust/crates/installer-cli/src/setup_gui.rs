// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/setup_gui.rs
// Amac: Self-extracting Turkuaz setup icin Windows masaustu kurulum sihirbazini sunmak
// Modul - Rust GUI Module
// Version: 0.3.4
// Aciklama: GUI'den install, update, repair, rollback ve onayli uninstall islemlerini yonetir
// Bagimli Oldugu Katman: Presentation | Application

use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    thread::JoinHandle,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use eframe::egui;
use turkuaz_installer_domain::package_id::PackageId;
use turkuaz_installer_package_engine::{
    SetupThemeConfig, SetupThemePalette, read_embedded_setup_theme,
};
use url::Url;

use crate::web_setup::{self, WebSetupConfig};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum AppearancePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl AppearancePreference {
    const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    const fn label(self) -> &'static str {
        match self {
            Self::System => "Sistem",
            Self::Light => "Açık",
            Self::Dark => "Koyu",
        }
    }

    const fn preference(self) -> egui::ThemePreference {
        match self {
            Self::System => egui::ThemePreference::System,
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupOperation {
    Install,
    Update,
    Repair,
    Rollback,
    Uninstall,
}

impl SetupOperation {
    const ALL: [Self; 5] = [
        Self::Install,
        Self::Update,
        Self::Repair,
        Self::Rollback,
        Self::Uninstall,
    ];

    const fn command_value(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Update => "update",
            Self::Repair => "repair",
            Self::Rollback => "rollback",
            Self::Uninstall => "uninstall",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Install => "Kur",
            Self::Update => "Güncelle",
            Self::Repair => "Onar",
            Self::Rollback => "Önceki sürüme dön",
            Self::Uninstall => "Kaldır",
        }
    }

    const fn description(self) -> &'static str {
        match self {
            Self::Install => "İmzalı bir paketi bu bilgisayara kurun.",
            Self::Update => "Kurulu paketi imzalı daha yeni bir sürüme taşıyın.",
            Self::Repair => "Kurulu sürümü temiz bir dağıtımla yeniden kurun.",
            Self::Rollback => "İmzalı yayın politikası izin veriyorsa önceki sürüme dönün.",
            Self::Uninstall => "Yalnızca bu paketin yönettiği dosyaları kaldırın.",
        }
    }

    const fn action_label(self) -> &'static str {
        match self {
            Self::Install => "Kur ve doğrula",
            Self::Update => "Güncellemeyi başlat",
            Self::Repair => "Onarımı başlat",
            Self::Rollback => "Önceki sürüme dön",
            Self::Uninstall => "Paketi kaldır",
        }
    }
}

// BRK-WEB-INSTALLER-SOURCE: transport selection must preserve signed-release validation.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum InstallSource {
    #[default]
    Offline,
    Online,
}

impl InstallSource {
    const fn label(self) -> &'static str {
        match self {
            Self::Offline => "Tam Kurulum (paket içinden)",
            Self::Online => "Çevrimiçi Kurulum (internet üzerinden)",
        }
    }
}

fn validate_https_release_url(value: &str) -> Result<(), String> {
    let url = Url::parse(value.trim())
        .map_err(|_| "Yayın bağlantısı geçerli bir URL olmalıdır.".to_owned())?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Yayın bağlantısı kullanıcı bilgisi veya fragment içermeyen HTTPS adresi olmalıdır."
                .to_owned(),
        );
    }
    Ok(())
}

fn validate_online_source(
    source: InstallSource,
    manifest_url: &str,
    signature_url: &str,
) -> Result<(), String> {
    if source == InstallSource::Online {
        validate_https_release_url(manifest_url)
            .map_err(|error| format!("Manifest URL: {error}"))?;
        validate_https_release_url(signature_url).map_err(|error| format!("İmza URL: {error}"))?;
    }
    Ok(())
}

fn backend_subcommand(source: InstallSource, operation: &str) -> &str {
    if operation == "uninstall" || source == InstallSource::Online {
        operation
    } else {
        "install-self"
    }
}

struct SetupApp {
    step: usize,
    package_id: String,
    trust_store: String,
    install_source: InstallSource,
    manifest_url: String,
    signature_url: String,
    web_configuration: Option<WebSetupConfig>,
    target: String,
    data_root: String,
    operation: SetupOperation,
    appearance: AppearancePreference,
    setup_theme: SetupThemeConfig,
    result_receiver: Option<Receiver<Result<String, String>>>,
    cancel_sender: Option<Sender<()>>,
    status: Option<(bool, String)>,
    operation_completed: bool,
    cancel_requested: bool,
    recovery_blocked: bool,
    uninstall_confirmed: bool,
}

impl Default for SetupApp {
    fn default() -> Self {
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let executable = std::env::current_exe().ok();
        let trust_store = executable
            .as_ref()
            .and_then(|path| path.parent())
            .map(|parent| parent.join("manifest-trust.yaml"))
            .unwrap_or_else(|| PathBuf::from("manifest-trust.yaml"));

        Self {
            step: 0,
            package_id: String::new(),
            trust_store: trust_store.to_string_lossy().into_owned(),
            install_source: InstallSource::Offline,
            manifest_url: String::new(),
            signature_url: String::new(),
            web_configuration: None,
            target: local_app_data
                .join("Programs")
                .join("TurkuazLabs")
                .join("TurkuazInstaller")
                .to_string_lossy()
                .into_owned(),
            data_root: local_app_data
                .join("TurkuazInstaller")
                .to_string_lossy()
                .into_owned(),
            operation: SetupOperation::Install,
            appearance: AppearancePreference::System,
            setup_theme: SetupThemeConfig::default(),
            result_receiver: None,
            cancel_sender: None,
            status: None,
            operation_completed: false,
            cancel_requested: false,
            recovery_blocked: false,
            uninstall_confirmed: false,
        }
    }
}

pub fn run_with_recovery_summary(recovered_count: usize) -> eframe::Result {
    let message = if recovered_count == 0 {
        "Başlangıçta bekleyen işlem bulunamadı.".to_owned()
    } else {
        format!("Başlangıçta {recovered_count} bekleyen işlem güvenli duruma getirildi.")
    };
    run_with_startup_notice(Some((true, message)))
}

pub fn run_with_recovery_error(message: String) -> eframe::Result {
    run_with_startup_notice(Some((false, message)))
}

fn run_with_startup_notice(notice: Option<(bool, String)>) -> eframe::Result {
    // A corrupt embedded config must block startup rather than fallback to offline.
    let web_result = std::env::current_exe()
        .map_err(|error| error.to_string())
        .and_then(|path| web_setup::read_web_setup(&path).map_err(|error| error.to_string()));
    let setup_theme = match &web_result {
        Ok(Some(config)) => {
            SetupThemeConfig::from_json(config.theme_json.as_bytes()).unwrap_or_default()
        }
        _ => std::env::current_exe()
            .ok()
            .and_then(|path| read_embedded_setup_theme(path).ok().flatten())
            .unwrap_or_default(),
    };
    let window_title = format!(
        "{} v{}",
        setup_theme.brand_name(),
        env!("CARGO_PKG_VERSION")
    );
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(crate::setup_window_layout::DEFAULT_INNER_SIZE)
            .with_min_inner_size(crate::setup_window_layout::MIN_SIGNED_INNER_SIZE)
            .with_title(window_title.clone()),
        ..Default::default()
    };
    eframe::run_native(
        &window_title,
        options,
        Box::new(move |creation_context| {
            let mut app = SetupApp {
                setup_theme,
                ..SetupApp::default()
            };
            match web_result {
                Ok(Some(config)) => {
                    app.package_id = config.package_id.clone();
                    app.manifest_url = config.manifest_url.clone();
                    app.signature_url = config.signature_url.clone();
                    app.target = config.install_target.clone();
                    app.install_source = InstallSource::Online;
                    app.trust_store.clear();
                    app.web_configuration = Some(config);
                }
                Err(error) => {
                    app.recovery_blocked = true;
                    app.status = Some((
                        false,
                        format!("WebSetup yapılandırması doğrulanamadı: {error}"),
                    ));
                }
                Ok(None) => {}
            }
            creation_context
                .egui_ctx
                .set_theme(app.appearance.preference());
            crate::setup_window_layout::configure_compact_style(&creation_context.egui_ctx);
            apply_setup_palette(&creation_context.egui_ctx, &app.setup_theme);
            if let Some((succeeded, message)) = notice {
                if !app.recovery_blocked {
                    app.recovery_blocked = !succeeded;
                    app.status = Some((succeeded, message));
                }
            }
            Ok(Box::new(app))
        }),
    )
}

impl eframe::App for SetupApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();
        let is_working = self.result_receiver.is_some();

        if is_working && context.input(|input| input.viewport().close_requested()) {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }

        let mut start_requested = false;
        let mut next_requested = false;
        let mut back_requested = false;
        let mut close_requested = false;
        let mut appearance_changed = false;

        // Reserve navigation space outside CentralPanel before scroll layout.
        // This keeps Devam et/Ileri/Geri/Vazgec visible on Windows DPI scaling.
        egui::TopBottomPanel::bottom("setup_navigation_footer")
            .resizable(false)
            .show(context, |ui| {
                ui.add_space(crate::setup_window_layout::GAP_XS);
                ui.separator();
                ui.add_space(crate::setup_window_layout::GAP_XS);

                ui.horizontal(|ui| {
                    if is_working {
                        ui.label("Kurulum sürüyor");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("İşlemi iptal et").clicked() {
                                self.request_cancel();
                            }
                        });
                    } else {
                        if ui.button("Vazgeç").clicked() {
                            close_requested = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let completed_successfully = self.operation_completed;
                            let primary_label = if self.step == 0 {
                                "Devam et"
                            } else if self.step < 3 {
                                "İleri"
                            } else if completed_successfully {
                                "Tamamlandı"
                            } else {
                                self.operation.action_label()
                            };
                            let primary_enabled = !self.recovery_blocked
                                && !completed_successfully
                                && (self.step < 3
                                    || self.operation != SetupOperation::Uninstall
                                    || self.uninstall_confirmed);
                            if ui
                                .add_enabled(
                                    primary_enabled,
                                    crate::setup_window_layout::primary_action(
                                        primary_label,
                                        egui_color(self.setup_theme.palette(context.style().visuals.dark_mode).accent),
                                        110.0,
                                    ),
                                )
                                .clicked()
                            {
                                if self.step < 3 {
                                    next_requested = true;
                                } else {
                                    start_requested = true;
                                }
                            }
                            if self.step > 0 && ui.button("Geri").clicked() {
                                back_requested = true;
                            }
                        });
                    }
                });
            });

        egui::CentralPanel::default().show(context, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new("T")
                        .size(24.0)
                        .strong()
                        .color(egui_color(self.setup_theme.palette(context.style().visuals.dark_mode).accent)),
                );
                ui.heading(self.setup_theme.brand_name());
                ui.label(self.setup_theme.subtitle());
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(if self.install_source == InstallSource::Online {
                    "Çevrimiçi kurulum"
                } else {
                    "Tam Kurulum"
                });
                ui.separator();
                ui.label("Görünüm");
                let previous_appearance = self.appearance;
                egui::ComboBox::from_id_salt("setup-appearance")
                    .selected_text(self.appearance.label())
                    .width(94.0)
                    .show_ui(ui, |ui| {
                        for appearance in AppearancePreference::ALL {
                            ui.selectable_value(
                                &mut self.appearance,
                                appearance,
                                appearance.label(),
                            );
                        }
                    });
                appearance_changed = previous_appearance != self.appearance;
            });
            ui.separator();
            ui.add_space(crate::setup_window_layout::GAP_XS);

            const STEPS: [&str; 4] = ["İşlem", "Paket ve doğrulama", "Konumlar", "Son kontrol"];
            ui.horizontal_wrapped(|ui| {
                for (index, label) in STEPS.iter().enumerate() {
                    let marker = if index < self.step {
                        "✓"
                    } else if index == self.step {
                        "●"
                    } else {
                        "○"
                    };
                    let color = if index <= self.step {
                        egui_color(self.setup_theme.palette(context.style().visuals.dark_mode).accent)
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.colored_label(color, format!("{marker} {label}"));
                    if index + 1 < STEPS.len() {
                        ui.label("›");
                    }
                }
            });

            crate::setup_window_layout::step_track(
                ui,
                self.step + 1,
                STEPS.len(),
                egui_color(self.setup_theme.palette(context.style().visuals.dark_mode).accent),
            );
            ui.add_space(8.0);
            if self.recovery_blocked {
                ui.group(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(180, 55, 45),
                        egui::RichText::new("Kurtarma gerekiyor").strong(),
                    );
                    ui.label(
                        "Güvenli durum doğrulanana kadar yeni bir işlem başlatılamaz. Günlük ve kurulum dosyalarını silmeyin.",
                    );
                });
                ui.add_space(8.0);
            }

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if is_working {
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.vertical(|ui| {
                                    ui.heading(format!(
                                        "{} işlemi sürüyor",
                                        self.operation.label()
                                    ));
                                    ui.label(if self.operation == SetupOperation::Uninstall {
                                        "Uygulama kimliği, kurulu dosyalar ve kurulum durumu denetleniyor."
                                    } else {
                                        "Paket imzası, dosya bütünlüğü ve kurulum durumu denetleniyor."
                                    });
                                });
                            });
                            ui.add_space(8.0);
                            ui.label(
                                "İşlem iptal edilirse yükleyici çalışan süreci durdurur ve güvenli kurtarmayı dener.",
                            );
                            if self.cancel_requested {
                                ui.label("İptal isteği gönderildi; işlem durumu uzlaştırılıyor.");
                            }
                        });
                    } else if !self.recovery_blocked {
                        match self.step {
                            0 => {
                                ui.heading("Hangi işlemi yapmak istiyorsunuz?");
                                ui.label(
                                    "Devam etmek için yapılacak işlemi seçin. İmzalı yayın politikası yine kontrol edilir.",
                                );
                                ui.add_space(8.0);

                                for operation in SetupOperation::ALL {
                                    let selected = self.operation == operation;
                                    let stroke = if selected {
                                        egui::Stroke::new(
                                            1.0,
                                            egui_color(self.setup_theme.palette(context.style().visuals.dark_mode).accent),
                                        )
                                    } else {
                                        ui.visuals().widgets.inactive.bg_stroke
                                    };
                                    egui::Frame::group(ui.style())
                                        .stroke(stroke)
                                        .inner_margin(egui::Margin::same(8))
                                        .show(ui, |ui| {
                                            if ui
                                                .selectable_label(
                                                    self.operation == operation,
                                                    egui::RichText::new(operation.label()).strong(),
                                                )
                                                .clicked()
                                            {
                                                self.operation = operation;
                                                self.uninstall_confirmed = false;
                                                self.status = None;
                                                self.operation_completed = false;
                                            }
                                            ui.small(operation.description());
                                        });
                                    ui.add_space(4.0);
                                }
                            }
                            1 => {
                                ui.heading(if self.operation == SetupOperation::Uninstall {
                                    "Kaldırılacak paketi belirleyin"
                                } else {
                                    "Uygulama kimliğini ve yayıncı güvenini belirtin"
                                });
                                ui.label(
                                    "Uygulama kimliği, yayıncının sağladığı bilgilerle eşleşmelidir.",
                                );
                                ui.add_space(8.0);

                                ui.group(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.add_sized(
                                            [150.0, 28.0],
                                            egui::Label::new("Uygulama kimliği"),
                                        );
                                        let package_id_width = ui.available_width();
                                        if ui
                                            .add_sized(
                                                [package_id_width, 28.0],
                                                egui::TextEdit::singleline(&mut self.package_id),
                                            )
                                            .changed()
                                        {
                                            self.uninstall_confirmed = false;
                                            self.status = None;
                                            self.operation_completed = false;
                                        }
                                    });
                                    ui.small("Örnek biçim: firma.uygulama");
                                });

                                if self.operation != SetupOperation::Uninstall {
                                    ui.add_space(8.0);
                                    ui.group(|ui| {
                                        ui.heading("Kurulum dosyalarının kaynağı");
                                        if self.web_configuration.is_some() {
                                            ui.label("İndirme adresleri ve yayıncı doğrulama bilgileri bu kurulum dosyasına eklenmiştir.");
                                        }
                                        ui.label(
                                            "Tam Kurulum: dosyalar paketin içinde. Çevrimiçi Kurulum: dosyalar güvenli internet bağlantısıyla indirilir.",
                                        );
                                        ui.add_enabled_ui(self.web_configuration.is_none(), |ui| {
                                            ui.horizontal_wrapped(|ui| {
                                                for source in [InstallSource::Offline, InstallSource::Online] {
                                                if ui
                                                    .selectable_value(
                                                        &mut self.install_source,
                                                        source,
                                                        source.label(),
                                                    )
                                                    .changed()
                                                {
                                                    self.status = None;
                                                    self.operation_completed = false;
                                                }
                                                }
                                            });
                                        });
                                        if self.install_source == InstallSource::Online {
                                            ui.add_space(8.0);
                                            ui.label("İmzalı yayın dosyasının HTTPS adresi");
                                            if ui
                                                .add_enabled(
                                                    self.web_configuration.is_none(),
                                                    egui::TextEdit::singleline(&mut self.manifest_url)
                                                        .hint_text("https://example.com/stable.yaml")
                                                        .desired_width(ui.available_width()),
                                                )
                                                .changed()
                                            {
                                                self.status = None;
                                            }
                                            ui.label("Yayın imzasının HTTPS adresi (.p7s)");
                                            if ui
                                                .add_enabled(
                                                    self.web_configuration.is_none(),
                                                    egui::TextEdit::singleline(&mut self.signature_url)
                                                        .hint_text("https://example.com/stable.yaml.p7s")
                                                        .desired_width(ui.available_width()),
                                                )
                                                .changed()
                                            {
                                                self.status = None;
                                            }
                                            ui.small(
                                                "İmzalı yayın bilgileri ve yayıncı doğrulaması başarılı olmadan kurulum başlamaz.",
                                            );
                                        }
                                    });
                                    ui.add_space(8.0);
                                    ui.group(|ui| {
                                        ui.heading("Yayıncı güven dosyası");
                                        ui.label(
                                            "Yalnızca uygulamanın gerçek yayıncısından aldığınız güven dosyasını seçin. Örnek dosyalar güvenilir değildir.",
                                        );
                                        if self.web_configuration.is_some() {
                                            ui.label("Yayıncı güven dosyası bu yükleyiciye eklenmiştir; ayrıca dosya seçmeniz gerekmez.");
                                        } else if draw_trust_store_row(
                                            ui,
                                            &mut self.trust_store,
                                            "YAML güven dosyasını seçin",
                                        ) {
                                            self.uninstall_confirmed = false;
                                            self.status = None;
                                            self.operation_completed = false;
                                        }
                                    });
                                }
                            }
                            2 => {
                                ui.heading("Kurulum ve veri konumlarını seçin");
                                ui.label(
                                    "Kurulum klasörü uygulama dosyalarını, veri klasörü ise yükleyici durumunu tutar.",
                                );
                                ui.add_space(8.0);

                                ui.group(|ui| {
                                    if draw_folder_row(
                                        ui,
                                        "Kurulum klasörü",
                                        &mut self.target,
                                        "Kurulum klasörünü seçin",
                                    ) {
                                        self.uninstall_confirmed = false;
                                        self.status = None;
                                        self.operation_completed = false;
                                    }
                                    ui.add_space(8.0);
                                    if draw_folder_row(
                                        ui,
                                        "Veri klasörü",
                                        &mut self.data_root,
                                        "Yükleyici veri klasörünü seçin",
                                    ) {
                                        self.uninstall_confirmed = false;
                                        self.status = None;
                                        self.operation_completed = false;
                                    }
                                });
                            }
                            _ => {
                                ui.heading("İşlemi başlatmadan önce kontrol edin");
                                ui.label(
                                    "Aşağıdaki bilgiler bu işlemde kullanılacak. Başlatmadan önce paket ve yolları doğrulayın.",
                                );
                                ui.add_space(8.0);

                                ui.group(|ui| {
                                    ui.heading("İşlem özeti");
                                    ui.separator();
                                    setup_summary_row(ui, "İşlem", self.operation.label());
                                    setup_summary_row(ui, "Uygulama kimliği", &self.package_id);
                                    if self.operation != SetupOperation::Uninstall {
                                        setup_summary_row(ui, "Kurulum dosyalarının kaynağı", self.install_source.label());
                                        setup_summary_row(
                                            ui,
                                            "Güven politikası",
                                            if self.web_configuration.is_some() {
                                                "WebSetup.exe içinde"
                                            } else {
                                                &self.trust_store
                                            },
                                        );
                                        if self.install_source == InstallSource::Online {
                                            setup_summary_row(ui, "Yayın dosyası HTTPS", &self.manifest_url);
                                            setup_summary_row(ui, "Yayın imzası HTTPS", &self.signature_url);
                                        }
                                    }
                                    setup_summary_row(ui, "Kurulum klasörü", &self.target);
                                    setup_summary_row(ui, "Veri klasörü", &self.data_root);
                                });

                                ui.add_space(8.0);
                                if self.operation == SetupOperation::Uninstall {
                                    ui.group(|ui| {
                                        ui.colored_label(
                                            egui::Color32::from_rgb(170, 92, 22),
                                            egui::RichText::new("Kaldırma onayı").strong(),
                                        );
                                        ui.label(
                                            "Yalnızca bu paketin yönettiği dosyalar ve durum kaydı kaldırılır. Belirtilen hedef dışındaki dosyalar korunur.",
                                        );
                                        if ui
                                            .checkbox(
                                                &mut self.uninstall_confirmed,
                                                "Bu paketi ve gösterilen klasör yollarını kaldırmayı onaylıyorum.",
                                            )
                                            .changed()
                                        {
                                            self.status = None;
                                            self.operation_completed = false;
                                        }
                                    });
                                } else {
                                    ui.group(|ui| {
                                        ui.colored_label(
                                            egui_color(self.setup_theme.palette(context.style().visuals.dark_mode).accent),
                                            egui::RichText::new("Güvenlik denetimi").strong(),
                                        );
                                        ui.label(
                                            "İşlem başlamadan önce imzalı yayın, paket özeti ve mevcut kurulum durumu yükleyici tarafından doğrulanır.",
                                        );
                                    });
                                }
                            }
                        }
                    }

                    if let Some((succeeded, message)) = &self.status {
                        ui.add_space(8.0);
                        ui.group(|ui| {
                            ui.colored_label(
                                if *succeeded {
                                    egui::Color32::from_rgb(35, 135, 75)
                                } else {
                                    egui::Color32::from_rgb(180, 45, 45)
                                },
                                egui::RichText::new(if *succeeded {
                                    "İşlem tamamlandı"
                                } else {
                                    "İşlem tamamlanamadı"
                                })
                                .strong(),
                            );
                            ui.label(message);
                        });
                    }
                });

        });

        if appearance_changed {
            context.set_theme(self.appearance.preference());
        }
        apply_setup_palette(context, &self.setup_theme);

        if back_requested {
            self.retreat_step();
        }
        if next_requested {
            self.advance_step();
        }
        if start_requested {
            self.start_install();
        }
        if close_requested {
            context.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if is_working {
            context.request_repaint_after(Duration::from_millis(120));
        }
    }
}

fn egui_color(color: [u8; 3]) -> egui::Color32 {
    egui::Color32::from_rgb(color[0], color[1], color[2])
}

fn apply_setup_palette(context: &egui::Context, theme: &SetupThemeConfig) {
    let dark = context.style().visuals.dark_mode;
    let palette: SetupThemePalette = theme.palette(dark);
    let accent = egui_color(palette.accent);
    let text = egui_color(palette.text);
    let button_text = if relative_luminance(palette.accent) > 0.179 {
        egui::Color32::BLACK
    } else {
        egui::Color32::WHITE
    };
    context.style_mut(|style| {
        let visuals = &mut style.visuals;
        visuals.panel_fill = egui_color(palette.background);
        visuals.window_fill = egui_color(palette.surface);
        visuals.faint_bg_color = egui_color(palette.surface);
        visuals.extreme_bg_color = egui_color(palette.surface);
        visuals.code_bg_color = egui_color(palette.surface);
        visuals.override_text_color = Some(text);
        visuals.hyperlink_color = accent;
        visuals.selection.bg_fill = accent;
        visuals.widgets.noninteractive.bg_fill = egui_color(palette.surface);
        visuals.widgets.noninteractive.fg_stroke.color = text;
        visuals.widgets.inactive.bg_fill = egui_color(palette.surface);
        visuals.widgets.inactive.fg_stroke.color = text;
        visuals.widgets.hovered.bg_fill = accent;
        visuals.widgets.hovered.fg_stroke.color = button_text;
        visuals.widgets.active.bg_fill = accent;
        visuals.widgets.active.fg_stroke.color = button_text;
    });
}

fn relative_luminance(color: [u8; 3]) -> f32 {
    let channel = |value: u8| {
        let value = f32::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(color[0]) + 0.7152 * channel(color[1]) + 0.0722 * channel(color[2])
}

fn draw_folder_row(ui: &mut egui::Ui, label: &str, value: &mut String, title: &str) -> bool {
    let available_width = ui.available_width();
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_sized([138.0, 28.0], egui::Label::new(label));
        let edit_width = (available_width - 232.0).max(150.0);
        changed |= ui
            .add_sized([edit_width, 28.0], egui::TextEdit::singleline(value))
            .changed();

        if ui
            .add_sized([82.0, 28.0], egui::Button::new("Gözat"))
            .clicked()
        {
            let mut picker = rfd::FileDialog::new().set_title(title);
            let current = PathBuf::from(value.as_str());
            if current.is_dir() {
                picker = picker.set_directory(current);
            }
            if let Some(path) = picker.pick_folder() {
                *value = path.to_string_lossy().into_owned();
                changed = true;
            }
        }
    });
    changed
}

fn draw_trust_store_row(ui: &mut egui::Ui, value: &mut String, title: &str) -> bool {
    let available_width = ui.available_width();
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.add_sized([138.0, 28.0], egui::Label::new("Dosya yolu"));
        let edit_width = (available_width - 232.0).max(150.0);
        changed |= ui
            .add_sized([edit_width, 28.0], egui::TextEdit::singleline(value))
            .changed();

        if ui
            .add_sized([82.0, 28.0], egui::Button::new("Dosya seç"))
            .clicked()
        {
            let mut picker = rfd::FileDialog::new()
                .add_filter("YAML", &["yaml", "yml"])
                .set_title(title);
            let current = PathBuf::from(value.as_str());
            if let Some(parent) = current.parent().filter(|parent| parent.is_dir()) {
                picker = picker.set_directory(parent);
            }
            if let Some(path) = picker.pick_file() {
                *value = path.to_string_lossy().into_owned();
                changed = true;
            }
        }
    });
    changed
}

fn setup_summary_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.add_sized(
            [145.0, 22.0],
            egui::Label::new(egui::RichText::new(label).strong()),
        );
        ui.label(value);
    });
}

impl SetupApp {
    fn advance_step(&mut self) {
        match self.step {
            0 => {
                self.status = None;
                self.operation_completed = false;
                self.step = 1;
            }
            1 => {
                if let Err(error) = PackageId::parse(self.package_id.trim()) {
                    self.status = Some((false, format!("Uygulama kimliği geçersiz: {error}")));
                    return;
                }
                if self.operation != SetupOperation::Uninstall {
                    if self.web_configuration.is_none() && self.trust_store.trim().is_empty() {
                        self.status = Some((false, "Yayıncı güven dosyası zorunludur.".to_owned()));
                        return;
                    }
                    let trust_path = PathBuf::from(self.trust_store.trim());
                    if self.web_configuration.is_none()
                        && !std::fs::symlink_metadata(trust_path)
                            .is_ok_and(|metadata| metadata.file_type().is_file())
                    {
                        self.status = Some((
                            false,
                            "Güven politikası yolu normal bir dosyayı göstermelidir.".to_owned(),
                        ));
                        return;
                    }
                    if let Err(error) = validate_online_source(
                        self.install_source,
                        &self.manifest_url,
                        &self.signature_url,
                    ) {
                        self.status = Some((false, error));
                        return;
                    }
                }
                self.status = None;
                self.operation_completed = false;
                self.step = 2;
            }
            2 => {
                if self.target.trim().is_empty() || self.data_root.trim().is_empty() {
                    self.status =
                        Some((false, "Kurulum ve veri klasörleri zorunludur.".to_owned()));
                    return;
                }
                self.status = None;
                self.operation_completed = false;
                self.step = 3;
            }
            _ => {}
        }
    }

    fn retreat_step(&mut self) {
        if self.step > 0 {
            self.step -= 1;
            self.status = None;
            self.operation_completed = false;
        }
    }

    fn start_install(&mut self) {
        if self.recovery_blocked {
            return;
        }
        if let Err(error) = PackageId::parse(self.package_id.trim()) {
            self.status = Some((false, format!("Uygulama kimliği geçersiz: {error}")));
            return;
        }
        if (self.operation != SetupOperation::Uninstall
            && self.web_configuration.is_none()
            && self.trust_store.trim().is_empty())
            || self.target.trim().is_empty()
            || self.data_root.trim().is_empty()
        {
            let message = if self.operation == SetupOperation::Uninstall {
                "Kurulum ve veri klasörleri zorunludur."
            } else {
                "Güven politikası ve klasör alanları zorunludur."
            };
            self.status = Some((false, message.to_owned()));
            return;
        }

        if self.operation != SetupOperation::Uninstall {
            if let Err(error) =
                validate_online_source(self.install_source, &self.manifest_url, &self.signature_url)
            {
                self.status = Some((false, error));
                return;
            }
        }

        let web_configuration = self.web_configuration.clone();
        let source = self.install_source;
        let manifest_url = self.manifest_url.trim().to_owned();
        let signature_url = self.signature_url.trim().to_owned();
        let package_id = self.package_id.trim().to_owned();
        let trust_store = self.trust_store.trim().to_owned();
        let target = self.target.trim().to_owned();
        let data_root = self.data_root.trim().to_owned();
        let operation = self.operation.command_value().to_owned();
        let (result_sender, result_receiver) = mpsc::channel();
        let (cancel_sender, cancel_receiver) = mpsc::channel();
        self.result_receiver = Some(result_receiver);
        self.cancel_sender = Some(cancel_sender);
        self.cancel_requested = false;
        self.status = None;
        self.operation_completed = false;
        self.uninstall_confirmed = false;

        thread::spawn(move || {
            run_installer_worker(
                package_id,
                trust_store,
                source,
                manifest_url,
                signature_url,
                web_configuration,
                target,
                data_root,
                operation,
                result_sender,
                cancel_receiver,
            );
        });
    }

    fn request_cancel(&mut self) {
        if let Some(sender) = &self.cancel_sender {
            let _ = sender.send(());
            self.cancel_requested = true;
        }
    }

    fn poll_worker(&mut self) {
        let result = match self.result_receiver.as_ref() {
            Some(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(
                    "Yükleyici işlemi beklenmedik şekilde sonlandı.".to_owned(),
                )),
            },
            None => None,
        };
        if let Some(result) = result {
            self.result_receiver = None;
            self.cancel_sender = None;
            self.cancel_requested = false;
            self.operation_completed = result.is_ok();
            self.status = Some(match result {
                Ok(message) => (
                    true,
                    format!("{} işlemi tamamlandı.\n{message}", self.operation.label()),
                ),
                Err(message) => (false, message),
            });
        }
    }
}

const MAX_CAPTURED_BACKEND_OUTPUT_BYTES: usize = 64 * 1024;

fn start_output_reader<R>(mut reader: R) -> JoinHandle<io::Result<Vec<u8>>>
where
    R: Read + Send + 'static,
{
    thread::spawn(move || {
        let mut captured = Vec::with_capacity(MAX_CAPTURED_BACKEND_OUTPUT_BYTES);
        let mut buffer = [0_u8; 8192];
        loop {
            let read = reader.read(&mut buffer)?;
            if read == 0 {
                break;
            }

            if read >= MAX_CAPTURED_BACKEND_OUTPUT_BYTES {
                captured.clear();
                captured.extend_from_slice(&buffer[read - MAX_CAPTURED_BACKEND_OUTPUT_BYTES..read]);
                continue;
            }

            let overflow = captured
                .len()
                .saturating_add(read)
                .saturating_sub(MAX_CAPTURED_BACKEND_OUTPUT_BYTES);
            if overflow > 0 {
                captured.drain(..overflow);
            }
            captured.extend_from_slice(&buffer[..read]);
        }
        Ok(captured)
    })
}

fn finish_output_reader(reader: JoinHandle<io::Result<Vec<u8>>>) -> Vec<u8> {
    reader.join().ok().and_then(Result::ok).unwrap_or_default()
}

struct TemporaryWebTrustPolicy(PathBuf);

impl Drop for TemporaryWebTrustPolicy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// Public publisher trust policy is staged just for the existing signed-release CLI
// contract. It is removed on completion/cancellation, never stored in the project.
fn stage_web_trust_policy(config: &WebSetupConfig) -> io::Result<TemporaryWebTrustPolicy> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| io::Error::other("System time is not available."))?
        .as_nanos();
    let directory = std::env::temp_dir();
    let path = directory.join(format!(
        ".turkuaz-web-trust-{}-{timestamp}.yaml",
        std::process::id()
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let guard = TemporaryWebTrustPolicy(path);
    file.write_all(config.trust_policy.as_bytes())?;
    file.sync_all()?;
    Ok(guard)
}

fn run_installer_worker(
    package_id: String,
    trust_store: String,
    source: InstallSource,
    manifest_url: String,
    signature_url: String,
    web_configuration: Option<WebSetupConfig>,
    target: String,
    data_root: String,
    operation: String,
    result_sender: Sender<Result<String, String>>,
    cancel_receiver: Receiver<()>,
) {
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            let _ = result_sender.send(Err(format!(
                "Kurulum programının dosya yolu okunamadı: {error}"
            )));
            return;
        }
    };
    let recovery_executable = executable.clone();
    let recovery_package_id = package_id.clone();
    let recovery_target = target.clone();
    let recovery_data_root = data_root.clone();
    let is_uninstall = operation == "uninstall";
    let temporary_web_trust = match web_configuration.as_ref() {
        Some(config) if !is_uninstall => match stage_web_trust_policy(config) {
            Ok(value) => Some(value),
            Err(error) => {
                let _ = result_sender.send(Err(format!(
                    "Çevrimiçi yükleyicinin yayıncı güven dosyası hazırlanamadı: {error}"
                )));
                return;
            }
        },
        _ => None,
    };
    let trust_store = temporary_web_trust
        .as_ref()
        .map(|guard| guard.0.to_string_lossy().into_owned())
        .unwrap_or(trust_store);

    let mut backend = Command::new(executable);
    backend
        .arg(backend_subcommand(source, &operation))
        .arg("--package-id")
        .arg(&package_id)
        .arg("--target")
        .arg(&target)
        .arg("--data-root")
        .arg(&data_root);
    if is_uninstall {
        backend.arg("--confirm-uninstall").arg("YES");
    } else {
        backend.arg("--trust-store").arg(&trust_store);
        if source == InstallSource::Online {
            backend
                .arg("--manifest-url")
                .arg(&manifest_url)
                .arg("--signature-url")
                .arg(&signature_url);
        } else {
            backend.arg("--operation").arg(&operation);
        }
    }
    let mut child = match backend
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let _ = result_sender.send(Err(format!("Kurulum motoru başlatılamadı: {error}")));
            return;
        }
    };

    let (stdout, stderr) = match (child.stdout.take(), child.stderr.take()) {
        (Some(stdout), Some(stderr)) => (stdout, stderr),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            let _ =
                result_sender.send(Err("Kurulum motorunun durum bilgisi okunamadı.".to_owned()));
            return;
        }
    };
    let stdout_reader = start_output_reader(stdout);
    let stderr_reader = start_output_reader(stderr);

    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = finish_output_reader(stdout_reader);
                let _ = finish_output_reader(stderr_reader);
                let _ = result_sender.send(Err(format!("İşlem durumu okunamadı: {error}")));
                return;
            }
        }

        match cancel_receiver.try_recv() {
            Ok(()) | Err(TryRecvError::Disconnected) => {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => {}
                    Err(error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = finish_output_reader(stdout_reader);
                        let _ = finish_output_reader(stderr_reader);
                        let _ = result_sender.send(Err(format!(
                            "İptal sırasında işlem durumu okunamadı: {error}"
                        )));
                        return;
                    }
                }

                let _ = child.kill();
                let _ = child.wait();
                let _ = finish_output_reader(stdout_reader);
                let _ = finish_output_reader(stderr_reader);
                let recovery = Command::new(recovery_executable)
                    .arg("recover")
                    .arg("--package-id")
                    .arg(&recovery_package_id)
                    .arg("--target")
                    .arg(&recovery_target)
                    .arg("--data-root")
                    .arg(&recovery_data_root)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .output();
                let message = match recovery {
                    Ok(output) if output.status.success() => {
                        let detail = String::from_utf8_lossy(&output.stdout)
                            .lines()
                            .last()
                            .filter(|line| !line.trim().is_empty())
                            .unwrap_or("Kurulum durumu uzlaştırıldı.")
                            .to_owned();
                        format!("İşlem iptal edildi. {detail}")
                    }
                    Ok(output) => {
                        let detail = String::from_utf8_lossy(&output.stderr)
                            .lines()
                            .last()
                            .filter(|line| !line.trim().is_empty())
                            .unwrap_or("Otomatik kurtarma tamamlanamadı.")
                            .to_owned();
                        format!(
                            "İşlem iptal edildi; durum belirsiz. Elle kurtarma gerekli: {detail}"
                        )
                    }
                    Err(error) => format!("İşlem iptal edildi; kurtarma başlatılamadı: {error}"),
                };
                let _ = result_sender.send(Err(message));
                return;
            }
            Err(TryRecvError::Empty) => {}
        }

        thread::sleep(Duration::from_millis(150));
    }

    let status = match child.wait() {
        Ok(status) => status,
        Err(error) => {
            let _ = finish_output_reader(stdout_reader);
            let _ = finish_output_reader(stderr_reader);
            let _ = result_sender.send(Err(format!("Kurulum sonucu okunamadı: {error}")));
            return;
        }
    };
    let stdout = finish_output_reader(stdout_reader);
    let stderr = finish_output_reader(stderr_reader);

    if status.success() {
        let message = String::from_utf8_lossy(&stdout)
            .lines()
            .last()
            .filter(|line| !line.trim().is_empty())
            .unwrap_or("İşlem tamamlandı.")
            .to_owned();
        let _ = result_sender.send(Ok(message));
    } else {
        let stderr = String::from_utf8_lossy(&stderr);
        let stdout = String::from_utf8_lossy(&stdout);
        let detail = stderr
            .lines()
            .last()
            .filter(|line| !line.trim().is_empty())
            .or_else(|| stdout.lines().last())
            .unwrap_or("İşlem başarısız oldu.");
        let _ = result_sender.send(Err(detail.to_owned()));
    }
}

#[cfg(test)]
mod web_installer_tests {
    use super::*;

    #[test]
    fn source_selects_existing_signed_online_cli_and_offline_self_extractor() {
        for operation in ["install", "update", "repair", "rollback"] {
            assert_eq!(
                backend_subcommand(InstallSource::Online, operation),
                operation
            );
            assert_eq!(
                backend_subcommand(InstallSource::Offline, operation),
                "install-self"
            );
        }
        assert_eq!(
            backend_subcommand(InstallSource::Online, "uninstall"),
            "uninstall"
        );
    }

    #[test]
    fn online_release_requires_https_without_embedded_credentials() {
        assert!(
            validate_online_source(
                InstallSource::Online,
                "https://updates.example.test/channel.yaml",
                "https://updates.example.test/channel.yaml.p7s",
            )
            .is_ok()
        );

        for invalid in [
            "",
            "http://updates.example.test/channel.yaml",
            "file:///tmp/manifest.yaml",
            "https://user:password@updates.example.test/channel.yaml",
            "https://updates.example.test/channel.yaml#fragment",
        ] {
            assert!(
                validate_online_source(
                    InstallSource::Online,
                    invalid,
                    "https://updates.example.test/channel.yaml.p7s",
                )
                .is_err()
            );
        }
        assert!(validate_online_source(InstallSource::Offline, "", "").is_ok());
    }
}
