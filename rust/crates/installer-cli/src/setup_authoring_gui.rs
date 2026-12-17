// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/setup_authoring_gui.rs
// Amac: Merkezi temali Turkuaz Studio ve tam boy kurulum tasarimi onizlemesi
// Modul - Rust GUI Module
// Version: 0.8.34
// Aciklama: Tam boy Studio tasarimi, acilir bilgi panelleri ve Pro icin TurkuazLabs yonlendirmesi
// Bagimli Oldugu Katman: View | Application

use std::{
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Output},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use eframe::egui;
use rfd::FileDialog;
use serde::{Deserialize, Serialize};
use turkuaz_installer_domain::{package_id::PackageId, semantic_version::SemanticVersion};
use turkuaz_installer_package_engine::{
    SetupThemeConfig, SetupThemePreset, WizardConfig, WizardPageId,
    create_unsigned_local_setup_with_wizard, has_unsigned_local_setup,
};
use url::Url;

use crate::{
    setup_appearance::{self, Appearance, PreviewTheme},
    setup_window_layout::{
        ACTION_HEIGHT, GAP_SM, GAP_XS, center_on_work_area, configure_compact_style, package_mark,
        primary_action,
    },
};

#[cfg(windows)]
#[path = "windows_documents.rs"]
mod windows_documents;

#[path = "setup_av_options.rs"]
mod setup_av_options;
use setup_av_options::{AvProvider, AvScanConfig};

#[path = "setup_design_surface.rs"]
mod setup_design_surface;

const MAXIMUM_PROJECT_FILE_BYTES: u64 = 1024 * 1024;
const PROJECT_SCHEMA_VERSION: u32 = 1;
const STUDIO_NAV_WIDTH: f32 = 220.0;
const STUDIO_DEFAULT_SIZE: [f32; 2] = [1440.0, 820.0];
const STUDIO_MIN_SIZE: [f32; 2] = [800.0, 440.0];
const STUDIO_COMPACT_NAV_THRESHOLD: f32 = 1100.0;

fn studio_uses_compact_navigation(width: f32) -> bool {
    width < STUDIO_COMPACT_NAV_THRESHOLD
}

fn studio_section_labels(kind: InstallerKind) -> [&'static str; 4] {
    [
        "01   Ürün bilgileri",
        "02   Uygulama dosyaları",
        "03   Kurulum tasarımı",
        match kind {
            InstallerKind::Offline => "04   Çevrimdışı dağıtım",
            InstallerKind::Web => "04   Çevrimiçi yayın",
        },
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectBuildOutput {
    Package,
    StandardSetup,
}

// BRK-SETUP-PROJECT-TYPE: persist output mode; old .tzproj files remain offline.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum InstallerKind {
    #[default]
    Offline,
    Web,
}

impl InstallerKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Offline => "Tam Kurulum",
            Self::Web => "Çevrimiçi Kurulum",
        }
    }

    const fn description(self) -> &'static str {
        match self {
            Self::Offline => "Uygulama dosyalarını içeren, internet gerektirmeyen kurulum.",
            Self::Web => {
                "Küçük bir yükleyiciyle uygulama dosyalarını güvenli sunucudan indiren kurulum."
            }
        }
    }

    const fn release_title(self) -> &'static str {
        match self {
            Self::Offline => "Çevrimdışı dağıtım",
            Self::Web => "Çevrimiçi yayın",
        }
    }
}

// BRK-WEB-SOURCE-001: keep provider choice separate from signed release verification.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WebReleaseSource {
    GithubReleases,
    #[default]
    Https,
}

impl WebReleaseSource {
    const fn label(self) -> &'static str {
        match self {
            Self::GithubReleases => "GitHub Releases",
            Self::Https => "Özel HTTPS sunucusu",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SavedProject {
    schema_version: u32,
    #[serde(default)]
    installer_kind: InstallerKind,
    product_name: String,
    package_id: String,
    version: String,
    channel: String,
    source_directory: String,
    entry_point: String,
    install_target: String,
    output_directory: String,
    theme_preset: String,
    brand_name: String,
    subtitle: String,
    accent_color: String,
    #[serde(default)]
    wizard: WizardConfig,
    #[serde(default)]
    signed_manifest_path: String,
    #[serde(default)]
    signature_path: String,
    #[serde(default)]
    trust_store_path: String,
    #[serde(default)]
    setup_stub_path: String,
    // Accept old project JSON for migration but never write the retired field.
    #[serde(default, rename = "makensisPath", skip_serializing)]
    _retired_backup_compiler: String,
    #[serde(default)]
    av_scan: AvScanConfig,
    #[serde(default)]
    web_manifest_url: String,
    #[serde(default)]
    web_signature_url: String,
    #[serde(default)]
    web_release_source: WebReleaseSource,
    #[serde(default)]
    github_repository: String,
    #[serde(default)]
    github_release_tag: String,
    #[serde(default)]
    github_manifest_asset: String,
    #[serde(default)]
    github_signature_asset: String,
}

impl Default for SavedProject {
    fn default() -> Self {
        // BRK-RUST-STUDIO-PATH-001: Default project locations must be
        // per-user and independent from the launcher process working directory.
        // Stored .tzproj paths are preserved when existing projects are opened.
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(std::env::temp_dir);
        let output_directory = local_app_data.join("TurkuazInstaller").join("Projects");

        Self {
            schema_version: PROJECT_SCHEMA_VERSION,
            installer_kind: InstallerKind::Offline,
            product_name: "Uygulamam".to_owned(),
            package_id: "ornek.uygulamam".to_owned(),
            version: "1.0.0".to_owned(),
            channel: "stable".to_owned(),
            source_directory: String::new(),
            entry_point: String::new(),
            install_target: local_app_data
                .join("Programs")
                .join("Uygulamam")
                .to_string_lossy()
                .into_owned(),
            output_directory: output_directory.to_string_lossy().into_owned(),
            theme_preset: "turkuaz".to_owned(),
            brand_name: "Uygulamam Kurulumu".to_owned(),
            subtitle: "Kurulum sihirbazına hoş geldiniz".to_owned(),
            accent_color: String::new(),
            wizard: WizardConfig::default(),
            signed_manifest_path: String::new(),
            signature_path: String::new(),
            trust_store_path: String::new(),
            setup_stub_path: String::new(),
            _retired_backup_compiler: String::new(),
            av_scan: AvScanConfig::default(),
            web_manifest_url: String::new(),
            web_signature_url: String::new(),
            web_release_source: WebReleaseSource::Https,
            github_repository: String::new(),
            github_release_tag: String::new(),
            github_manifest_asset: "release-manifest.yaml".to_owned(),
            github_signature_asset: "release-manifest.yaml.p7s".to_owned(),
        }
    }
}

// BRK-WEB-RELEASE-CHECK-002: compare request details when async results return.
// Changing projects or source URLs invalidates previous test status.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SourceCheckRequest {
    package_id: String,
    manifest_url: String,
    signature_url: String,
    trust_file: PathBuf,
}

type SourceCheckResponse = (SourceCheckRequest, Result<String, String>);

struct BuilderApp {
    project: SavedProject,
    workspace_open: bool,
    has_project: bool,
    pending_new_kind: Option<InstallerKind>,
    pending_open_requested: bool,
    active_step: usize,
    dialog_open: bool,
    marketing_dialog: Option<MarketingDialog>,
    selected_pro_feature: Option<&'static str>,
    appearance: Appearance,
    preview_theme: PreviewTheme,
    show_project_inspector: bool,
    show_designer_inspector: bool,
    selected_wizard_page: WizardPageId,
    preview_english: bool,
    preview_accepted: bool,
    status: Option<(bool, String)>,
    build_receiver: Option<Receiver<Result<String, String>>>,
    source_check_receiver: Option<Receiver<SourceCheckResponse>>,
    source_check_result: Option<(SourceCheckRequest, bool, String)>,
    project_path: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarketingDialog {
    Pro,
    About,
}

impl Default for BuilderApp {
    fn default() -> Self {
        Self {
            project: SavedProject::default(),
            workspace_open: false,
            has_project: false,
            pending_new_kind: None,
            pending_open_requested: false,
            active_step: 0,
            dialog_open: false,
            marketing_dialog: None,
            selected_pro_feature: None,
            appearance: Appearance::default(),
            preview_theme: PreviewTheme::default(),
            show_project_inspector: true,
            show_designer_inspector: true,
            selected_wizard_page: WizardPageId::License,
            preview_english: false,
            preview_accepted: false,
            status: None,
            build_receiver: None,
            source_check_receiver: None,
            source_check_result: None,
            project_path: None,
        }
    }
}

// Studio chrome follows the shared appearance manager. The generated
// installer preview below retains its independent authored palette.
#[derive(Clone, Copy)]
struct StudioPalette {
    accent: egui::Color32,
    surface: egui::Color32,
    border: egui::Color32,
    hover: egui::Color32,
}

fn studio_palette(ui: &egui::Ui) -> StudioPalette {
    StudioPalette {
        accent: setup_appearance::primary_text(ui),
        surface: ui.visuals().window_fill,
        border: ui.visuals().window_stroke.color,
        hover: ui.visuals().widgets.hovered.bg_fill,
    }
}

/// @dev-id BRK-STUDIO-RESPONSIVE-001
/// @purpose Preserve meaningful wizard preview space at narrow Studio widths.
/// @contract Inspector sizing changes presentation only and leaves user data intact.
/// available_width is the UI width after the left navigation is laid out.
fn studio_designer_inspector_widths(available_width: f32) -> (f32, f32) {
    let (preferred, ceiling) = if available_width < 1040.0 {
        (340.0, 370.0)
    } else if available_width < 1360.0 {
        (410.0, 490.0)
    } else {
        (474.0, 620.0)
    };
    studio_inspector_widths(available_width, preferred, ceiling, 300.0)
}

/// @dev-id TI-STUDIO-INSPECTOR-WIDTH-001
/// @contract Reserve center workspace before allowing an inspector to expand.
fn studio_inspector_widths(
    available_width: f32,
    preferred: f32,
    ceiling: f32,
    minimum: f32,
) -> (f32, f32) {
    const CENTER_WORKSPACE_RESERVE: f32 = 500.0;
    let maximum = (available_width - CENTER_WORKSPACE_RESERVE).clamp(minimum, ceiling);
    (preferred.min(maximum), maximum)
}

fn configure_studio_style(context: &egui::Context) {
    // Shared spacing, widget radii and semantic palette are maintained
    // by the setup presentation modules; Studio keeps named title styles.
    configure_compact_style(context);
    context.all_styles_mut(|style| {
        style.text_styles.insert(
            egui::TextStyle::Name("PageTitle".into()),
            egui::FontId::proportional(26.0),
        );
        style.text_styles.insert(
            egui::TextStyle::Name("ProductName".into()),
            egui::FontId::proportional(22.0),
        );
        style.spacing.menu_margin = egui::Margin::same(8);
    });
}

pub fn run() -> eframe::Result {
    let title = format!("Turkuaz Setup Studio v{}", env!("CARGO_PKG_VERSION"));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(STUDIO_DEFAULT_SIZE)
            .with_min_inner_size(STUDIO_MIN_SIZE)
            .with_title(title.clone()),
        ..Default::default()
    };

    eframe::run_native(
        &title,
        options,
        Box::new(|creation_context| {
            let context = &creation_context.egui_ctx;
            configure_studio_style(context);
            // Reuse the native work-area adapter once at startup; never
            // recenter after a user moves or resizes the Studio window.
            let placement_status = center_on_work_area(creation_context).err().map(|_| {
                (
                    false,
                    "Pencere otomatik konumlandırılamadı; elle taşıyabilirsiniz.".to_owned(),
                )
            });
            let app = BuilderApp {
                appearance: setup_appearance::load(),
                status: placement_status,
                ..BuilderApp::default()
            };
            setup_appearance::apply(context, app.appearance, None);
            Ok(Box::new(app))
        }),
    )
}

impl eframe::App for BuilderApp {
    fn ui(&mut self, root_ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(root_ui);
    }
}

/// @dev-id TI-STUDIO-KEYBOARD-001
/// @contract Keyboard and toolbar use the same guarded project commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectCommand {
    Open,
    Save,
    SaveAs,
}

impl ProjectCommand {
    fn allowed(self, blocked: bool, workspace_open: bool) -> bool {
        !blocked && (self == Self::Open || workspace_open)
    }

    fn shortcut(self) -> egui::KeyboardShortcut {
        let modifiers = match self {
            Self::SaveAs => egui::Modifiers {
                shift: true,
                ..egui::Modifiers::COMMAND
            },
            _ => egui::Modifiers::COMMAND,
        };
        let key = match self {
            Self::Open => egui::Key::O,
            Self::Save | Self::SaveAs => egui::Key::S,
        };
        egui::KeyboardShortcut::new(modifiers, key)
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Open => "Ctrl+O",
            Self::Save => "Ctrl+S",
            Self::SaveAs => "Ctrl+Shift+S",
        }
    }
}

/// @dev-id TI-STUDIO-SHORTCUT-INPUT-001
/// @contract Resolve at most one project command without opening a dialog or writing a file.
fn take_project_shortcut(
    context: &egui::Context,
    blocked: bool,
    workspace_open: bool,
) -> Option<ProjectCommand> {
    if blocked {
        return None;
    }
    context.input_mut(|input| {
        [
            ProjectCommand::SaveAs,
            ProjectCommand::Save,
            ProjectCommand::Open,
        ]
        .into_iter()
        .find(|command| {
            command.allowed(false, workspace_open) && input.consume_shortcut(&command.shortcut())
        })
    })
}

impl BuilderApp {
    /// @dev-id TI-STUDIO-BACKGROUND-001
    /// @contract Keep the active receiver until its own result is consumed.
    fn background_task_active(&self) -> bool {
        self.build_receiver.is_some() || self.source_check_receiver.is_some()
    }

    fn project_commands_blocked(&self) -> bool {
        self.background_task_active()
            || self.pending_new_kind.is_some()
            || self.pending_open_requested
            || self.marketing_dialog.is_some()
    }

    fn show(&mut self, root_ui: &mut egui::Ui) {
        let context = &root_ui.ctx().clone();
        self.poll_build();
        self.poll_source_check();
        setup_appearance::apply(context, self.appearance, None);
        root_ui.reset_style();

        let is_building = self.build_receiver.is_some();
        if is_building && context.input(|input| input.viewport().close_requested()) {
            context.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }

        let compact_navigation = studio_uses_compact_navigation(root_ui.available_width());
        let mut project_command = None;
        let commands_blocked = self.project_commands_blocked();
        let mut web_build_requested = false;

        egui::TopBottomPanel::top("setup-builder-header").show_inside(root_ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                package_mark(ui);
                ui.vertical(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new("Turkuaz Setup Studio")
                                .text_style(egui::TextStyle::Name("ProductName".into()))
                                .strong(),
                        );
                        ui.small(format!("v{}", env!("CARGO_PKG_VERSION")));
                    });
                    ui.small("Community · Windows kurulum paketi geliştirme");
                });
                ui.separator();
                ui.label("Görünüm");
                setup_appearance::choose(ui, &mut self.appearance, false);
            });
            ui.add_space(GAP_XS);
            ui.separator();
            // Keep existing command handlers and wrap at narrow widths.
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!commands_blocked, egui::Button::new("Başlangıç"))
                    .clicked()
                {
                    self.workspace_open = false;
                    self.dialog_open = false;
                }
                for (command, label) in [
                    (ProjectCommand::Open, "Proje aç"),
                    (ProjectCommand::Save, "Projeyi kaydet"),
                    (ProjectCommand::SaveAs, "Farklı kaydet…"),
                ] {
                    if ui
                        .add_enabled(
                            command.allowed(commands_blocked, self.workspace_open),
                            egui::Button::new(label),
                        )
                        .on_hover_text(command.hint())
                        .clicked()
                    {
                        project_command = Some(command);
                    }
                }
                ui.separator();
                if ui.button("Pro özellikler").clicked() {
                    self.marketing_dialog = Some(MarketingDialog::Pro);
                }
                if ui.button("TurkuazLabs").clicked() {
                    self.marketing_dialog = Some(MarketingDialog::About);
                }
            });
            if self.workspace_open && compact_navigation {
                self.draw_compact_navigation(ui, is_building);
            }
        });

        if self.workspace_open {
            let package_ready = prepared_package_is_current(&self.project);
            let local_test_ready = self.project.installer_kind == InstallerKind::Offline
                && package_ready
                && package_output_directory(&self.project).is_ok_and(|directory| {
                    regular_file_exists(&directory.join("standard/TurkuazSetup.exe"))
                });
            egui::TopBottomPanel::bottom("setup-builder-actions").show_inside(root_ui, |ui| {
                ui.separator();
                // BRK-STUDIO-FOOTER-001: keep status and primary actions in
                // separate rows so the long Turkish labels cannot collide
                // when the Studio viewport is narrowed.
                ui.horizontal_wrapped(|ui| {
                    if is_building {
                        ui.spinner();
                        ui.label("Paket ve kurulum dosyaları hazırlanıyor…");
                    } else if self.source_check_receiver.is_some() {
                        ui.spinner();
                        ui.label("Yayın kaynağı doğrulanıyor…");
                    } else if let Some((succeeded, message)) = &self.status {
                        ui.colored_label(
                            if *succeeded {
                                setup_appearance::success(ui)
                            } else {
                                setup_appearance::error(ui)
                            },
                            message
                                .lines()
                                .next()
                                .unwrap_or("İşlem sonucu ana ekranda."),
                        );
                    } else {
                        ui.label(studio_footer_output_hint(
                            self.project.installer_kind,
                            package_ready,
                            local_test_ready,
                        ));
                    }
                });
                ui.add_space(3.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if self.project.installer_kind == InstallerKind::Web {
                            if ui
                                .add_enabled(
                                    !self.background_task_active() && package_ready,
                                    egui::Button::new("2  Çevrimiçi yükleyici oluştur"),
                                )
                                .clicked()
                            {
                                web_build_requested = true;
                            }
                        } else if ui
                            .add_enabled(
                                !self.background_task_active() && !local_test_ready,
                                egui::Button::new("2  Standart Kurulum EXE oluştur"),
                            )
                            .clicked()
                        {
                            self.start_standard_build(false);
                        }

                        let build_clicked = ui
                            .add_enabled(
                                !self.background_task_active(),
                                primary_action(ui, "1  Uygulama paketini hazırla", 180.0),
                            )
                            .clicked();
                        if build_clicked {
                            self.start_build();
                        }
                    });
                });
            });

            // The footer may have started a build during this very frame.
            let is_building = self.build_receiver.is_some();
            if !compact_navigation {
                egui::SidePanel::left("setup-builder-menu")
                    .resizable(false)
                    .default_width(STUDIO_NAV_WIDTH)
                    .show_inside(root_ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("studio-navigation-scroll")
                            .show(ui, |ui| {
                                ui.heading("Proje");
                                ui.small("Bölümler");
                                ui.add_space(GAP_SM);

                                if navigation_item(ui, !self.dialog_open, "Genel bakış").clicked()
                                {
                                    self.dialog_open = false;
                                    self.status = None;
                                }
                                ui.label(
                                    egui::RichText::new(self.project.installer_kind.label())
                                        .size(13.0)
                                        .strong()
                                        .color(studio_palette(ui).accent),
                                );

                                ui.add_space(GAP_SM);
                                ui.separator();
                                ui.label(
                                    egui::RichText::new("PROJE BÖLÜMLERİ")
                                        .size(12.0)
                                        .strong()
                                        .weak(),
                                );

                                let sections = studio_section_labels(self.project.installer_kind);
                                // Navigation shows input presence, never package validation.
                                for (index, label) in sections.iter().enumerate() {
                                    if navigation_item(
                                        ui,
                                        self.dialog_open && self.active_step == index,
                                        label,
                                    )
                                    .clicked()
                                        && !is_building
                                    {
                                        self.open_editor(index);
                                    }
                                    let (hint, filled) = studio_section_hint(&self.project, index);
                                    ui.colored_label(
                                        if filled {
                                            studio_palette(ui).accent
                                        } else {
                                            ui.visuals().weak_text_color()
                                        },
                                        egui::RichText::new(format!("      {hint}")).size(11.0),
                                    );
                                    ui.add_space(4.0);
                                }

                                ui.add_space(GAP_SM);
                                ui.separator();
                                ui.label(
                                    egui::RichText::new(&self.project.product_name)
                                        .size(18.0)
                                        .strong(),
                                );
                                ui.label(
                                    egui::RichText::new(&self.project.package_id)
                                        .size(13.0)
                                        .monospace()
                                        .weak(),
                                );
                                ui.label(
                                    egui::RichText::new(format!("v{}", self.project.version))
                                        .size(13.0)
                                        .weak(),
                                );
                            });
                    });
            }

            // BRK-STUDIO-DESIGN-LAYOUT-002: all editors use the same
            // full-height workspace. Keep the Windows wizard preview exclusive
            // to section 03 and do not change the project/install contracts.
            if self.dialog_open {
                if self.active_step == 2 {
                    if self.show_designer_inspector {
                        let (default_width, maximum_width) =
                            studio_designer_inspector_widths(root_ui.available_width());
                        egui::SidePanel::right("setup-designer-inspector")
                            .resizable(true)
                            .default_width(default_width)
                            .min_width(300.0)
                            .max_width(maximum_width)
                            .show_inside(root_ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("studio-designer-inspector-scroll")
                                    .show(ui, |ui| {
                                        let selected_before = self.selected_wizard_page;
                                        let english_before = self.preview_english;
                                        let license_changed =
                                            setup_design_surface::draw_step_inspector(
                                                ui,
                                                &mut self.project.wizard,
                                                &mut self.selected_wizard_page,
                                                &mut self.preview_english,
                                            );
                                        setup_design_surface::invalidate_preview_consent(
                                            &mut self.preview_accepted,
                                            selected_before,
                                            self.selected_wizard_page,
                                            english_before,
                                            self.preview_english,
                                            license_changed,
                                        );
                                        setup_design_surface::draw_appearance_editor(
                                            ui,
                                            &mut self.project,
                                        );
                                        ui.add_space(18.0);
                                        if ui.button("← Genel bakışa dön").clicked() {
                                            self.dialog_open = false;
                                        }
                                    });
                            });
                    }
                    egui::CentralPanel::default().show_inside(root_ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("studio-designer-preview-scroll")
                            .show(ui, |ui| {
                                setup_design_surface::draw_install_preview(
                                    ui,
                                    &self.project,
                                    &mut self.selected_wizard_page,
                                    &mut self.preview_english,
                                    &mut self.preview_accepted,
                                    &mut self.show_designer_inspector,
                                    &mut self.preview_theme,
                                );
                            });
                    });
                } else {
                    if self.show_project_inspector {
                        let (default_width, maximum_width) = studio_inspector_widths(
                            root_ui.available_width(),
                            350.0,
                            450.0,
                            290.0,
                        );
                        egui::SidePanel::right("setup-studio-section-inspector")
                            .resizable(true)
                            .default_width(default_width)
                            .min_width(290.0)
                            .max_width(maximum_width)
                            .show_inside(root_ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("studio-section-inspector-scroll")
                                    .show(ui, |ui| self.draw_section_inspector(ui));
                            });
                    }
                    egui::CentralPanel::default().show_inside(root_ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("studio-section-workspace-scroll")
                            .show(ui, |ui| self.draw_section_workspace(ui, is_building));
                    });
                }
            } else {
                egui::SidePanel::right("setup-builder-preview")
                    .resizable(false)
                    .default_width(310.0)
                    .show_inside(root_ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("studio-overview-preview-scroll")
                            .show(ui, |ui| self.draw_preview(ui));
                    });

                egui::CentralPanel::default().show_inside(root_ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| self.draw_workspace(ui));
                });
            }
        } else {
            egui::CentralPanel::default().show_inside(root_ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.draw_welcome(ui));
            });
        }

        // Resolve shortcuts before showing dialogs so a key event cannot
        // dismiss a modal and then execute a second project command.
        if project_command.is_none() {
            project_command = take_project_shortcut(
                context,
                self.project_commands_blocked(),
                self.workspace_open,
            );
        }
        let command_allowed = !self.project_commands_blocked();

        if self.pending_new_kind.is_some() {
            self.confirm_new_project(context);
        }
        if self.pending_open_requested && !is_building {
            self.confirm_open_project(context);
        }
        if let Some(dialog) = self.marketing_dialog {
            self.show_marketing_dialog(context, dialog);
        }

        if let Some(command) = project_command {
            if command_allowed
                && command.allowed(self.project_commands_blocked(), self.workspace_open)
            {
                match command {
                    ProjectCommand::Open => self.request_open_project(),
                    ProjectCommand::Save => self.save_project(),
                    ProjectCommand::SaveAs => self.save_project_as(),
                }
            }
        }
        if web_build_requested {
            self.start_web_build();
        }
        if self.background_task_active() {
            context.request_repaint_after(Duration::from_millis(120));
        }
    }
}

