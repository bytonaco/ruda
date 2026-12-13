//! Min Dark, from the VS Code theme by Miguel Solorio, with its blue and
//! red token colours for the accent and danger.

use gpui::{Hsla, Pixels, Rgba, px, rgb, rgba};

/// Window background.
pub fn surface() -> Rgba {
    rgb(0x1f1f1f)
}

/// Sidebars and cards.
pub fn elevated() -> Rgba {
    rgb(0x1a1a1a)
}

/// Fields and hovered controls.
pub fn raised() -> Rgba {
    rgb(0x2a2a2a)
}

/// Mira's card outline: the text colour at 10%.
pub fn ring() -> Rgba {
    rgba(0xcccccc1a)
}

/// Corner radius of controls.
pub fn radius() -> Pixels {
    px(6.)
}

/// Corner radius of cards.
pub fn radius_lg() -> Pixels {
    px(8.)
}

pub fn border() -> Rgba {
    rgb(0x333333)
}

/// The primary action.
pub fn accent() -> Rgba {
    rgb(0x79b8ff)
}

/// Live sharing and leaving.
pub fn danger() -> Rgba {
    rgb(0xf97583)
}

pub fn text() -> Rgba {
    rgb(0xcccccc)
}

pub fn muted() -> Rgba {
    rgb(0x888888)
}

pub fn placeholder() -> Hsla {
    rgb(0x666666).into()
}

/// Text on the accent fill.
pub fn on_accent() -> Rgba {
    rgb(0x1f1f1f)
}

/// The dense base size.
pub fn text_size() -> Pixels {
    px(12.)
}

pub fn small_size() -> Pixels {
    px(11.)
}

pub fn title_size() -> Pixels {
    px(14.)
}

/// Maps the palette above onto gpui-component's theme, so its widgets
/// (buttons, inputs, menus) match the rest of the app. Call once after
/// `gpui_component::init`.
pub fn apply(cx: &mut gpui::App) {
    use gpui_component::{Theme, ThemeMode};
    Theme::change(ThemeMode::Dark, None, cx);
    let accent: Hsla = accent().into();
    let danger: Hsla = danger().into();
    let on_accent: Hsla = on_accent().into();
    let text: Hsla = text().into();
    let muted_text: Hsla = muted().into();
    let raised: Hsla = raised().into();
    let border: Hsla = border().into();
    let surface: Hsla = surface().into();
    let elevated: Hsla = elevated().into();
    Theme::update(cx, move |t| {
        let c = &mut t.colors;
        c.background = surface;
        c.foreground = text;
        c.border = border;
        c.input = border;
        c.ring = accent;
        c.caret = accent;
        c.primary = accent;
        c.primary_hover = accent.opacity(0.9);
        c.primary_active = accent.opacity(0.8);
        c.primary_foreground = on_accent;
        c.button_primary = accent;
        c.button_primary_hover = accent.opacity(0.9);
        c.button_primary_active = accent.opacity(0.8);
        c.button_primary_foreground = on_accent;
        c.secondary = elevated;
        c.secondary_hover = raised;
        c.secondary_active = raised;
        c.secondary_foreground = text;
        c.muted = raised;
        c.muted_foreground = muted_text;
        c.accent = raised;
        c.accent_foreground = text;
        c.danger = danger;
        c.danger_hover = danger.opacity(0.9);
        c.danger_active = danger.opacity(0.8);
        c.danger_foreground = on_accent;
        c.popover = elevated;
        c.popover_foreground = text;
        t.font_size = text_size();
        t.radius = radius();
        t.radius_lg = radius_lg();
    });
}
