use std::sync::Arc;

use eframe::egui::{self, Color32, Stroke};

const IBM_PLEX_MONO: &str = "IBM Plex Mono";

pub const TEXT_MICRO: f32 = 10.0;
#[allow(dead_code)] // Reserved for order-book text outside chart windows.
pub const TEXT_XS: f32 = 12.0;
pub const TEXT_SM: f32 = 13.0;
pub const TEXT_BASE: f32 = 14.0;
#[allow(dead_code)] // Reserved for navigation labels larger than the current button scale.
pub const TEXT_LG: f32 = 16.0;
pub const TEXT_XL: f32 = 21.0;
pub const TEXT_2XL: f32 = 24.0;
pub const TEXT_3XL: f32 = 34.0;
#[allow(dead_code)] // Reserved for KPI components when the UI has them.
pub const TEXT_4XL: f32 = 42.0;
#[allow(dead_code)] // Reserved for highlighted values when the UI has them.
pub const TEXT_5XL: f32 = 55.0;

pub const BACKGROUND: Color32 = Color32::BLACK;
pub const PANEL: Color32 = Color32::BLACK;
pub const LIME: Color32 = Color32::from_rgb(0, 255, 0);
pub const VOLUME: Color32 = Color32::from_rgb(50, 205, 50);
pub const EMA_55: Color32 = Color32::from_rgb(255, 165, 0);
pub const EMA_200: Color32 = Color32::WHITE;
pub const GRID: Color32 = Color32::from_rgb(119, 136, 153);
pub const TEXT: Color32 = Color32::WHITE;
pub const MUTED: Color32 = GRID;

fn ibm_plex_mono_font_definitions() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        IBM_PLEX_MONO.to_owned(),
        Arc::new(egui::FontData::from_static(include_bytes!(
            "assets/font/IBM_Plex_Mono/IBMPlexMono-Regular.ttf"
        ))),
    );

    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .get_mut(&family)
            .expect("egui default font families are available")
            .insert(0, IBM_PLEX_MONO.to_owned());
    }

    fonts
}

pub fn set_green_dark_theme(ctx: &egui::Context) {
    ctx.set_fonts(ibm_plex_mono_font_definitions());

    ctx.all_styles_mut(|style| {
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(TEXT_SM));
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(TEXT_BASE));
        style.text_styles.insert(
            egui::TextStyle::Button,
            egui::FontId::proportional(TEXT_BASE),
        );
        style.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::proportional(TEXT_2XL),
        );
        style.text_styles.insert(
            egui::TextStyle::Monospace,
            egui::FontId::monospace(TEXT_BASE),
        );
    });

    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT);
    visuals.weak_text_color = Some(MUTED);
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = BACKGROUND;
    visuals.extreme_bg_color = BACKGROUND;
    visuals.faint_bg_color = PANEL;
    visuals.hyperlink_color = LIME;
    visuals.selection.bg_fill = Color32::from_rgb(30, 92, 57);
    visuals.selection.stroke = Stroke::new(1.0, LIME);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(28, 56, 39);
    visuals.widgets.active.bg_fill = Color32::from_rgb(35, 82, 52);
    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use super::{TEXT_2XL, TEXT_BASE, TEXT_SM, set_green_dark_theme};
    use eframe::egui::{self, FontFamily};

    #[test]
    fn theme_maps_egui_text_styles_to_typography_tokens() {
        let ctx = egui::Context::default();
        set_green_dark_theme(&ctx);
        let style = ctx.global_style();

        assert_eq!(style.text_styles[&egui::TextStyle::Small].size, TEXT_SM);
        assert_eq!(style.text_styles[&egui::TextStyle::Body].size, TEXT_BASE);
        assert_eq!(style.text_styles[&egui::TextStyle::Button].size, TEXT_BASE);
        assert_eq!(style.text_styles[&egui::TextStyle::Heading].size, TEXT_2XL);
        assert_eq!(
            style.text_styles[&egui::TextStyle::Monospace].family,
            FontFamily::Monospace
        );
        assert_eq!(
            style.text_styles[&egui::TextStyle::Monospace].size,
            TEXT_BASE
        );
    }

    #[test]
    fn ibm_plex_mono_is_primary_for_both_font_families() {
        let fonts = super::ibm_plex_mono_font_definitions();

        assert!(fonts.font_data.contains_key(super::IBM_PLEX_MONO));
        assert_eq!(
            fonts.families[&FontFamily::Proportional][0],
            super::IBM_PLEX_MONO
        );
        assert_eq!(
            fonts.families[&FontFamily::Monospace][0],
            super::IBM_PLEX_MONO
        );
    }
}
