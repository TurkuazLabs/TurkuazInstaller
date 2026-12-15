// Dosya Yolu: REPO_ROOT/rust/crates/installer-cli/src/setup_window_layout.rs
// Amac: Standart kurulum penceresini gorev cubugu disinda ortalamak
// Modul - Rust Windows Adapter
// Version: 0.1.7
// Aciklama: Ortak compact wizard olculeri, stil ve monitor calisma alani
// Bagimli Oldugu Katman: Presentation | Tool

// Logical points, not physical pixels. Keep native DPI scaling enabled.
// Spacing derives from DevStandards v3.6.0 design/tokens/common.json.
pub const DEFAULT_INNER_SIZE: [f32; 2] = [740.0, 560.0];
#[cfg(all(windows, feature = "setup-gui"))]
pub const MIN_SIGNED_INNER_SIZE: [f32; 2] = [560.0, 420.0];
#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub const GAP_XS: f32 = 4.0;
#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub const GAP_SM: f32 = 8.0;
#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub const ACTION_HEIGHT: f32 = 32.0;

/// Shared compact appearance: preserve existing theme palette and font family.
/// The native setup stays resizable and body content scrolls independently.
#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub fn configure_compact_style(context: &eframe::egui::Context) {
    use eframe::egui;

    context.all_styles_mut(|style| {
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(13.0));
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
        style
            .text_styles
            .insert(egui::TextStyle::Heading, egui::FontId::proportional(22.0));
        style.spacing.item_spacing = egui::vec2(GAP_SM, GAP_XS);
        style.spacing.button_padding = egui::vec2(12.0, GAP_XS);
        style.spacing.interact_size = egui::vec2(40.0, ACTION_HEIGHT);
        style.spacing.window_margin = egui::Margin::same(12);
        let radius = egui::CornerRadius::same(8);
        style.visuals.window_corner_radius = egui::CornerRadius::same(12);
        style.visuals.menu_corner_radius = radius;
        style.visuals.widgets.noninteractive.corner_radius = radius;
        style.visuals.widgets.inactive.corner_radius = radius;
        style.visuals.widgets.hovered.corner_radius = radius;
        style.visuals.widgets.active.corner_radius = radius;
        style.visuals.widgets.open.corner_radius = radius;
    });
}

/// Shared theme-aware package glyph, drawn with vector strokes at native DPI.
/// Decorative only: package identity is always provided as adjacent text.
#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub fn package_mark(ui: &mut eframe::egui::Ui) {
    use eframe::egui;

    let (rect, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
    let fill = ui.visuals().selection.bg_fill;
    let ink = ui.visuals().selection.stroke.color;
    ui.painter()
        .rect_filled(rect, egui::CornerRadius::same(8), fill);
    let center = rect.center();
    let point = |x, y| center + egui::vec2(x, y);
    let stroke = egui::Stroke::new(1.8, ink);
    ui.painter().add(egui::Shape::closed_line(
        vec![
            point(0.0, -9.0),
            point(11.0, -3.0),
            point(0.0, 3.0),
            point(-11.0, -3.0),
        ],
        stroke,
    ));
    ui.painter().add(egui::Shape::line(
        vec![point(-11.0, 3.0), point(0.0, 9.0), point(11.0, 3.0)],
        stroke,
    ));
}

/// Use the active semantic primary/on-primary pair, including native
/// Windows high contrast. Keep the native button's focus and click semantics.
#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub fn primary_action<'a>(
    ui: &eframe::egui::Ui,
    label: &'a str,
    width: f32,
) -> eframe::egui::Button<'a> {
    use eframe::egui;

    let selection = &ui.visuals().selection;
    egui::Button::new(
        egui::RichText::new(label)
            .strong()
            .color(selection.stroke.color),
    )
    .fill(selection.bg_fill)
    .min_size(egui::vec2(width, ACTION_HEIGHT))
}

