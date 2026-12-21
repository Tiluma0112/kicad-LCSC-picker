//! Native egui controls and custom-painted surfaces use the same resolved theme.
use eframe::egui::{self, Color32, Stroke, Visuals};

#[derive(Clone, Copy, Debug)]
pub(super) struct Palette {
    pub surface: Color32,
    pub inset: Color32,
    pub raised: Color32,
    pub input: Color32,
    pub hover: Color32,
    pub selected: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub primary: Color32,
    pub on_primary: Color32,
    pub divider: Color32,
    pub outline: Color32,
    pub success: Color32,
    pub success_bg: Color32,
    pub warning: Color32,
    pub warning_bg: Color32,
    pub error: Color32,
    pub error_bg: Color32,
    pub shadow: Color32,
    pub symbol_canvas: Color32,
    pub symbol_ink: Color32,
    pub symbol_body: Color32,
    pub board_canvas: Color32,
    pub crosshair: Color32,
    pub through_pad: Color32,
    pub smd_pad: Color32,
    pub pad_number: Color32,
    pub pin_one: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

impl Palette {
    // Fixed brand and destructive-action pairs. Image tint is neutral so
    // changing themes never recolors product photography.
    pub const LOGO: Color32 = rgb(0x1d5bc5);
    pub const LOGO_DETAIL: Color32 = rgb(0x99c4ff);
    pub const CLOSE_HOVER: Color32 = rgb(0xc12c36);
    pub const ON_SOLID: Color32 = Color32::WHITE;
    pub const PHOTO_TINT: Color32 = Color32::WHITE;
}

impl From<&Visuals> for Palette {
    fn from(visuals: &Visuals) -> Self {
        if visuals.dark_mode {
            Self {
                surface: rgb(0x1a212c),
                inset: rgb(0x141a23),
                raised: rgb(0x222c3b),
                input: rgb(0x101721),
                hover: rgb(0x273447),
                selected: rgb(0x223e62),
                text: rgb(0xe6edf7),
                muted: rgb(0xb4c3d8),
                accent: rgb(0x98c6ff),
                primary: rgb(0x83b8ff),
                on_primary: rgb(0x0b2344),
                divider: rgb(0x354255),
                outline: rgb(0x51647d),
                success: rgb(0x75e1b9),
                success_bg: rgb(0x153f38),
                warning: rgb(0xffce80),
                warning_bg: rgb(0x49351c),
                error: rgb(0xffa6a4),
                error_bg: rgb(0x51292f),
                shadow: Color32::from_black_alpha(105),
                symbol_canvas: rgb(0x131b25),
                symbol_ink: rgb(0xff9990),
                symbol_body: rgb(0x3b3228),
                board_canvas: rgb(0x101721),
                crosshair: rgb(0x38465a),
                through_pad: rgb(0xe5b95a),
                smd_pad: rgb(0xf08078),
                pad_number: rgb(0x271419),
                pin_one: rgb(0xffdf72),
            }
        } else {
            Self {
                surface: Color32::WHITE,
                inset: rgb(0xf5f8fc),
                raised: Color32::WHITE,
                input: Color32::WHITE,
                hover: rgb(0xedf3fb),
                selected: rgb(0xe5efff),
                text: rgb(0x1e2d42),
                muted: rgb(0x50617a),
                accent: rgb(0x1957ba),
                primary: rgb(0x1d5bc5),
                on_primary: Color32::WHITE,
                divider: rgb(0xdce4ef),
                outline: rgb(0xb8c8dc),
                success: rgb(0x09694f),
                success_bg: rgb(0xe1f5ed),
                warning: rgb(0x8e5309),
                warning_bg: rgb(0xfef3de),
                error: rgb(0xac292e),
                error_bg: rgb(0xfdeae9),
                shadow: Color32::from_black_alpha(42),
                symbol_canvas: rgb(0xfcfcf8),
                symbol_ink: rgb(0x840000),
                symbol_body: rgb(0xffffe0),
                board_canvas: rgb(0xf1f5fa),
                crosshair: rgb(0xc8d5e4),
                through_pad: rgb(0xaa6c0a),
                smd_pad: rgb(0xb5353c),
                pad_number: Color32::WHITE,
                pin_one: rgb(0x885100),
            }
        }
    }
}

pub(super) fn install(ctx: &egui::Context) {
    for (theme, mut v) in [
        (egui::Theme::Light, Visuals::light()),
        (egui::Theme::Dark, Visuals::dark()),
    ] {
        let c = Palette::from(&v);
        v.panel_fill = c.surface;
        v.window_fill = c.raised;
        v.window_stroke = Stroke::new(1.0, c.outline);
        v.window_shadow.color = c.shadow;
        v.popup_shadow.color = c.shadow;
        v.extreme_bg_color = c.input;
        v.faint_bg_color = c.inset;
        v.code_bg_color = c.inset;
        v.selection.bg_fill = c.selected;
        v.selection.stroke = Stroke::new(1.0, c.accent);
        v.hyperlink_color = c.accent;
        v.warn_fg_color = c.warning;
        v.error_fg_color = c.error;
        v.text_cursor.stroke.color = c.accent;
        for (state, fill, border) in [
            (&mut v.widgets.noninteractive, c.inset, c.divider),
            (&mut v.widgets.inactive, c.surface, c.outline),
            (&mut v.widgets.hovered, c.hover, c.accent),
            (&mut v.widgets.active, c.selected, c.accent),
            (&mut v.widgets.open, c.selected, c.accent),
        ] {
            state.fg_stroke.color = c.text;
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, border);
            state.expansion = 0.0;
            state.corner_radius = egui::CornerRadius::same(5);
        }
        ctx.set_visuals_of(theme, v);
    }
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 4.0);
        s.spacing.button_padding = egui::vec2(8.0, 3.0);
        s.spacing.interact_size.y = 24.0;
        s.animation_time = 0.0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color32) -> f32 {
        let c = egui::Rgba::from(color);
        0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
    }

    #[test]
    fn text_contrast_in_both_themes() {
        for v in [Visuals::light(), Visuals::dark()] {
            let c = Palette::from(&v);
            let check = |fg, bg| {
                let (a, b) = (luminance(fg), luminance(bg));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(ratio >= 4.5, "{fg:?} on {bg:?}: {ratio}");
            };
            for bg in [c.surface, c.inset, c.raised, c.input, c.hover, c.selected] {
                for fg in [c.text, c.muted, c.accent, c.success, c.error, c.warning] {
                    check(fg, bg);
                }
            }
            for (fg, bg) in [
                (c.on_primary, c.primary),
                (c.success, c.success_bg),
                (c.warning, c.warning_bg),
                (c.error, c.error_bg),
                (c.pad_number, c.smd_pad),
                (c.muted, c.board_canvas),
                (c.symbol_ink, c.symbol_body),
                (c.symbol_ink, c.symbol_canvas),
                (c.muted, c.symbol_canvas),
                (c.text, c.symbol_body),
                (Palette::ON_SOLID, Palette::CLOSE_HOVER),
            ] {
                check(fg, bg);
            }
        }
    }
}
