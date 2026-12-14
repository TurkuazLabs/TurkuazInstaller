// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/setup_design_surface.rs
// Amac: Studio'da gercek Windows kurulumuna benzeyen canli sayfa onizlemesi ve adim inspector'u
// Modul - Rust Presentation
// Version: 0.1.16
// Aciklama: Studio temasi, varsayilan masaustu kisayol tercihi onizlemesi ve EULA kontrolleri
// Bagimli Oldugu Katman: View | Application

use eframe::egui;
use turkuaz_installer_package_engine::{SetupThemePreset, WizardConfig, WizardPageId};

use super::{SavedProject, studio_palette, theme_config_from_project};
use crate::{
    setup_appearance::{self, PreviewTheme},
    setup_window_layout::{GAP_SM, GAP_XS, package_mark, primary_action, step_track},
};

/// @dev-id BRK-STUDIO-THEME-CARD-001
/// @purpose Match inspector card surfaces to the selected Studio appearance.
/// @contract Preview colors are scoped separately from the Studio chrome.
fn settings_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let palette = studio_palette(ui);
    egui::Frame::new()
        .fill(palette.surface)
        .stroke(egui::Stroke::new(1.0, palette.border))
        .corner_radius(egui::CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
        .show(ui, add_contents);
}

/// @dev-id BRK-STUDIO-DESIGNER-001
/// @purpose Keep page ordering, EULA text, and active step properties in a
/// persistent full-height inspector instead of a small modal edit form.
/// @contract Mandatory steps stay locked; actual order and enable flags are
/// persisted in WizardConfig. License text is never generated automatically.
/// Returns true when the license terms or enabled state changed this frame.
pub(super) fn draw_step_inspector(
    ui: &mut egui::Ui,
    config: &mut WizardConfig,
    selected: &mut WizardPageId,
    english: &mut bool,
) -> bool {
    let license_enabled_before = config.is_enabled(WizardPageId::License);
    let mut license_text_changed = false;
    let palette = studio_palette(ui);
    ui.add_space(11.0);
    ui.label(egui::RichText::new("Kurulum Adımları").size(22.0).strong());
    ui.label(
        egui::RichText::new("Görünen sayfaları açın, gizleyin ve sıralayın.")
            .color(ui.visuals().weak_text_color())
            .size(13.0),
    );
    ui.add_space(12.0);

    settings_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.strong("Sihirbaz sayfaları");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "{} / {} etkin",
                        config.pages.iter().filter(|p| p.enabled).count(),
                        config.pages.len()
                    ))
                    .color(ui.visuals().weak_text_color())
                    .size(12.0),
                );
            });
        });
        ui.add_space(8.0);

        let mut picked = *selected;
        for (index, page) in config.pages.iter_mut().enumerate() {
            let is_selected = picked == page.page;
            egui::Frame::new()
                .fill(if is_selected {
                    palette.hover
                } else {
                    palette.surface
                })
                .corner_radius(egui::CornerRadius::same(5))
                .inner_margin(egui::Margin::symmetric(7, 2))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let label = format!("{:02}  {}", index + 1, page.page.label());
                        if ui
                            .add_sized(
                                [ui.available_width().max(120.0) - 80.0, 31.0],
                                egui::Button::selectable(
                                    is_selected,
                                    egui::RichText::new(label).size(13.0),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            picked = page.page;
                        }
                        if page.page.required() {
                            ui.label(
                                egui::RichText::new("Kilitli")
                                    .color(ui.visuals().weak_text_color())
                                    .size(11.0),
                            );
                        } else {
                            ui.checkbox(&mut page.enabled, "");
                        }
                    });
                });
            ui.add_space(2.0);
        }
        *selected = picked;
        ui.add_space(10.0);

        let movable = selected.movable();
        let enabled = config.is_enabled(*selected);
        let mut toggle_to = None;
        let mut move_delta = 0;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !selected.required() && !enabled,
                    egui::Button::new("+ Ekle"),
                )
                .clicked()
            {
                toggle_to = Some(true);
            }
            if ui
                .add_enabled(
                    !selected.required() && enabled,
                    egui::Button::new("− Kaldır"),
                )
                .clicked()
            {
                toggle_to = Some(false);
            }
            if ui
                .add_enabled(movable, egui::Button::new("↑ Yukarı"))
                .clicked()
            {
                move_delta = -1;
            }
            if ui
                .add_enabled(movable, egui::Button::new("↓ Aşağı"))
                .clicked()
            {
                move_delta = 1;
            }
        });
        if let Some(value) = toggle_to {
            if let Some(page) = config.page_mut(*selected) {
                page.enabled = value;
            }
        }
        if move_delta != 0 {
            let mut proposed = config.clone();
            if proposed.move_optional(*selected, move_delta).is_ok() {
                *config = proposed;
            }
        }
    });

    ui.add_space(14.0);
    settings_card(ui, |ui| {
        ui.label(
            egui::RichText::new(format!("Sayfa Özellikleri — {}", selected.label()))
                .size(17.0)
                .strong(),
        );
        ui.add_space(8.0);

        let required = selected.required();
        let mut enabled = config.is_enabled(*selected);
        ui.add_enabled_ui(!required, |ui| {
            ui.checkbox(&mut enabled, "Bu sayfayı göster");
        });
        if required {
            ui.label(
                egui::RichText::new("Kurulum güvenliği için zorunlu aşama.")
                    .color(ui.visuals().weak_text_color())
                    .size(12.0),
            );
        } else if let Some(page) = config.page_mut(*selected) {
            page.enabled = enabled;
        }
        ui.add_space(8.0);

        if let Some(page) = config.page_mut(*selected) {
            ui.label("Başlık (Türkçe)");
            ui.add(egui::TextEdit::singleline(&mut page.title_tr).desired_width(f32::INFINITY));
            ui.label("Açıklama (Türkçe)");
            ui.add(
                egui::TextEdit::singleline(&mut page.description_tr).desired_width(f32::INFINITY),
            );
            ui.collapsing("English başlık ve açıklama", |ui| {
                ui.label("Title");
                ui.add(egui::TextEdit::singleline(&mut page.title_en).desired_width(f32::INFINITY));
                ui.label("Description");
                ui.add(
                    egui::TextEdit::singleline(&mut page.description_en)
                        .desired_width(f32::INFINITY),
                );
            });
        }

        if *selected == WizardPageId::License {
            ui.add_space(11.0);
            ui.separator();
            ui.label(
                egui::RichText::new("Son Kullanıcı Lisans Sözleşmesi")
                    .size(15.0)
                    .strong(),
            );
            ui.horizontal(|ui| {
                ui.selectable_value(english, false, "Türkçe");
                ui.selectable_value(english, true, "English");
            });
            let license = if *english {
                &mut config.license_text_en
            } else {
                &mut config.license_text_tr
            };
            license_text_changed = ui
                .add(
                    egui::TextEdit::multiline(license)
                        .desired_width(f32::INFINITY)
                        .desired_rows(7)
                        .hint_text("Gerçek lisans sözleşmesi metnini girin."),
                )
                .changed();
            ui.label(
                egui::RichText::new("EULA etkinse her iki dilde gerçek sözleşme metni gereklidir.")
                    .color(ui.visuals().weak_text_color())
                    .size(12.0),
            );
        }
    });
    if let Err(error) = config.validate() {
        ui.add_space(10.0);
        ui.colored_label(setup_appearance::warning(ui), format!("Doğrulama: {error}"));
    }
    license_text_changed || license_enabled_before != config.is_enabled(WizardPageId::License)
}