impl BuilderApp {
    /// @dev-id TI-STUDIO-COMPACT-NAV-001
    /// @contract Compact navigation reuses the same section state and commands.
    fn draw_compact_navigation(&mut self, ui: &mut egui::Ui, is_building: bool) {
        let sections = studio_section_labels(self.project.installer_kind);
        let current = self.dialog_open.then_some(self.active_step);
        let mut selected = current;
        ui.horizontal_wrapped(|ui| {
            ui.label("Proje bölümü");
            ui.add_enabled_ui(!is_building, |ui| {
                egui::ComboBox::from_id_salt("studio-compact-navigation")
                    .selected_text(
                        current
                            .and_then(|index| sections.get(index).copied())
                            .unwrap_or("Genel bakış"),
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut selected, None, "Genel bakış");
                        for (index, label) in sections.into_iter().enumerate() {
                            ui.selectable_value(&mut selected, Some(index), label);
                        }
                    });
            });
            ui.small(self.project.installer_kind.label());
        });
        if selected != current && !is_building {
            if let Some(section) = selected {
                self.open_editor(section);
            } else {
                self.dialog_open = false;
                self.status = None;
            }
        }
    }

    fn show_marketing_dialog(&mut self, context: &egui::Context, dialog: MarketingDialog) {
        let mut open = true;
        egui::Window::new(match dialog {
            MarketingDialog::Pro => "TurkuazInstaller Pro",
            MarketingDialog::About => "TurkuazLabs hakkında",
        })
        .id(egui::Id::new("turkuazlabs-marketing-dialog"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(context, |ui| {
            ui.set_min_width(440.0);
            match dialog {
                MarketingDialog::Pro => {
                    ui.heading("Community ile başlayın, Pro ile genişletin");
                    ui.label("Pro özellikleri Community arayüzünde görünür. Bir özelliğe tıklayın; lisans ve satış bilgisi için TurkuazLabs'a ulaşın.");
                    ui.add_space(10.0);
                    for (name, description) in [
                        (
                            "Ek dil paketleri",
                            "Türkçe ve İngilizce dışındaki arayüz ve kurulum dili paketleri.",
                        ),
                        ("Özel paket akışları", "Özel kaynaklardan paket dağıtımı."),
                        ("Aşamalı yayın", "Yeni sürümleri kontrollü gruplarla yayımlama."),
                        ("Merkezi yönetim", "Ekip ve kurumsal dağıtım politikalarını yönetme."),
                    ] {
                        ui.group(|ui| {
                            if ui.button(egui::RichText::new(name).strong()).clicked() {
                                self.selected_pro_feature = Some(name);
                            }
                            ui.label(description);
                        });
                    }
                    if let Some(feature) = self.selected_pro_feature {
                        ui.add_space(6.0);
                        ui.label(format!(
                            "{feature} Pro planında sunulacak. Lisans ve satın alma bilgisi için TurkuazLabs ile iletişime geçin."
                        ));
                        ui.hyperlink_to(
                            "Pro hakkında e-posta gönder",
                            format!(
                                "mailto:info@turkuazlabs.com?subject=TurkuazInstaller%20Pro%20-%20{}",
                                feature.replace(' ', "%20")
                            ),
                        );
                    }
                    ui.add_space(8.0);
                    ui.label("Community'deki Türkçe/İngilizce kurulum dili ve temel kurulum özellikleri ücretsiz kalır.");
                    ui.label("Otomatik lisans aktivasyonu henüz bağlanmadı; bu pencere iletişim ve satış yönlendirmesidir.");
                    ui.hyperlink_to("Pro lisans ve fiyat bilgisi için e-posta gönder", "mailto:info@turkuazlabs.com?subject=TurkuazInstaller%20Pro");
                    ui.hyperlink_to("TurkuazLabs web sitesi", "https://turkuazlabs.com");
                }
                MarketingDialog::About => {
                    ui.heading("TurkuazLabs");
                    ui.label("Bağımsız yazılım ve teknoloji projeleri geliştiriyoruz.");
                    ui.add_space(8.0);
                    ui.hyperlink_to("turkuazlabs.com", "https://turkuazlabs.com");
                    ui.hyperlink_to("Genel bilgi: info@turkuazlabs.com", "mailto:info@turkuazlabs.com");
                    ui.hyperlink_to("Teknik destek: support@turkuazlabs.com", "mailto:support@turkuazlabs.com");
                    ui.hyperlink_to("Güvenlik bildirimleri: security@turkuazlabs.com", "mailto:security@turkuazlabs.com");
                    ui.hyperlink_to("TurkuazLabs GitHub", "https://github.com/TurkuazLabs");
                }
            }
            ui.add_space(8.0);
            if ui.button("Kapat").clicked() {
                self.marketing_dialog = None;
            }
        });
        if !open {
            self.marketing_dialog = None;
        }
    }

    fn create_new_project(&mut self, kind: InstallerKind) {
        let mut project = SavedProject::default();
        project.installer_kind = kind;
        self.project = project;
        self.source_check_result = None;
        self.project_path = None;
        self.status = None;
        self.has_project = true;
        self.workspace_open = true;
        self.pending_new_kind = None;
        self.pending_open_requested = false;
        self.open_editor(0);
    }

    fn request_new_project(&mut self, kind: InstallerKind) {
        if self.background_task_active() {
            return;
        }
        if self.has_project {
            self.pending_new_kind = Some(kind);
        } else {
            self.create_new_project(kind);
        }
    }

    fn confirm_new_project(&mut self, context: &egui::Context) {
        let Some(kind) = self.pending_new_kind else {
            return;
        };
        let mut proceed = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::new("setup-studio-new-project-confirmation")).show(
            context,
            |ui| {
                ui.set_min_width(460.0);
                ui.heading("Yeni proje oluşturulsun mu?");
                ui.label("Şu an açık proje kapanacak. Kaydedilmemiş değişiklikler kaybolabilir.");
                ui.label(format!("Seçilen proje türü: {}", kind.label()));
                ui.horizontal(|ui| {
                    if ui.button("Vazgeç").clicked() {
                        cancel = true;
                    }
                    if ui.button("Yeni projeyi oluştur").clicked() {
                        proceed = true;
                    }
                });
            },
        );
        if cancel {
            self.pending_new_kind = None;
        } else if proceed {
            self.create_new_project(kind);
        }
    }

    fn draw_welcome(&mut self, ui: &mut egui::Ui) {
        let palette = studio_palette(ui);
        ui.add_space(12.0);
        ui.colored_label(
            palette.accent,
            egui::RichText::new("TURKUAZ SETUP STUDIO / BAŞLANGIÇ")
                .size(13.0)
                .strong(),
        );
        ui.label(
            egui::RichText::new("Ne oluşturmak istiyorsunuz?")
                .text_style(egui::TextStyle::Name("PageTitle".into()))
                .strong(),
        );
        ui.label(
            "Bir proje şablonu seçin. Ardından dört adımlı kurulum projesi sihirbazı açılacak.",
        );
        ui.add_space(16.0);
        ui.heading("Yeni proje");
        ui.add_space(8.0);
        let mut selected = None;
        ui.columns(2, |columns| {
            for (ui, (kind, number)) in columns
                .iter_mut()
                .zip([(InstallerKind::Offline, "01"), (InstallerKind::Web, "02")])
            {
                studio_card(ui, |ui| {
                    ui.colored_label(
                        palette.accent,
                        egui::RichText::new(number).size(23.0).strong(),
                    );
                    ui.add_space(5.0);
                    ui.label(egui::RichText::new(kind.label()).size(22.0).strong());
                    ui.add_space(4.0);
                    ui.label(kind.description());
                    ui.add_space(15.0);
                    let width = ui.available_width();
                    if ui
                        .add_sized(
                            [width, 44.0],
                            primary_action(ui, &format!("{} projesi oluştur", kind.label()), width),
                        )
                        .clicked()
                    {
                        selected = Some(kind);
                    }
                });
            }
        });
        ui.add_space(22.0);
        ui.separator();
        ui.label(egui::RichText::new("Mevcut projeler").size(19.0).strong());
        ui.label("Daha önce kaydettiğiniz .tzproj dosyalarıyla çalışmaya devam edin.");
        ui.horizontal_wrapped(|ui| {
            if ui.button("Kaydedilmiş proje aç…").clicked() {
                self.request_open_project();
            }
            if self.has_project && ui.button("Açık projeye dön").clicked() {
                self.workspace_open = true;
            }
        });
        ui.add_space(20.0);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label("TurkuazLabs");
            ui.hyperlink_to("Web sitesi", "https://turkuazlabs.com");
            ui.hyperlink_to("E-posta", "mailto:info@turkuazlabs.com");
            if ui.button("Pro özellikleri ve lisans bilgisi").clicked() {
                self.marketing_dialog = Some(MarketingDialog::Pro);
            }
        });
        if let Some((success, message)) = &self.status {
            ui.colored_label(
                if *success {
                    palette.accent
                } else {
                    setup_appearance::error(ui)
                },
                message,
            );
        }
        if let Some(kind) = selected {
            self.request_new_project(kind);
        }
    }

    fn draw_workspace(&mut self, ui: &mut egui::Ui) {
        let palette = studio_palette(ui);
        ui.add_space(6.0);
        ui.colored_label(
            palette.accent,
            egui::RichText::new("KURULUM PROJESİ").size(12.0).strong(),
        );
        ui.label(
            egui::RichText::new(&self.project.product_name)
                .text_style(egui::TextStyle::Name("PageTitle".into()))
                .strong(),
        );
        ui.label(format!(
            "{} · v{} · {}",
            self.project.installer_kind.label(),
            self.project.version,
            self.project.channel
        ));
        ui.add_space(14.0);
        self.draw_output_status(ui);
        ui.add_space(16.0);

        ui.label(egui::RichText::new("Proje ayarları").size(21.0).strong());
        ui.label(
            egui::RichText::new(
                "Bölümleri Studio çalışma alanında, yan yana panellerle düzenleyin.",
            )
            .size(14.0)
            .weak(),
        );
        ui.add_space(8.0);

        let theme_label = SetupThemePreset::ALL
            .into_iter()
            .find(|preset| preset.as_str() == self.project.theme_preset)
            .map(SetupThemePreset::label)
            .unwrap_or("Turkuaz");
        let source_summary = if self.project.source_directory.trim().is_empty() {
            "Henüz kaynak klasörü seçilmedi.".to_owned()
        } else {
            self.project.source_directory.clone()
        };
        let signing_summary = match self.project.installer_kind {
            InstallerKind::Offline => {
                if self.project.signed_manifest_path.trim().is_empty() {
                    "İmzalı yayın dosyasını, yayıncı güven dosyasını ve çıktı klasörünü belirleyin."
                        .to_owned()
                } else {
                    "İmzalı yayın dosyası seçildi; diğer dağıtım ayarlarını kontrol edin."
                        .to_owned()
                }
            }
            InstallerKind::Web => match self.project.web_release_source {
                WebReleaseSource::GithubReleases => {
                    if self.project.github_repository.trim().is_empty() {
                        "GitHub deposunu, yayın etiketini ve dosya adlarını belirleyin.".to_owned()
                    } else {
                        format!(
                            "GitHub Releases · {} · {}",
                            self.project.github_repository, self.project.github_release_tag
                        )
                    }
                }
                WebReleaseSource::Https => {
                    if self.project.web_manifest_url.trim().is_empty() {
                        "İmzalı yayın dosyasının ve imzasının HTTPS adreslerini belirleyin."
                            .to_owned()
                    } else {
                        self.project.web_manifest_url.clone()
                    }
                }
            },
        };
        let sections = [
            (
                "Ürün bilgileri",
                format!(
                    "{}  •  v{}  •  {}",
                    self.project.product_name, self.project.version, self.project.channel
                ),
                "Uygulama adı, kimliği ve sürümü",
            ),
            (
                "Uygulama dosyaları",
                source_summary,
                "Uygulama dosyaları ve başlangıç programı",
            ),
            (
                "Kurulum tasarımı",
                format!("{} teması  •  {}", theme_label, self.project.brand_name),
                "Son kullanıcının göreceği kurulum ekranı",
            ),
            (
                self.project.installer_kind.release_title(),
                signing_summary,
                "Çıktı klasörü ve seçilen yükleyiciye ait yayın ayarları",
            ),
        ];
        // A compact two-column dashboard on roomy windows, one column on
        // smaller layouts so long paths and editing buttons remain legible.
        if ui.available_width() >= 820.0 {
            ui.columns(2, |columns| {
                for (index, (title, summary, description)) in sections.iter().enumerate() {
                    let column = &mut columns[index % 2];
                    self.draw_section_card(column, index, title, summary, description);
                    column.add_space(12.0);
                }
            });
        } else {
            for (index, (title, summary, description)) in sections.iter().enumerate() {
                self.draw_section_card(ui, index, title, summary, description);
                ui.add_space(8.0);
            }
        }
        ui.add_space(5.0);
        ui.label(
            egui::RichText::new(
                "Paket oluşturmak, kurulum EXE'sini dijital olarak imzalamaz. Güvenli dağıtım için imzalı yayın dosyaları gerekir.",
            )
            .size(13.0)
            .weak(),
        );
        ui.add_space(10.0);
    }

    fn draw_output_status(&mut self, ui: &mut egui::Ui) {
        let output = package_output_directory(&self.project);
        let is_building = self.build_receiver.is_some();
        let recent_status = self.status.clone();
        let mut folder_to_open = None;
        let mut rebuild_requested = false;

        studio_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                package_mark(ui);
                ui.heading("Paket ve test merkezi");
            });
            ui.label(
                egui::RichText::new(
                    "Uygulama dosyalarınızın bulunduğu kaynak klasörü ile çıktı klasörü farklıdır.",
                )
                .size(13.0)
                .weak(),
            );
            ui.add_space(8.0);

            match output {
                Ok(ref package_directory) => {
                    ui.label(egui::RichText::new("Dosyaların kaydedileceği yer:").strong());
                    ui.label(
                        egui::RichText::new(package_directory.display().to_string()).monospace(),
                    );
                    ui.add_space(7.0);

                    let package_present =
                        regular_file_exists(&package_directory.join("application.tzpkg"));
                    let package_ready = prepared_package_is_current(&self.project);
                    let package_state =
                        StudioPackageState::from_presence(package_present, package_ready);
                    if is_building {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Paket/kurulum çıktısı hazırlanıyor…");
                        });
                    }
                    ui.separator();
                    ui.strong("1 · Uygulama paketi");
                    ui.label("application.tzpkg");
                    ui.colored_label(
                        match package_state {
                            StudioPackageState::Matched => setup_appearance::success(ui),
                            StudioPackageState::Stale => setup_appearance::warning(ui),
                            StudioPackageState::Missing => ui.visuals().weak_text_color(),
                        },
                        package_state.label(),
                    );
                    if package_state == StudioPackageState::Stale {
                        ui.small(
                            "Proje kaydı farklı veya okunamıyor; önce güncel paket oluşturun.",
                        );
                    }
                    ui.add_space(GAP_SM);
                    ui.separator();
                    ui.strong("2 · Kurulum çıktıları");
                    match self.project.installer_kind {
                        InstallerKind::Offline => {
                            studio_output_file(ui, package_directory, "standard/TurkuazSetup.exe");
                            ui.small("İmzasız standart kurulum; yayıncı doğrulaması içermez.");
                            studio_output_file(
                                ui,
                                package_directory,
                                "distribution/TurkuazSetup.exe",
                            );
                        }
                        InstallerKind::Web => {
                            studio_output_file(ui, package_directory, "web/TurkuazWebSetup.exe");
                        }
                    }
                    ui.add_space(GAP_SM);
                    ui.separator();
                    ui.strong("3 · Yayın ve kurulum kabulü");
                    ui.small(
                        "Dosya varlığı imza, içerik bütünlüğü veya kurulum testi kanıtı değildir.",
                    );
                    ui.colored_label(
                        setup_appearance::warning(ui),
                        "Bu ekranda Authenticode ve gerçek Windows kurulumu doğrulanmadı.",
                    );
                    ui.small("Denemeden önce çıktı dosyasını izole Windows ortamında doğrulayın.");
                    if package_state == StudioPackageState::Stale {
                        ui.small("Tanınmayan eski çıktı korunur; gerekirse yeni sürüm veya farklı çıktı klasörü seçin.");
                    }

                    ui.add_space(8.0);
                    let open_directory = if regular_directory_exists(package_directory) {
                        Some(package_directory.clone())
                    } else {
                        resolve_path(&self.project.output_directory)
                            .ok()
                            .filter(|path| regular_directory_exists(path))
                    };
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(
                                open_directory.is_some() && !is_building,
                                egui::Button::new("Çıktı klasörünü aç"),
                            )
                            .clicked()
                        {
                            folder_to_open = open_directory;
                        }
                        if self.project.installer_kind == InstallerKind::Offline
                            && regular_directory_exists(package_directory)
                            && ui.add_enabled(!self.background_task_active(), egui::Button::new("Yeniden oluştur"))
                                .on_hover_text("Kaynak dosyalarını yeniden paketler ve kurulum EXE'sini oluşturur. Önceki çıktı silinmez, yedeklenir.")
                                .clicked()
                        {
                            rebuild_requested = true;
                        }
                    });
                }
                Err(error) => {
                    ui.colored_label(setup_appearance::error(ui), error);
                    if ui
                        .add_enabled(!is_building, egui::Button::new("Çıktı konumunu düzenle"))
                        .clicked()
                    {
                        self.open_editor(3);
                    }
                }
            }

            if let Some((succeeded, message)) = recent_status.filter(|_| !is_building) {
                ui.add_space(10.0);
                ui.separator();
                ui.colored_label(
                    if succeeded {
                        setup_appearance::success(ui)
                    } else {
                        setup_appearance::error(ui)
                    },
                    message,
                );
            }
        });

        if rebuild_requested {
            self.start_standard_build(true);
        }
        if let Some(path) = folder_to_open {
            if let Err(error) = open_output_directory(&path) {
                self.status = Some((false, error));
            }
        }
    }

    fn draw_section_card(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        title: &str,
        summary: &str,
        description: &str,
    ) {
        let mut edit = false;
        studio_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    setup_appearance::primary_text(ui),
                    egui::RichText::new(format!("{:02}", index + 1)).strong(),
                );
                ui.strong(title);
            });
            ui.small(description);
            ui.add_space(6.0);
            let (hint, filled) = studio_section_hint(&self.project, index);
            ui.colored_label(
                if filled {
                    studio_palette(ui).accent
                } else {
                    ui.visuals().weak_text_color()
                },
                egui::RichText::new(hint).size(12.0).strong(),
            );
            ui.add_space(GAP_XS);
            ui.add(egui::Label::new(summary).wrap());
            ui.add_space(GAP_SM);
            edit = ui
                .add_enabled(self.build_receiver.is_none(), egui::Button::new("Düzenle"))
                .clicked();
        });
        if edit {
            self.open_editor(index);
        }
    }

    /// @dev-id BRK-STUDIO-SECTION-EDITOR-001
    /// @purpose Reuse the existing project fields and validation in an inline
    /// full-height editor, aligned visually with section 03.
    /// @contract Project serialization and all build callbacks stay unchanged.
    fn draw_section_workspace(&mut self, ui: &mut egui::Ui, is_building: bool) {
        let (title, description) = match self.active_step {
            0 => (
                "Ürün bilgileri",
                "Uygulama kimliği, sürüm ve yayın kanalını yönetin.",
            ),
            1 => (
                "Uygulama dosyaları",
                "Kurulacak dosyaları ve paket öncesi güvenlik kontrollerini hazırlayın.",
            ),
            _ => (
                self.project.installer_kind.release_title(),
                "Paket çıktısını ve güvenli dağıtım seçeneklerini yapılandırın.",
            ),
        };
        let palette = studio_palette(ui);
        ui.add_space(12.0);
        ui.colored_label(
            palette.accent,
            egui::RichText::new(format!(
                "PROJE STÜDYOSU  /  {:02} - 04",
                self.active_step + 1
            ))
            .size(13.0)
            .strong(),
        );
        // BRK-STUDIO-NARROW-HEADER-001: a separate action row avoids
        // clipping long section titles and the inspector toggle at minimum
        // window width or higher Windows text scaling.
        ui.label(egui::RichText::new(title).size(28.0).strong());
        let panel_label = if self.show_project_inspector {
            "Bilgi panelini gizle"
        } else {
            "Bilgi panelini göster"
        };
        if ui.button(panel_label).clicked() {
            self.show_project_inspector = !self.show_project_inspector;
        }
        ui.label(egui::RichText::new(description).size(15.0).weak());
        let (hint, filled) = studio_section_hint(&self.project, self.active_step);
        ui.colored_label(
            if filled {
                palette.accent
            } else {
                setup_appearance::warning(ui)
            },
            egui::RichText::new(format!("● {hint} · Doğrulama sonucu değildir")).size(12.0),
        );
        ui.add_space(16.0);

        studio_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Bölüm konumu");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("Bölüm {} / 4", self.active_step + 1))
                            .color(palette.accent)
                            .strong(),
                    );
                });
            });
            ui.add_space(6.0);
            ui.add(
                egui::ProgressBar::new((self.active_step + 1) as f32 / 4.0)
                    .desired_height(7.0)
                    .fill(setup_appearance::primary(ui)),
            );
            ui.label(
                egui::RichText::new(
                    "Bölüm sırasını gösterir; ayarların tamamlandığı anlamına gelmez.",
                )
                .size(12.0)
                .weak(),
            );
        });
        ui.add_space(17.0);

        // Existing controls are rendered directly; no extra popup or
        // duplicated form state is introduced by this presentation change.
        self.draw_active_step(ui, is_building);
        if let Some((false, message)) = &self.status {
            ui.add_space(12.0);
            ui.colored_label(setup_appearance::error(ui), message);
        }
        ui.add_space(18.0);

        let mut previous_requested = false;
        let mut next_requested = false;
        let mut close_requested = false;
        let mut build_setup_requested = false;
        studio_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("← Genel bakış").clicked() {
                    close_requested = true;
                }
                if self.active_step > 0 && ui.button("← Önceki bölüm").clicked() {
                    previous_requested = true;
                }
                if self.active_step < 3 {
                    if ui
                        .add_enabled(!is_building, primary_action(ui, "Sonraki bölüm →", 140.0))
                        .clicked()
                    {
                        next_requested = true;
                    }
                } else if self.project.installer_kind == InstallerKind::Offline {
                    if ui
                        .add_enabled(
                            !self.background_task_active(),
                            primary_action(ui, "Kurulum EXE'sini oluştur", 180.0),
                        )
                        .clicked()
                    {
                        build_setup_requested = true;
                    }
                } else if ui.button("Tamam").clicked() {
                    close_requested = true;
                }
            });
        });
        ui.add_space(12.0);

        if build_setup_requested {
            self.start_standard_build(false);
        } else if close_requested {
            self.dialog_open = false;
        } else if previous_requested {
            self.open_editor(self.active_step.saturating_sub(1));
        } else if next_requested {
            self.advance_step();
        }
    }

    /// @dev-id BRK-STUDIO-SECTION-INSPECTOR-001
    /// @purpose Give identity, files and distribution sections a contextual
    /// side panel and a safe setup preview, without filesystem side effects.
    fn draw_section_inspector(&mut self, ui: &mut egui::Ui) {
        let palette = studio_palette(ui);
        ui.add_space(12.0);
        ui.label(egui::RichText::new("Proje paneli").size(22.0).strong());
        ui.label(
            egui::RichText::new("Seçili bölümün özeti ve canlı kurulum görünümü")
                .size(13.0)
                .weak(),
        );
        ui.add_space(14.0);
        studio_card(ui, |ui| {
            ui.colored_label(
                palette.accent,
                egui::RichText::new("AKTİF PROJE").size(12.0).strong(),
            );
            ui.add_space(5.0);
            ui.label(
                egui::RichText::new(&self.project.product_name)
                    .size(19.0)
                    .strong(),
            );
            ui.label(format!(
                "v{}  •  {}",
                self.project.version, self.project.channel
            ));
            ui.separator();
            match self.active_step {
                0 => {
                    ui.strong("Uygulama kimliği");
                    ui.add(egui::Label::new(&self.project.package_id).wrap());
                    ui.add_space(8.0);
                    ui.small("Bu bilgiler paket manifestinde ve kurulum ekranında kullanılır.");
                }
                1 => {
                    ui.strong("Kaynak dosyaları");
                    if self.project.source_directory.trim().is_empty() {
                        ui.colored_label(
                            setup_appearance::warning(ui),
                            "Henüz kaynak klasörü seçilmedi.",
                        );
                    } else {
                        ui.add(egui::Label::new(&self.project.source_directory).wrap());
                    }
                    ui.add_space(8.0);
                    ui.label(format!(
                        "Antivirüs kontrolü: {}",
                        if self.project.av_scan.enabled {
                            "Etkin"
                        } else {
                            "Kapalı"
                        }
                    ));
                    ui.small("Paket bütünlüğü kontrolleri antivirüs ayarından bağımsızdır.");
                }
                _ => {
                    ui.strong(self.project.installer_kind.release_title());
                    ui.add(egui::Label::new(&self.project.output_directory).wrap());
                    ui.add_space(8.0);
                    ui.small("Paket derlemesi ve imzalı yayın güvenliği ayrı aşamalardır.");
                }
            }
        });
        ui.add_space(14.0);

        let mut navigate_to = None;
        studio_card(ui, |ui| {
            ui.label(
                egui::RichText::new("Bölüm kontrol listesi")
                    .size(17.0)
                    .strong(),
            );
            ui.label(
                egui::RichText::new("Alanların doluluk görünümü")
                    .size(12.0)
                    .weak(),
            );
            for (index, name) in ["01  Ürün", "02  Dosyalar", "03  Tasarım", "04  Dağıtım"]
                .into_iter()
                .enumerate()
            {
                let (hint, filled) = studio_section_hint(&self.project, index);
                ui.horizontal(|ui| {
                    ui.colored_label(
                        if filled {
                            palette.accent
                        } else {
                            ui.visuals().weak_text_color()
                        },
                        if filled { "●" } else { "○" },
                    );
                    if ui.small_button(name).clicked() {
                        navigate_to = Some(index);
                    }
                });
                ui.label(egui::RichText::new(hint).size(12.0).weak());
                if index < 3 {
                    ui.add_space(5.0);
                }
            }
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(
                    "Alanların dolu olması doğrulama, imzalama veya paket hazır anlamına gelmez.",
                )
                .size(12.0)
                .weak(),
            );
        });
        ui.add_space(14.0);

        let mut open_designer = false;
        studio_card(ui, |ui| {
            ui.label(
                egui::RichText::new("Kurulum tasarımına geç")
                    .size(17.0)
                    .strong(),
            );
            ui.label("Son kullanıcının göreceği sayfaları ve EULA metnini düzenleyin.");
            ui.add_space(8.0);
            if ui
                .add_sized(
                    [ui.available_width(), ACTION_HEIGHT],
                    primary_action(ui, "03  Kurulum tasarımını aç", 180.0),
                )
                .clicked()
            {
                open_designer = true;
            }
        });
        ui.add_space(17.0);
        self.draw_preview(ui);
        if open_designer {
            self.open_editor(2);
        } else if let Some(index) = navigate_to {
            self.open_editor(index);
        }
    }

    fn open_editor(&mut self, step: usize) {
        if self.build_receiver.is_some() {
            return;
        }
        self.active_step = step.min(3);
        self.dialog_open = true;
        if self.active_step == 2 {
            self.selected_wizard_page = WizardPageId::License;
            self.preview_accepted = false;
        }
        self.status = None;
    }

    fn draw_active_step(&mut self, ui: &mut egui::Ui, is_building: bool) {
        match self.active_step {
            0 => {
                ui.label("Kurulum projesinin temel kimliğini ve yayın kanalını belirleyin.");
                ui.add_space(12.0);

                studio_card(ui, |ui| {
                    text_row(ui, "Uygulama adı", &mut self.project.product_name);
                    text_row(ui, "Uygulama kimliği", &mut self.project.package_id);
                    text_row(ui, "Sürüm", &mut self.project.version);
                    field_label(ui, "Yayın kanalı");
                    egui::ComboBox::from_id_salt("builder-release-channel")
                        .width(ui.available_width())
                        .selected_text(match self.project.channel.as_str() {
                            "beta" => "Beta",
                            _ => "Stable",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.project.channel,
                                "stable".to_owned(),
                                "Stable",
                            );
                            ui.selectable_value(
                                &mut self.project.channel,
                                "beta".to_owned(),
                                "Beta",
                            );
                        });
                    ui.add_space(12.0);
                });
                ui.add_space(8.0);
                ui.small(
                    "Uygulama kimliği yayinci.uygulama biçiminde olmalıdır (örnek: firma.urun).",
                );
            }
            1 => {
                ui.label("Kurulacak uygulamanın yayımlanmış dosyalarının bulunduğu klasörü seçin.");
                ui.add_space(12.0);

                studio_card(ui, |ui| {
                    folder_row(
                        ui,
                        "Kaynak klasörü",
                        &mut self.project.source_directory,
                        "Uygulama dosyalarının bulunduğu klasörü seçin",
                    );
                    ui.add_space(10.0);
                    field_label(ui, "Başlangıç dosyası");
                    if path_picker_row_with_action(
                        ui,
                        &mut self.project.entry_point,
                        "EXE seç…",
                        !is_building,
                    ) {
                        self.pick_entry_point();
                    }
                });
                ui.add_space(8.0);
                ui.small("Başlangıç dosyası, kaynak klasörünün içindeki göreli EXE yoludur. Boş bırakılabilir.");
                ui.small("Kaynak klasörde güvenli olmayan bağlantılar veya desteklenmeyen dosyalar varsa paket oluşturulmaz.");
                ui.add_space(12.0);

                // BRK-STUDIO-AV-SELECT-001: AV is a user-selected optional check,
                // separate from signed publisher verification and package SHA-256.
                studio_card(ui, |ui| {
                    ui.heading("Antivirüs taraması (isteğe bağlı)");
                    ui.checkbox(
                        &mut self.project.av_scan.enabled,
                        "Paket oluşturmadan önce antivirüsle tara",
                    );
                    if self.project.av_scan.enabled {
                        field_label(ui, "Antivirüs motoru");
                        egui::ComboBox::from_id_salt("studio-av-provider")
                            .width(ui.available_width())
                            .selected_text(self.project.av_scan.provider.label())
                            .show_ui(ui, |ui| {
                                for provider in AvProvider::ALL {
                                    ui.selectable_value(
                                        &mut self.project.av_scan.provider,
                                        provider,
                                        provider.label(),
                                    );
                                }
                            });
                        match self.project.av_scan.provider {
                            AvProvider::Cloudmersive => {
                                ui.label("Cloudmersive Virus Scan API");
                                ui.small("Yerel antivirüs motoru gerekmez. Dosyalar HTTPS üzerinden Cloudmersive hizmetine ayrı ayrı gönderilir.");
                                ui.small("API anahtarını CLOUDMERSIVE_API_KEY ortam değişkeninden okur; anahtar .tzproj dosyasına kaydedilmez.");
                                ui.small("Bir dosya 32 MiB sınırını aşarsa veya API erişilemezse paket oluşturma durur. Hizmet ücretli/kotalı olabilir.");
                                ui.checkbox(
                                    &mut self.project.av_scan.cloud_upload_consent,
                                    "Uygulama dosyalarımın Cloudmersive'a gönderilmesini kabul ediyorum",
                                );
                                ui.colored_label(
                                    setup_appearance::warning(ui),
                                    "Gizli, lisanslı veya üçüncü tarafa gönderilemeyecek dosyalar için bulut taramasını seçmeyin.",
                                );
                            }
                            AvProvider::ClamAv => {
                                file_row(
                                    ui,
                                    "ClamAV (clamscan) motoru",
                                    &mut self.project.av_scan.executable_path,
                                    "ClamAV motorunu seçin",
                                    "Program",
                                    &[],
                                );
                                ui.small("ClamAV: clamscan ikili dosyasını seçin. İmza veritabanı güncel olmalıdır. Tehdit veya hata varsa paketleme durur.");
                            }
                            AvProvider::TurkuazAv => {
                                file_row(
                                    ui,
                                    "TurkuazAV uygulaması",
                                    &mut self.project.av_scan.executable_path,
                                    "TurkuazAV CLI dosyasını seçin",
                                    "Program",
                                    &[],
                                );
                                ui.small("TurkuazAV: imzalı YARA-X kurallarını ve güvenilir motoru seçin.");
                                file_row(
                                    ui,
                                    "YARA-X kuralları",
                                    &mut self.project.av_scan.rules_path,
                                    "YARA-X kural dosyasını seçin",
                                    "YARA-X kuralları",
                                    &["yar", "yara"],
                                );
                                file_row(
                                    ui,
                                    "Kural imzası",
                                    &mut self.project.av_scan.signature_path,
                                    "Kural imzasını seçin",
                                    "İmza",
                                    &["sig"],
                                );
                                file_row(
                                    ui,
                                    "Güvenilir açık anahtar",
                                    &mut self.project.av_scan.public_key_path,
                                    "Yayıncı açık anahtarını seçin",
                                    "PEM anahtarı",
                                    &["pem"],
                                );
                                file_row(
                                    ui,
                                    "YARA-X motoru",
                                    &mut self.project.av_scan.engine_path,
                                    "YARA-X programını seçin",
                                    "Program",
                                    &[],
                                );
                                text_row(
                                    ui,
                                    "TurkuazAV program SHA-256",
                                    &mut self.project.av_scan.expected_cli_sha256,
                                );
                                text_row(
                                    ui,
                                    "Açık anahtar SHA-256",
                                    &mut self.project.av_scan.expected_public_key_sha256,
                                );
                                ui.checkbox(
                                    &mut self.project.av_scan.accept_pinned_no_match,
                                    "İmzalı kurallarda eşleşme yoksa devam et (yalnızca seçili kural kapsamı)",
                                );
                                ui.small("Eşleşme yok sonucu virüssüzlük garantisi değildir. İzin verilmezse TurkuazAV bilinmeyen sonucu engeller.");
                            }
                        }
                    } else {
                        ui.small("Kapalı: hiçbir antivirüs programı gerekmiyor. Paket SHA-256 ve mevcut güvenlik kontrolleri devam eder.");
                    }
                });
            }
            2 => {
                ui.label("Son kullanıcı setup penceresinin hedef klasörünü ve görünümünü seçin.");
                ui.add_space(12.0);

                studio_card(ui, |ui| {
                    text_row(
                        ui,
                        "Varsayılan kurulum klasörü",
                        &mut self.project.install_target,
                    );
                    ui.add_space(10.0);
                    field_label(ui, "Kurulum teması");
                    egui::ComboBox::from_id_salt("builder-setup-theme")
                        .width(ui.available_width())
                        .selected_text(
                            SetupThemePreset::ALL
                                .into_iter()
                                .find(|preset| preset.as_str() == self.project.theme_preset)
                                .map(SetupThemePreset::label)
                                .unwrap_or("Turkuaz"),
                        )
                        .show_ui(ui, |ui| {
                            for preset in SetupThemePreset::ALL {
                                let mut sample = self.project.clone();
                                sample.theme_preset = preset.as_str().to_owned();
                                let response = ui.selectable_value(
                                    &mut self.project.theme_preset,
                                    preset.as_str().to_owned(),
                                    preset.label(),
                                );
                                response.on_hover_ui(|ui| {
                                    ui.set_min_width(240.0);
                                    ui.label(format!("{} teması", preset.label()));
                                    if let Ok(theme) = theme_config_from_project(&sample) {
                                        for dark in [false, true] {
                                            let palette = theme.palette(dark);
                                            egui::Frame::new()
                                                .inner_margin(egui::Margin::same(12))
                                                .fill(color(palette.background))
                                                .show(ui, |ui| {
                                                    ui.colored_label(
                                                        color(palette.accent),
                                                        theme.brand_name(),
                                                    );
                                                    ui.label(
                                                        egui::RichText::new(theme.subtitle())
                                                            .color(color(palette.text)),
                                                    );
                                                });
                                        }
                                    }
                                });
                            }
                        });
                    ui.add_space(12.0);
                    text_row(
                        ui,
                        "Kurulum ekranında marka adı",
                        &mut self.project.brand_name,
                    );
                    text_row(ui, "Alt başlık", &mut self.project.subtitle);
                    field_label(ui, "Vurgu rengi");
                    let fallback = default_theme_accent(&self.project);
                    let mut rgb = parse_rgb_hex(&self.project.accent_color).unwrap_or(fallback);
                    ui.horizontal_wrapped(|ui| {
                        let field_width =
                            path_picker_width(ui.available_width(), ui.spacing().item_spacing.x);
                        ui.add_sized(
                            [field_width, ACTION_HEIGHT],
                            egui::TextEdit::singleline(&mut self.project.accent_color)
                                .hint_text("#127984")
                                .desired_width(field_width),
                        );
                        ui.vertical(|ui| {
                            if ui.color_edit_button_srgb(&mut rgb).changed() {
                                self.project.accent_color =
                                    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                            }
                        });
                    });
                    ui.add_space(12.0);
                });
                ui.add_space(8.0);
                ui.small("Vurgu rengi isteğe bağlıdır; HEX biçimi kullanın, örnek: #127984.");
                ui.small(
                    "Seçilen kurulum teması setup-theme.json olarak paketleme klasörüne yazılır.",
                );
                ui.add_space(15.0);
                studio_card(ui, |ui| {
                    draw_wizard_pages_editor(
                        ui,
                        &mut self.project.wizard,
                        &mut self.selected_wizard_page,
                    );
                });
            }
            _ => {
                ui.label(match self.project.installer_kind {
                    InstallerKind::Offline => "Önce uygulama paketini hazırlayın. Ardından Rust Standart Kurulum EXE'sini oluşturun. İmzalı dağıtım gelişmiş seçenektir.",
                    InstallerKind::Web => "Önce uygulama paketini hazırlayın, ardından imzalı yayın dosyalarını ve paketi HTTPS sunucunuza yükleyin. Çevrimiçi yükleyici uygulamayı buradan indirir.",
                });
                ui.add_space(12.0);

                studio_card(ui, |ui| {
                    folder_row(
                        ui,
                        "Çıktı üst klasörü",
                        &mut self.project.output_directory,
                        "Çıktıların yazılacağı klasörü seçin",
                    );
                });
                ui.add_space(12.0);

                studio_card(ui, |ui| {
                    ui.heading("Uygulama paketi");
                    ui.separator();
                    ui.label("• application.tzpkg — kurulacak uygulama dosyaları");
                    ui.label("• release-manifest.draft.yaml — henüz imzalanmamış yayın bilgileri");
                    ui.label("• setup-theme.json — son kullanıcının göreceği kurulum teması");
                    ui.label("• project.tzproj — tekrar açılabilir proje");
                });
                ui.add_space(12.0);

                if self.project.installer_kind == InstallerKind::Offline {
                    studio_card(ui, |ui| {
                        ui.heading("Standart Kurulum (Rust, imzasız)");
                        ui.label("İkinci adımda standard/TurkuazSetup.exe üretilir.");
                        ui.label("Başka derleyici veya imza sertifikası gerekmez.");
                        ui.small("İmzasız kurulumda yayıncı doğrulaması, güvenli güncelleme ve rollback yoktur.");
                    });
                    ui.add_space(12.0);
                    let mut signed_requested = false;
                    egui::CollapsingHeader::new("İmzalı dağıtım (gelişmiş)")
                        .default_open(false)
                        .show(ui, |ui| {
                            studio_card(ui, |ui| {
                                ui.label("İmzalı manifest, detached CMS imzası ve güven dosyası gerektirir.");
                        file_row(
                            ui,
                            "İmzalı yayın dosyası",
                            &mut self.project.signed_manifest_path,
                            "İmzalı yayın dosyasını seçin",
                            "YAML yayın dosyası",
                            &["yaml", "yml"],
                        );
                        file_row(
                            ui,
                            "Yayın imza dosyası",
                            &mut self.project.signature_path,
                            "Yayın imza dosyasını seçin",
                            "İmza",
                            &["p7s", "sig", "der"],
                        );
                        file_row(
                            ui,
                            "Yayıncı güven dosyası",
                            &mut self.project.trust_store_path,
                            "Yayıncı güven dosyasını seçin",
                            "YAML güven dosyası",
                            &["yaml", "yml"],
                        );
                        file_row(
                            ui,
                            "Kurulum motoru (EXE)",
                            &mut self.project.setup_stub_path,
                            "Kurulum sihirbazını içeren EXE dosyasını seçin",
                            "Windows uygulaması",
                            &["exe"],
                        );
                                ui.small("Dağıtım klasöründeki manifest-trust.yaml güven dosyasını kurulum EXE dosyalarının yanında tutun.");
                                signed_requested = ui
                                    .add_enabled(
                                        !self.background_task_active() && prepared_package_is_current(&self.project),
                                        egui::Button::new("İmzalı dağıtım oluştur"),
                                    )
                                    .clicked();
                            });
                        });
                    if signed_requested {
                        self.start_distribution();
                    }
                    ui.add_space(12.0);
                }

                if self.project.installer_kind == InstallerKind::Web {
                    studio_card(ui, |ui| {
                        ui.heading("Çevrimiçi Kurulum (Web Installer)");
                        ui.label("Küçük kurulum dosyası uygulamanın tamamını içermez. Gerekli dosyaları imzalı HTTPS yayınından indirir.");
                        file_row(
                            ui,
                            "Yayıncı güven dosyası",
                            &mut self.project.trust_store_path,
                            "Yayıncı güven dosyasını seçin",
                            "YAML güven politikası",
                            &["yaml", "yml"],
                        );
                        file_row(
                            ui,
                            "Kurulum motoru (EXE)",
                            &mut self.project.setup_stub_path,
                            "Kurulum sihirbazını içeren EXE dosyasını seçin",
                            "Windows uygulaması",
                            &["exe"],
                        );
                        ui.add_space(8.0);
                        field_label(ui, "Yayın kaynağı");
                        egui::ComboBox::from_id_salt("web-release-provider")
                            .width(ui.available_width())
                            .selected_text(self.project.web_release_source.label())
                            .show_ui(ui, |ui| {
                                for source in
                                    [WebReleaseSource::GithubReleases, WebReleaseSource::Https]
                                {
                                    ui.selectable_value(
                                        &mut self.project.web_release_source,
                                        source,
                                        source.label(),
                                    );
                                }
                            });
                        ui.add_space(8.0);
                        match self.project.web_release_source {
                            WebReleaseSource::GithubReleases => {
                                text_row(
                                    ui,
                                    "Herkese açık GitHub deposu (sahip/depo)",
                                    &mut self.project.github_repository,
                                );
                                text_row(
                                    ui,
                                    "Yayın etiketi (örnek: v1.0.0)",
                                    &mut self.project.github_release_tag,
                                );
                                text_row(
                                    ui,
                                    "İmzalı yayın dosyasının adı",
                                    &mut self.project.github_manifest_asset,
                                );
                                text_row(
                                    ui,
                                    "Yayın imza dosyasının adı (.p7s)",
                                    &mut self.project.github_signature_asset,
                                );
                                ui.small(
                                    "Yayın dosyasını, imzasını ve uygulama paketini GitHub Releases'e ayrıca yükleyin. İmzalı YAML içindeki paket adresi de erişilebilir HTTPS bağlantısı olmalıdır. Stable/Beta seçimi etiketi otomatik değiştirmez.",
                                );
                                ui.small(
                                    "Bu ilk sürüm herkese açık depoları destekler; erişim anahtarı kurulum EXE'sine eklenmez.",
                                );
                                if let Ok((manifest, signature)) =
                                    resolve_web_release_urls(&self.project)
                                {
                                    ui.small(format!("Yayın adresi: {manifest}"));
                                    ui.small(format!("İmza adresi: {signature}"));
                                }
                            }
                            WebReleaseSource::Https => {
                                text_row(
                                    ui,
                                    "İmzalı yayın dosyasının HTTPS adresi",
                                    &mut self.project.web_manifest_url,
                                );
                                text_row(
                                    ui,
                                    "Yayın imzasının HTTPS adresi (.p7s)",
                                    &mut self.project.web_signature_url,
                                );
                                ui.small(
                                    "Kendi sunucunuz veya CDN adresini kullanabilirsiniz. Erişim anahtarı içeren bağlantılar desteklenmez.",
                                );
                            }
                        }
                        ui.add_space(9.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    self.source_check_receiver.is_none()
                                        && self.build_receiver.is_none(),
                                    egui::Button::new("Bağlantıyı Test Et"),
                                )
                                .clicked()
                            {
                                self.start_source_check();
                            }
                            if self.source_check_receiver.is_some() {
                                ui.spinner();
                                ui.label("İmzalı yayın doğrulanıyor…");
                            }
                        });
                        if self.source_check_receiver.is_none()
                            && self.source_check_result.is_none()
                        {
                            if let Some((false, message)) = &self.status {
                                ui.colored_label(setup_appearance::error(ui), message);
                            }
                        }
                        if let Some((checked, succeeded, message)) = &self.source_check_result {
                            if source_check_request(&self.project).ok().as_ref() == Some(checked) {
                                ui.colored_label(
                                    if *succeeded {
                                        setup_appearance::success(ui)
                                    } else {
                                        setup_appearance::error(ui)
                                    },
                                    message,
                                );
                            } else {
                                ui.small("Yayın ayarları değişti; bağlantıyı yeniden test edin.");
                            }
                        }
                        ui.small("İmzalı yayın dosyası ve imzası indirilip doğrulanır. Uygulama paketi yalnızca HEAD isteğiyle kontrol edilir; kurulum veya paket indirme yapılmaz.");
                        ui.small("Çevrimiçi yükleyici oluştur düğmesi, yayıncı güven dosyasını ve bu adresleri EXE içine ekler. Yayınlamadan önce EXE'yi dijital olarak imzalayın.");
                    });
                    ui.add_space(12.0);
                }

                studio_card(ui, |ui| {
                    ui.colored_label(
                        setup_appearance::warning(ui),
                        egui::RichText::new("Güvenli dağıtım için dijital imza gerekir").strong(),
                    );
                    ui.label(match self.project.installer_kind {
                        InstallerKind::Offline => "Önce release-manifest.draft.yaml yayın taslağını dijital olarak imzalayın. Ardından imzalı yayın dosyası ve yayıncı güven dosyasıyla Tam Kurulum oluşturun.",
                        InstallerKind::Web => "Önce imzalı yayın bilgilerini, imza dosyasını ve uygulama paketini HTTPS sunucusuna yükleyin; çevrimiçi yükleyiciyi yayınlamadan önce dijital olarak imzalayın.",
                    });
                    ui.label("Kurulum EXE dosyaları dağıtımdan önce dijital olarak (Authenticode) imzalanmalıdır. Gizli imzalama anahtarı projeye eklenmez.");
                    ui.hyperlink_to(
                        "Dijital imzalama rehberini aç",
                        "https://github.com/TurkuazLabs/TurkuazInstaller/blob/rewrite/rust-community/rust/RELEASE_SIGNING.md",
                    );
                });
            }
        }

        if is_building {
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Dosyalar hazırlanıyor. İşlem bitene kadar bu pencere açık kalır.");
            });
        }
    }

    fn draw_preview(&mut self, ui: &mut egui::Ui) {
        ui.add_space(7.0);
        ui.label(
            egui::RichText::new("Kurulum ekranı önizlemesi")
                .size(19.0)
                .strong(),
        );
        ui.label(
            egui::RichText::new("Yalnızca görsel önizleme; buradaki düğme kurulum başlatmaz.")
                .size(13.0)
                .weak(),
        );
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Önizleme:").size(13.0));
            self.preview_theme.choose(ui);
        });
        ui.add_space(10.0);

        match self.theme_config() {
            Ok(theme) => {
                let visuals = self.preview_theme.visuals(ui, Some(&theme));
                let background = visuals.panel_fill;
                let surface = visuals.window_fill;
                let text = visuals.text_color();
                egui::Frame::group(ui.style())
                    .inner_margin(egui::Margin::symmetric(16, 14))
                    .fill(background)
                    .stroke(egui::Stroke::new(1.0, visuals.window_stroke.color))
                    .show(ui, |ui| {
                        *ui.visuals_mut() = visuals;
                        ui.set_min_width(240.0);
                        ui.colored_label(
                            setup_appearance::primary_text(ui),
                            egui::RichText::new("TURKUAZ SETUP").size(12.0).strong(),
                        );
                        ui.add_space(10.0);
                        egui::Frame::group(ui.style())
                            .inner_margin(egui::Margin::symmetric(14, 12))
                            .fill(surface)
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(theme.brand_name())
                                        .size(21.0)
                                        .strong()
                                        .color(text),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(theme.subtitle()).size(15.0).color(text),
                                );
                                ui.separator();
                                ui.label(
                                    egui::RichText::new(&self.project.product_name)
                                        .size(16.0)
                                        .strong()
                                        .color(text),
                                );
                                ui.add_space(12.0);
                                ui.separator();
                                if let Some(page) =
                                    self.project.wizard.page(self.selected_wizard_page)
                                {
                                    ui.strong(format!("Önizleme: {}", page.title_tr));
                                    ui.label(&page.description_tr);
                                    if self.selected_wizard_page == WizardPageId::License {
                                        ui.add_space(6.0);
                                        egui::Frame::group(ui.style()).show(ui, |ui| {
                                            egui::ScrollArea::vertical()
                                                .id_salt("studio-eula-preview")
                                                .max_height(140.0)
                                                .show(ui, |ui| {
                                                    if self
                                                        .project
                                                        .wizard
                                                        .license_text_tr
                                                        .is_empty()
                                                    {
                                                        ui.weak("EULA metni henüz eklenmedi.");
                                                    } else {
                                                        ui.add(
                                                            egui::Label::new(
                                                                &self
                                                                    .project
                                                                    .wizard
                                                                    .license_text_tr,
                                                            )
                                                            .wrap(),
                                                        );
                                                    }
                                                });
                                        });
                                        let mut preview_accepted = false;
                                        ui.add_enabled_ui(false, |ui| {
                                            ui.checkbox(
                                                &mut preview_accepted,
                                                "Lisans koşullarını kabul ediyorum",
                                            );
                                        });
                                    }
                                    if !page.enabled {
                                        ui.colored_label(
                                            setup_appearance::warning(ui),
                                            "Bu sayfa kurulumda gizlenecek.",
                                        );
                                    }
                                }
                                ui.add_space(10.0);
                                let button_width = ui.available_width();
                                ui.add_enabled_ui(false, |ui| {
                                    ui.add_sized(
                                        [button_width, ACTION_HEIGHT],
                                        primary_action(ui, "Kuruluma devam et", button_width),
                                    );
                                });
                            });
                    });
                ui.add_space(10.0);
                ui.label(
                    egui::RichText::new(
                        "Görünümü değiştirmek için soldaki 03 • Kurulum tasarımı bölümünü açın.",
                    )
                    .size(13.0)
                    .weak(),
                );
            }
            Err(error) => {
                ui.colored_label(setup_appearance::error(ui), "Tema ayarı geçersiz.");
                ui.small(error);
            }
        }
    }

    fn theme_config(&self) -> Result<SetupThemeConfig, String> {
        theme_config_from_project(&self.project)
    }

    fn advance_step(&mut self) {
        if let Err(error) = validate_project_step(&self.project, self.active_step) {
            self.status = Some((false, error));
            return;
        }
        if self.active_step < 3 {
            self.active_step += 1;
        }
        self.status = None;
    }

    fn pick_entry_point(&mut self) {
        let mut picker = FileDialog::new().add_filter("Windows application", &["exe"]);
        let source = PathBuf::from(self.project.source_directory.trim());
        if source.is_dir() {
            picker = picker.set_directory(source);
        }
        if let Some(path) = picker.pick_file() {
            match path.strip_prefix(PathBuf::from(self.project.source_directory.trim())) {
                Ok(relative) if !relative.as_os_str().is_empty() => {
                    self.project.entry_point = relative.to_string_lossy().replace('\\', "/");
                    self.status = None;
                }
                _ => {
                    self.status = Some((
                        false,
                        "Başlangıç EXE dosyası seçilen kaynak klasörünün içinde olmalıdır."
                            .to_owned(),
                    ));
                }
            }
        }
    }

    // BRK-STUDIO-PROJECT-OPEN-001: Never replace an active project silently.
    // Canceling the file picker retains every current setting.
    fn request_open_project(&mut self) {
        if self.background_task_active() {
            return;
        }
        if self.has_project {
            self.pending_open_requested = true;
        } else {
            self.open_project();
        }
    }

    fn confirm_open_project(&mut self, context: &egui::Context) {
        if !self.pending_open_requested {
            return;
        }
        let mut proceed = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::new("setup-studio-open-project-confirmation")).show(
            context,
            |ui| {
                ui.set_min_width(460.0);
                ui.heading("Başka bir proje açılsın mı?");
                ui.label(
                    "Mevcut çalışma alanı kapanacak; kaydedilmemiş değişiklikler kaybolabilir.",
                );
                ui.horizontal(|ui| {
                    if ui.button("Vazgeç").clicked() {
                        cancel = true;
                    }
                    if ui.button("Proje seç").clicked() {
                        proceed = true;
                    }
                });
            },
        );
        if cancel {
            self.pending_open_requested = false;
        } else if proceed {
            self.pending_open_requested = false;
            self.open_project();
        }
    }

    fn open_project(&mut self) {
        if let Some(path) = FileDialog::new()
            .add_filter("Turkuaz setup project", &["tzproj"])
            .pick_file()
        {
            match read_project(&path) {
                Ok(project) => {
                    self.project = project;
                    self.source_check_result = None;
                    self.has_project = true;
                    self.workspace_open = true;
                    self.pending_new_kind = None;
                    self.pending_open_requested = false;
                    self.project_path = Some(path.clone());
                    self.active_step = 0;
                    self.dialog_open = false;
                    self.status = Some((true, format!("Proje açıldı: {}", path.display())));
                }
                Err(error) => self.status = Some((false, error)),
            }
        }
    }

    fn save_project(&mut self) {
        if let Some(path) = &self.project_path {
            match write_project(path, &self.project) {
                Ok(()) => {
                    self.status = Some((true, format!("Proje kaydedildi: {}", path.display())));
                }
                Err(error) => self.status = Some((false, error)),
            }
            return;
        }

        let result = default_documents_root()
            .and_then(|documents| save_new_project_in_documents(&self.project, &documents));
        match result {
            Ok(path) => {
                self.project_path = Some(path.clone());
                self.status = Some((true, format!("Proje kaydedildi: {}", path.display())));
            }
            Err(error) => self.status = Some((false, error)),
        }
    }

    fn save_project_as(&mut self) {
        let mut dialog = FileDialog::new()
            .add_filter("Turkuaz setup project", &["tzproj"])
            .set_file_name("project.tzproj");
        if let Ok(directory) = default_documents_root()
            .and_then(|documents| documents_project_directory(&self.project, &documents))
        {
            if directory.is_dir() {
                dialog = dialog.set_directory(directory);
            } else if let Some(parent) = directory.parent() {
                if parent.is_dir() {
                    dialog = dialog.set_directory(parent);
                }
            }
        }
        if let Some(mut path) = dialog.save_file() {
            if path.extension().is_none() {
                path.set_extension("tzproj");
            }
            match write_project(&path, &self.project) {
                Ok(()) => {
                    self.project_path = Some(path.clone());
                    self.status = Some((true, format!("Proje kaydedildi: {}", path.display())));
                }
                Err(error) => self.status = Some((false, error)),
            }
        }
    }

    fn start_build(&mut self) {
        if self.background_task_active() {
            return;
        }
        for step in 0..4 {
            if let Err(error) = validate_project_step(&self.project, step) {
                self.active_step = step;
                self.dialog_open = true;
                self.status = Some((false, error));
                return;
            }
        }

        let project = self.project.clone();
        let (sender, receiver) = mpsc::channel();
        self.build_receiver = Some(receiver);
        self.dialog_open = false;
        self.status = None;
        thread::spawn(move || {
            let _ = sender.send(build_project(project));
        });
    }

    fn start_source_check(&mut self) {
        if self.project.installer_kind != InstallerKind::Web || self.background_task_active() {
            return;
        }
        let request = match source_check_request(&self.project) {
            Ok(request) => request,
            Err(error) => {
                self.source_check_result = None;
                self.status = Some((false, error));
                return;
            }
        };
        let (sender, receiver) = mpsc::channel();
        self.source_check_receiver = Some(receiver);
        self.source_check_result = None;
        self.status = None;
        thread::spawn(move || {
            let result = run_source_check(&request);
            let _ = sender.send((request, result));
        });
    }

    fn poll_source_check(&mut self) {
        let outcome = match self.source_check_receiver.as_ref() {
            Some(receiver) => match receiver.try_recv() {
                Ok(value) => Some(value),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some((
                    SourceCheckRequest {
                        package_id: String::new(),
                        manifest_url: String::new(),
                        signature_url: String::new(),
                        trust_file: PathBuf::new(),
                    },
                    Err("Bağlantı testi beklenmedik şekilde sonlandı.".to_owned()),
                )),
            },
            None => None,
        };
        if let Some((request, result)) = outcome {
            self.source_check_receiver = None;
            let still_current =
                source_check_request(&self.project).is_ok_and(|current| current == request);
            if !still_current {
                self.source_check_result = None;
                self.status = Some((
                    false,
                    "Yayın ayarları değişti; bağlantıyı yeniden test edin.".to_owned(),
                ));
                return;
            }
            self.source_check_result = Some(match result {
                Ok(message) => (request, true, message),
                Err(message) => (request, false, message),
            });
        }
    }

    fn start_web_build(&mut self) {
        if self.background_task_active() {
            return;
        }
        if self.project.installer_kind != InstallerKind::Web {
            self.status = Some((
                false,
                "Bu proje Tam Kurulum türünde. Yeni bir Çevrimiçi Kurulum projesi oluşturun."
                    .to_owned(),
            ));
            return;
        }
        for step in [0, 2, 3] {
            if let Err(error) = validate_project_step(&self.project, step) {
                self.open_editor(step);
                self.status = Some((false, error));
                return;
            }
        }
        if let Err(error) = ensure_prepared_package_is_current(&self.project) {
            self.status = Some((false, error));
            return;
        }
        if let Err(error) = validate_web_project(&self.project) {
            self.open_editor(3);
            self.status = Some((false, error));
            return;
        }
        let project = self.project.clone();
        let (sender, receiver) = mpsc::channel();
        self.build_receiver = Some(receiver);
        self.dialog_open = false;
        self.status = None;
        thread::spawn(move || {
            let _ = sender.send(build_web_distribution(project));
        });
    }

    // BRK-STUDIO-STANDARD-001: Native unsigned setup never bypasses signed releases.
    fn start_standard_build(&mut self, refresh_source: bool) {
        if self.background_task_active() {
            return;
        }
        if self.project.installer_kind != InstallerKind::Offline {
            self.status = Some((
                false,
                "Standart Kurulum yalnızca Tam Kurulum içindir.".to_owned(),
            ));
            return;
        }
        for step in 0..4 {
            if let Err(error) = validate_project_step(&self.project, step) {
                self.open_editor(step);
                self.status = Some((false, error));
                return;
            }
        }
        let project = self.project.clone();
        let (sender, receiver) = mpsc::channel();
        self.build_receiver = Some(receiver);
        self.dialog_open = false;
        self.status = None;
        thread::spawn(move || {
            let result = if refresh_source {
                prepare_project(project, true, ProjectBuildOutput::StandardSetup)
            } else {
                build_native_standard_setup(project)
            };
            let _ = sender.send(result);
        });
    }

    fn start_distribution(&mut self) {
        if self.background_task_active() {
            return;
        }
        if self.project.installer_kind != InstallerKind::Offline {
            self.status = Some((
                false,
                "Bu proje Çevrimiçi Kurulum türünde. Tam Kurulum için ayrı proje oluşturun."
                    .to_owned(),
            ));
            return;
        }
        for step in [0, 2, 3] {
            if let Err(error) = validate_project_step(&self.project, step) {
                self.active_step = step;
                self.dialog_open = true;
                self.status = Some((false, error));
                return;
            }
        }

        if let Err(error) = ensure_prepared_package_is_current(&self.project) {
            self.status = Some((false, error));
            return;
        }
        if [
            &self.project.signed_manifest_path,
            &self.project.signature_path,
            &self.project.trust_store_path,
            &self.project.setup_stub_path,
        ]
        .iter()
        .any(|path| path.trim().is_empty())
        {
            self.active_step = 3;
            self.dialog_open = true;
            self.status = Some((
                false,
                "Tam Kurulum oluşturmak için imzalı yayın dosyası, imza dosyası, yayıncı güven dosyası ve kurulum motorunu seçin."
                    .to_owned(),
            ));
            return;
        }

        let project = self.project.clone();
        let (sender, receiver) = mpsc::channel();
        self.build_receiver = Some(receiver);
        self.dialog_open = false;
        self.status = None;
        thread::spawn(move || {
            let _ = sender.send(build_distribution(project));
        });
    }

    fn poll_build(&mut self) {
        let result = match self.build_receiver.as_ref() {
            Some(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err(
                    "Paket derleme işlemi beklenmedik şekilde sonlandı.".to_owned(),
                )),
            },
            None => None,
        };

        if let Some(result) = result {
            self.build_receiver = None;
            self.status = Some(match result {
                Ok(message) => (true, message),
                Err(message) => (false, message),
            });
        }
    }
}

