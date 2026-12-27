//! The look of the app: one bundle of colour tokens, "EVE, dense", passed by reference.
//!
//! [`Style::apply`] maps the tokens onto egui's visuals. [`Style::row_fill`] gives the background
//! of one table row. [`contrast`] is the WCAG ratio the design note's tests check.

use std::sync::Arc;

use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke,
    TextStyle, Theme, Visuals, vec2,
};

/// The name of the text style for big numbers.
pub const BIG: &str = "Big";

/// The stacked band colours of the Net worth chart, in `Band::ALL` order.
pub const BAND_COLORS: [Color32; 9] = [
    Color32::from_rgb(0x8f, 0x8e, 0x8a),
    Color32::from_rgb(0x6b, 0x6c, 0x6d),
    Color32::from_rgb(0x4c, 0x4e, 0x51),
    Color32::from_rgb(0x35, 0x37, 0x3b),
    Color32::from_rgb(0x7b, 0x7c, 0x7e),
    Color32::from_rgb(0xb3, 0xb1, 0xab),
    Color32::from_rgb(0x5d, 0x5f, 0x63),
    Color32::from_rgb(0xa0, 0x9e, 0x99),
    Color32::from_rgb(0x44, 0x46, 0x4a),
];

/// The name of the family of the bundled semibold face.
pub const SEMIBOLD: &str = "Semibold";

/// The key of the bundled regular face in egui's font data.
const OPEN_SANS: &str = "open_sans_regular";

/// The key of the bundled semibold face in egui's font data.
const OPEN_SANS_SEMIBOLD: &str = "open_sans_semibold";

/// The sizes the widgets lay pages out with, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sizes {
    /// Page padding at the sides, in points.
    pub page_margin_x: f32,
    /// Page padding at the top and bottom, in points.
    pub page_margin_y: f32,
    /// Gap between page columns, in points.
    pub column_gap: f32,
    /// Gap between cards, in points.
    pub sheet_gap: f32,
    /// Height of the page title row, in points.
    pub page_header: f32,
    /// Space under the page title row, in points.
    pub page_header_gap: f32,
    /// Height of a card title row, in points.
    pub sheet_header: f32,
    /// Card side padding, in points.
    pub sheet_pad: f32,
    /// Height of a small button, in points.
    pub small_button: f32,
    /// Height of the status line, in points.
    pub status_height: f32,
    /// Height of a rail entry, in points.
    pub rail_row: f32,
    /// Size of a rail icon, in points.
    pub rail_icon: f32,
}

/// Text sizes of the kit. A page names one of these, never a number.
pub mod text {
    use super::{FontFamily, FontId, SEMIBOLD};

    /// A text height and whether it is set in the semibold face.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Text {
        /// The text height in points.
        pub size: f32,
        /// Whether the text is set in the semibold face.
        pub semibold: bool,
    }

    impl Text {
        /// The font this text is drawn in.
        pub fn font(self) -> FontId {
            let family = if self.semibold {
                FontFamily::Name(SEMIBOLD.into())
            } else {
                FontFamily::Proportional
            };
            FontId::new(self.size, family)
        }
    }

    /// The page title.
    pub const PAGE: Text = Text {
        size: 20.0,
        semibold: true,
    };

    /// A card title and a view tab.
    pub const TITLE: Text = Text {
        size: 16.0,
        semibold: true,
    };

    /// Table cells, buttons and the card footer.
    pub const BODY: Text = Text {
        size: 14.0,
        semibold: false,
    };

    /// Chips, segments and popovers.
    pub const LABEL: Text = Text {
        size: 13.0,
        semibold: false,
    };

    /// Column headers, tags and receipts.
    pub const SMALL: Text = Text {
        size: 12.0,
        semibold: false,
    };

    /// The one net worth number of a page.
    pub const BIG: Text = Text {
        size: 32.0,
        semibold: true,
    };
}

/// Spaces between the parts of the kit, in points.
pub mod space {
    /// The gap inside a tight row of marks.
    pub const XS: f32 = 4.0;

    /// The gap after a mark or between a label and its value.
    pub const S: f32 = 8.0;

    /// The gap between rows and columns of a card.
    pub const M: f32 = 12.0;

    /// The padding at the sides of a card.
    pub const L: f32 = 16.0;

    /// The gap between cards and under a page title.
    pub const XL: f32 = 24.0;
}

/// Heights of the kit's parts, in points.
pub mod height {
    /// A full-size control, such as a button.
    pub const CONTROL: f32 = 28.0;

    /// A small control, such as a small button.
    pub const COMPACT: f32 = 24.0;

    /// A segment of a segment row.
    pub const SEGMENT: f32 = 26.0;

    /// A tag.
    pub const TAG: f32 = 18.0;

    /// The title row of a page.
    pub const PAGE_HEADER: f32 = 34.0;

