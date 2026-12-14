// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/setup_appearance.rs
// Amac: Kurulum arayuzunde merkezi semantik renk ve tema cozumlemesi
// Modul - Rust Presentation
// Version: 0.1.2
// Aciklama: DevStandards v3.6.0 95f9ea8361a83fe71d93b470db725437115c9476
// Bagimli Oldugu Katman: View | Config

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Selection {
    #[default]
    Auto,
    Light,
    Dark,
    Turkuaz,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Method {
    #[default]
    Time,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Appearance {
    selection: Selection,
    method: Method,
    light_start: u16,
    dark_start: u16,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            selection: Selection::Auto,
            method: Method::Time,
            light_start: 420,
            dark_start: 1140,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resolved {
    Light,
    Dark,
    Turkuaz,
}

impl Appearance {
    fn valid(self) -> bool {
        self.light_start < 1440 && self.dark_start < 1440 && self.light_start != self.dark_start
    }

    fn decode(bytes: &[u8]) -> Self {
        serde_json::from_slice::<Self>(bytes)
            .ok()
            .filter(|p| p.valid())
            .unwrap_or_default()
    }

    #[cfg(all(test, windows, feature = "setup-authoring-gui"))]
    pub fn fixed_dark(dark: bool) -> Self {
        Self {
            selection: if dark {
                Selection::Dark
            } else {
                Selection::Light
            },
            ..Self::default()
        }
    }

    fn resolve(self, minute: u16, system_dark: Option<bool>) -> Resolved {
        let light = if self.light_start < self.dark_start {
            (self.light_start..self.dark_start).contains(&minute)
        } else {
            minute >= self.light_start || minute < self.dark_start
        };
        let time = if light {
            Resolved::Light
        } else {
            Resolved::Dark
        };
        match (self.selection, self.method) {
            (Selection::Auto, Method::System) => match system_dark {
                Some(true) => Resolved::Dark,
                Some(false) => Resolved::Light,
                None => time,
            },
            (Selection::Auto, Method::Time) => time,
            (Selection::Light, _) => Resolved::Light,
            (Selection::Dark, _) => Resolved::Dark,
            (Selection::Turkuaz, _) => Resolved::Turkuaz,
        }
    }
}

type Rgb = [u8; 3];

#[derive(Clone, Copy)]
struct Palette {
    background: Rgb,
    surface: Rgb,
    surface_muted: Rgb,
    text: Rgb,
    text_muted: Rgb,
    primary: Rgb,
    on_primary: Rgb,
    accent: Rgb,
    border: Rgb,
    focus: Rgb,
    success: Rgb,
    warning: Rgb,
    error: Rgb,
    info: Rgb,
}

// Generated from the pinned three DTCG token documents; no runtime download.
const LIGHT: Palette = Palette {
    background: [248, 250, 252],
    surface: [255, 255, 255],
    surface_muted: [241, 245, 249],
    text: [15, 23, 42],
    text_muted: [71, 85, 105],
    primary: [15, 118, 110],
    on_primary: [255, 255, 255],
    accent: [13, 148, 136],
    border: [100, 116, 139],
    focus: [17, 94, 89],
    success: [22, 101, 52],
    warning: [146, 64, 14],
    error: [185, 28, 28],
    info: [29, 78, 216],
};

const DARK: Palette = Palette {
    background: [15, 23, 42],
    surface: [30, 41, 59],
    surface_muted: [51, 65, 85],
    text: [248, 250, 252],
    text_muted: [203, 213, 225],
    primary: [94, 234, 212],
    on_primary: [4, 47, 46],
    accent: [45, 212, 191],
    border: [148, 163, 184],
    focus: [94, 234, 212],
    success: [134, 239, 172],
    warning: [253, 230, 138],
    error: [252, 165, 165],
    info: [147, 197, 253],
};

const TURKUAZ: Palette = Palette {
    background: [233, 251, 249],
    surface: [255, 255, 255],
    surface_muted: [204, 251, 241],
    text: [17, 94, 89],
    text_muted: [71, 85, 105],
    primary: [15, 118, 110],
    on_primary: [255, 255, 255],
    accent: [13, 148, 136],
    border: [15, 118, 110],
    focus: [17, 94, 89],
    success: [22, 101, 52],
    warning: [146, 64, 14],
    error: [185, 28, 28],
    info: [29, 78, 216],
};

fn palette(theme: Resolved) -> Palette {
    match theme {
        Resolved::Light => LIGHT,
        Resolved::Dark => DARK,
        Resolved::Turkuaz => TURKUAZ,
    }
}

fn luminance(color: Rgb) -> f64 {
    let linear = |channel: u8| {
        let value = f64::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
mod gui {
    use super::*;
    use eframe::egui;
    use turkuaz_installer_package_engine::SetupThemeConfig;

    fn color(rgb: Rgb) -> egui::Color32 {
        egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2])
    }

    fn local_minute() -> u16 {
        // SAFETY: Win32 returns the current local SYSTEMTIME by value.
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        now.wHour * 60 + now.wMinute
    }

    // Separate HKCU value: never write package registration, install state,
    // machine policy or files. One bounded value prevents partial settings.
    mod preference_store {
        use super::*;
        use windows::{
            Win32::{
                Foundation::ERROR_SUCCESS,
                System::Registry::{
                    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_BINARY,
                    REG_OPTION_NON_VOLATILE, RegCloseKey, RegCreateKeyExW, RegOpenKeyExW,
                    RegQueryValueExW, RegSetValueExW,
                },
            },
            core::PCWSTR,
        };

        const KEY: &str = "Software\\TurkuazLabs\\TurkuazInstaller\\Appearance";
        const VALUE: &str = "PreferencesV1";
        const MAX_BYTES: usize = 512;

        struct Key(HKEY);
        impl Drop for Key {
            fn drop(&mut self) {
                let _ = unsafe { RegCloseKey(self.0) };
            }
        }

        fn wide(text: &str) -> Vec<u16> {
            text.encode_utf16().chain(std::iter::once(0)).collect()
        }

        pub(super) fn load() -> Appearance {
            let path = wide(KEY);
            let name = wide(VALUE);
            let mut handle = HKEY::default();
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(path.as_ptr()),
                    None,
                    KEY_QUERY_VALUE,
                    &mut handle,
                )
            };
            if status != ERROR_SUCCESS {
                return Appearance::default();
            }
            let key = Key(handle);
            let mut bytes = [0_u8; MAX_BYTES];
            let mut length = MAX_BYTES as u32;
            let mut kind = REG_BINARY;
            let status = unsafe {
                RegQueryValueExW(
                    key.0,
                    PCWSTR(name.as_ptr()),
                    None,
                    Some(&mut kind),
                    Some(bytes.as_mut_ptr()),
                    Some(&mut length),
                )
            };
            if status != ERROR_SUCCESS || kind != REG_BINARY || length as usize > MAX_BYTES {
                return Appearance::default();
            }
            Appearance::decode(&bytes[..length as usize])
        }

        pub(super) fn save(value: Appearance) -> bool {
            if !value.valid() {
                return false;
            }
            let Ok(bytes) = serde_json::to_vec(&value) else {
                return false;
            };
            if bytes.len() > MAX_BYTES {
                return false;
            }
            let path = wide(KEY);
            let name = wide(VALUE);
            let mut handle = HKEY::default();
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(path.as_ptr()),
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    None,
                    &mut handle,
                    None,
                )
            };
            if status != ERROR_SUCCESS {
                return false;
            }
            let key = Key(handle);
            let status = unsafe {
                RegSetValueExW(key.0, PCWSTR(name.as_ptr()), None, REG_BINARY, Some(&bytes))
            };
            status == ERROR_SUCCESS
        }
    }

    pub fn load() -> Appearance {
        preference_store::load()
    }

    pub fn choose(ui: &mut egui::Ui, appearance: &mut Appearance, english: bool) {
        let label = |item| match (item, english) {
            (Selection::Auto, false) => "Otomatik (Varsayılan)",
            (Selection::Auto, true) => "Automatic (Default)",
            (Selection::Light, false) => "Açık",
            (Selection::Light, true) => "Light",
            (Selection::Dark, false) => "Koyu",
            (Selection::Dark, true) => "Dark",
            (Selection::Turkuaz, false) => "Turkuaz",
            (Selection::Turkuaz, true) => "Turquoise",
        };
        let mut next = *appearance;
        egui::ComboBox::from_id_salt("installer-appearance")
            .selected_text(label(next.selection))
            .show_ui(ui, |ui| {
                for item in [
                    Selection::Auto,
                    Selection::Light,
                    Selection::Dark,
                    Selection::Turkuaz,
                ] {
                    ui.selectable_value(&mut next.selection, item, label(item));
                }
            });
        ui.menu_button(
            if english {
                "Theme settings"
            } else {
                "Tema ayarları"
            },
            |ui| {
                ui.label(if english {
                    "Automatic method"
                } else {
                    "Otomatik yöntem"
                });
                ui.selectable_value(
                    &mut next.method,
                    Method::Time,
                    if english { "Time" } else { "Saat" },
                );
                if ui.ctx().system_theme().is_some() || next.method == Method::System {
                    ui.selectable_value(
                        &mut next.method,
                        Method::System,
                        if english { "System" } else { "Sistem" },
                    );
                }
                for (title, minute) in [
                    (
                        if english {
                            "Light starts"
                        } else {
                            "Açık tema başlangıcı"
                        },
                        &mut next.light_start,
                    ),
                    (
                        if english {
                            "Dark starts"
                        } else {
                            "Koyu tema başlangıcı"
                        },
                        &mut next.dark_start,
                    ),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(title);
                        ui.add(
                            egui::DragValue::new(minute)
                                .range(0..=1439)
                                .custom_formatter(|value, _| {
                                    let value = value as u16;
                                    format!("{:02}:{:02}", value / 60, value % 60)
                                })
                                .custom_parser(|text| {
                                    let (hour, minute) = text.split_once(':')?;
                                    if hour.len() != 2 || minute.len() != 2 {
                                        return None;
                                    }
                                    let hour = hour.parse::<u16>().ok()?;
                                    let minute = minute.parse::<u16>().ok()?;
                                    (hour < 24 && minute < 60)
                                        .then(|| f64::from(hour * 60 + minute))
                                }),
                        );
                    });
                }
                if !next.valid() {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        if english {
                            "Transition times must differ."
                        } else {
                            "Geçiş saatleri farklı olmalıdır."
                        },
                    );
                }
                if ui
                    .button(if english {
                        "Reset appearance"
                    } else {
                        "Görünümü sıfırla"
                    })
                    .clicked()
                {
                    next = Appearance::default();
                }
            },
        );
        let failure_id = ui.id().with("appearance-save-failed");
        if next != *appearance && next.valid() {
            if preference_store::save(next) {
                *appearance = next;
                ui.data_mut(|data| data.insert_temp(failure_id, false));
                ui.ctx().request_repaint();
            } else {
                ui.data_mut(|data| data.insert_temp(failure_id, true));
            }
        }
        if ui
            .data_mut(|data| data.get_temp::<bool>(failure_id))
            .unwrap_or(false)
        {
            ui.small(if english {
                "Appearance could not be saved; previous settings retained."
            } else {
                "Görünüm kaydedilemedi; önceki ayarlar korundu."
            });
        }
        if appearance.selection == Selection::Auto
            && appearance.method == Method::System
            && ui.ctx().system_theme().is_none()
        {
            ui.small(if english {
                "System appearance unavailable; using local time."
            } else {
                "Sistem teması alınamadı; yerel saat kullanılıyor."
            });
        }
    }

    pub fn apply(
        context: &egui::Context,
        appearance: Appearance,
        authored: Option<&SetupThemeConfig>,
    ) {
        let resolved = appearance.resolve(
            local_minute(),
            context
                .system_theme()
                .map(|theme| theme == egui::Theme::Dark),
        );
        let dark = resolved == Resolved::Dark;
        let native = if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        if context.theme() != native {
            context.set_theme(native);
        }
        if appearance.selection == Selection::Auto {
            context.request_repaint_after(std::time::Duration::from_secs(15));
        }
        let mut p = palette(resolved);
        // Preserve explicit embedded brand colors in their existing light/dark
        // modes. Turkuaz is the explicit standard corporate theme.
        if let Some(theme) = authored {
            let custom = theme.palette(dark);
            if resolved != Resolved::Turkuaz && custom != SetupThemeConfig::default().palette(dark)
            {
                p.background = custom.background;
                p.surface = custom.surface;
                p.surface_muted = custom.surface;
                p.text = custom.text;
                p.primary = custom.accent;
                p.accent = custom.accent;
                p.on_primary = if luminance(p.primary) > 0.179 {
                    [0, 0, 0]
                } else {
                    [255, 255, 255]
                };
                for role in [
                    &mut p.text_muted,
                    &mut p.success,
                    &mut p.warning,
                    &mut p.error,
                    &mut p.info,
                ] {
                    if contrast(*role, p.background) < 4.5 || contrast(*role, p.surface) < 4.5 {
                        *role = p.text;
                    }
                }
                p.border = p.text;
                p.focus = p.text;
            }
        }
        context.style_mut(|style| {
            let v = &mut style.visuals;
            v.override_text_color = None;
            v.panel_fill = color(p.background);
            v.window_fill = color(p.surface);
            v.faint_bg_color = color(p.surface_muted);
            v.extreme_bg_color = color(p.surface);
            v.code_bg_color = color(p.surface_muted);
            v.hyperlink_color = color(p.info);
            v.warn_fg_color = color(p.warning);
            v.error_fg_color = color(p.error);
            v.selection.bg_fill = color(p.primary);
            v.selection.stroke = egui::Stroke::new(2.0, color(p.on_primary));
            v.window_stroke = egui::Stroke::new(1.0, color(p.border));
            let widgets = &mut v.widgets;
            for widget in [
                &mut widgets.noninteractive,
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
                &mut widgets.open,
            ] {
                widget.bg_fill = color(p.surface);
                widget.weak_bg_fill = color(p.surface);
                widget.fg_stroke.color = color(p.text);
                widget.bg_stroke = egui::Stroke::new(1.0, color(p.border));
            }
            widgets.hovered.bg_fill = color(p.surface_muted);
            widgets.hovered.weak_bg_fill = color(p.surface_muted);
            widgets.hovered.bg_stroke = egui::Stroke::new(1.0, color(p.focus));
            widgets.active.bg_fill = color(p.primary);
            widgets.active.weak_bg_fill = color(p.primary);
            widgets.active.fg_stroke.color = color(p.on_primary);
            widgets.active.bg_stroke = egui::Stroke::new(2.0, color(p.focus));
        });
    }

    pub fn primary(ui: &egui::Ui) -> egui::Color32 {
        ui.visuals().selection.bg_fill
    }

    pub fn warning(ui: &egui::Ui) -> egui::Color32 {
        ui.visuals().warn_fg_color
    }

    pub fn error(ui: &egui::Ui) -> egui::Color32 {
        ui.visuals().error_fg_color
    }

    pub fn success(ui: &egui::Ui) -> egui::Color32 {
        let p = if ui.visuals().dark_mode { DARK } else { LIGHT };
        let candidate = color(p.success);
        let background = ui.visuals().panel_fill;
        let surface = ui.visuals().window_fill;
        let rgb = |c: egui::Color32| [c.r(), c.g(), c.b()];
        if contrast(p.success, rgb(background)) >= 4.5 && contrast(p.success, rgb(surface)) >= 4.5 {
            candidate
        } else {
            ui.visuals().text_color()
        }
    }
}