// Visible output state is derived from actual files; an earlier status message is
// not treated as proof that a file still exists.
fn package_output_directory(project: &SavedProject) -> Result<PathBuf, String> {
    let package_id = PackageId::parse(&project.package_id)
        .map_err(|error| format!("Uygulama kimliği geçersiz: {error}"))?;
    let version = SemanticVersion::parse(&project.version)
        .map_err(|error| format!("Sürüm geçersiz: {error}"))?;
    let parent = resolve_path(&project.output_directory)?;
    Ok(parent.join(format!("{package_id}-{version}")))
}

// BRK-STUDIO-PACKAGE-STATE-001: A file left by an earlier project is not
// proof that today's source, target and theme have been packaged.
// Signing inputs can change without invalidating the first-stage package.
fn package_build_inputs_match(current: &SavedProject, packaged: &SavedProject) -> bool {
    current.installer_kind == packaged.installer_kind
        && current.product_name == packaged.product_name
        && current.package_id == packaged.package_id
        && current.version == packaged.version
        && current.channel == packaged.channel
        && current.source_directory == packaged.source_directory
        && current.entry_point == packaged.entry_point
        && current.install_target == packaged.install_target
        && current.output_directory == packaged.output_directory
        && current.theme_preset == packaged.theme_preset
        && current.brand_name == packaged.brand_name
        && current.subtitle == packaged.subtitle
        && current.accent_color == packaged.accent_color
        && current.av_scan == packaged.av_scan
}