    /// The title row of a card.
    pub const CARD_HEADER: f32 = 38.0;

    /// The header row of a table.
    pub const COLUMN_HEADER: f32 = 34.0;

    /// A roomy table row.
    pub const ROW_ROOMY: f32 = 28.0;

    /// A normal table row.
    pub const ROW_NORMAL: f32 = 24.0;

    /// A dense table row.
    pub const ROW_DENSE: f32 = 20.0;

    /// The footer of a card.
    pub const CARD_FOOTER: f32 = 48.0;

    /// The status line at the foot of the page.
    pub const STATUS: f32 = 28.0;

    /// A rail entry.
    pub const RAIL_ENTRY: f32 = 34.0;

    /// A row of a form.
    pub const FORM_ROW: f32 = 36.0;

    /// A row of a receipt.
    pub const RECEIPT_ROW: f32 = 20.0;
}

/// Widths of the kit's parts, in points.
pub mod width {
    /// The page rail.
    pub const RAIL: f32 = 172.0;

    /// A popover.
    pub const POPOVER: f32 = 300.0;

    /// The EVE login button.
    pub const LOGIN: f32 = 168.0;

    /// The label before the field of a form row.
    pub const FORM_LABEL: f32 = 200.0;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub bg: Color32,
    pub panel: Color32,
    pub row: Color32,
    pub line: Color32,
    pub tick: Color32,
    pub sel: Color32,
    pub text: Color32,
    pub mute: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub stale: Color32,
    pub pos: Color32,
    pub neg: Color32,
    /// Corner radius of sheets (windows and panels).
    pub radius: u8,
    /// Corner radius of controls.
    pub control_radius: u8,
    /// Corner radius of item icons and checkboxes.
    pub icon_radius: u8,
    /// Width of the page rail, in points.
    pub rail_width: f32,
    /// Width of the rail in icons-only mode, in points.
    pub rail_narrow: f32,
    /// The sizes shared by the pages and widgets.
    pub sizes: Sizes,
}

/// The bundled Open Sans faces, plus Phosphor Regular as a fallback for icons.
pub fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        OPEN_SANS.into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/OpenSans-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        OPEN_SANS_SEMIBOLD.into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/OpenSans-Semibold.ttf"
        ))),
    );
    // The bundled regular face leads the text; the default face stays right behind it.
    if let Some(proportional) = fonts.families.get_mut(&FontFamily::Proportional) {
        proportional.insert(0, OPEN_SANS.into());
    }
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    // egui-phosphor inserts the icons second, ahead of the emoji fallbacks; as a fallback they
    // belong last, so the text and emoji fonts win for anything they cover.
    if let Some(proportional) = fonts.families.get_mut(&FontFamily::Proportional)
        && let Some(at) = proportional.iter().position(|name| name == "phosphor")
    {
        let icons = proportional.remove(at);
        proportional.push(icons);
    }
    // Hack carries glyphs the text faces lack, such as the arrow between two stations.
    if let Some(proportional) = fonts.families.get_mut(&FontFamily::Proportional) {
        let at = proportional
            .iter()
            .position(|name| name == "phosphor")
            .unwrap_or(proportional.len());
        proportional.insert(at, "Hack".into());
    }
    // The semibold family uses the same fallback chain as the regular face, under its own face.
    if let Some(proportional) = fonts.families.get(&FontFamily::Proportional).cloned() {
        let mut semibold = proportional;
        if let Some(first) = semibold.first_mut() {
            *first = OPEN_SANS_SEMIBOLD.into();
        }
        fonts
            .families
            .insert(FontFamily::Name(SEMIBOLD.into()), semibold);
    }
    fonts
}

impl Style {
    /// The dark "EVE, dense" bundle, the only one for now.
    pub fn eve_dense() -> Self {
        Self {
            bg: Color32::from_rgb(0x13, 0x14, 0x16),
            panel: Color32::from_rgb(0x1a, 0x1b, 0x1e),
            row: Color32::from_rgb(0x21, 0x23, 0x27),
            line: Color32::from_rgb(0x2c, 0x2e, 0x33),
            tick: Color32::from_rgb(0x6a, 0x6f, 0x78),
            sel: Color32::from_rgb(0x2a, 0x24, 0x18),
            text: Color32::from_rgb(0xd2, 0xd0, 0xcb),
            mute: Color32::from_rgb(0x8d, 0x8d, 0x8a),
            accent: Color32::from_rgb(0xd6, 0xa2, 0x4a),
            on_accent: Color32::from_rgb(0x1a, 0x14, 0x05),
            stale: Color32::from_rgb(0xe8, 0x74, 0x3b),
            pos: Color32::from_rgb(0x86, 0xa9, 0x82),
            neg: Color32::from_rgb(0xc4, 0x77, 0x68),
            radius: 3,
            control_radius: 3,
            icon_radius: 2,
            rail_width: 172.0,
            rail_narrow: 48.0,
            sizes: Sizes {
                page_margin_x: 16.0,
                page_margin_y: 12.0,
                column_gap: 12.0,
                sheet_gap: 10.0,
                page_header: 34.0,
                page_header_gap: 10.0,
                sheet_header: 38.0,
                sheet_pad: 14.0,
                small_button: 24.0,
                status_height: 28.0,
                rail_row: 34.0,
                rail_icon: 18.0,
            },
        }
    }

