//! Appearance settings (the Settings window): UI theme and scale, terminal font and size. Colors
//! are in `term::palette`.

use std::ops::RangeInclusive;
use std::sync::{Arc, OnceLock};

use egui::{FontData, FontDefinitions, FontFamily};
use hub_core::config::{ThemePref, UiConfig};

pub const DEFAULT_FONT_SIZE: f32 = 14.0;
pub const FONT_SIZE_RANGE: RangeInclusive<f32> = 8.0..=36.0;
pub const UI_SCALE_RANGE: RangeInclusive<f32> = 0.75..=2.0;
/// The name the terminal font gets when loaded into egui.
const TERMINAL_FONT_KEY: &str = "serial-hub-terminal";

pub fn font_size(ui: &UiConfig) -> f32 {
    ui.font_size
        .unwrap_or(DEFAULT_FONT_SIZE)
        .clamp(*FONT_SIZE_RANGE.start(), *FONT_SIZE_RANGE.end())
}

pub fn ui_scale(ui: &UiConfig) -> f32 {
    ui.ui_scale.unwrap_or(1.0).clamp(*UI_SCALE_RANGE.start(), *UI_SCALE_RANGE.end())
}

/// Applies the theme and UI scale.
pub fn apply_global(ctx: &egui::Context, ui: &UiConfig) {
    ctx.set_theme(match ui.theme.unwrap_or(ThemePref::System) {
        ThemePref::System => egui::ThemePreference::System,
        ThemePref::Dark => egui::ThemePreference::Dark,
        ThemePref::Light => egui::ThemePreference::Light,
    });
    let scale = ui_scale(ui);
    if (ctx.zoom_factor() - scale).abs() > 0.001 {
        ctx.set_zoom_factor(scale);
    }
}

/// Applies the terminal font: first in the monospace list, with the built-in font and system
/// fallbacks (CJK etc.) still behind it.
/// An error message means the font was not found and the built-in font is used instead.
pub fn apply_fonts(ctx: &egui::Context, ui: &UiConfig) -> Result<(), String> {
    let mut defs = FontDefinitions::default();
    let mut result = Ok(());
    if let Some(name) = ui.terminal_font.as_deref().filter(|n| !n.is_empty()) {
        match load_family(name) {
            Some(data) => {
                defs.font_data.insert(TERMINAL_FONT_KEY.into(), Arc::new(data));
                defs.families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .insert(0, TERMINAL_FONT_KEY.into());
            }
            None => result = Err(format!("font \"{name}\" not found, using the built-in font")),
        }
    }
    ctx.set_fonts(defs);
    result
}

fn database() -> &'static fontdb::Database {
    static DB: OnceLock<fontdb::Database> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        db
    })
}

/// Family names of all monospace fonts on the system (sorted, deduplicated). The first call scans
/// the font folders and may take a few hundred milliseconds.
pub fn monospace_families() -> Vec<String> {
    let mut names: Vec<String> = database()
        .faces()
        .filter(|f| f.monospaced)
        .filter_map(|f| f.families.first().map(|(n, _)| n.clone()))
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// Loads the regular, upright face of a font family.
fn load_family(name: &str) -> Option<FontData> {
    let db = database();
    let query = fontdb::Query {
        families: &[fontdb::Family::Name(name)],
        weight: fontdb::Weight::NORMAL,
        stretch: fontdb::Stretch::Normal,
        style: fontdb::Style::Normal,
    };
    let id = db.query(&query)?;
    db.with_face_data(id, |data, index| {
        let mut fd = FontData::from_owned(data.to_vec());
        fd.index = index;
        fd
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_clamped() {
        let mut ui = UiConfig::default();
        assert_eq!(font_size(&ui), DEFAULT_FONT_SIZE);
        assert_eq!(ui_scale(&ui), 1.0);
        ui.font_size = Some(100.0);
        ui.ui_scale = Some(0.1);
        assert_eq!(font_size(&ui), 36.0);
        assert_eq!(ui_scale(&ui), 0.75);
    }

    #[test]
    fn theme_and_zoom_are_applied() {
        let ctx = egui::Context::default();
        let ui =
            UiConfig { ui_scale: Some(1.5), theme: Some(ThemePref::Light), ..Default::default() };
        apply_global(&ctx, &ui);
        // The scale takes effect at the end of this frame
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        assert_eq!(ctx.zoom_factor(), 1.5);
        assert_eq!(ctx.options(|o| o.theme_preference), egui::ThemePreference::Light);
    }

    #[test]
    fn missing_font_falls_back_with_message() {
        let ctx = egui::Context::default();
        let ui = UiConfig { terminal_font: Some("No Such Font XYZ".into()), ..Default::default() };
        let e = apply_fonts(&ctx, &ui).unwrap_err();
        assert!(e.contains("not found"), "{e}");
    }

    /// If the system has any monospace font, the first one must load (CI machines usually have
    /// DejaVu Sans Mono or similar).
    #[test]
    fn system_monospace_font_loads() {
        let fams = monospace_families();
        let Some(first) = fams.first() else {
            eprintln!("no system monospace fonts on this machine, skipping");
            return;
        };
        let ctx = egui::Context::default();
        let ui = UiConfig { terminal_font: Some(first.clone()), ..Default::default() };
        assert!(apply_fonts(&ctx, &ui).is_ok(), "failed to load {first}");
    }
}