fn ensure_prepared_package_is_current(project: &SavedProject) -> Result<PathBuf, String> {
    let directory = package_output_directory(project)?;
    if !regular_directory_exists(&directory)
        || !regular_file_exists(&directory.join("application.tzpkg"))
    {
        return Err("Önce 1 Uygulama paketini hazırla işlemini tamamlayın.".to_owned());
    }
    let packaged = read_project(&directory.join("project.tzproj")).map_err(|_| {
        "Paket proje kaydı eksik veya geçersiz; yeni sürümle tekrar paket hazırlayın.".to_owned()
    })?;
    if !package_build_inputs_match(project, &packaged) {
        return Err("Paket, güncel proje ayarlarıyla eşleşmiyor. Yeni sürümle uygulama paketini yeniden hazırlayın.".to_owned());
    }
    Ok(directory)
}

/// @dev-id TI-STUDIO-OUTPUT-STATE-001
/// @contract Matching project metadata is not a cryptographic verification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StudioPackageState {
    Missing,
    Stale,
    Matched,
}

impl StudioPackageState {
    fn from_presence(present: bool, matched: bool) -> Self {
        match (present, matched) {
            (false, _) => Self::Missing,
            (true, false) => Self::Stale,
            (true, true) => Self::Matched,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Missing => "Paket dosyası bulunamadı",
            Self::Stale => "Proje kaydı eşleşmiyor",
            Self::Matched => "Paket dosyası mevcut; proje kaydı eşleşiyor",
        }
    }
}

