//! The custom title bar: the app name centred on the app's own colours.
//!
//! The system draws the window controls: macOS keeps its traffic lights
//! over our bar, and on Windows the three caption buttons are drawn here
//! but hit-tested by the system, so snap layouts, double-click and the
//! system menu behave as native. Other platforms keep their system bar.

use crate::theme;
use gpui::{
    IntoElement, Pixels, SharedString, TitlebarOptions, Window, div, point, prelude::*, px,
};

/// Whether this platform gets the custom bar.
pub const CUSTOM: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Height of the bar.
fn height() -> Pixels {
    if cfg!(target_os = "macos") {
        px(38.)
    } else {
        px(32.)
    }
}

/// Width the system controls take on each side, kept free on both sides
/// so the name stays centred in the window.
fn side() -> Pixels {
    if cfg!(target_os = "macos") {
        px(78.)
    } else if cfg!(target_os = "windows") {
        px(3. * 46.)
    } else {
        px(0.)
    }
}

/// The window's title options: ours where the bar is custom.
pub fn options(title: impl Into<SharedString>) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(title.into()),
        appears_transparent: CUSTOM,
        // Centres the 12 px traffic lights on the bar. Measured, not derived:
        // AppKit adds its own offset, so the light centres land 7.75 pt below this y.
        traffic_light_position: cfg!(target_os = "macos").then(|| point(px(13.), px(11.25))),
    }
}

/// The bar, or nothing where the system draws one.
pub fn titlebar(title: impl Into<SharedString>, window: &Window) -> Option<impl IntoElement> {
    if !CUSTOM {
        return None;
    }
    let bar = div()
        .id("titlebar")
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .h(height())
        .bg(theme::elevated())
        .border_b_1()
        .border_color(theme::border())
        .text_color(theme::muted())
        .text_size(theme::text_size())
        .window_control_area(gpui::WindowControlArea::Drag)
        .child(div().w(side()).h_full().flex_none())
        .child(
            div()
                .flex_1()
                .flex()
                .justify_center()
                .overflow_hidden()
                .child(title.into()),
        )
        .child(controls(window));
    #[cfg(target_os = "macos")]
    let bar = bar.on_mouse_down(gpui::MouseButton::Left, |e, window, _| {
        if e.click_count == 2 {
            window.titlebar_double_click();
        } else {
            window.start_window_move();
        }
    });
    Some(bar)
}

/// Windows' caption buttons; macOS has its own, so this is a spacer there.
fn controls(window: &Window) -> gpui::Div {
    let area = div().w(side()).h_full().flex().flex_none().justify_end();
    #[cfg(target_os = "windows")]
    {
        use gpui::WindowControlArea::{Close, Max, Min};
        let max = if window.is_maximized() {
            "\u{e923}"
        } else {
            "\u{e922}"
        };
        area.child(caption("min", "\u{e921}", Min, false))
            .child(caption("max", max, Max, false))
            .child(caption("close", "\u{e8bb}", Close, true))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
        area
    }
}

#[cfg(target_os = "windows")]
fn caption(
    id: &'static str,
    glyph: &'static str,
    area: gpui::WindowControlArea,
    close: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(46.))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .font_family("Segoe MDL2 Assets")
        .text_size(px(10.))
        .window_control_area(area)
        .hover(move |s| {
            if close {
                s.bg(theme::danger()).text_color(theme::on_accent())
            } else {
                s.bg(theme::raised()).text_color(theme::text())
            }
        })
        .child(glyph)
}