#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub use gui::{apply, choose, error, load, primary, success, warning};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_boundaries_and_manual_choices() {
        let time = Appearance::default();
        let system = Appearance {
            method: Method::System,
            ..time
        };
        for (minute, expected) in [
            (0, Resolved::Dark),
            (419, Resolved::Dark),
            (420, Resolved::Light),
            (1139, Resolved::Light),
            (1140, Resolved::Dark),
            (1439, Resolved::Dark),
        ] {
            assert_eq!(time.resolve(minute, None), expected);
            assert_eq!(system.resolve(minute, None), expected);
            for (selection, theme) in [
                (Selection::Light, Resolved::Light),
                (Selection::Dark, Resolved::Dark),
                (Selection::Turkuaz, Resolved::Turkuaz),
            ] {
                let manual = Appearance {
                    selection,
                    ..system
                };
                assert_eq!(manual.resolve(minute, Some(true)), theme);
                assert_eq!(manual.resolve(minute, Some(false)), theme);
            }
        }
        assert_eq!(system.resolve(0, Some(false)), Resolved::Light);
        assert_eq!(system.resolve(720, Some(true)), Resolved::Dark);
    }

    #[test]
    fn custom_schedule_and_midnight_wrap() {
        let custom = Appearance {
            light_start: 495,
            dark_start: 1245,
            ..Appearance::default()
        };
        assert_eq!(custom.resolve(494, None), Resolved::Dark);
        assert_eq!(custom.resolve(495, None), Resolved::Light);
        assert_eq!(custom.resolve(1245, None), Resolved::Dark);
        let wrap = Appearance {
            light_start: 1200,
            dark_start: 360,
            ..custom
        };
        for (minute, expected) in [
            (1199, Resolved::Dark),
            (1200, Resolved::Light),
            (0, Resolved::Light),
            (360, Resolved::Dark),
        ] {
            assert_eq!(wrap.resolve(minute, None), expected);
        }
    }

    #[test]
    fn preferences_round_trip_and_corrupt_values_fall_back() {
        let custom = Appearance {
            selection: Selection::Turkuaz,
            method: Method::System,
            light_start: 495,
            dark_start: 1245,
        };
        assert_eq!(
            Appearance::decode(&serde_json::to_vec(&custom).unwrap()),
            custom
        );
        for bytes in [
            b"broken".as_slice(),
            br#"{"selection":"auto","method":"time","light_start":420,"dark_start":420}"#,
            br#"{"selection":"auto","method":"time","light_start":1440,"dark_start":1140}"#,
            br#"{"selection":"default","method":"time","light_start":420,"dark_start":1140}"#,
        ] {
            assert_eq!(Appearance::decode(bytes), Appearance::default());
        }
    }

    #[test]
    fn central_opaque_text_pairs_meet_minimum_contrast() {
        for theme in [Resolved::Light, Resolved::Dark, Resolved::Turkuaz] {
            let p = palette(theme);
            for surface in [p.background, p.surface, p.surface_muted] {
                assert!(contrast(p.text, surface) >= 4.5);
                assert!(contrast(p.text_muted, surface) >= 4.5);
            }
            for role in [p.success, p.warning, p.error, p.info] {
                assert!(contrast(role, p.background) >= 4.5);
                assert!(contrast(role, p.surface) >= 4.5);
            }
            assert!(contrast(p.on_primary, p.primary) >= 4.5);
            assert!(contrast(p.border, p.background) >= 3.0);
            assert!(contrast(p.focus, p.surface) >= 3.0);
            assert_ne!(p.accent, p.background);
        }
    }
}