/// @dev-id TI-STUDIO-FOOTER-STATE-001
/// @contract Existing output is not evidence of signature or installation acceptance.
fn studio_package_next_action(kind: InstallerKind) -> &'static str {
    match kind {
        InstallerKind::Offline => {
            "2 Standart Kurulum EXE oluştur seçeneğini kullanın. Güvenilir yayın için 04 İmzalı dağıtım (gelişmiş) bölümündeki imza ve yayıncı güven dosyaları gereklidir."
        }
        InstallerKind::Web => {
            "04 Çevrimiçi yayın bölümünde imzalı yayın kaynağını ve yayıncı güven dosyasını yapılandırın; ardından 2 Çevrimiçi yükleyici oluştur seçeneğini kullanın."
        }
    }
}

fn studio_footer_output_hint(
    kind: InstallerKind,
    package_matches: bool,
    standard_present: bool,
) -> &'static str {
    if !package_matches {
        return "Paket hazırlanmadı veya proje ayarları değişti.";
    }
    match kind {
        InstallerKind::Offline if standard_present => {
            "Standart Kurulum EXE dosyası mevcut; kurulum testi doğrulanmadı."
        }
        InstallerKind::Offline => "Paket kaydı eşleşiyor; Standart Kurulum oluşturabilirsiniz.",
        InstallerKind::Web => "Paket kaydı eşleşiyor; Çevrimiçi Kurulum oluşturabilirsiniz.",
    }
}

fn studio_output_file(ui: &mut egui::Ui, directory: &Path, relative: &str) {
    let present = regular_file_exists(&directory.join(relative));
    ui.horizontal_wrapped(|ui| {
        ui.label(relative);
        ui.colored_label(
            if present {
                ui.visuals().text_color()
            } else {
                ui.visuals().weak_text_color()
            },
            if present {
                "Dosya mevcut"
            } else {
                "Dosya bulunamadı"
            },
        );
    });
}

fn prepared_package_is_current(project: &SavedProject) -> bool {
    ensure_prepared_package_is_current(project).is_ok()
}

fn regular_file_exists(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
}

fn regular_directory_exists(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
}

fn open_output_directory(directory: &Path) -> Result<(), String> {
    if !regular_directory_exists(directory) {
        return Err("Çıktı klasörü bulunamadı veya güvenli bir klasör değil.".to_owned());
    }

    let explorer = std::env::var_os("SystemRoot")
        .map(|root| PathBuf::from(root).join("explorer.exe"))
        .unwrap_or_else(|| PathBuf::from("explorer.exe"));
    Command::new(explorer)
        .arg(directory)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Windows Dosya Gezgini açılamadı: {error}"))
}

/// @dev-id BRK-STUDIO-WIZARD-PAGES-001
/// @purpose Let authors enable, disable, reorder and edit safe wizard pages
/// without giving them control over mandatory install/security phases.
fn draw_wizard_pages_editor(
    ui: &mut egui::Ui,
    config: &mut WizardConfig,
    selected: &mut WizardPageId,
) {
    ui.heading("Kurulum sihirbazı sayfaları");
    ui.label(
        "Sayfaları seçin, ekleyin/kaldırın veya sıralayın. Zorunlu kurulum aşamaları kilitlidir.",
    );
    ui.add_space(9.0);
    let mut move_delta = 0;
    let mut toggle_selected = None;
    ui.columns(2, |columns| {
        columns[0].set_min_width(300.0);
        columns[0].label(egui::RichText::new("Sayfa sırası").strong());
        columns[0].add_space(7.0);
        for (index, page) in config.pages.iter_mut().enumerate() {
            columns[0].horizontal(|ui| {
                if ui
                    .selectable_label(
                        *selected == page.page,
                        format!(
                            "{}  {}{}",
                            index + 1,
                            page.page.label(),
                            if page.page.required() { "  🔒" } else { "" },
                        ),
                    )
                    .clicked()
                {
                    *selected = page.page;
                }
                if page.page.required() {
                    ui.add_enabled(false, egui::Checkbox::new(&mut page.enabled, ""));
                } else {
                    ui.checkbox(&mut page.enabled, "");
                }
            });
        }
        columns[0].add_space(10.0);
        columns[0].horizontal_wrapped(|ui| {
            if ui.button("Ekle / aç").clicked() {
                toggle_selected = Some(true);
            }
            if ui.button("Kaldır / gizle").clicked() {
                toggle_selected = Some(false);
            }
        });
        columns[0].horizontal(|ui| {
            if ui.button("↑ Yukarı").clicked() {
                move_delta = -1;
            }
            if ui.button("↓ Aşağı").clicked() {
                move_delta = 1;
            }
        });
        columns[1].label(
            egui::RichText::new(format!("Sayfa özellikleri — {}", selected.label())).strong(),
        );
        columns[1].add_space(7.0);
        if let Some(page) = config.page_mut(*selected) {
            ui_for_wizard_field(&mut columns[1], "Türkçe başlık", &mut page.title_tr);
            ui_for_wizard_field(&mut columns[1], "English title", &mut page.title_en);
            ui_for_wizard_field(&mut columns[1], "Türkçe açıklama", &mut page.description_tr);
            ui_for_wizard_field(
                &mut columns[1],
                "English description",
                &mut page.description_en,
            );
        }
    });
    if let Some(enabled) = toggle_selected {
        if let Some(page) = config.page_mut(*selected) {
            if !page.page.required() {
                page.enabled = enabled;
            }
        }
    }
    if move_delta != 0 {
        // Reject invalid rearrangements without losing the previous order.
        let mut candidate = config.clone();
        if candidate.move_optional(*selected, move_delta).is_ok() {
            *config = candidate;
        }
    }
    if *selected == WizardPageId::License {
        ui.separator();
        ui.label(
            egui::RichText::new("EULA — Son Kullanıcı Lisans Sözleşmesi")
                .strong()
                .size(17.0),
        );
        ui.small("Aşağıdaki metinleri yayıncı sağlamalıdır. Örnek veya otomatik hukuk metni kullanılmaz.");
        ui.add_space(6.0);
        ui.label("Türkçe sözleşme metni");
        ui.add(
            egui::TextEdit::multiline(&mut config.license_text_tr)
                .desired_width(f32::INFINITY)
                .desired_rows(8)
                .hint_text("Lisans sözleşmesinin gerçek Türkçe metnini buraya girin."),
        );
        ui.add_space(6.0);
        ui.label("English license agreement");
        ui.add(
            egui::TextEdit::multiline(&mut config.license_text_en)
                .desired_width(f32::INFINITY)
                .desired_rows(8)
                .hint_text("Insert the actual English license terms here."),
        );
        ui.small("EULA etkinse her iki dilin metni zorunludur. Kabul edilmeden İleri etkinleşmez.");
    }
    if let Err(error) = config.validate() {
        ui.add_space(10.0);
        ui.colored_label(setup_appearance::error(ui), error);
    }
}

fn ui_for_wizard_field(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(label);
    ui.add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY));
    ui.add_space(3.0);
}

/// @dev-id BRK-STUDIO-INPUT-STATUS-001
/// @purpose Describe whether inputs were entered without treating form
/// completeness as validated project, secure publishing or built artifacts.
/// @contract No filesystem, network, installer or .tzproj side effects.
fn studio_section_hint(project: &SavedProject, index: usize) -> (&'static str, bool) {
    match index {
        0 => {
            let filled = !project.product_name.trim().is_empty()
                && !project.package_id.trim().is_empty()
                && !project.version.trim().is_empty()
                && !project.channel.trim().is_empty();
            (
                if filled {
                    "Ürün alanları girildi"
                } else {
                    "Ürün bilgileri eksik"
                },
                filled,
            )
        }
        1 => {
            let filled = !project.source_directory.trim().is_empty();
            (
                if filled {
                    "Kaynak yolu girildi"
                } else {
                    "Kaynak klasörü bekleniyor"
                },
                filled,
            )
        }
        2 => {
            let filled =
                !project.brand_name.trim().is_empty() && !project.install_target.trim().is_empty();
            (
                if filled {
                    "Tasarım alanları girildi"
                } else {
                    "Tasarım bilgileri eksik"
                },
                filled,
            )
        }
        3 => {
            let filled = !project.output_directory.trim().is_empty();
            (
                if filled {
                    "Çıktı yolu girildi"
                } else {
                    "Çıktı yolu bekleniyor"
                },
                filled,
            )
        }
        _ => ("Bilinmeyen bölüm", false),
    }
}

fn navigation_item(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let width = ui.available_width();
    ui.add_sized(
        [width, ACTION_HEIGHT],
        egui::Button::selectable(selected, egui::RichText::new(label).size(15.0).strong())
            .frame_when_inactive(selected),
    )
}

fn studio_card(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    let palette = studio_palette(ui);
    egui::Frame::new()
        .inner_margin(egui::Margin::same(12))
        .corner_radius(egui::CornerRadius::same(8))
        .fill(palette.surface)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .show(ui, contents);
}

fn field_label(ui: &mut egui::Ui, label: &str) {
    ui.label(egui::RichText::new(label).size(14.0).strong());
    ui.add_space(GAP_XS);
}

fn text_row(ui: &mut egui::Ui, label: &str, value: &mut String) {
    field_label(ui, label);
    let width = ui.available_width();
    ui.add_sized(
        [width, ACTION_HEIGHT],
        egui::TextEdit::singleline(value).desired_width(width),
    );
    ui.add_space(12.0);
}

const STUDIO_PATH_BUTTON_WIDTH: f32 = 112.0;
const STUDIO_PATH_MIN_INPUT_WIDTH: f32 = 160.0;

/// Keep the picker within the available form width at narrow DPI layouts.
fn path_picker_width(available: f32, spacing: f32) -> f32 {
    let inline = available - STUDIO_PATH_BUTTON_WIDTH - spacing;
    if inline >= STUDIO_PATH_MIN_INPUT_WIDTH {
        inline
    } else {
        available.max(1.0)
    }
}

fn path_picker_row(ui: &mut egui::Ui, value: &mut String) -> bool {
    path_picker_row_with_action(ui, value, "Gözat…", true)
}

fn path_picker_row_with_action(
    ui: &mut egui::Ui,
    value: &mut String,
    action: &str,
    enabled: bool,
) -> bool {
    let available = ui.available_width().max(1.0);
    let width = path_picker_width(available, ui.spacing().item_spacing.x);
    let button_width = available.min(STUDIO_PATH_BUTTON_WIDTH);
    // Use an explicit stacked layout instead of relying on text wrapping
    // to move the browse button below a full-width text field.
    let controls = |ui: &mut egui::Ui| {
        ui.add_sized(
            [width, ACTION_HEIGHT],
            egui::TextEdit::singleline(value).desired_width(width),
        );
        ui.add_enabled(
            enabled,
            egui::Button::new(action).min_size(egui::vec2(button_width, ACTION_HEIGHT)),
        )
        .clicked()
    };
    if width < available {
        ui.horizontal(controls).inner
    } else {
        ui.vertical(controls).inner
    }
}

fn folder_row(ui: &mut egui::Ui, label: &str, value: &mut String, picker_title: &str) {
    field_label(ui, label);
    if path_picker_row(ui, value) {
        if let Some(path) = FileDialog::new().set_title(picker_title).pick_folder() {
            *value = path.to_string_lossy().into_owned();
        }
    }
    ui.add_space(12.0);
}

fn file_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    picker_title: &str,
    filter_name: &str,
    extensions: &[&str],
) {
    field_label(ui, label);
    if path_picker_row(ui, value) {
        let picker = FileDialog::new().set_title(picker_title);
        // Executables on Linux/macOS usually have no .exe extension.
        let picker = if extensions.is_empty() {
            picker
        } else {
            picker.add_filter(filter_name, extensions)
        };
        if let Some(path) = picker.pick_file() {
            *value = path.to_string_lossy().into_owned();
        }
    }
    ui.add_space(12.0);
}

fn validate_project_step(project: &SavedProject, step: usize) -> Result<(), String> {
    if step == 0 {
        if project.product_name.trim().is_empty()
            || project.product_name.chars().count() > 128
            || project.product_name.chars().any(char::is_control)
        {
            return Err(
                "Uygulama adı boş olamaz, 128 karakteri aşamaz ve kontrol karakteri içeremez."
                    .to_owned(),
            );
        }
        PackageId::parse(&project.package_id)
            .map_err(|error| format!("Uygulama kimliği geçersiz: {error}"))?;
        SemanticVersion::parse(&project.version)
            .map_err(|error| format!("Sürüm geçersiz: {error}"))?;
        if !matches!(project.channel.as_str(), "stable" | "beta") {
            return Err("Yayın kanalı stable veya beta olmalıdır.".to_owned());
        }
    }

    if step == 1 {
        let source = resolve_path(&project.source_directory)?;
        let metadata = fs::symlink_metadata(&source)
            .map_err(|error| format!("Kaynak klasörü okunamadı: {error}"))?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err("Kaynak klasörü normal bir klasör olmalıdır.".to_owned());
        }
        let entry_point = project.entry_point.trim();
        if !entry_point.is_empty() {
            let path = Path::new(entry_point);
            if path.is_absolute()
                || path
                    .components()
                    .any(|component| !matches!(component, Component::Normal(_)))
            {
                return Err(
                    "Başlangıç dosyası kaynak klasörüne göre güvenli bir göreli yol olmalıdır."
                        .to_owned(),
                );
            }
        }
        project.av_scan.validate()?;
    }

    if step == 2 {
        if project.install_target.trim().is_empty()
            || project.install_target.chars().any(char::is_control)
        {
            return Err(
                "Varsayılan kurulum klasörü zorunludur ve kontrol karakteri içeremez.".to_owned(),
            );
        }
        theme_config_from_project(project)?;
        project.wizard.validate()?;
    }

    if step == 3 {
        let output_directory = resolve_path(&project.output_directory)?;
        validate_or_create_output_parent(&output_directory, false)?;
    }

    Ok(())
}

// BRK-RUST-STUDIO-OUTPUT-001: Validate without side effects in the editor,
// then create missing output ancestors only when building the first package.
// Walk components instead of create_dir_all so existing links/junctions and
// non-directory ancestors are not silently followed.
fn validate_or_create_output_parent(path: &Path, create_missing: bool) -> Result<(), String> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("Çıktı klasörü yolu '..' bileşeni içeremez.".to_owned());
    }

    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component.as_os_str());
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound && create_missing => {
                match fs::create_dir(&current) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        return Err(format!("Çıktı üst klasörü oluşturulamadı: {error}"));
                    }
                }
                fs::symlink_metadata(&current)
                    .map_err(|error| format!("Çıktı üst klasörü doğrulanamadı: {error}"))?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("Çıktı üst klasörü okunamadı: {error}")),
        };
        if !metadata.is_dir()
            || metadata.file_type().is_symlink()
            || is_windows_reparse_point(&metadata)
        {
            return Err(
                "Çıktı üst klasörü ve üst dizinleri normal klasörler olmalıdır.".to_owned(),
            );
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_windows_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // FILE_ATTRIBUTE_REPARSE_POINT covers junctions as well as symlinks.
    metadata.file_attributes() & 0x0400 != 0
}

#[cfg(not(windows))]
fn is_windows_reparse_point(_metadata: &fs::Metadata) -> bool {
    false
}

// BRK-STUDIO-COLOR-001: The picker edits an optional RGB hex field while
// keeping manually entered values backward-compatible with saved .tzproj files.
fn parse_rgb_hex(value: &str) -> Option<[u8; 3]> {
    let hex = value.trim().strip_prefix('#')?;
    // Validate ASCII before byte slicing: a six-byte UTF-8 input may
    // otherwise split a multibyte character and panic during rendering.
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

fn default_theme_accent(project: &SavedProject) -> [u8; 3] {
    let mut sample = project.clone();
    sample.accent_color.clear();
    theme_config_from_project(&sample)
        .map(|theme| theme.palette(false).accent)
        .unwrap_or([18, 121, 132])
}

fn theme_config_from_project(project: &SavedProject) -> Result<SetupThemeConfig, String> {
    let preset = project
        .theme_preset
        .parse::<SetupThemePreset>()
        .map_err(|error| error.to_string())?;
    let mut value = serde_json::json!({
        "schemaVersion": 1,
        "preset": preset,
    });
    let object = value
        .as_object_mut()
        .ok_or_else(|| "Tema ayarı oluşturulamadı.".to_owned())?;

    if !project.brand_name.trim().is_empty() {
        object.insert(
            "brandName".to_owned(),
            serde_json::Value::String(project.brand_name.trim().to_owned()),
        );
    }
    if !project.subtitle.trim().is_empty() {
        object.insert(
            "subtitle".to_owned(),
            serde_json::Value::String(project.subtitle.trim().to_owned()),
        );
    }
    if !project.accent_color.trim().is_empty() {
        object.insert(
            "accentColor".to_owned(),
            serde_json::Value::String(project.accent_color.trim().to_owned()),
        );
    }

    let bytes = serde_json::to_vec(&value)
        .map_err(|error| format!("Tema ayarı JSON'a dönüştürülemedi: {error}"))?;
    SetupThemeConfig::from_json(&bytes).map_err(|error| error.to_string())
}

// BRK-STUDIO-SAVE-001: New projects default to Documents/TurkuazInstaller/
// <product name>/project.tzproj, independent from the executable's CWD.
// Existing project paths remain intact; no implicit overwrite on first save.
#[cfg(windows)]
fn default_documents_root() -> Result<PathBuf, String> {
    windows_documents::documents_path()
}

#[cfg(not(windows))]
fn default_documents_root() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Documents"))
        .ok_or_else(|| "Kullanıcının Belgeler klasörü bulunamadı.".to_owned())
}

fn safe_project_folder_name(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .take(64)
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '-' | '_' | ' ') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches([' ', '_', '.']);
    if cleaned.is_empty() {
        "Yeni Proje".to_owned()
    } else {
        // Avoid Windows reserved device names even when the user names the product so.
        let upper = cleaned.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "COM1" | "LPT1"
        ) {
            format!("Proje_{cleaned}")
        } else {
            cleaned.to_owned()
        }
    }
}

fn documents_project_directory(
    project: &SavedProject,
    documents: &Path,
) -> Result<PathBuf, String> {
    if !documents.is_absolute() {
        return Err("Belgeler dizini mutlak olmalıdır.".to_owned());
    }
    Ok(documents
        .join("TurkuazInstaller")
        .join(safe_project_folder_name(&project.product_name)))
}