/// @dev-id BRK-STUDIO-PREVIEW-CONSENT-001
/// @purpose Prevent a stale simulated EULA checkmark after editor changes.
/// @contract Changes Studio preview state only; never accepts installation terms.
pub(super) fn invalidate_preview_consent(
    accepted: &mut bool,
    page_before: WizardPageId,
    page_after: WizardPageId,
    english_before: bool,
    english_after: bool,
    license_changed: bool,
) {
    if page_before != page_after || english_before != english_after || license_changed {
        *accepted = false;
    }
}

pub(super) fn draw_appearance_editor(ui: &mut egui::Ui, project: &mut SavedProject) {
    ui.add_space(12.0);
    egui::CollapsingHeader::new("Görünüm ve kurulum konumu")
        .default_open(false)
        .show(ui, |ui| {
            settings_card(ui, |ui| {
                ui.label("Varsayılan kurulum yolu");
                ui.add(
                    egui::TextEdit::singleline(&mut project.install_target)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(6.0);
                ui.label("Kurulum teması");
                egui::ComboBox::from_id_salt("studio-designer-theme")
                    .selected_text(
                        SetupThemePreset::ALL
                            .into_iter()
                            .find(|preset| preset.as_str() == project.theme_preset)
                            .map(SetupThemePreset::label)
                            .unwrap_or("Turkuaz"),
                    )
                    .show_ui(ui, |ui| {
                        for preset in SetupThemePreset::ALL {
                            ui.selectable_value(
                                &mut project.theme_preset,
                                preset.as_str().to_owned(),
                                preset.label(),
                            );
                        }
                    });
                ui.label("Marka adı");
                ui.add(
                    egui::TextEdit::singleline(&mut project.brand_name)
                        .desired_width(f32::INFINITY),
                );
                ui.label("Alt başlık");
                ui.add(
                    egui::TextEdit::singleline(&mut project.subtitle).desired_width(f32::INFINITY),
                );
                ui.label("Vurgu rengi (HEX)");
                ui.add(
                    egui::TextEdit::singleline(&mut project.accent_color)
                        .hint_text("#127984")
                        .desired_width(f32::INFINITY),
                );
            });
        });
}

/// Preview navigation is sandboxed to the GUI selection and can never invoke
/// the package install, build, registry or filesystem operations.
fn preview_neighbor(
    config: &WizardConfig,
    current: WizardPageId,
    offset: isize,
) -> Option<WizardPageId> {
    let visible = config.visible_pages(true);
    let index = visible.iter().position(|page| *page == current)?;
    let target = index.checked_add_signed(offset)?;
    visible.get(target).copied()
}

/// @dev-id BRK-STUDIO-PREVIEW-LOCALE-001
/// @purpose Keep simulated installer controls consistent with TR/EN selection.
/// @contract Only Studio preview labels change; installed wizard behavior is unchanged.
#[derive(Clone, Copy)]
struct PreviewCopy {
    preview_heading: &'static str,
    preview_subheading: &'static str,
    hide_inspector: &'static str,
    show_inspector: &'static str,
    disabled_page: &'static str,
    license_accept: &'static str,
    empty_license: &'static str,
    destination: &'static str,
    browse: &'static str,
    destination_hint: &'static str,
    shortcuts_standard: &'static str,
    desktop_shortcut: &'static str,
    shortcuts_hint: &'static str,
    application: &'static str,
    target: &'static str,
    review_hint: &'static str,
    installing: &'static str,
    finished: &'static str,
    finished_hint: &'static str,
    cancel: &'static str,
    cancel_hint: &'static str,
    next: &'static str,
    previous: &'static str,
}

fn preview_copy(english: bool) -> PreviewCopy {
    if english {
        PreviewCopy {
            preview_heading: "Installer Preview",
            preview_subheading: "Windows setup wizard simulation · no files will be installed",
            hide_inspector: "Hide properties",
            show_inspector: "Show properties",
            disabled_page: "This page is disabled and appears only in the design preview.",
            license_accept: "I accept the terms of the License Agreement",
            empty_license: "No license text entered yet. Show properties to add it.",
            destination: "Installation directory",
            browse: "Browse…",
            destination_hint: "Preview only. No folder will be created.",
            shortcuts_standard: "Application and uninstall shortcuts in the Start menu are created as standard.",
            desktop_shortcut: "Create a Desktop shortcut",
            shortcuts_hint: "Selected by default; users can clear this option if they do not want a Desktop shortcut.",
            application: "Application",
            target: "Destination",
            review_hint: "No files are written in this preview.",
            installing: "Installation progress (preview only)",
            finished: "✓ Installation complete",
            finished_hint: "This is an example result; no installation was performed.",
            cancel: "Cancel",
            cancel_hint: "Return the preview to its first page.",
            next: "Next  ›",
            previous: "‹  Back",
        }
    } else {
        PreviewCopy {
            preview_heading: "Kurulum Önizlemesi",
            preview_subheading: "Windows kurulum sihirbazının görsel simülasyonu · dosya kurulmaz",
            hide_inspector: "Özellik panelini gizle",
            show_inspector: "Özellik panelini göster",
            disabled_page: "Bu sayfa kapalı: yalnızca tasarım önizlemesinde gösteriliyor.",
            license_accept: "Lisans sözleşmesinin koşullarını kabul ediyorum",
            empty_license: "Lisans metni henüz girilmedi. Özellik panelini göstererek ekleyin.",
            destination: "Kurulum dizini",
            browse: "Gözat…",
            destination_hint: "Kurulum yalnızca önizleniyor. Klasör oluşturulmaz.",
            shortcuts_standard: "Başlat menüsünde uygulama ve Kaldır kısayolları standart olarak oluşturulur.",
            desktop_shortcut: "Masaüstü kısayolu oluştur",
            shortcuts_hint: "Varsayılan olarak işaretlidir; masaüstü kısayolu istemeyen kullanıcı işareti kaldırabilir.",
            application: "Uygulama",
            target: "Hedef",
            review_hint: "Bu örnek ekranda dosya yazılmaz.",
            installing: "Kurulum ilerleme görünümü (yalnızca önizleme)",
            finished: "✓ Kurulum tamamlandı",
            finished_hint: "Bu görünüm kurulum yapmadan sonucu örnekler.",
            cancel: "İptal",
            cancel_hint: "Önizlemeyi ilk sayfaya döndürür.",
            next: "İleri  ›",
            previous: "‹  Geri",
        }
    }
}

fn preview_page_body(
    ui: &mut egui::Ui,
    project: &SavedProject,
    selected: WizardPageId,
    english: bool,
    accepted: &mut bool,
) {
    let copy = preview_copy(english);
    match selected {
        WizardPageId::License => {
            egui::Frame::new()
                .fill(ui.visuals().window_fill)
                .stroke(egui::Stroke::new(1.0, ui.visuals().window_stroke.color))
                .inner_margin(egui::Margin::symmetric(13, 10))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("designer-license-preview-scroll")
                        .max_height(245.0)
                        .show(ui, |ui| {
                            let text = project.wizard.license_text(english);
                            if text.trim().is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(copy.empty_license)
                                            .color(ui.visuals().weak_text_color()),
                                    )
                                    .wrap(),
                                );
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(text)
                                            .monospace()
                                            .size(12.0)
                                            .color(ui.visuals().text_color()),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.add_space(185.0);
                        });
                });
            ui.add_space(13.0);
            ui.checkbox(accepted, copy.license_accept);
        }
        WizardPageId::Destination => {
            ui.label(copy.destination);
            ui.add_space(GAP_XS);
            let available = ui.available_width().max(1.0);
            let spacing = ui.spacing().item_spacing.x;
            let (field_width, inline) = preview_destination_layout(available, spacing);
            let controls = |ui: &mut egui::Ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut project.install_target.clone())
                        .desired_width(field_width)
                        .interactive(false),
                );
                ui.add_enabled(false, egui::Button::new(copy.browse));
            };
            if inline {
                ui.horizontal(controls);
            } else {
                ui.vertical(controls);
            }
            ui.add_space(12.0);
            ui.label(copy.destination_hint);
        }
        WizardPageId::Shortcuts => {
            ui.label(copy.shortcuts_standard);
            ui.add_space(12.0);
            let mut desktop_shortcut = true;
            ui.add_enabled(
                false,
                egui::Checkbox::new(&mut desktop_shortcut, copy.desktop_shortcut),
            );
            ui.small(copy.shortcuts_hint);
        }
        WizardPageId::Welcome => {
            ui.label(
                egui::RichText::new(&project.brand_name)
                    .strong()
                    .size(20.0)
                    .color(ui.visuals().text_color()),
            );
            ui.add_space(10.0);
            ui.label(&project.subtitle);
            ui.add_space(12.0);
            ui.label(format!("{} v{}", project.product_name, project.version));
        }
        WizardPageId::Review => {
            ui.label(format!(
                "{}: {} v{}",
                copy.application, project.product_name, project.version
            ));
            ui.add_space(10.0);
            ui.label(format!("{}: {}", copy.target, project.install_target));
            ui.add_space(10.0);
            ui.label(copy.review_hint);
        }
        WizardPageId::Installing => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(copy.installing);
            });
            ui.add_space(12.0);
            ui.small(copy.review_hint);
        }
        WizardPageId::Finished => {
            ui.label(
                egui::RichText::new(copy.finished)
                    .size(20.0)
                    .strong()
                    .color(ui.visuals().text_color()),
            );
            ui.add_space(12.0);
            ui.label(copy.finished_hint);
        }
    }
}