/// Display actual wizard navigation, never an estimated installation percent.
/// The accessible text is separate and supplied by the localized caller.
#[cfg(all(windows, any(feature = "setup-gui", feature = "setup-authoring-gui")))]
pub fn step_track(
    ui: &mut eframe::egui::Ui,
    current: usize,
    total: usize,
    accent: eframe::egui::Color32,
) {
    use eframe::egui;

    if total == 0 || current == 0 || current > total {
        return;
    }
    // A compact numbered track represents actual wizard pages. The caller
    // supplies a textual step counter as well, so color is not the only cue.
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::hover());
    let spacing = rect.width() / total as f32;
    if spacing < 24.0 {
        return;
    }
    let center = |index: usize| {
        egui::pos2(
            rect.left() + (index as f32 + 0.5) * spacing,
            rect.center().y,
        )
    };
    let border = ui.visuals().widgets.inactive.bg_stroke.color;
    let on_primary = ui.visuals().selection.stroke.color;
    for index in 1..total {
        let stroke = if index < current { accent } else { border };
        ui.painter().line_segment(
            [center(index - 1), center(index)],
            egui::Stroke::new(2.0, stroke),
        );
    }
    for index in 0..total {
        let active = index + 1 == current;
        let completed = index + 1 < current;
        let filled = active || completed;
        let fill = if filled {
            accent
        } else {
            ui.visuals().window_fill
        };
        ui.painter().circle(
            center(index),
            10.0,
            fill,
            egui::Stroke::new(
                if active { 2.0 } else { 1.0 },
                if filled { accent } else { border },
            ),
        );
        ui.painter().text(
            center(index),
            egui::Align2::CENTER_CENTER,
            if completed {
                "✓".to_owned()
            } else {
                (index + 1).to_string()
            },
            egui::FontId::proportional(12.0),
            if filled {
                on_primary
            } else {
                ui.visuals().text_color()
            },
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Placement {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

fn centered_placement(work: [i32; 4], outer_size: [i32; 2]) -> Option<Placement> {
    let [left, top, right, bottom] = work;
    let width = right.checked_sub(left)?;
    let height = bottom.checked_sub(top)?;
    if width <= 0 || height <= 0 || outer_size.iter().any(|size| *size <= 0) {
        return None;
    }
    let window_width = outer_size[0].min(width);
    let window_height = outer_size[1].min(height);
    Some(Placement {
        x: left + (width - window_width) / 2,
        y: top + (height - window_height) / 2,
        width: window_width,
        height: window_height,
    })
}

/// @dev-id TI-WINDOW-001
/// @purpose Center the complete setup window inside the monitor work area once.
/// @reason Monitor dimensions alone ignore taskbars, nonzero origins and borders.
/// @contract Use physical Win32 coordinates throughout, preserving DPI scaling;
/// never re-center during navigation or after the user moves/resizes the window.
#[cfg(all(windows, feature = "setup-authoring-gui"))]
pub fn center_on_work_area(
    creation: &eframe::CreationContext<'_>,
) -> Result<(), Box<dyn std::error::Error>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::{HWND, RECT},
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        UI::WindowsAndMessaging::{GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos},
    };

    let RawWindowHandle::Win32(handle) = creation.window_handle()?.as_raw() else {
        return Err("TI-GUI-001: Win32 window handle unavailable".into());
    };
    let hwnd = HWND(handle.hwnd.get() as *mut _);
    let mut monitor_info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut outer = RECT::default();
    // SAFETY: eframe owns the live HWND throughout this creation callback.
    // All output pointers refer to initialized, correctly sized stack structs.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut monitor_info).ok()?;
        GetWindowRect(hwnd, &mut outer)?;
    }
    let work = monitor_info.rcWork;
    let placement = centered_placement(
        [work.left, work.top, work.right, work.bottom],
        [outer.right - outer.left, outer.bottom - outer.top],
    )
    .ok_or("TI-GUI-001: invalid monitor work area or window dimensions")?;
    // SAFETY: Only this app's live window is moved/resized; z-order and
    // activation are preserved. No borrowed pointer outlives the call.
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            placement.x,
            placement.y,
            placement.width,
            placement.height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centers_outer_frame_above_taskbar() {
        let outer = [
            DEFAULT_INNER_SIZE[0] as i32 + 16,
            DEFAULT_INNER_SIZE[1] as i32 + 39,
        ];
        assert_eq!(
            centered_placement([0, 0, 1920, 1040], outer),
            Some(Placement {
                x: 582,
                y: 220,
                width: 756,
                height: 599
            })
        );
    }

    #[test]
    fn default_wizard_fits_1366_by_768_at_125_percent() {
        let outer = [
            ((DEFAULT_INNER_SIZE[0] + 16.0) * 1.25) as i32,
            ((DEFAULT_INNER_SIZE[1] + 39.0) * 1.25) as i32,
        ];
        let placement = centered_placement([0, 0, 1366, 728], outer).unwrap();
        assert_eq!(placement.width, outer[0]);
        // Height must clamp to the available work area, not hide the footer.
        assert_eq!(placement.height, 728);
    }

    #[test]
    fn fits_scaled_window_on_small_and_offset_monitors() {
        for work in [
            [0, 0, 1366, 728],
            [-1280, 40, 0, 1024],
            [1920, -900, 3520, 0],
        ] {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                let outer = [
                    ((DEFAULT_INNER_SIZE[0] + 16.0) * scale) as i32,
                    ((DEFAULT_INNER_SIZE[1] + 39.0) * scale) as i32,
                ];
                let p = centered_placement(work, outer).unwrap();
                assert!(p.x >= work[0] && p.y >= work[1]);
                assert!(p.x + p.width <= work[2] && p.y + p.height <= work[3]);
                assert!(((p.x - work[0]) - (work[2] - p.x - p.width)).abs() <= 1);
                assert!(((p.y - work[1]) - (work[3] - p.y - p.height)).abs() <= 1);
            }
        }
    }

    #[test]
    fn studio_sized_outer_frame_is_clamped_on_small_and_secondary_monitors() {
        for work in [
            [0, 0, 1366, 728],
            [0, 0, 1920, 1040],
            [-1280, 40, 0, 1024],
            [1920, -900, 3520, 0],
        ] {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                // Representative Studio frame including non-client decorations.
                let outer = [(1456.0 * scale) as i32, (859.0 * scale) as i32];
                let placement = centered_placement(work, outer).unwrap();
                assert_eq!(placement.width, outer[0].min(work[2] - work[0]));
                assert_eq!(placement.height, outer[1].min(work[3] - work[1]));
                assert!(placement.x >= work[0] && placement.y >= work[1]);
                assert!(placement.x + placement.width <= work[2]);
                assert!(placement.y + placement.height <= work[3]);
            }
        }
    }

    #[test]
    fn rejects_invalid_geometry() {
        assert!(centered_placement([0, 0, 0, 0], [900, 700]).is_none());
        assert!(centered_placement([0, 0, 1920, 1040], [0, 700]).is_none());
        assert!(centered_placement([i32::MIN, 0, i32::MAX, 1040], [900, 700]).is_none());
    }
}