fn save_new_project_in_documents(
    project: &SavedProject,
    documents: &Path,
) -> Result<PathBuf, String> {
    let directory = documents_project_directory(project, documents)?;
    validate_or_create_output_parent(&directory, true)?;
    let path = directory.join("project.tzproj");
    let mut saved = project.clone();
    saved.schema_version = PROJECT_SCHEMA_VERSION;
    let bytes = serde_json::to_vec_pretty(&saved)
        .map_err(|error| format!("Proje JSON'a dönüştürülemedi: {error}"))?;
    write_new_file(&path, &bytes)
        .map_err(|error| format!("{error}. Başka bir proje varsa 'Farklı kaydet…' kullanın."))?;
    Ok(path)
}

fn read_project(path: &Path) -> Result<SavedProject, String> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| format!("Proje dosyası açılamadı: {error}"))?;
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.len() == 0
        || metadata.len() > MAXIMUM_PROJECT_FILE_BYTES
    {
        return Err("Proje, 1 MiB sınırında normal ve boş olmayan bir dosya olmalıdır.".to_owned());
    }

    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    fs::File::open(path)
        .map_err(|error| format!("Proje dosyası açılamadı: {error}"))?
        .take(MAXIMUM_PROJECT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Proje dosyası okunamadı: {error}"))?;
    if bytes.len() as u64 != metadata.len() || bytes.len() as u64 > MAXIMUM_PROJECT_FILE_BYTES {
        return Err("Proje dosyası okunurken değişti veya boyut sınırını aştı.".to_owned());
    }

    let project: SavedProject = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Proje dosyası geçersiz: {error}"))?;
    if project.schema_version != PROJECT_SCHEMA_VERSION {
        return Err("Bu kurulum projesinin sürümü desteklenmiyor.".to_owned());
    }
    project
        .theme_preset
        .parse::<SetupThemePreset>()
        .map_err(|error| error.to_string())?;
    Ok(project)
}

fn write_project(path: &Path, project: &SavedProject) -> Result<(), String> {
    let mut project = project.clone();
    project.schema_version = PROJECT_SCHEMA_VERSION;
    let bytes = serde_json::to_vec_pretty(&project)
        .map_err(|error| format!("Proje JSON'a dönüştürülemedi: {error}"))?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|error| format!("Proje kaydedilemedi: {error}"))?;
    file.write_all(&bytes)
        .map_err(|error| format!("Proje yazılamadı: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("Proje diske yazılamadı: {error}"))
}

fn resolve_path(value: &str) -> Result<PathBuf, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("Klasör yolu zorunludur.".to_owned());
    }
    let path = PathBuf::from(value);
    if path.is_absolute() {
        Ok(path)
    } else {
        std::env::current_dir()
            .map(|current| current.join(path))
            .map_err(|error| format!("Çalışma klasörü okunamadı: {error}"))
    }
}

// BRK-WEB-SOURCE-002: signed HTTPS release URLs are resolved without embedding
// tokens, granting access to private repositories or bypassing signature checks.
fn validate_release_component(value: &str, label: &str, allow_plus: bool) -> Result<(), String> {
    if value.is_empty()
        || value.len() > 128
        || value == "."
        || value == ".."
        || !value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'.' | b'_' | b'-')
                || (allow_plus && byte == b'+')
        })
    {
        return Err(format!(
            "{label} yalnızca harf, rakam, nokta, tire ve alt çizgi içermelidir."
        ));
    }
    Ok(())
}

fn validate_https_release_address(label: &str, value: &str) -> Result<(), String> {
    if value.len() > 2048 {
        return Err(format!("{label} bağlantısı çok uzun."));
    }
    let url = Url::parse(value.trim()).map_err(|_| format!("{label} bağlantısı geçersiz."))?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(format!(
            "{label} kullanıcı bilgisi veya erişim anahtarı içermeyen HTTPS URL olmalıdır."
        ));
    }
    Ok(())
}

fn resolve_web_release_urls(project: &SavedProject) -> Result<(String, String), String> {
    let (manifest, signature) = match project.web_release_source {
        WebReleaseSource::Https => (
            project.web_manifest_url.trim().to_owned(),
            project.web_signature_url.trim().to_owned(),
        ),
        WebReleaseSource::GithubReleases => {
            let repository = project.github_repository.trim();
            let mut components = repository.split('/');
            let owner = components.next().unwrap_or_default();
            let name = components.next().unwrap_or_default();
            if components.next().is_some() {
                return Err("GitHub deposu sahip/depo biçiminde olmalıdır.".to_owned());
            }
            validate_release_component(owner, "GitHub sahibi", false)?;
            validate_release_component(name, "GitHub depo adı", false)?;
            let tag = project.github_release_tag.trim();
            validate_release_component(tag, "GitHub yayın etiketi", true)?;
            let manifest_asset = project.github_manifest_asset.trim();
            let signature_asset = project.github_signature_asset.trim();
            validate_release_component(manifest_asset, "Yayın dosyası adı", false)?;
            validate_release_component(signature_asset, "İmza dosyası adı", false)?;
            if manifest_asset == signature_asset {
                return Err("Yayın dosyası ve imza dosyası farklı olmalıdır.".to_owned());
            }
            let release_base = format!("https://github.com/{owner}/{name}/releases/download/{tag}");
            (
                format!("{release_base}/{manifest_asset}"),
                format!("{release_base}/{signature_asset}"),
            )
        }
    };
    validate_https_release_address("Yayın dosyası", &manifest)?;
    validate_https_release_address("Yayın imzası", &signature)?;
    if manifest == signature {
        return Err("Yayın dosyası ve imzasının adresleri farklı olmalıdır.".to_owned());
    }
    Ok((manifest, signature))
}

fn source_check_request(project: &SavedProject) -> Result<SourceCheckRequest, String> {
    if project.installer_kind != InstallerKind::Web {
        return Err("Bağlantı testi yalnızca Çevrimiçi Kurulum içindir.".to_owned());
    }
    PackageId::parse(&project.package_id)
        .map_err(|error| format!("Uygulama kimliği geçersiz: {error}"))?;
    let (manifest_url, signature_url) = resolve_web_release_urls(project)?;
    let trust_file = require_regular_file("Yayıncı güven dosyası", &project.trust_store_path)?;
    Ok(SourceCheckRequest {
        package_id: project.package_id.trim().to_owned(),
        manifest_url,
        signature_url,
        trust_file,
    })
}

fn run_source_check(request: &SourceCheckRequest) -> Result<String, String> {
    let executable =
        std::env::current_exe().map_err(|error| format!("Kurulum motoru bulunamadı: {error}"))?;
    let mut command = Command::new(executable);
    command
        .arg("check-release-source")
        .arg("--package-id")
        .arg(&request.package_id)
        .arg("--manifest-url")
        .arg(&request.manifest_url)
        .arg("--signature-url")
        .arg(&request.signature_url)
        .arg("--trust-store")
        .arg(&request.trust_file);
    let output = command
        .output()
        .map_err(|error| format!("Bağlantı testi başlatılamadı: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let last = stderr
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("Yayın veya imza doğrulanamadı.");
        return Err(format!("Bağlantı testi başarısız: {last}"));
    }
    if !String::from_utf8_lossy(&output.stdout).contains("SIGNED_RELEASE_SOURCE_OK") {
        return Err("Bağlantı testi beklenen doğrulama sonucunu üretmedi.".to_owned());
    }
    Ok(
        "İmzalı yayın dosyası ve imzası doğrulandı. Paket bağlantısı HEAD isteğine yanıt verdi; paket indirilmedi."
            .to_owned(),
    )
}

fn validate_web_project(project: &SavedProject) -> Result<(), String> {
    resolve_web_release_urls(project).map(|_| ())
}

fn build_web_distribution(project: SavedProject) -> Result<String, String> {
    let (manifest_url, signature_url) = resolve_web_release_urls(&project)?;
    let target_dir = ensure_prepared_package_is_current(&project)?;
    let theme = target_dir.join("setup-theme.json");
    let _ = require_regular_file("Kurulum teması ayarı", &theme.to_string_lossy())?;
    let trust = require_regular_file("Yayıncı güven dosyası", &project.trust_store_path)?;
    let stub = require_regular_file("Kurulum motoru (EXE)", &project.setup_stub_path)?;
    let web_dir = target_dir.join("web");
    fs::create_dir(&web_dir)
        .map_err(|error| format!("WebSetup çıktı klasörü oluşturulamadı: {error}"))?;
    let output = web_dir.join("TurkuazWebSetup.exe");
    let result = (|| {
        let executable = std::env::current_exe()
            .map_err(|error| format!("Setup Studio uygulaması bulunamadı: {error}"))?;
        let mut command = Command::new(executable);
        command
            .arg("build-web-setup")
            .arg("--stub")
            .arg(stub)
            .arg("--package-id")
            .arg(&project.package_id)
            .arg("--manifest-url")
            .arg(&manifest_url)
            .arg("--signature-url")
            .arg(&signature_url)
            .arg("--trust-store")
            .arg(trust)
            .arg("--target")
            .arg(&project.install_target)
            .arg("--theme-config")
            .arg(theme)
            .arg("--output")
            .arg(&output);
        run_child(command, "Çevrimiçi yükleyici oluşturma")
    })();
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&web_dir);
        return Err(error);
    }
    Ok(format!(
        "Çevrimiçi yükleyici hazır: {}. Dağıtmadan önce EXE dosyasını dijital olarak (Authenticode) imzalayın.",
        output.display()
    ))
}

fn build_distribution(project: SavedProject) -> Result<String, String> {
    for step in [0, 2, 3] {
        validate_project_step(&project, step)?;
    }

    let package_id = PackageId::parse(&project.package_id).map_err(|error| error.to_string())?;
    let package_directory = ensure_prepared_package_is_current(&project)?;
    let directory_metadata = fs::symlink_metadata(&package_directory)
        .map_err(|error| format!("Paket çıktı klasörü açılamadı: {error}"))?;
    if directory_metadata.file_type().is_symlink() || !directory_metadata.is_dir() {
        return Err("Paket çıktı yolu normal bir klasör olmalıdır.".to_owned());
    }
    let package_path = package_directory.join("application.tzpkg");
    let package_metadata = fs::symlink_metadata(&package_path)
        .map_err(|error| format!("Önce uygulama paketini hazırlayın: {error}"))?;
    if package_metadata.file_type().is_symlink() || !package_metadata.is_file() {
        return Err("Uygulama paketi normal bir dosya olmalıdır.".to_owned());
    }

    let distribution_directory = package_directory.join("distribution");
    if fs::symlink_metadata(&distribution_directory).is_ok() {
        return Err(format!(
            "Dağıtım klasörü zaten var: {}",
            distribution_directory.display()
        ));
    }

    let manifest_path =
        require_regular_file("İmzalı yayın dosyası", &project.signed_manifest_path)?;
    let signature_path = require_regular_file("Yayın imza dosyası", &project.signature_path)?;
    let trust_store_path =
        require_regular_file("Yayıncı güven dosyası", &project.trust_store_path)?;
    let setup_stub_path = require_regular_file("Kurulum motoru (EXE)", &project.setup_stub_path)?;
    let saved_project_path = package_directory.join("project.tzproj");
    let saved_project_metadata = fs::symlink_metadata(&saved_project_path)
        .map_err(|error| format!("Proje dosyası açılamadı: {error}"))?;
    if saved_project_metadata.file_type().is_symlink() || !saved_project_metadata.is_file() {
        return Err("Kaydedilmiş proje dosyası normal bir dosya olmalıdır.".to_owned());
    }
    write_project(&saved_project_path, &project)?;

    let executable = std::env::current_exe()
        .map_err(|error| format!("Setup Studio uygulama yolu okunamadı: {error}"))?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("Sistem saati okunamadı: {error}"))?
        .as_nanos();
    let temporary_directory = package_directory.join(format!(
        ".turkuaz-release-build-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&temporary_directory)
        .map_err(|error| format!("Geçici yayın klasörü oluşturulamadı: {error}"))?;
    let _temporary_guard = TemporaryDirectoryGuard(temporary_directory.clone());

    let bundle_path = temporary_directory.join("release.tzsetup");
    let theme_path = package_directory.join("setup-theme.json");
    let mut bundle_command = Command::new(&executable);
    bundle_command
        .arg("build-setup-bundle")
        .arg("--package-id")
        .arg(package_id.to_string())
        .arg("--manifest")
        .arg(&manifest_path)
        .arg("--signature")
        .arg(&signature_path)
        .arg("--trust-store")
        .arg(&trust_store_path)
        .arg("--package")
        .arg(&package_path)
        .arg("--output")
        .arg(&bundle_path)
        .arg("--theme-config")
        .arg(&theme_path);
    // BRK-RUST-PRIMARY-ONLY-001:
    // Verify signed bundle first, then publish exactly one EXE and the
    // public trust policy atomically. No half-built distribution directory.
    run_child(bundle_command, "İmzalı tam kurulum paketi hazırlama")?;
    let staged_distribution = temporary_directory.join("primary");
    fs::create_dir(&staged_distribution)
        .map_err(|error| format!("Geçici Turkuaz dağıtım klasörü oluşturulamadı: {error}"))?;
    let primary_setup = staged_distribution.join("TurkuazSetup.exe");
    let mut single_command = Command::new(&executable);
    single_command
        .arg("build-self-extracting-setup")
        .arg("--stub")
        .arg(&setup_stub_path)
        .arg("--bundle")
        .arg(&bundle_path)
        .arg("--output")
        .arg(&primary_setup);
    run_child(single_command, "Tek Rust TurkuazSetup.exe oluşturma")?;
    let primary_metadata = fs::symlink_metadata(&primary_setup)
        .map_err(|error| format!("TurkuazSetup.exe oluşturulamadı: {error}"))?;
    if !primary_metadata.is_file()
        || primary_metadata.file_type().is_symlink()
        || primary_metadata.len() < 1024
    {
        return Err("TurkuazSetup.exe normal, boş olmayan bir EXE olmalıdır.".to_owned());
    }
    let public_trust = staged_distribution.join("manifest-trust.yaml");
    fs::copy(&trust_store_path, &public_trust)
        .map_err(|error| format!("Yayıncı güven dosyası kopyalanamadı: {error}"))?;
    fs::rename(&staged_distribution, &distribution_directory)
        .map_err(|error| format!("Tek Turkuaz kurulum klasörü yayımlanamadı: {error}"))?;
    Ok(format!(
        "Tek Rust Turkuaz dağıtımı oluşturuldu.\nTurkuazSetup.exe: {}\nTrust policy: {}\nDağıtmadan önce EXE dosyasını gerçek Authenticode yayıncı sertifikasıyla imzalayın.",
        distribution_directory.join("TurkuazSetup.exe").display(),
        distribution_directory.join("manifest-trust.yaml").display()
    ))
}

struct TemporaryDirectoryGuard(PathBuf);

impl Drop for TemporaryDirectoryGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn require_regular_file(label: &str, value: &str) -> Result<PathBuf, String> {
    let path = resolve_path(value)?;
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| format!("{label} dosyası okunamadı: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(format!("{label}, normal bir dosya olmalıdır."));
    }
    Ok(path)
}

/// @dev-id BRK-WIZARD-REBUILD-001
/// @purpose Preserve an old recognized Studio setup while rebuilding with
/// changed wizard pages, without silently deleting or overwriting files.
/// @contract Unknown or altered output directories must never be renamed.
fn backup_existing_standard_setup(directory: &Path) -> Result<Option<PathBuf>, String> {
    let meta = match fs::symlink_metadata(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Standart Kurulum klasörü okunamadı: {e}")),
        Ok(meta) => meta,
    };
    if !meta.is_dir() || meta.file_type().is_symlink() || is_windows_reparse_point(&meta) {
        return Err("Mevcut standart çıktı klasörü güvenli değil; korunuyor.".into());
    }
    let mut entries =
        fs::read_dir(directory).map_err(|e| format!("Mevcut çıktı klasörü okunamadı: {e}"))?;
    let only_entry = entries
        .next()
        .ok_or("Eski standart klasör boş veya tanınmıyor; korunuyor.")?
        .map_err(|e| e.to_string())?
        .path();
    if entries.next().is_some()
        || only_entry.file_name() != Some(std::ffi::OsStr::new("TurkuazSetup.exe"))
        || !regular_file_exists(&only_entry)
        || !has_unsigned_local_setup(&only_entry).unwrap_or(false)
    {
        return Err(
            "Mevcut Standart Kurulum klasörü Studio çıktısı olarak doğrulanamadı; korunuyor."
                .into(),
        );
    }
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    for attempt in 0..100 {
        let backup = directory.with_file_name(format!("standard.backup-{epoch}-{attempt}"));
        if fs::symlink_metadata(&backup).is_ok() {
            continue;
        }
        fs::rename(directory, &backup).map_err(|e| format!("Önceki kurulum yedeklenemedi: {e}"))?;
        return Ok(Some(backup));
    }
    Err("Standart Kurulum yedeği için boş klasör adı bulunamadı.".into())
}

// BRK-STUDIO-STANDARD-002: Create-new native EXE without external build tools.
fn build_native_standard_setup(project: SavedProject) -> Result<String, String> {
    if project.installer_kind != InstallerKind::Offline {
        return Err("Standart Kurulum yalnızca Tam Kurulum içindir.".to_owned());
    }
    // BRK-STUDIO-REBUILD-001: One-click EXE generation must never skip
    // selected antivirus scanning when the project or its inputs changed.
    if ensure_prepared_package_is_current(&project).is_err() {
        prepare_project(project.clone(), true, ProjectBuildOutput::Package)?;
    }
    let root = ensure_prepared_package_is_current(&project)?;
    let directory = root.join("standard");
    let backup = backup_existing_standard_setup(&directory)?;
    if let Err(error) = fs::create_dir(&directory) {
        if let Some(old) = &backup {
            let _ = fs::rename(old, &directory);
        }
        return Err(format!("Standart Kurulum klasörü oluşturulamadı: {error}"));
    }
    let output = directory.join("TurkuazSetup.exe");
    let stub = std::env::current_exe()
        .map_err(|error| format!("Rust kurulum motoru yolu okunamadı: {error}"))?;
    if let Err(error) = create_unsigned_local_setup_with_wizard(
        &stub,
        root.join("application.tzpkg"),
        &output,
        &project.wizard,
    ) {
        let _ = fs::remove_dir(&directory);
        if let Some(old) = &backup {
            let _ = fs::rename(old, &directory);
        }
        return Err(format!("Standart Kurulum EXE oluşturulamadı: {error}"));
    }
    Ok(format!(
        "Standart Kurulum hazır: {}. İmzasızdır; yayıncı doğrulaması, güvenli güncelleme ve rollback içermez.",
        output.display()
    ))
}

fn build_project(project: SavedProject) -> Result<String, String> {
    prepare_project(project, false, ProjectBuildOutput::Package)
}

/// BRK-STUDIO-REBUILD-002: Prepare a new package and only then, if requested,
/// preserve the previous recognized output as a timestamped backup. Never delete
/// or silently overwrite an unknown user directory.
fn prepare_project(
    project: SavedProject,
    backup_stale_output: bool,
    output: ProjectBuildOutput,
) -> Result<String, String> {
    let executable = std::env::current_exe()
        .map_err(|error| format!("Setup Builder executable path could not be read: {error}"))?;
    prepare_project_with_builder(project, backup_stale_output, output, &executable)
}

/// @dev-id TI-STUDIO-REBUILD-001
/// @purpose Build fresh source bytes and the requested EXE before publishing.
/// @reason Reusing a matching project record misses changes within source files.
/// @contract Recognized old output is backed up only after the entire build and
/// selected AV scan succeed. Unknown output and failed builds remain untouched.
fn prepare_project_with_builder(
    project: SavedProject,
    backup_stale_output: bool,
    output: ProjectBuildOutput,
    executable: &Path,
) -> Result<String, String> {
    if output == ProjectBuildOutput::StandardSetup
        && project.installer_kind != InstallerKind::Offline
    {
        return Err("Standart Kurulum yalnızca Tam Kurulum içindir.".to_owned());
    }
    for step in 0..4 {
        validate_project_step(&project, step)?;
    }

    let package_id = PackageId::parse(&project.package_id).map_err(|error| error.to_string())?;
    let version = SemanticVersion::parse(&project.version).map_err(|error| error.to_string())?;
    let source_directory = resolve_path(&project.source_directory)?;
    let output_parent = resolve_path(&project.output_directory)?;
    validate_or_create_output_parent(&output_parent, true)?;

    let final_directory = output_parent.join(format!("{package_id}-{version}"));
    let has_previous_output = match fs::symlink_metadata(&final_directory) {
        Ok(metadata) => {
            if !backup_stale_output {
                return Err(format!(
                    "Çıktı klasörü zaten var: {}. Tam Kurulum için Çıktı klasörünü aç yanındaki Yeniden oluştur düğmesini kullanın; eski çıktı yedeklenir.",
                    final_directory.display()
                ));
            }
            if metadata.file_type().is_symlink()
                || is_windows_reparse_point(&metadata)
                || !metadata.is_dir()
            {
                return Err(
                    "Eski çıktı klasörü gerçek bir dizin değil; üzerine yazılmadı.".to_owned(),
                );
            }
            if !regular_file_exists(&final_directory.join("application.tzpkg"))
                || !regular_file_exists(&final_directory.join("project.tzproj"))
            {
                return Err("Eski çıktı tanınmıyor. Dosyaları korumak için yeni sürüm veya çıktı konumu seçin.".to_owned());
            }
            let older = read_project(&final_directory.join("project.tzproj"))
                .map_err(|_| "Eski proje kaydı okunamıyor. Eski dosyalara dokunulmadı; yeni sürüm veya çıktı konumu seçin.".to_owned())?;
            if older.package_id != project.package_id || older.version != project.version {
                return Err("Eski çıktı başka bir pakete ait; üzerine yazılmadı.".to_owned());
            }
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("Çıktı klasörü denetlenemedi: {error}")),
    };

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("Sistem saati okunamadı: {error}"))?
        .as_nanos();
    let staging_directory = output_parent.join(format!(
        ".turkuaz-setup-build-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&staging_directory)
        .map_err(|error| format!("Geçici çıktı klasörü oluşturulamadı: {error}"))?;

    let result = build_into_staging(
        &project,
        &package_id,
        &version,
        &source_directory,
        executable,
        &staging_directory,
        &final_directory.join("application.tzpkg"),
    )
    .and_then(|()| {
        if output == ProjectBuildOutput::StandardSetup {
            let standard = staging_directory.join("standard");
            fs::create_dir(&standard)
                .map_err(|error| format!("Standart Kurulum klasörü oluşturulamadı: {error}"))?;
            create_unsigned_local_setup_with_wizard(
                executable,
                staging_directory.join("application.tzpkg"),
                standard.join("TurkuazSetup.exe"),
                &project.wizard,
            )
            .map_err(|error| format!("Standart Kurulum EXE oluşturulamadı: {error}"))?;
        }
        Ok(())
    });
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&staging_directory);
        return Err(error);
    }

    let previous_backup = if has_previous_output {
        let backup_path = output_parent.join(format!(
            "{package_id}-{version}-backup-{}-{nonce}",
            std::process::id()
        ));
        match fs::symlink_metadata(&backup_path) {
            Ok(_) => {
                let _ = fs::remove_dir_all(&staging_directory);
                return Err("Yedek klasörü zaten var; hiçbir dosya değiştirilmedi.".to_owned());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                let _ = fs::remove_dir_all(&staging_directory);
                return Err(format!("Yedek klasörü denetlenemedi: {error}"));
            }
        }
        if let Err(error) = fs::rename(&final_directory, &backup_path) {
            let _ = fs::remove_dir_all(&staging_directory);
            return Err(format!("Eski çıktı yedeklenemedi: {error}"));
        }
        Some(backup_path)
    } else {
        None
    };
    if let Err(error) = fs::rename(&staging_directory, &final_directory) {
        let restore_error = previous_backup
            .as_ref()
            .and_then(|backup| fs::rename(backup, &final_directory).err());
        let _ = fs::remove_dir_all(&staging_directory);
        return Err(format!(
            "Hazır proje taşınamadı: {error}. Eski çıktıyı geri yükleme: {}",
            if restore_error.is_some() {
                "başarısız; yedek klasörünü kontrol edin"
            } else {
                "tamamlandı"
            }
        ));
    }

    let scan_status = if project.av_scan.enabled {
        format!(
            "\nAntivirüs taraması: {} ile tamamlandı.",
            project.av_scan.provider.label()
        )
    } else {
        "\nAntivirüs taraması: kullanıcı tarafından kapatıldı.".to_owned()
    };
    let message = if output == ProjectBuildOutput::StandardSetup {
        format!(
            "Kurulum yeniden oluşturuldu: {}.\nUygulama paketi güncel kaynak dosyalarından hazırlandı.{}\nİmzasız kurulum; yayıncı doğrulaması, güvenli güncelleme ve rollback içermez.",
            final_directory.join("standard/TurkuazSetup.exe").display(),
            scan_status
        )
    } else {
        format!(
            "Uygulama paketi hazır.\nÇıktı klasörü: {}\nDosyalar: application.tzpkg, release-manifest.draft.yaml, setup-theme.json ve project.tzproj.{}\n{}",
            final_directory.display(),
            scan_status,
            studio_package_next_action(project.installer_kind)
        )
    };
    Ok(match previous_backup {
        Some(backup) => format!(
            "{message}\nEski paket yedeklendi (silinmedi): {}",
            backup.display()
        ),
        None => message,
    })
}