/// @dev-id TI-STUDIO-PREVIEW-DESTINATION-001
/// @contract Preview controls remain read-only in either layout.
fn preview_destination_layout(available: f32, spacing: f32) -> (f32, bool) {
    const BROWSE_RESERVE: f32 = 100.0;
    const FIELD_MINIMUM: f32 = 160.0;
    let inline_width = available - BROWSE_RESERVE - spacing;
    if inline_width >= FIELD_MINIMUM {
        (inline_width, true)
    } else {
        (available.max(1.0), false)
    }
}

/// @dev-id BRK-STUDIO-DESIGNER-002
/// @purpose Show a theme-aware Windows wizard inside Studio,
/// matching the selected page and localized strings without side effects.
pub(super) fn draw_install_preview(
    ui: &mut egui::Ui,
    project: &SavedProject,
    selected: &mut WizardPageId,
    english: &mut bool,
    accepted: &mut bool,
    show_inspector: &mut bool,
    preview_theme: &mut PreviewTheme,
) {
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(preview_copy(*english).preview_heading)
                .size(23.0)
                .strong(),
        );
        egui::ComboBox::from_id_salt("designer-preview-language")
            .selected_text(if *english { "English" } else { "Türkçe" })
            .show_ui(ui, |ui| {
                if ui.selectable_value(english, false, "Türkçe").changed() {
                    *accepted = false;
                }
                if ui.selectable_value(english, true, "English").changed() {
                    *accepted = false;
                }
            });
    });
    ui.label(
        egui::RichText::new(preview_copy(*english).preview_subheading)
            .color(ui.visuals().weak_text_color())
            .size(13.0),
    );
    // BRK-STUDIO-DESIGNER-PANEL-003: the large preview can use the full
    // viewport width; this only changes Studio chrome, not WizardConfig.
    if ui
        .button(if *show_inspector {
            preview_copy(*english).hide_inspector
        } else {
            preview_copy(*english).show_inspector
        })
        .clicked()
    {
        *show_inspector = !*show_inspector;
    }
    ui.horizontal_wrapped(|ui| {
        preview_theme.choose(ui);
    });
    ui.add_space(GAP_SM);

    let copy = preview_copy(*english);
    let authored = theme_config_from_project(project);
    if let Err(error) = &authored {
        ui.colored_label(setup_appearance::warning(ui), error);
    }
    let visuals = preview_theme.visuals(ui, authored.as_ref().ok());
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .stroke(egui::Stroke::new(1.0, ui.visuals().window_stroke.color))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(13, 18))
        .show(ui, |ui| {
            ui.add_space(8.0);
            egui::Frame::new()
                .fill(visuals.panel_fill)
                .stroke(visuals.window_stroke)
                .corner_radius(egui::CornerRadius::same(7))
                .show(ui, |ui| {
                    ui.scope(|ui| {
                        // Scoped visuals leave the Studio theme and project untouched.
                        *ui.visuals_mut() = visuals;

                        egui::Frame::new()
                            .fill(ui.visuals().window_fill)
                            .inner_margin(egui::Margin::symmetric(16, 11))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    package_mark(ui);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(format!(
                                                "{} Setup",
                                                project.product_name
                                            ))
                                            .strong()
                                            .size(15.0),
                                        )
                                        .wrap(),
                                    );
                                    ui.label("─   □   ×");
                                });
                            });
                        ui.separator();
                        egui::Frame::new()
                            .fill(ui.visuals().window_fill)
                            .inner_margin(egui::Margin::symmetric(24, 19))
                            .show(ui, |ui| {
                                let page = project.wizard.page(*selected);
                                let title = page
                                    .map(|page| page.title(*english))
                                    .unwrap_or_else(|| selected.label());
                                let description =
                                    page.map(|page| page.description(*english)).unwrap_or("");
                                ui.horizontal_wrapped(|ui| {
                                    package_mark(ui);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(title)
                                                .size(22.0)
                                                .strong()
                                                .color(ui.visuals().text_color()),
                                        )
                                        .wrap(),
                                    );
                                });
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(description)
                                            .size(14.0)
                                            .color(ui.visuals().text_color()),
                                    )
                                    .wrap(),
                                );
                            });
                        ui.separator();
                        egui::Frame::new()
                            .fill(ui.visuals().panel_fill)
                            .inner_margin(egui::Margin::symmetric(24, 20))
                            .show(ui, |ui| {
                                let pages = project.wizard.visible_pages(true);
                                if let Some(index) = pages.iter().position(|page| page == selected)
                                {
                                    step_track(
                                        ui,
                                        index + 1,
                                        pages.len(),
                                        setup_appearance::primary(ui),
                                    );
                                    ui.add_space(GAP_SM);
                                }
                                ui.set_min_height(250.0);
                                preview_page_body(ui, project, *selected, *english, accepted);
                            });
                        ui.separator();
                        egui::Frame::new()
                            .fill(ui.visuals().window_fill)
                            .inner_margin(egui::Margin::symmetric(17, 12))
                            .show(ui, |ui| {
                                let previous = preview_neighbor(&project.wizard, *selected, -1);
                                let next = preview_neighbor(&project.wizard, *selected, 1);
                                let next_enabled = next.is_some()
                                    && (*selected != WizardPageId::License || *accepted);
                                let mut selection = None;
                                // Keep the same navigation semantics while allowing
                                // long localized button labels to wrap onto another row.
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .add_enabled(
                                            previous.is_some(),
                                            egui::Button::new(copy.previous)
                                                .min_size(egui::vec2(108.0, 34.0)),
                                        )
                                        .clicked()
                                    {
                                        selection = previous;
                                    }
                                    if ui
                                        .add_enabled(
                                            next_enabled,
                                            primary_action(ui, copy.next, 108.0),
                                        )
                                        .clicked()
                                    {
                                        selection = next;
                                    }
                                    if ui
                                        .add_sized([92.0, 34.0], egui::Button::new(copy.cancel))
                                        .on_hover_text(copy.cancel_hint)
                                        .clicked()
                                    {
                                        selection =
                                            project.wizard.visible_pages(true).first().copied();
                                    }
                                });
                                if let Some(next_page) = selection {
                                    if *selected != next_page {
                                        *accepted = false;
                                    }
                                    *selected = next_page;
                                }
                            });
                    });
                });
            ui.add_space(8.0);
        });
    ui.add_space(13.0);
    if !project.wizard.is_enabled(*selected) {
        ui.label(egui::RichText::new(copy.disabled_page).color(setup_appearance::warning(ui)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// @dev-id BRK-STUDIO-THEME-INSPECTOR-001
    /// @purpose Cover light/dark editor rendering without changing project data.
    #[test]
    fn inspector_cards_follow_studio_appearance_without_project_mutation() {
        let mut project = SavedProject::default();
        let project_before = serde_json::to_value(&project).expect("before render");

        for theme in [egui::ThemePreference::Light, egui::ThemePreference::Dark] {
            let context = egui::Context::default();
            context.set_theme(theme);
            let mut selected = WizardPageId::Welcome;
            let mut english = false;
            let output = context.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760.0, 800.0),
                    )),
                    ..Default::default()
                },
                |context| {
                    egui::CentralPanel::default().show(context, |ui| {
                        let palette = studio_palette(ui);
                        assert_eq!(palette.surface, ui.visuals().window_fill);
                        assert_eq!(palette.hover, ui.visuals().widgets.hovered.bg_fill);
                        draw_step_inspector(ui, &mut project.wizard, &mut selected, &mut english);
                        draw_appearance_editor(ui, &mut project);
                    });
                },
            );
            assert!(!output.shapes.is_empty());
            assert_eq!(selected, WizardPageId::Welcome);
            assert!(!english);
            assert_eq!(
                serde_json::to_value(&project).expect("after render"),
                project_before
            );
        }
    }

    #[test]
    fn preview_consent_resets_after_language_page_or_license_changes() {
        let mut accepted = true;
        invalidate_preview_consent(
            &mut accepted,
            WizardPageId::License,
            WizardPageId::License,
            false,
            false,
            false,
        );
        assert!(accepted, "an unchanged preview must keep its checkmark");

        for (before, after, tr_before, tr_after, changed) in [
            (
                WizardPageId::License,
                WizardPageId::Destination,
                false,
                false,
                false,
            ),
            (
                WizardPageId::License,
                WizardPageId::License,
                false,
                true,
                false,
            ),
            (
                WizardPageId::License,
                WizardPageId::License,
                false,
                false,
                true,
            ),
        ] {
            let mut checked = true;
            invalidate_preview_consent(&mut checked, before, after, tr_before, tr_after, changed);
            assert!(!checked, "stale EULA consent survived an editor change");
        }
    }

    #[test]
    fn preview_language_switches_wizard_controls_without_changing_project_fields() {
        let tr = preview_copy(false);
        let en = preview_copy(true);
        assert_eq!(tr.cancel, "İptal");
        assert_eq!(en.cancel, "Cancel");
        assert_eq!(en.next, "Next  ›");
        assert_eq!(en.previous, "‹  Back");
        assert_eq!(en.browse, "Browse…");
        assert_eq!(en.destination, "Installation directory");
        assert_ne!(tr.finished, en.finished);
        assert_ne!(tr.shortcuts_hint, en.shortcuts_hint);
        assert_eq!(en.preview_heading, "Installer Preview");
        assert_eq!(tr.preview_heading, "Kurulum Önizlemesi");
        assert_eq!(en.show_inspector, "Show properties");
        assert_eq!(tr.hide_inspector, "Özellik panelini gizle");
        assert_eq!(
            en.license_accept,
            "I accept the terms of the License Agreement"
        );
        assert_ne!(tr.disabled_page, en.disabled_page);
    }

    #[test]
    fn preview_renders_with_inspector_visible_or_hidden_without_install_side_effects() {
        let project = SavedProject {
            product_name: "Türkçe uygulama adı ve uzun kurulum başlığı".to_owned(),
            ..SavedProject::default()
        };
        let before = serde_json::to_value(&project).expect("serialize project");

        // BRK-STUDIO-PREVIEW-MATRIX-001: exercise all preview themes,
        // both languages and panel states without changing the project or
        // leaking simulated installer colors into the surrounding Studio.
        for theme in [
            PreviewTheme::Light,
            PreviewTheme::Dark,
            PreviewTheme::Turkuaz,
        ] {
            for show_inspector in [true, false] {
                for english in [false, true] {
                    for page in [
                        WizardPageId::Welcome,
                        WizardPageId::License,
                        WizardPageId::Destination,
                        WizardPageId::Finished,
                    ] {
                        let mut selected = page;
                        let mut selected_english = english;
                        let mut accepted = false;
                        let mut panel_visible = show_inspector;
                        let mut preview_theme = theme;
                        let context = egui::Context::default();
                        let input = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(if show_inspector { 360.0 } else { 760.0 }, 800.0),
                            )),
                            ..Default::default()
                        };
                        let output = context.run(input, |context| {
                            egui::CentralPanel::default().show(context, |ui| {
                                let surface = ui.visuals().window_fill;
                                let primary = ui.visuals().selection.bg_fill;
                                draw_install_preview(
                                    ui,
                                    &project,
                                    &mut selected,
                                    &mut selected_english,
                                    &mut accepted,
                                    &mut panel_visible,
                                    &mut preview_theme,
                                );
                                assert_eq!(ui.visuals().window_fill, surface);
                                assert_eq!(ui.visuals().selection.bg_fill, primary);
                            });
                        });
                        assert!(!output.shapes.is_empty());
                        assert_eq!(show_inspector, panel_visible);
                        assert_eq!(selected_english, english);
                        assert_eq!(selected, page);
                        assert_eq!(preview_theme, theme);
                        assert!(!accepted);
                        assert_eq!(
                            serde_json::to_value(&project).expect("serialize after render"),
                            before
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn preview_destination_layout_reserves_browse_space() {
        assert_eq!(preview_destination_layout(400.0, 8.0), (292.0, true));
        assert_eq!(preview_destination_layout(268.0, 8.0), (160.0, true));
        assert_eq!(preview_destination_layout(267.0, 8.0), (267.0, false));
        assert_eq!(preview_destination_layout(110.0, 8.0), (110.0, false));
    }

    #[test]
    fn preview_navigation_skips_disabled_eula_and_keeps_required_finish() {
        let mut config = WizardConfig::default();
        assert_eq!(
            preview_neighbor(&config, WizardPageId::Welcome, 1),
            Some(WizardPageId::Destination)
        );
        config.page_mut(WizardPageId::License).unwrap().enabled = true;
        assert_eq!(
            preview_neighbor(&config, WizardPageId::Welcome, 1),
            Some(WizardPageId::License)
        );
        assert_eq!(preview_neighbor(&config, WizardPageId::Finished, 1), None);
    }
}
