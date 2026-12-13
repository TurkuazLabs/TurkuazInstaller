// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/setup_appearance.rs
// Amac: Kurulum arayuzunde merkezi semantik renk ve tema cozumlemesi
// Modul - Rust Presentation
// Version: 0.1.0
// Aciklama: DevStandards v3.6.0 95f9ea8361a83fe71d93b470db725437115c9476
// Bagimli Oldugu Katman: View | Config

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    AutoTime,
    AutoSystem,
    Light,
    Dark,
    Turkuaz,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resolved {
    Light,
    Dark,
    Turkuaz,
}

impl Appearance {
    fn resolve(self, minute: u16, system_dark: Option<bool>) -> Resolved {
        let time = if (420..1140).contains(&minute) {
            Resolved::Light
        } else {
            Resolved::Dark
        };
        match self {
            Self::AutoTime => time,
            Self::AutoSystem => match system_dark {
                Some(true) => Resolved::Dark,
                Some(false) => Resolved::Light,
                None => time,
            },
            Self::Light => Resolved::Light,
            Self::Dark => Resolved::Dark,
            Self::Turkuaz => Resolved::Turkuaz,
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

    pub fn choose(ui: &mut egui::Ui, appearance: &mut Appearance, english: bool) {
        let label = |item| match (item, english) {
            (Appearance::AutoTime, false) => "Otomatik (Varsayılan)",
            (Appearance::AutoTime, true) => "Automatic (Default)",
            (Appearance::AutoSystem, false) => "Otomatik (Sistem)",
            (Appearance::AutoSystem, true) => "Automatic (System)",
            (Appearance::Light, false) => "Açık",
            (Appearance::Light, true) => "Light",
            (Appearance::Dark, false) => "Koyu",
            (Appearance::Dark, true) => "Dark",
            (Appearance::Turkuaz, false) => "Turkuaz",
            (Appearance::Turkuaz, true) => "Turquoise",
        };
        egui::ComboBox::from_id_salt("installer-appearance")
            .selected_text(label(*appearance))
            .show_ui(ui, |ui| {
                for item in [
                    Appearance::AutoTime,
                    Appearance::AutoSystem,
                    Appearance::Light,
                    Appearance::Dark,
                    Appearance::Turkuaz,
                ] {
                    ui.selectable_value(appearance, item, label(item));
                }
            });
        if *appearance == Appearance::AutoSystem && ui.ctx().system_theme().is_none() {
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
            context.system_theme().map(|theme| theme == egui::Theme::Dark),
        );
        let dark = resolved == Resolved::Dark;
        let native = if dark { egui::Theme::Dark } else { egui::Theme::Light };
        if context.theme() != native {
            context.set_theme(native);
        }
        if matches!(appearance, Appearance::AutoTime | Appearance::AutoSystem) {
            context.request_repaint_after(std::time::Duration::from_secs(15));
        }
        let mut p = palette(resolved);
        // Preserve explicit embedded brand colors in their existing light/dark
        // modes. Turkuaz is the explicit standard corporate theme.
        if let Some(theme) = authored {
            let custom = theme.palette(dark);
            if resolved != Resolved::Turkuaz
                && custom != SetupThemeConfig::default().palette(dark)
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
        if contrast(p.success, rgb(background)) >= 4.5
            && contrast(p.success, rgb(surface)) >= 4.5
        {
            candidate
        } else {
            ui.visuals().text_color()
        }
    }
}

#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub use gui::{apply, choose, error, primary, success, warning};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_boundaries_and_manual_choices() {
        for (minute, expected) in [
            (0, Resolved::Dark),
            (419, Resolved::Dark),
            (420, Resolved::Light),
            (1139, Resolved::Light),
            (1140, Resolved::Dark),
            (1439, Resolved::Dark),
        ] {
            assert_eq!(Appearance::AutoTime.resolve(minute, None), expected);
            assert_eq!(Appearance::AutoSystem.resolve(minute, None), expected);
            assert_eq!(Appearance::Light.resolve(minute, Some(true)), Resolved::Light);
            assert_eq!(Appearance::Dark.resolve(minute, Some(false)), Resolved::Dark);
            assert_eq!(Appearance::Turkuaz.resolve(minute, None), Resolved::Turkuaz);
        }
        assert_eq!(Appearance::AutoSystem.resolve(0, Some(false)), Resolved::Light);
        assert_eq!(Appearance::AutoSystem.resolve(720, Some(true)), Resolved::Dark);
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