fn build_into_staging(
    project: &SavedProject,
    package_id: &PackageId,
    version: &SemanticVersion,
    source_directory: &Path,
    executable: &Path,
    staging_directory: &Path,
    final_package_path: &Path,
) -> Result<(), String> {
    let package_path = staging_directory.join("application.tzpkg");
    let mut package_command = Command::new(executable);
    package_command
        .arg("build-package")
        .arg("--package-id")
        .arg(package_id.to_string())
        .arg("--version")
        .arg(version.to_string())
        .arg("--source")
        .arg(source_directory)
        .arg("--output")
        .arg(&package_path);
    if !project.entry_point.trim().is_empty() {
        package_command
            .arg("--executable")
            .arg(project.entry_point.trim());
    }
    run_child(package_command, "Paket derlemesi")?;

    // Scan the package's extracted bytes, not the mutable source folder.
    // Enabled policy never falls back silently to another AV provider.
    if project.av_scan.enabled {
        project.av_scan.scan_package(
            &package_path,
            staging_directory,
            &package_id.to_string(),
            &version.to_string(),
        )?;
    }

    let package_uri = Url::from_file_path(final_package_path)
        .map_err(|_| "Paket dosyası için yerel URI üretilemedi.".to_owned())?;
    let manifest_path = staging_directory.join("release-manifest.draft.yaml");
    let mut manifest_command = Command::new(executable);
    manifest_command
        .arg("describe-package")
        .arg("--package-id")
        .arg(package_id.to_string())
        .arg("--version")
        .arg(version.to_string())
        .arg("--channel")
        .arg(project.channel.trim())
        .arg("--package")
        .arg(&package_path)
        .arg("--uri")
        .arg(package_uri.as_str())
        .arg("--target")
        .arg(project.install_target.trim())
        .arg("--output")
        .arg(&manifest_path);
    run_child(manifest_command, "Yayın taslağı oluşturma")?;

    let theme = theme_config_from_project(project)?;
    let theme_path = staging_directory.join("setup-theme.json");
    write_new_file(
        &theme_path,
        &theme.to_json().map_err(|error| error.to_string())?,
    )?;

    let project_path = staging_directory.join("project.tzproj");
    let mut saved_project = project.clone();
    saved_project.schema_version = PROJECT_SCHEMA_VERSION;
    let project_bytes = serde_json::to_vec_pretty(&saved_project)
        .map_err(|error| format!("Proje JSON'a dönüştürülemedi: {error}"))?;
    write_new_file(&project_path, &project_bytes)?;
    Ok(())
}

