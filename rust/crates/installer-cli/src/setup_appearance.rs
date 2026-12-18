// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/setup_appearance.rs
// Amac: Kurulum arayuzunde merkezi semantik renk ve tema cozumlemesi
// Modul - Rust Presentation
// Version: 0.1.13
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

    #[cfg(all(test, windows, feature = "setup-authoring-gui"))]
    pub fn fixed_themes() -> [Self; 3] {
        [
            Self::fixed_dark(false),
            Self::fixed_dark(true),
            Self {
                selection: Selection::Turkuaz,
                ..Self::default()
            },
        ]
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

/// @dev-id TI-APPEARANCE-CLOCK-001
/// @contract Accept only HH:MM in the local 24-hour clock.
#[cfg(any(
    test,
    all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui"))
))]
fn parse_clock_minutes(text: &str) -> Option<u16> {
    let (hour, minute) = text.split_once(':')?;
    if hour.len() != 2
        || minute.len() != 2
        || !hour.bytes().all(|byte| byte.is_ascii_digit())
        || !minute.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let hour = hour.parse::<u16>().ok()?;
    let minute = minute.parse::<u16>().ok()?;
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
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

// Based on pinned DevStandards DTCG tokens; no runtime download.
// Product-specific UAT decision: neutral light/dark chrome; reserve turquoise
// brand colors for the Turkuaz theme. Authored setup and OS colors stay separate.
const LIGHT: Palette = Palette {
    background: [250, 250, 250],
    surface: [255, 255, 255],
    surface_muted: [244, 244, 245],
    text: [24, 24, 27],
    text_muted: [82, 82, 91],
    primary: [63, 63, 70],
    on_primary: [255, 255, 255],
    accent: [82, 82, 91],
    border: [113, 113, 122],
    focus: [63, 63, 70],
    success: [22, 101, 52],
    warning: [146, 64, 14],
    error: [185, 28, 28],
    info: [29, 78, 216],
};

const DARK: Palette = Palette {
    background: [24, 24, 27],
    surface: [39, 39, 42],
    surface_muted: [63, 63, 70],
    text: [250, 250, 250],
    text_muted: [212, 212, 216],
    primary: [228, 228, 231],
    on_primary: [24, 24, 27],
    accent: [161, 161, 170],
    border: [161, 161, 170],
    focus: [228, 228, 231],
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

fn accessibility_palette(background: Rgb, text: Rgb, primary: Rgb, on_primary: Rgb) -> Palette {
    Palette {
        background,
        surface: background,
        surface_muted: background,
        text,
        text_muted: text,
        primary,
        on_primary,
        accent: primary,
        border: text,
        focus: text,
        success: text,
        warning: text,
        error: text,
        info: text,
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

/// Keep the brand fill separate from readable text on ordinary surfaces.
/// Preserve the configured foreground if the accent fails AA contrast.
#[cfg(any(
    test,
    all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui"))
))]
fn readable_text(candidate: Rgb, fallback: Rgb, surfaces: [Rgb; 3]) -> Rgb {
    if surfaces
        .iter()
        .all(|surface| contrast(candidate, *surface) >= 4.5)
    {
        candidate
    } else {
        fallback
    }
}

/// @dev-id TI-APPEARANCE-ON-PRIMARY-001
/// @contract Choose the higher-contrast opaque foreground without changing the brand.
#[cfg(any(
    test,
    all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui"))
))]
fn on_primary_text(fill: Rgb) -> Rgb {
    let black = [0, 0, 0];
    let white = [255, 255, 255];
    if contrast(black, fill) >= contrast(white, fill) {
        black
    } else {
        white
    }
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
                                .custom_parser(|text| parse_clock_minutes(text).map(f64::from)),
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

    // Read, never change, Windows accessibility settings and system colors.
    fn native_contrast_palette() -> Option<Palette> {
        use windows::Win32::{
            Graphics::Gdi::{
                COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor,
                SYS_COLOR_INDEX,
            },
            UI::{
                Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
                WindowsAndMessaging::{
                    SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
                },
            },
        };

        let size = std::mem::size_of::<HIGHCONTRASTW>() as u32;
        let mut settings = HIGHCONTRASTW {
            cbSize: size,
            ..Default::default()
        };
        // SAFETY: settings is initialized and writable for the specified size.
        unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                size,
                Some((&mut settings as *mut HIGHCONTRASTW).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
            )
        }
        .ok()?;
        if settings.dwFlags.0 & HCF_HIGHCONTRASTON.0 == 0 {
            return None;
        }
        let read = |index: SYS_COLOR_INDEX| {
            // SAFETY: only documented system color indices are passed.
            let value = unsafe { GetSysColor(index) };
            [value as u8, (value >> 8) as u8, (value >> 16) as u8]
        };
        Some(accessibility_palette(
            read(COLOR_WINDOW),
            read(COLOR_WINDOWTEXT),
            read(COLOR_HIGHLIGHT),
            read(COLOR_HIGHLIGHTTEXT),
        ))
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
        let native_contrast = native_contrast_palette();
        let dark = native_contrast.map_or(resolved == Resolved::Dark, |p| {
            luminance(p.background) < luminance(p.text)
        });
        let native = if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        if context.theme() != native {
            context.set_theme(native);
        }
        // Manual themes must also observe changes to OS contrast settings.
        context.request_repaint_after(std::time::Duration::from_secs(5));
        let mut p = resolved_palette(resolved, authored);
        if let Some(native_palette) = native_contrast {
            p = native_palette;
        }
        context.data_mut(|data| {
            data.insert_temp(egui::Id::new("setup-success-color"), color(p.success));
        });
        context.style_mut(|style| paint_visuals(&mut style.visuals, p));
    }

    fn resolved_palette(resolved: Resolved, authored: Option<&SetupThemeConfig>) -> Palette {
        let dark = resolved == Resolved::Dark;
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
                p.on_primary = on_primary_text(p.primary);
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
        p
    }

    /// @dev-id TI-APPEARANCE-STRONG-001
    /// @purpose Keep emphasized labels and pressed controls readable.
    /// @reason egui derives strong text from active widget ink, not selection ink.
    /// @contract Primary and selected controls use the separate selection pair.
    fn paint_visuals(v: &mut egui::Visuals, p: Palette) {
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
        // egui 0.34 also uses active.fg_stroke for RichText::strong() on
        // ordinary panels. Keep it readable there; explicit primary actions
        // and selected widgets already use the separate selection pair.
        widgets.active.bg_fill = color(p.surface_muted);
        widgets.active.weak_bg_fill = color(p.surface_muted);
        widgets.active.bg_stroke = egui::Stroke::new(2.0, color(p.focus));
    }

    #[cfg(feature = "setup-authoring-gui")]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum PreviewTheme {
        #[default]
        Light,
        Dark,
        Turkuaz,
    }

    #[cfg(feature = "setup-authoring-gui")]
    impl PreviewTheme {
        pub fn choose(&mut self, ui: &mut egui::Ui) {
            ui.selectable_value(self, Self::Light, "Açık");
            ui.selectable_value(self, Self::Dark, "Koyu");
            ui.selectable_value(self, Self::Turkuaz, "Turkuaz");
        }

        pub fn visuals(self, ui: &egui::Ui, authored: Option<&SetupThemeConfig>) -> egui::Visuals {
            let resolved = match self {
                Self::Light => Resolved::Light,
                Self::Dark => Resolved::Dark,
                Self::Turkuaz => Resolved::Turkuaz,
            };
            let p =
                native_contrast_palette().unwrap_or_else(|| resolved_palette(resolved, authored));
            let mut visuals = ui.visuals().clone();
            visuals.dark_mode = luminance(p.background) < luminance(p.text);
            paint_visuals(&mut visuals, p);
            visuals
        }
    }

    pub fn primary(ui: &egui::Ui) -> egui::Color32 {
        ui.visuals().selection.bg_fill
    }

    pub fn primary_text(ui: &egui::Ui) -> egui::Color32 {
        let v = ui.visuals();
        let rgb = |c: egui::Color32| [c.r(), c.g(), c.b()];
        color(readable_text(
            rgb(v.selection.bg_fill),
            rgb(v.text_color()),
            [rgb(v.panel_fill), rgb(v.window_fill), rgb(v.faint_bg_color)],
        ))
    }

    pub fn warning(ui: &egui::Ui) -> egui::Color32 {
        ui.visuals().warn_fg_color
    }

    pub fn error(ui: &egui::Ui) -> egui::Color32 {
        ui.visuals().error_fg_color
    }

    pub fn success(ui: &egui::Ui) -> egui::Color32 {
        let v = ui.visuals();
        let p = if v.dark_mode { DARK } else { LIGHT };
        let candidate = ui
            .ctx()
            .data_mut(|data| data.get_temp::<egui::Color32>(egui::Id::new("setup-success-color")))
            .unwrap_or_else(|| color(p.success));
        let rgb = |c: egui::Color32| [c.r(), c.g(), c.b()];
        // A cached Studio color may be used inside an independently themed
        // preview. Validate it against the actual local surfaces.
        color(readable_text(
            rgb(candidate),
            rgb(v.text_color()),
            [rgb(v.panel_fill), rgb(v.window_fill), rgb(v.faint_bg_color)],
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn strong_text_is_readable_and_selection_keeps_its_own_ink() {
            let native = accessibility_palette([0; 3], [255, 255, 0], [0, 255, 255], [0; 3]);
            for p in [LIGHT, DARK, TURKUAZ, native] {
                let mut style = egui::Style::default();
                paint_visuals(&mut style.visuals, p);

                // Exercise egui's actual RichText layout color resolution.
                let mut job = egui::text::LayoutJob::default();
                egui::RichText::new("Turkuaz Setup Studio")
                    .strong()
                    .append_to(
                        &mut job,
                        &style,
                        egui::FontSelection::Default,
                        egui::Align::Center,
                    );
                let ink = job.sections[0].format.color;
                assert_eq!(ink, color(p.text));
                let rgb = |c: egui::Color32| [c.r(), c.g(), c.b()];
                let v = &style.visuals;
                for surface in [v.panel_fill, v.window_fill, v.faint_bg_color] {
                    assert!(contrast(rgb(ink), rgb(surface)) >= 4.5);
                }
                let active = &v.widgets.active;
                let active_ink = rgb(active.fg_stroke.color);
                let active_fill = rgb(active.bg_fill);
                assert!(contrast(active_ink, active_fill) >= 4.5);
                let selection = &v.selection;
                assert_eq!(selection.bg_fill, color(p.primary));
                assert_eq!(selection.stroke.color, color(p.on_primary));
                assert!(contrast(rgb(selection.stroke.color), rgb(selection.bg_fill)) >= 4.5);
            }
        }
    }
}

#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub use gui::{apply, choose, error, load, primary, primary_text, success, warning};

#[cfg(all(windows, feature = "setup-authoring-gui"))]
pub use gui::PreviewTheme;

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
    fn clock_input_round_trips_every_minute_and_rejects_noncanonical_values() {
        for minute in 0..1440 {
            let text = format!("{:02}:{:02}", minute / 60, minute % 60);
            assert_eq!(parse_clock_minutes(&text), Some(minute));
        }
        for invalid in [
            "",
            "7:00",
            "07:0",
            "24:00",
            "23:60",
            "07:00:00",
            "+7:00",
            "07:+1",
            " 07:00",
            "07:00 ",
            "０７:００",
            "é:00",
            "07.00",
        ] {
            assert_eq!(parse_clock_minutes(invalid), None, "{invalid:?}");
        }
    }

    #[test]
    fn auto_theme_covers_each_minute_with_exactly_two_daily_transitions() {
        for (light_start, dark_start) in [(420, 1140), (1200, 360), (0, 1), (1439, 0)] {
            let appearance = Appearance {
                light_start,
                dark_start,
                ..Appearance::default()
            };
            let system = Appearance {
                method: Method::System,
                ..appearance
            };
            let mut transitions = Vec::new();
            for minute in 0..1440 {
                let resolved = appearance.resolve(minute, None);
                let previous = appearance.resolve((minute + 1439) % 1440, None);
                if resolved != previous {
                    transitions.push(minute);
                }
                assert_eq!(system.resolve(minute, None), resolved);
                assert_eq!(system.resolve(minute, Some(false)), Resolved::Light);
                assert_eq!(system.resolve(minute, Some(true)), Resolved::Dark);
            }
            let mut expected = [light_start, dark_start];
            expected.sort_unstable();
            assert_eq!(transitions.as_slice(), &expected);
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
    fn accessibility_palette_uses_system_colors_without_changing_preference() {
        let p = accessibility_palette([0, 0, 0], [255, 255, 0], [0, 255, 255], [0, 0, 0]);
        assert_eq!(p.surface, p.background);
        assert_eq!(p.focus, p.text);
        assert_eq!(p.warning, p.text);
        assert_eq!(p.error, p.text);
        assert_eq!(p.success, p.text);
        assert_eq!(p.primary, [0, 255, 255]);
        assert_eq!(p.on_primary, [0, 0, 0]);
        assert_eq!(Appearance::default().selection, Selection::Auto);
    }

    #[test]
    fn primary_text_is_readable_on_standard_surfaces_and_respects_native_fallback() {
        for theme in [Resolved::Light, Resolved::Dark, Resolved::Turkuaz] {
            let p = palette(theme);
            let surfaces = [p.background, p.surface, p.surface_muted];
            let text = readable_text(p.primary, p.text, surfaces);
            for surface in surfaces {
                assert!(contrast(text, surface) >= 4.5);
            }
        }
        let p = accessibility_palette([0, 0, 0], [255, 255, 0], [0, 0, 100], [255, 255, 255]);
        assert_eq!(
            readable_text(
                p.primary,
                p.text,
                [p.background, p.surface, p.surface_muted]
            ),
            p.text
        );
        assert_eq!(p.primary, [0, 0, 100]);
    }

    #[test]
    fn authored_primary_foreground_selects_maximum_contrast() {
        for r in [0, 32, 64, 96, 128, 160, 192, 224, 255] {
            for g in [0, 32, 64, 96, 128, 160, 192, 224, 255] {
                for b in [0, 32, 64, 96, 128, 160, 192, 224, 255] {
                    let fill = [r, g, b];
                    let foreground = on_primary_text(fill);
                    assert!(contrast(foreground, fill) >= 4.5, "{fill:?}");
                    assert!(contrast(foreground, fill) >= contrast([0, 0, 0], fill));
                    assert!(contrast(foreground, fill) >= contrast([255, 255, 255], fill));
                }
            }
        }
        for gray in 0..=255 {
            assert!(contrast(on_primary_text([gray; 3]), [gray; 3]) >= 4.5);
        }
    }

    #[test]
    fn cached_status_colors_are_checked_against_local_surfaces() {
        for (outer, inner) in [(LIGHT, DARK), (DARK, LIGHT), (DARK, TURKUAZ)] {
            let surfaces = [inner.background, inner.surface, inner.surface_muted];
            let chosen = readable_text(outer.success, inner.text, surfaces);
            for surface in surfaces {
                assert!(contrast(chosen, surface) >= 4.5);
            }
        }
    }

    #[test]
    fn default_light_and_dark_chrome_are_neutral_and_turkuaz_stays_distinct() {
        for p in [LIGHT, DARK] {
            for rgb in [
                p.background,
                p.surface,
                p.surface_muted,
                p.text,
                p.text_muted,
                p.primary,
                p.on_primary,
                p.accent,
                p.border,
                p.focus,
            ] {
                let min = rgb.into_iter().min().unwrap();
                let max = rgb.into_iter().max().unwrap();
                assert!(max - min <= 10, "{rgb:?}");
            }
        }
        assert_eq!(TURKUAZ.primary, [15, 118, 110]);
        assert_eq!(TURKUAZ.accent, [13, 148, 136]);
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