    /// Maps the tokens onto egui's dark visuals. Called once, when the app starts.
    pub fn apply(&self, ctx: &Context) {
        ctx.set_fonts(fonts());
        let mut style = (*ctx.global_style()).clone();
        style.visuals = Visuals::dark();
        let visuals = &mut style.visuals;
        visuals.override_text_color = Some(self.text);
        visuals.panel_fill = self.panel;
        visuals.window_fill = self.panel;
        visuals.window_stroke = Stroke::new(1.0, self.line);
        visuals.window_corner_radius = CornerRadius::same(self.radius);
        visuals.extreme_bg_color = self.bg;
        visuals.faint_bg_color = self.row;
        visuals.hyperlink_color = self.accent;
        visuals.selection.bg_fill = self.sel;
        visuals.selection.stroke = Stroke::new(1.0, self.accent);
        let control = CornerRadius::same(self.control_radius);
        let widgets = &mut visuals.widgets;
        widgets.noninteractive.bg_fill = self.panel;
        widgets.noninteractive.weak_bg_fill = self.panel;
        widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.line);
        widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        widgets.noninteractive.corner_radius = control;
        widgets.inactive.bg_fill = self.row;
        widgets.inactive.weak_bg_fill = self.row;
        widgets.inactive.bg_stroke = Stroke::new(1.0, self.line);
        widgets.inactive.fg_stroke = Stroke::new(1.0, self.text);
        widgets.inactive.corner_radius = control;
        widgets.hovered.bg_fill = self.line;
        widgets.hovered.weak_bg_fill = self.line;
        widgets.hovered.bg_stroke = Stroke::new(1.0, self.accent);
        widgets.hovered.fg_stroke = Stroke::new(1.0, self.text);
        widgets.hovered.corner_radius = control;
        widgets.active.bg_fill = self.sel;
        widgets.active.weak_bg_fill = self.sel;
        widgets.active.bg_stroke = Stroke::new(1.0, self.accent);
        widgets.active.fg_stroke = Stroke::new(1.0, self.text);
        widgets.active.corner_radius = control;
        style.text_styles = [
            (
                TextStyle::Small,
                FontId::new(12.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
            (
                TextStyle::Heading,
                FontId::new(20.0, FontFamily::Name(SEMIBOLD.into())),
            ),
            (
                TextStyle::Name(BIG.into()),
                FontId::new(32.0, FontFamily::Name(SEMIBOLD.into())),
            ),
        ]
        .into();
        style.spacing.interact_size.y = 28.0;
        style.spacing.button_padding = vec2(12.0, 4.0);
        ctx.set_theme(Theme::Dark);
        ctx.set_global_style(style);
    }

    /// The background of a table row: selected, then hovered, then zebra, else the page.
    pub fn row_fill(&self, zebra: bool, hovered: bool, selected: bool) -> Color32 {
        if selected {
            self.sel
        } else if hovered {
            self.line
        } else if zebra {
            self.row
        } else {
            self.bg
        }
    }
}

/// The WCAG contrast ratio between two colours, from 1 to 21, from their relative luminance.
pub fn contrast(a: Color32, b: Color32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    let (light, dark) = if x > y { (x, y) } else { (y, x) };
    (light + 0.05) / (dark + 0.05)
}

/// The WCAG relative luminance of a colour, from 0 (black) to 1 (white).
fn luminance(color: Color32) -> f64 {
    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}

/// One sRGB channel, with the gamma curve removed.
fn linear(channel: u8) -> f64 {
    let value = f64::from(channel) / 255.0;
    if value <= 0.03928 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_faces_lead_the_families() {
        let fonts = fonts();
        let default = FontDefinitions::default();
        let proportional = &fonts.families[&FontFamily::Proportional];
        assert_eq!(proportional.first().map(String::as_str), Some(OPEN_SANS));
        assert_eq!(proportional.last().map(String::as_str), Some("phosphor"));
        assert!(proportional.iter().any(|name| name == "Hack"));
        assert_eq!(
            fonts.families[&FontFamily::Monospace],
            default.families[&FontFamily::Monospace]
        );
        let semibold = &fonts.families[&FontFamily::Name(SEMIBOLD.into())];
        assert_eq!(
            semibold.first().map(String::as_str),
            Some(OPEN_SANS_SEMIBOLD)
        );
        assert_eq!(&semibold[1..], &proportional[1..]);
    }

    #[test]
    fn the_semibold_family_can_draw_the_arrow_glyph() {
        let style = Style::eve_dense();
        let mut harness = egui_kittest::Harness::builder().build_ui(move |ui| {
            style.apply(ui.ctx());
        });
        harness.run_steps(2);
        let has_glyph = harness
            .ctx
            .fonts_mut(|fonts| fonts.has_glyph(&text::TITLE.font(), '\u{2192}'));
        assert!(has_glyph, "the semibold face has no arrow glyph");
    }

    #[test]
    fn the_t0_tokens_and_corners() {
        let style = Style::eve_dense();
        assert_eq!(style.radius, 3);
        assert_eq!(style.control_radius, 3);
        assert_eq!(style.icon_radius, 2);
        assert_eq!(style.tick, Color32::from_rgb(0x6a, 0x6f, 0x78));
        assert_eq!(style.stale, Color32::from_rgb(0xe8, 0x74, 0x3b));
        assert_eq!(style.accent, Color32::from_rgb(0xd6, 0xa2, 0x4a));
        let ctx = Context::default();
        style.apply(&ctx);
        let widgets = &ctx.global_style().visuals.widgets;
        assert_eq!(widgets.noninteractive.corner_radius, CornerRadius::same(3));
        assert_eq!(widgets.inactive.corner_radius, CornerRadius::same(3));
        assert_eq!(widgets.hovered.corner_radius, CornerRadius::same(3));
        assert_eq!(widgets.active.corner_radius, CornerRadius::same(3));
    }

    #[test]
    fn heading_and_the_big_number_use_semibold() {
        let ctx = Context::default();
        Style::eve_dense().apply(&ctx);
        let styles = &ctx.global_style().text_styles;
        let semibold = FontFamily::Name(SEMIBOLD.into());
        assert_eq!(styles[&TextStyle::Heading].family, semibold);
        assert_eq!(styles[&TextStyle::Name(BIG.into())].family, semibold);
        assert_eq!(styles[&TextStyle::Small].family, FontFamily::Proportional);
        assert_eq!(styles[&TextStyle::Body].family, FontFamily::Proportional);
        assert_eq!(styles[&TextStyle::Button].family, FontFamily::Proportional);
    }

    #[test]
    fn the_rail_has_an_icons_only_width() {
        assert_eq!(Style::eve_dense().rail_narrow, 48.0);
    }

    #[test]
    fn the_big_number_style_is_32_px() {
        let ctx = Context::default();
        Style::eve_dense().apply(&ctx);
        let size = ctx.global_style().text_styles[&TextStyle::Name(BIG.into())].size;
        assert_eq!(size, 32.0);
    }

    #[test]
    fn the_theme_carries_the_layout_sizes() {
        let style = Style::eve_dense();
        assert_eq!(
            style.sizes,
            Sizes {
                page_margin_x: 16.0,
                page_margin_y: 12.0,
                column_gap: 12.0,
                sheet_gap: 10.0,
                page_header: 34.0,
                page_header_gap: 10.0,
                sheet_header: 38.0,
                sheet_pad: 14.0,
                small_button: 24.0,
                status_height: 28.0,
                rail_row: 34.0,
                rail_icon: 18.0,
            }
        );
        assert_eq!(style.tick, Color32::from_rgb(0x6a, 0x6f, 0x78));
        assert_eq!(style.rail_width, 172.0);
    }

    #[test]
    fn the_kit_tokens_have_the_mock_ups_values() {
        fn assert_points(actual: f32, wanted: f32) {
            assert!(
                (actual - wanted).abs() < f32::EPSILON,
                "{actual} points, wanted {wanted}"
            );
        }

        assert_eq!(
            text::PAGE,
            text::Text {
                size: 20.0,
                semibold: true,
            }
        );
        assert_eq!(
            text::BODY,
            text::Text {
                size: 14.0,
                semibold: false,
            }
        );
        assert_eq!(
            text::BIG,
            text::Text {
                size: 32.0,
                semibold: true,
            }
        );
        assert_points(space::M, 12.0);
        assert_points(space::XL, 24.0);
        assert_points(height::CONTROL, 28.0);
        assert_points(height::SEGMENT, 26.0);
        assert_points(height::CARD_FOOTER, 48.0);
        assert_points(width::POPOVER, 300.0);
    }

    #[test]
    fn a_semibold_text_uses_the_semibold_family_and_the_others_the_text_one() {
        assert_eq!(
            text::TITLE.font(),
            FontId::new(16.0, FontFamily::Name(SEMIBOLD.into()))
        );
        assert_eq!(
            text::LABEL.font(),
            FontId::new(13.0, FontFamily::Proportional)
        );
    }
}
