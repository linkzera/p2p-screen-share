use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText,
    Shadow, Stroke, TextStyle, Vec2,
};

pub const BG_PRIMARY: Color32 = Color32::from_rgb(0x1e, 0x1f, 0x22);
pub const BG_SECONDARY: Color32 = Color32::from_rgb(0x2b, 0x2d, 0x31);
pub const BG_TERTIARY: Color32 = Color32::from_rgb(0x31, 0x33, 0x38);
pub const BG_HOVER: Color32 = Color32::from_rgb(0x3b, 0x3d, 0x44);
pub const BG_VIDEO: Color32 = Color32::from_rgb(0x0d, 0x0e, 0x10);
pub const BORDER: Color32 = Color32::from_rgb(0x3f, 0x41, 0x47);

pub const ACCENT: Color32 = Color32::from_rgb(0x58, 0x65, 0xf2);
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(0xcd, 0xd2, 0xff);
pub const ACCENT_BG: Color32 = Color32::from_rgba_premultiplied(22, 25, 61, 255);

pub const SUCCESS: Color32 = Color32::from_rgb(0x23, 0xa5, 0x5a);
pub const SUCCESS_TEXT: Color32 = Color32::from_rgb(0x8c, 0xe9, 0xad);
pub const SUCCESS_BG: Color32 = Color32::from_rgba_premultiplied(15, 42, 28, 255);

pub const DANGER: Color32 = Color32::from_rgb(0xda, 0x37, 0x3c);
pub const DANGER_TEXT: Color32 = Color32::from_rgb(0xff, 0xb4, 0xb6);
pub const DANGER_BG: Color32 = Color32::from_rgba_premultiplied(54, 18, 20, 255);

pub const WARNING_TEXT: Color32 = Color32::from_rgb(0xf0, 0xb2, 0x32);
pub const WARNING_BG: Color32 = Color32::from_rgba_premultiplied(56, 42, 16, 255);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xf2, 0xf3, 0xf5);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0xb5, 0xba, 0xc1);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x96, 0x9c, 0xa8);

pub fn apply_salinha_theme(ctx: &egui::Context) {
    install_system_fonts(ctx);

    let mut style = (*ctx.global_style()).clone();
    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(22.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.5, FontFamily::Proportional),
        ),
        (
            TextStyle::Small,
            FontId::new(12.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(13.0, FontFamily::Monospace),
        ),
    ]
    .into();

    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(14.0, 7.0);
    style.spacing.interact_size.y = 32.0;
    style.spacing.window_margin = Margin::same(16);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_PRIMARY;
    visuals.window_fill = BG_SECONDARY;
    visuals.extreme_bg_color = BG_PRIMARY;
    visuals.faint_bg_color = BG_TERTIARY;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.window_shadow = Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(110),
    };

    visuals.widgets.noninteractive.bg_fill = BG_SECONDARY;
    visuals.widgets.noninteractive.weak_bg_fill = BG_TERTIARY;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = BG_TERTIARY;
    visuals.widgets.inactive.weak_bg_fill = BG_TERTIARY;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = BG_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_TEXT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

    style.visuals = visuals;
    ctx.set_global_style(style);
}

fn install_system_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let prop_candidates: &[&str] = &[
        r"C:\Windows\Fonts\segoeui.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];
    for path in prop_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("system_sans".into(), FontData::from_owned(bytes).into());
            if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
                family.insert(0, "system_sans".into());
            }
            break;
        }
    }

    let mono_candidates: &[&str] = &[
        r"C:\Windows\Fonts\consola.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    ];
    for path in mono_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("system_mono".into(), FontData::from_owned(bytes).into());
            if let Some(family) = fonts.families.get_mut(&FontFamily::Monospace) {
                family.insert(0, "system_mono".into());
            }
            break;
        }
    }

    ctx.set_fonts(fonts);
}

pub fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .size(11.5)
            .strong()
            .color(TEXT_SECONDARY),
    );
}

pub fn pill_badge(
    ui: &mut egui::Ui,
    text: &str,
    bg: Color32,
    border: Color32,
    text_color: Color32,
) -> egui::Response {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).strong().color(text_color));
        })
        .response
}

pub fn primary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(ACCENT)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8))
}

pub fn secondary_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).strong().color(TEXT_PRIMARY))
        .fill(BG_TERTIARY)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
}

pub fn success_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(SUCCESS)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8))
}

pub fn danger_button(label: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(DANGER)
        .stroke(Stroke::NONE)
        .corner_radius(CornerRadius::same(8))
}