fn run_child(mut command: Command, operation: &str) -> Result<(), String> {
    let output: Output = command
        .output()
        .map_err(|error| format!("{operation} başlatılamadı: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .or_else(|| stdout.lines().rev().find(|line| !line.trim().is_empty()))
        .unwrap_or("İşlem hata ayrıntısı üretmedi.");
    Err(format!("{operation} başarısız oldu: {detail}"))
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("{} oluşturulamadı: {error}", path.display()))?;
    file.write_all(bytes)
        .map_err(|error| format!("{} yazılamadı: {error}", path.display()))?;
    file.sync_all()
        .map_err(|error| format!("{} diske yazılamadı: {error}", path.display()))
}

fn color(rgb: [u8; 3]) -> egui::Color32 {
    egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rebuild_fixture() -> (TemporaryDirectoryGuard, SavedProject) {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("turkuaz-rebuild-{}-{nonce}", std::process::id()));
        let source = root.join("source");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("content.txt"), b"original source").unwrap();
        let mut project = SavedProject::default();
        project.package_id = "qa.rebuild".into();
        project.source_directory = source.to_string_lossy().into_owned();
        project.output_directory = root.join("output").to_string_lossy().into_owned();
        project.install_target = root.join("application").to_string_lossy().into_owned();
        project.av_scan.enabled = false;
        (TemporaryDirectoryGuard(root), project)
    }

    #[test]
    #[ignore = "requires TURKUAZ_STUDIO_TEST_CLI pointing to a built Windows CLI; run by CI"]
    fn studio_rebuild_refreshes_source_and_preserves_previous_output_on_failure() {
        let cli =
            PathBuf::from(std::env::var_os("TURKUAZ_STUDIO_TEST_CLI").expect("built CLI path"));
        assert!(regular_file_exists(&cli));
        let (fixture, project) = rebuild_fixture();
        let output = package_output_directory(&project).unwrap();
        prepare_project_with_builder(
            project.clone(),
            false,
            ProjectBuildOutput::StandardSetup,
            &cli,
        )
        .expect("first package and EXE");
        let old_exe = fs::read(output.join("standard/TurkuazSetup.exe")).unwrap();
        fs::write(output.join("author-notes.txt"), b"keep user notes").unwrap();
        fs::write(
            Path::new(&project.source_directory).join("content.txt"),
            b"updated source",
        )
        .unwrap();
        assert!(
            prepared_package_is_current(&project),
            "unchanged settings reproduce stale-package case"
        );

        let message = prepare_project_with_builder(
            project.clone(),
            true,
            ProjectBuildOutput::StandardSetup,
            &cli,
        )
        .expect("fresh package and EXE");
        assert!(message.contains("Eski paket yedeklendi"));
        let backup = fs::read_dir(output.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains("-backup-")
            })
            .expect("previous output backup");
        assert_eq!(
            fs::read(backup.join("author-notes.txt")).unwrap(),
            b"keep user notes"
        );
        assert_eq!(
            fs::read(backup.join("standard/TurkuazSetup.exe")).unwrap(),
            old_exe
        );
        let extracted = fixture.0.join("extracted");
        turkuaz_installer_package_engine::install_unsigned_local_setup(
            output.join("standard/TurkuazSetup.exe"),
            &extracted,
        )
        .expect("extract rebuilt EXE");
        assert_eq!(
            fs::read(extracted.join("content.txt")).unwrap(),
            b"updated source"
        );

        let current_exe = fs::read(output.join("standard/TurkuazSetup.exe")).unwrap();
        let before: Vec<_> = fs::read_dir(output.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(
            prepare_project_with_builder(
                project,
                true,
                ProjectBuildOutput::StandardSetup,
                &fixture.0.join("missing-builder.exe")
            )
            .is_err()
        );
        assert_eq!(
            fs::read(output.join("standard/TurkuazSetup.exe")).unwrap(),
            current_exe
        );
        let after: Vec<_> = fs::read_dir(output.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            before.len(),
            after.len(),
            "failed build must not leave staging or another backup"
        );
    }

    #[test]
    fn studio_rebuild_rejects_unknown_output_without_modifying_it() {
        let (fixture, project) = rebuild_fixture();
        let output = package_output_directory(&project).unwrap();
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("user.txt"), b"untouched").unwrap();
        let error = prepare_project_with_builder(
            project,
            true,
            ProjectBuildOutput::StandardSetup,
            &fixture.0.join("unused-builder.exe"),
        )
        .unwrap_err();
        assert!(error.contains("Eski çıktı tanınmıyor"));
        assert_eq!(fs::read(output.join("user.txt")).unwrap(), b"untouched");
        assert_eq!(fs::read_dir(output.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn retired_installer_compiler_field_is_read_once_and_never_saved() {
        let mut old = serde_json::to_value(SavedProject::default()).expect("serialize");
        let object = old.as_object_mut().expect("project object");
        object.insert(
            "makensisPath".to_owned(),
            serde_json::json!("C:/old/compiler.exe"),
        );
        let restored: SavedProject =
            serde_json::from_value(old).expect("legacy project still loads");
        let serialized = serde_json::to_value(&restored).expect("serialize migrated project");
        assert!(serialized.get("makensisPath").is_none());
        let mut invalid = serialized;
        invalid
            .as_object_mut()
            .expect("project object")
            .insert("unexpectedOption".to_owned(), serde_json::json!(true));
        assert!(serde_json::from_value::<SavedProject>(invalid).is_err());
    }

    #[test]
    fn legacy_tzproj_files_get_optional_disabled_license_by_default() {
        let mut json = serde_json::to_value(SavedProject::default()).expect("project JSON");
        json.as_object_mut().unwrap().remove("wizard");
        let project: SavedProject =
            serde_json::from_value(json).expect("legacy project compatibility");
        assert!(!project.wizard.is_enabled(WizardPageId::License));
        project.wizard.validate().expect("safe defaults");
    }

    #[test]
    fn eula_editor_roundtrips_without_bypassing_license_validation() {
        let mut project = SavedProject::default();
        project
            .wizard
            .page_mut(WizardPageId::License)
            .unwrap()
            .enabled = true;
        assert!(validate_project_step(&project, 2).is_err());
        project.wizard.license_text_tr = "Ürüne özel gerçek koşullar".to_owned();
        project.wizard.license_text_en = "Product-specific actual terms".to_owned();
        project
            .wizard
            .move_optional(WizardPageId::License, 1)
            .unwrap();
        validate_project_step(&project, 2).expect("valid EULA and custom order");
        let value = serde_json::to_vec(&project).expect("serialize");
        let restored: SavedProject = serde_json::from_slice(&value).expect("parse");
        assert_eq!(restored.wizard, project.wizard);
    }

    #[test]
    fn new_project_uses_os_data_root_instead_of_process_cwd() {
        let project = SavedProject::default();
        let output = Path::new(&project.output_directory);
        assert!(output.is_absolute(), "new project output must be absolute");
        assert!(
            output.ends_with(Path::new("TurkuazInstaller").join("Projects")),
            "new project output must stay in the installer project root"
        );
        let target = Path::new(&project.install_target);
        assert!(
            target.is_absolute(),
            "default install path must be absolute"
        );
        assert!(
            target.ends_with(Path::new("Programs").join("Uygulamam")),
            "default install must be per-user and avoid Program Files elevation"
        );
    }

    #[test]
    fn missing_output_parent_is_created_only_when_build_starts() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let temporary = std::env::temp_dir().join(format!(
            "turkuaz-studio-output-{}-{nonce}",
            std::process::id()
        ));
        let parent = temporary.join("Türkçe klasör").join("Projects");
        let mut project = SavedProject::default();
        project.output_directory = parent.to_string_lossy().into_owned();

        validate_project_step(&project, 3).expect("missing output path is valid");
        assert!(!temporary.exists(), "validation must not write to the disk");

        validate_or_create_output_parent(&parent, true).expect("create nested output path");
        assert!(regular_directory_exists(&parent));
        validate_or_create_output_parent(&parent, true).expect("idempotent output preparation");
        fs::remove_dir_all(&temporary).expect("clean test fixture");
    }

    #[test]
    fn output_parent_rejects_existing_file_and_traversal() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let temporary = std::env::temp_dir().join(format!(
            "turkuaz-studio-output-file-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&temporary).expect("create fixture");
        let file = temporary.join("not-a-directory");
        fs::write(&file, b"fixture").expect("create blocking file");
        let blocked = file.join("Projects");
        assert!(validate_or_create_output_parent(&blocked, false).is_err());
        assert!(validate_or_create_output_parent(&blocked, true).is_err());
        assert!(!blocked.exists());

        let traversal = temporary.join("nested").join("..").join("Projects");
        assert!(validate_or_create_output_parent(&traversal, true).is_err());
        fs::remove_dir_all(&temporary).expect("clean fixture");
    }

    #[cfg(unix)]
    #[test]
    fn output_parent_rejects_symlink_ancestor() {
        use std::os::unix::fs::symlink;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let temporary = std::env::temp_dir().join(format!(
            "turkuaz-studio-output-symlink-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&temporary).expect("create fixture");
        let target = temporary.join("target");
        fs::create_dir(&target).expect("create target");
        let link = temporary.join("linked");
        symlink(&target, &link).expect("create symlink");

        assert!(validate_or_create_output_parent(&link.join("Projects"), true).is_err());
        assert!(!target.join("Projects").exists());
        fs::remove_dir_all(&temporary).expect("clean fixture");
    }

    #[test]
    fn optional_av_preferences_preserve_legacy_projects_and_refresh_package_state() {
        let mut original = SavedProject::default();
        let mut json = serde_json::to_value(&original).expect("to JSON");
        json.as_object_mut().expect("object").remove("avScan");
        let restored: SavedProject = serde_json::from_value(json).expect("legacy project");
        assert!(!restored.av_scan.enabled);
        assert!(restored.av_scan.validate().is_ok());

        original.av_scan.enabled = true;
        original.av_scan.provider = AvProvider::ClamAv;
        assert!(!package_build_inputs_match(&original, &restored));

        original.av_scan.enabled = false;
        assert!(!package_build_inputs_match(&original, &restored));
        original.av_scan = AvScanConfig::default();
        assert!(package_build_inputs_match(&original, &restored));
    }

    #[test]
    fn saved_project_kind_preserves_legacy_offline_and_web_projects() {
        let legacy = SavedProject::default();
        assert_eq!(InstallerKind::Offline.label(), "Tam Kurulum");
        assert_eq!(InstallerKind::Web.label(), "Çevrimiçi Kurulum");
        let mut value = serde_json::to_value(&legacy).expect("serialize project");
        value
            .as_object_mut()
            .expect("project object")
            .remove("installerKind");
        let restored: SavedProject =
            serde_json::from_value(value).expect("legacy project must remain supported");
        assert_eq!(restored.installer_kind, InstallerKind::Offline);

        let mut web = SavedProject::default();
        web.installer_kind = InstallerKind::Web;
        web.web_manifest_url = "https://updates.example.test/stable.yaml".to_owned();
        let bytes = serde_json::to_vec(&web).expect("serialize web project");
        let saved: SavedProject = serde_json::from_slice(&bytes).expect("load web project");
        assert_eq!(saved.installer_kind, InstallerKind::Web);
        assert_eq!(saved.web_manifest_url, web.web_manifest_url);
        assert_eq!(saved.schema_version, PROJECT_SCHEMA_VERSION);
    }

    #[test]
    fn web_provider_preserves_legacy_https_projects_and_roundtrips_github_settings() {
        let mut legacy = SavedProject::default();
        legacy.installer_kind = InstallerKind::Web;
        legacy.web_manifest_url = "https://updates.example.test/stable.yaml".to_owned();
        legacy.web_signature_url = "https://updates.example.test/stable.yaml.p7s".to_owned();

        let mut serialized = serde_json::to_value(&legacy).expect("serialize legacy");
        let object = serialized.as_object_mut().expect("project object");
        for field in [
            "webReleaseSource",
            "githubRepository",
            "githubReleaseTag",
            "githubManifestAsset",
            "githubSignatureAsset",
        ] {
            object.remove(field);
        }
        let restored: SavedProject =
            serde_json::from_value(serialized).expect("deserialize legacy");
        assert_eq!(restored.web_release_source, WebReleaseSource::Https);
        assert_eq!(
            resolve_web_release_urls(&restored).expect("legacy urls"),
            (legacy.web_manifest_url, legacy.web_signature_url)
        );

        let mut github = SavedProject::default();
        github.installer_kind = InstallerKind::Web;
        github.web_release_source = WebReleaseSource::GithubReleases;
        github.github_repository = "example-org/desktop-app".to_owned();
        github.github_release_tag = "v1.2.3-beta.1".to_owned();
        let expected = (
            "https://github.com/example-org/desktop-app/releases/download/v1.2.3-beta.1/release-manifest.yaml".to_owned(),
            "https://github.com/example-org/desktop-app/releases/download/v1.2.3-beta.1/release-manifest.yaml.p7s".to_owned(),
        );
        assert_eq!(
            resolve_web_release_urls(&github).expect("github URLs"),
            expected
        );
        let encoded = serde_json::to_vec(&github).expect("encode github project");
        let decoded: SavedProject = serde_json::from_slice(&encoded).expect("decode github");
        assert_eq!(decoded.web_release_source, WebReleaseSource::GithubReleases);
        assert_eq!(
            resolve_web_release_urls(&decoded).expect("restored urls"),
            expected
        );
    }

    #[test]
    fn web_provider_rejects_secret_links_invalid_segments_and_ambiguous_release_assets() {
        let mut project = SavedProject::default();
        project.web_release_source = WebReleaseSource::GithubReleases;
        project.github_repository = "publisher/product".to_owned();
        project.github_release_tag = "v1.0.0".to_owned();
        assert!(resolve_web_release_urls(&project).is_ok());

        for invalid in [
            "publisher/product/extra",
            "publisher/../product",
            "publisher/product?token=secret",
            "publisher%2fother/product",
            "",
        ] {
            project.github_repository = invalid.to_owned();
            assert!(resolve_web_release_urls(&project).is_err());
        }
        project.github_repository = "publisher/product".to_owned();
        for invalid in ["", "../latest", "v1.0.0?token=x", "v1/2", "#tag"] {
            project.github_release_tag = invalid.to_owned();
            assert!(resolve_web_release_urls(&project).is_err());
        }
        project.github_release_tag = "v1.0.0".to_owned();
        project.github_signature_asset = project.github_manifest_asset.clone();
        assert!(resolve_web_release_urls(&project).is_err());

        project.web_release_source = WebReleaseSource::Https;
        project.web_manifest_url =
            "https://user:secret@updates.example.test/stable.yaml".to_owned();
        project.web_signature_url = "https://updates.example.test/stable.yaml.p7s".to_owned();
        assert!(resolve_web_release_urls(&project).is_err());
        project.web_manifest_url =
            "https://updates.example.test/stable.yaml?token=secret".to_owned();
        assert!(resolve_web_release_urls(&project).is_err());
        project.web_manifest_url = "https://updates.example.test/stable.yaml".to_owned();
        assert!(resolve_web_release_urls(&project).is_ok());
    }

    #[test]
    fn source_check_uses_selected_release_and_requires_trust_file() {
        let mut project = SavedProject::default();
        assert!(source_check_request(&project).is_err());
        project.installer_kind = InstallerKind::Web;
        project.web_release_source = WebReleaseSource::GithubReleases;
        project.github_repository = "public-owner/desktop-client".to_owned();
        project.github_release_tag = "v1.2.3".to_owned();
        assert!(source_check_request(&project).is_err());

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let file = std::env::temp_dir().join(format!(
            "turkuaz-check-trust-{}-{stamp}.yaml",
            std::process::id()
        ));
        fs::write(&file, b"schemaVersion: 1\n").expect("write test trust");
        project.trust_store_path = file.to_string_lossy().into_owned();
        let request = source_check_request(&project).expect("check request");
        assert_eq!(
            request.manifest_url,
            "https://github.com/public-owner/desktop-client/releases/download/v1.2.3/release-manifest.yaml"
        );
        assert_eq!(request.package_id, "ornek.uygulamam");
        assert_eq!(request.trust_file, file);
        fs::remove_file(&file).expect("clean test trust");
    }

    /// @dev-id BRK-STUDIO-SECTION-RENDER-001
    /// @purpose Exercise all inline Studio section editors in headless egui
    /// frames; drawing must not mutate the project or invoke install/build.
    #[test]
    fn studio_full_height_sections_render_without_mutating_project_data() {
        let context = egui::Context::default();
        configure_studio_style(&context);

        for kind in [InstallerKind::Offline, InstallerKind::Web] {
            let mut app = BuilderApp::default();
            app.create_new_project(kind);
            app.project.product_name = "Türkçe Studio testi".to_owned();
            let before = serde_json::to_value(&app.project).expect("serialize initial project");

            for section in [0, 1, 3] {
                app.open_editor(section);
                for inspector_visible in [true, false] {
                    app.show_project_inspector = inspector_visible;
                    let frame = context.run(egui::RawInput::default(), |context| {
                        if inspector_visible {
                            egui::SidePanel::right("test-section-inspector").show(context, |ui| {
                                app.draw_section_inspector(ui);
                            });
                        }
                        egui::CentralPanel::default().show(context, |ui| {
                            app.draw_section_workspace(ui, false);
                        });
                    });
                    assert!(
                        !frame.shapes.is_empty(),
                        "section {section} did not render for {kind:?}"
                    );
                    assert_eq!(app.active_step, section);
                    assert!(app.dialog_open);
                    assert_eq!(app.show_project_inspector, inspector_visible);
                    assert_eq!(
                        serde_json::to_value(&app.project).expect("serialize rendered project"),
                        before,
                        "section {section} mutated the project during preview"
                    );
                }
            }
        }
    }

    #[test]
    fn welcome_selection_opens_full_height_editor_without_replacing_old_project_silently() {
        let mut app = BuilderApp::default();
        assert!(!app.workspace_open);
        assert!(!app.has_project);
        app.request_new_project(InstallerKind::Web);
        assert!(app.workspace_open);
        assert!(app.has_project);
        assert!(app.dialog_open);
        assert_eq!(app.active_step, 0);
        assert_eq!(app.project.installer_kind, InstallerKind::Web);

        app.request_new_project(InstallerKind::Offline);
        assert_eq!(app.pending_new_kind, Some(InstallerKind::Offline));
        assert_eq!(app.project.installer_kind, InstallerKind::Web);
    }

    #[test]
    fn output_directory_is_derived_from_package_identity_and_version() {
        let project = SavedProject::default();
        let actual = package_output_directory(&project).expect("valid default project");
        assert!(actual.ends_with("ornek.uygulamam-1.0.0"));

        let mut invalid = project;
        invalid.version = "wrong version".to_owned();
        assert!(package_output_directory(&invalid).is_err());
    }

    #[test]
    fn existing_project_is_not_replaced_without_open_confirmation() {
        let mut app = BuilderApp::default();
        app.create_new_project(InstallerKind::Offline);
        app.project.product_name = "Kaydedilmemiş değişiklik".to_owned();
        app.request_open_project();
        assert!(app.pending_open_requested);
        assert_eq!(app.project.product_name, "Kaydedilmemiş değişiklik");
    }

    #[test]
    fn package_snapshot_detects_stale_fields_but_not_signing_settings() {
        let mut saved = SavedProject::default();
        let mut current = saved.clone();
        assert!(package_build_inputs_match(&current, &saved));

        current.signed_manifest_path = "signed-manifest.yaml".to_owned();
        current.signature_path = "manifest.p7s".to_owned();
        current.trust_store_path = "publisher-trust.yaml".to_owned();
        current.setup_stub_path = "setup.exe".to_owned();
        assert!(package_build_inputs_match(&current, &saved));

        current.source_directory = "C:/build/changed-source".to_owned();
        assert!(!package_build_inputs_match(&current, &saved));
        current.source_directory = saved.source_directory.clone();
        current.brand_name = "Farklı tema".to_owned();
        assert!(!package_build_inputs_match(&current, &saved));
        saved.brand_name = current.brand_name.clone();
        assert!(package_build_inputs_match(&current, &saved));
    }

    #[test]
    fn prepared_package_must_match_saved_project_snapshot() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let temporary = std::env::temp_dir().join(format!(
            "turkuaz-studio-package-state-{}-{nonce}",
            std::process::id()
        ));
        let mut project = SavedProject::default();
        project.output_directory = temporary.to_string_lossy().into_owned();
        assert!(!prepared_package_is_current(&project));
        let dir = package_output_directory(&project).expect("package dir");
        fs::create_dir_all(&dir).expect("test output root");
        fs::write(dir.join("application.tzpkg"), b"fixture").expect("test package");
        assert!(!prepared_package_is_current(&project));
        write_project(&dir.join("project.tzproj"), &project).expect("save snapshot");
        assert!(prepared_package_is_current(&project));

        project.subtitle = "Yeni alt başlık".to_owned();
        assert!(!prepared_package_is_current(&project));
        assert!(ensure_prepared_package_is_current(&project).is_err());
        fs::remove_dir_all(&temporary).expect("clean fixture");
    }

    #[test]
    fn accent_picker_hex_parsing_is_strict_and_roundtrips() {
        assert_eq!(parse_rgb_hex("#127984"), Some([18, 121, 132]));
        assert_eq!(parse_rgb_hex("#FF7a00"), Some([255, 122, 0]));
        assert_eq!(parse_rgb_hex("  #aBcDeF  "), Some([171, 205, 239]));
        for invalid in [
            "",
            "red",
            "#fff",
            "#gg1122",
            "#12345678",
            "#aéabc",
            "#abcéa",
            "#abcdeé",
            "#a😀a",
            "#１２",
            "#+1abcd",
            "#12 456",
        ] {
            assert_eq!(parse_rgb_hex(invalid), None, "{invalid:?}");
        }
        let project = SavedProject::default();
        assert_eq!(default_theme_accent(&project).len(), 3);
    }

    #[test]
    fn documents_project_folder_sanitizes_names_without_changing_project_data() {
        let project = SavedProject {
            product_name: "Oyun: Türkçe / Test?".to_owned(),
            ..SavedProject::default()
        };
        let docs = std::env::temp_dir().join("Documents");
        let folder = documents_project_directory(&project, &docs).expect("documents path");
        assert!(folder.ends_with(Path::new("TurkuazInstaller").join("Oyun_ Türkçe _ Test")));
        assert_eq!(project.product_name, "Oyun: Türkçe / Test?");
        assert_eq!(safe_project_folder_name("CON"), "Proje_CON");
    }

    #[test]
    fn documents_default_save_creates_named_directory_and_refuses_overwrite() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "turkuaz-documents-test-{}-{nonce}",
            std::process::id()
        ));
        let documents = root.join("Documents");
        let project = SavedProject::default();
        let first = save_new_project_in_documents(&project, &documents)
            .expect("create default project under Documents");
        assert!(
            first.ends_with(
                Path::new("TurkuazInstaller")
                    .join("Uygulamam")
                    .join("project.tzproj")
            )
        );
        let restored = read_project(&first).expect("read saved project");
        assert_eq!(restored.product_name, project.product_name);
        assert!(save_new_project_in_documents(&project, &documents).is_err());
        assert_eq!(
            read_project(&first)
                .expect("unchanged project")
                .product_name,
            project.product_name
        );
        fs::remove_dir_all(&root).expect("clean test project");
    }

    #[test]
    fn studio_section_hints_report_input_only_not_validation() {
        let mut project = SavedProject::default();
        assert_eq!(
            studio_section_hint(&project, 0),
            ("Ürün alanları girildi", true)
        );
        assert_eq!(
            studio_section_hint(&project, 1),
            ("Kaynak klasörü bekleniyor", false)
        );
        project.source_directory = "relative/missing/source".to_owned();
        assert_eq!(
            studio_section_hint(&project, 1),
            ("Kaynak yolu girildi", true)
        );
        assert!(validate_project_step(&project, 1).is_err());
        project.product_name.clear();
        assert_eq!(
            studio_section_hint(&project, 0),
            ("Ürün bilgileri eksik", false)
        );
        project.output_directory.clear();
        assert_eq!(
            studio_section_hint(&project, 3),
            ("Çıktı yolu bekleniyor", false)
        );
        assert_eq!(
            studio_section_hint(&project, 9),
            ("Bilinmeyen bölüm", false)
        );
    }

    /// @dev-id BRK-STUDIO-VIEWPORT-ACCEPTANCE-001
    /// @purpose Verify realistic egui panel sizing at the minimum and
    /// common desktop widths without opening a native OS window.
    /// @contract Headless geometry is not a DPI or screenshot acceptance.
    #[test]
    fn studio_viewport_layout_preserves_minimum_center_workspace() {
        for width in [1100.0, 1280.0, 1510.0] {
            let context = egui::Context::default();
            configure_studio_style(&context);
            let mut central_width = 0.0;
            let output = context.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 700.0),
                    )),
                    ..Default::default()
                },
                |context| {
                    egui::TopBottomPanel::top("test-studio-header").show(context, |ui| {
                        ui.label("Turkuaz Setup Studio");
                    });
                    egui::SidePanel::left("test-studio-navigation")
                        .resizable(false)
                        .default_width(STUDIO_NAV_WIDTH)
                        .show(context, |ui| {
                            ui.label("Proje bölümleri");
                        });
                    let (default_width, max_width) =
                        studio_designer_inspector_widths(context.available_rect().width());
                    egui::SidePanel::right("test-studio-properties")
                        .resizable(true)
                        .default_width(default_width)
                        .min_width(300.0)
                        .max_width(max_width)
                        .show(context, |ui| {
                            ui.label("Kurulum adımları");
                        });
                    egui::CentralPanel::default().show(context, |ui| {
                        central_width = ui.available_width();
                        ui.label("Kurulum önizlemesi");
                    });
                },
            );
            assert!(!output.shapes.is_empty(), "viewport {width} did not render");
            assert!(
                central_width >= 400.0,
                "viewport {width} left only {central_width} points for the preview"
            );
        }
    }

    #[test]
    fn studio_designer_inspector_widths_leave_preview_room_at_small_sizes() {
        let compact = studio_designer_inspector_widths(880.0);
        let standard = studio_designer_inspector_widths(1290.0);
        let spacious = studio_designer_inspector_widths(1440.0);
        assert_eq!(compact, (340.0, 370.0));
        assert_eq!(standard, (410.0, 490.0));
        assert_eq!(spacious, (474.0, 620.0));
        assert!(880.0 - compact.1 >= 500.0);
        assert!(1290.0 - standard.1 >= 750.0);
    }

    #[test]
    fn studio_compact_navigation_preserves_section_identity() {
        assert!(studio_uses_compact_navigation(STUDIO_MIN_SIZE[0]));
        assert!(studio_uses_compact_navigation(1099.0));
        assert!(!studio_uses_compact_navigation(1100.0));
        assert!(!studio_uses_compact_navigation(STUDIO_DEFAULT_SIZE[0]));
        let offline = studio_section_labels(InstallerKind::Offline);
        let web = studio_section_labels(InstallerKind::Web);
        assert_eq!(&offline[..3], &web[..3]);
        assert_ne!(offline[3], web[3]);
    }

    #[test]
    fn studio_inspector_limits_preserve_workspace_at_narrow_sizes() {
        for available in [800.0, 820.0, 880.0, 1040.0, 1290.0, 1440.0] {
            let (preferred, maximum) = studio_designer_inspector_widths(available);
            assert!(preferred >= 300.0 && preferred <= maximum);
            assert!(available - maximum >= 500.0);

            let (preferred, maximum) = studio_inspector_widths(available, 350.0, 450.0, 290.0);
            assert!(preferred >= 290.0 && preferred <= maximum);
            assert!(available - maximum >= 500.0);
        }
        assert_eq!(studio_designer_inspector_widths(760.0), (300.0, 300.0));
        assert_eq!(
            studio_inspector_widths(760.0, 350.0, 450.0, 290.0),
            (290.0, 290.0)
        );
    }

    #[test]
    fn studio_palette_reads_current_visuals() {
        let context = egui::Context::default();
        for dark in [false, true] {
            context.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            configure_studio_style(&context);
            let _ = context.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let palette = studio_palette(ui);
                    assert_eq!(palette.surface, ui.visuals().window_fill);
                    assert_eq!(palette.border, ui.visuals().window_stroke.color);
                    assert_eq!(palette.accent, setup_appearance::primary_text(ui));
                });
            });
        }
    }

    /// @dev-id TI-STUDIO-CHROME-001
    /// @contract Render the production shell, not a second test-only UI.
    /// No project, package, or preference writes without user input.
    #[test]
    fn studio_compact_shell_preserves_project_in_three_themes() {
        for appearance in Appearance::fixed_themes() {
            for size in [STUDIO_MIN_SIZE, [1100.0, 700.0], STUDIO_DEFAULT_SIZE] {
                let context = egui::Context::default();
                configure_studio_style(&context);
                let mut app = BuilderApp {
                    appearance,
                    ..BuilderApp::default()
                };
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                    ..Default::default()
                };
                for kind in [InstallerKind::Offline, InstallerKind::Web] {
                    app.create_new_project(kind);
                    let before = serde_json::to_value(&app.project).unwrap();
                    for section in 0..4 {
                        app.open_editor(section);
                        // Model OS DPI changes on an existing window, then
                        // return to its original scale. Sizes remain logical points.
                        for scale in [1.0, 1.25, 1.5, 2.0, 1.0] {
                            input
                                .viewports
                                .get_mut(&egui::ViewportId::ROOT)
                                .expect("root viewport")
                                .native_pixels_per_point = Some(scale);
                            let output = context.run_ui(input.clone(), |ui| {
                                assert_eq!(ui.ctx().pixels_per_point(), scale);
                                app.show(ui);
                            });
                            assert!(!output.shapes.is_empty(), "{kind:?}, section {section}");
                            assert_eq!(serde_json::to_value(&app.project).unwrap(), before);
                            assert_eq!(app.active_step, section);
                            assert!(app.dialog_open);
                            assert_eq!(app.appearance, appearance);
                            assert!(!app.background_task_active());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn studio_project_command_guards_and_picker_geometry() {
        for command in [
            ProjectCommand::Open,
            ProjectCommand::Save,
            ProjectCommand::SaveAs,
        ] {
            assert!(!command.allowed(true, true));
            assert!(!command.allowed(true, false));
            assert!(command.allowed(false, true));
            assert_eq!(
                command.allowed(false, false),
                command == ProjectCommand::Open
            );
        }
        assert_ne!(
            ProjectCommand::Save.shortcut(),
            ProjectCommand::SaveAs.shortcut()
        );
        assert_eq!(path_picker_width(400.0, 8.0), 280.0);
        assert_eq!(path_picker_width(280.0, 8.0), 160.0);
        assert_eq!(path_picker_width(279.0, 8.0), 279.0);
        assert_eq!(path_picker_width(250.0, 8.0), 250.0);
        assert_eq!(path_picker_width(110.0, 8.0), 110.0);
    }

    #[test]
    fn studio_shortcuts_route_actual_key_events_without_side_effects() {
        for command in [
            ProjectCommand::Open,
            ProjectCommand::Save,
            ProjectCommand::SaveAs,
        ] {
            for blocked in [false, true] {
                for workspace_open in [false, true] {
                    let context = egui::Context::default();
                    let shortcut = command.shortcut();
                    let modifiers = egui::Modifiers {
                        ctrl: true,
                        ..shortcut.modifiers
                    };
                    let input = egui::RawInput {
                        modifiers,
                        events: vec![egui::Event::Key {
                            key: shortcut.logical_key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers,
                        }],
                        ..Default::default()
                    };
                    let _ = context.run(input, |ctx| {
                        let expected = command.allowed(blocked, workspace_open).then_some(command);
                        assert_eq!(
                            take_project_shortcut(ctx, blocked, workspace_open),
                            expected
                        );
                        assert_eq!(take_project_shortcut(ctx, blocked, workspace_open), None);
                    });
                }
            }
        }
    }

    #[test]
    fn studio_path_controls_preserve_value_in_narrow_forms() {
        for width in [110.0, 180.0, 250.0, 279.0, 280.0, 400.0] {
            let context = egui::Context::default();
            configure_studio_style(&context);
            let mut path = "bin/fixture.exe".to_owned();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 240.0),
                )),
                ..Default::default()
            };
            let output = context.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(!path_picker_row_with_action(
                        ui,
                        &mut path,
                        "EXE seç…",
                        false
                    ));
                    assert!(!path_picker_row(ui, &mut path));
                });
            });
            assert!(!output.shapes.is_empty());
            assert_eq!(path, "bin/fixture.exe");
        }
    }

    #[test]
    fn studio_background_operations_preserve_the_active_receiver_and_project() {
        for kind in [InstallerKind::Offline, InstallerKind::Web] {
            for checking_source in [false, true] {
                let mut app = BuilderApp::default();
                app.create_new_project(kind);
                let before = serde_json::to_value(&app.project).unwrap();
                let (build_tx, build_rx) = mpsc::channel();
                let (check_tx, check_rx) = mpsc::channel();
                if checking_source {
                    app.source_check_receiver = Some(check_rx);
                } else {
                    app.build_receiver = Some(build_rx);
                }

                assert!(app.project_commands_blocked());
                app.start_build();
                app.start_standard_build(false);
                app.start_standard_build(true);
                app.start_distribution();
                app.start_web_build();
                app.start_source_check();
                app.request_new_project(InstallerKind::Offline);
                app.request_open_project();

                assert_eq!(serde_json::to_value(&app.project).unwrap(), before);
                assert!(app.pending_new_kind.is_none());
                assert!(!app.pending_open_requested);
                assert!(app.status.is_none());
                assert_eq!(app.build_receiver.is_some(), !checking_source);
                assert_eq!(app.source_check_receiver.is_some(), checking_source);

                if checking_source {
                    drop(check_tx);
                    app.poll_source_check();
                } else {
                    app.open_editor(3);
                    assert_eq!(app.active_step, 0);
                    assert!(app.dialog_open);
                    build_tx.send(Ok("fixture".to_owned())).unwrap();
                    app.poll_build();
                    assert_eq!(app.status, Some((true, "fixture".to_owned())));
                }
                assert!(!app.background_task_active());
                assert!(!app.project_commands_blocked());
            }
        }
    }

    #[test]
    fn studio_package_completion_guidance_matches_project_kind() {
        let offline = studio_package_next_action(InstallerKind::Offline);
        let web = studio_package_next_action(InstallerKind::Web);
        assert!(offline.contains("2 Standart Kurulum EXE oluştur"));
        assert!(!offline.contains("Çevrimiçi yükleyici oluştur"));
        assert!(web.contains("2 Çevrimiçi yükleyici oluştur"));
        assert!(!web.contains("Standart Kurulum"));
        for guidance in [offline, web] {
            assert!(guidance.contains("imza"));
            assert!(guidance.contains("yayıncı güven dosya"));
        }
    }

    #[test]
    fn studio_footer_reports_only_the_selected_project_output() {
        for kind in [InstallerKind::Offline, InstallerKind::Web] {
            for standard_present in [false, true] {
                assert_eq!(
                    studio_footer_output_hint(kind, false, standard_present),
                    "Paket hazırlanmadı veya proje ayarları değişti."
                );
            }
        }
        assert_eq!(
            studio_footer_output_hint(InstallerKind::Offline, true, false),
            "Paket kaydı eşleşiyor; Standart Kurulum oluşturabilirsiniz."
        );
        assert_eq!(
            studio_footer_output_hint(InstallerKind::Offline, true, true),
            "Standart Kurulum EXE dosyası mevcut; kurulum testi doğrulanmadı."
        );
        for standard_present in [false, true] {
            assert_eq!(
                studio_footer_output_hint(InstallerKind::Web, true, standard_present),
                "Paket kaydı eşleşiyor; Çevrimiçi Kurulum oluşturabilirsiniz."
            );
        }
    }

    #[test]
    fn studio_output_status_never_equates_presence_with_verification() {
        for (present, matched, expected) in [
            (false, false, StudioPackageState::Missing),
            (false, true, StudioPackageState::Missing),
            (true, false, StudioPackageState::Stale),
            (true, true, StudioPackageState::Matched),
        ] {
            let state = StudioPackageState::from_presence(present, matched);
            assert_eq!(state, expected);
            assert!(!state.label().contains("doğrulandı"));
        }
    }

    #[test]
    fn studio_typography_is_available_for_both_appearances() {
        let context = egui::Context::default();
        configure_studio_style(&context);

        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let style = context.style_of(theme);
            let title = egui::TextStyle::Name("PageTitle".into()).resolve(&style);
            let product = egui::TextStyle::Name("ProductName".into()).resolve(&style);
            assert_eq!(title.size, 26.0);
            assert_eq!(product.size, 22.0);
        }
    }
}
