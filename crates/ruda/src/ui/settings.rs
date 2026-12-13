//! The settings window. For now it holds the Profile section.

use super::field::TextField;
use super::language;
use super::profile_form::ProfileForm;
use super::{
    Icon, Kind, RudaApp, button_compact as button, button_icon_compact as button_icon, card, muted,
    tab_navigation, title,
};

use crate::fl;
use crate::logging::LogLevel;
use crate::theme;
use crate::update::Updater;
use gpui::{
    App, Context, Entity, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, Render,
    ScrollHandle, Window, div, prelude::*, px,
};
use std::time::Duration;

pub struct SettingsView {
    app: Entity<RudaApp>,
    form: Entity<ProfileForm>,
    saved: bool,
    /// Own Relay URLs, one or more, separated by spaces.
    relays: Entity<TextField>,
    /// The Relay entry that was refused, until the next save.
    relay_error: Option<String>,
    /// Relays or the portmapper changed; they apply after a restart.
    restart_note: bool,
    _ticker: gpui::Task<()>,
    /// The window title now shown, so a language change retitles it.
    window_title: String,
    scroll: ScrollHandle,
}

/// Width of the settings cards.
const CARD_WIDTH: f32 = 380.;
/// Space left and right of the cards, so they sit clear of the window edge.
const PAD_X: f32 = 190.;
/// Space above and below the cards.
const PAD_Y: f32 = 16.;
/// The settings window's width: the cards and their side padding.
pub const WINDOW_WIDTH: f32 = CARD_WIDTH + 2. * PAD_X;
/// The settings window's height: shorter than the Room window's 640, so
/// the cards scroll.
pub const WINDOW_HEIGHT: f32 = 560.;
/// Gap between the scrollbar and the window edge.
const BAR_INSET: f32 = 4.;
/// Width of the scrollbar, inside the right padding.
const BAR_WIDTH: f32 = 8.;
/// The thumb never gets smaller than this.
const THUMB_MIN: f32 = 28.;

impl SettingsView {
    pub fn new(
        app: Entity<RudaApp>,
        name: String,
        avatar: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let form = cx.new(|cx| ProfileForm::new(name, avatar, cx).compact(cx));
        cx.observe(&form, |this, _, cx| {
            this.saved = false;
            cx.notify();
        })
        .detach();
        // The glass-to-glass readout redraws once a second.
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        let text = app.read(cx).connection().relays_text();
        let relays = cx.new(|cx| {
            let mut f = TextField::localized(text, || fl!("settings-relays-placeholder"), cx);
            f.set_compact(true);
            f
        });
        SettingsView {
            app,
            form,
            saved: false,
            relays,
            relay_error: None,
            restart_note: false,
            _ticker: ticker,
            window_title: String::new(),
            scroll: ScrollHandle::new(),
        }
    }

    /// Saves the Profile, live for everyone in the Room. A blank name is
    /// not saved.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let (name, avatar) = {
            let form = self.form.read(cx);
            (form.name(cx), form.avatar().map(<[u8]>::to_vec))
        };
        if name.is_empty() {
            return;
        }
        self.app
            .update(cx, |app, cx| app.save_profile(name, avatar, cx));
        self.saved = true;
        cx.notify();
    }

    /// Saves the own Relays in the field and the portmapper choice. A bad
    /// URL is named and nothing changes.
    pub fn save_relays(&mut self, cx: &mut Context<Self>) {
        let text = self.relays.read(cx).text(cx);
        let portmapper = self.app.read(cx).connection().portmapper;
        let result = self
            .app
            .update(cx, |app, cx| app.set_connection(&text, portmapper, cx));
        match result {
            Ok(()) => {
                self.relay_error = None;
                self.restart_note = true;
            }
            Err(e) => self.relay_error = Some(e.0),
        }
        cx.notify();
    }

    /// Turns the portmapper on or off.
    pub fn toggle_portmapper(&mut self, cx: &mut Context<Self>) {
        let text = self.app.read(cx).connection().relays_text();
        let on = !self.app.read(cx).connection().portmapper;
        let result = self
            .app
            .update(cx, |app, cx| app.set_connection(&text, on, cx));
        self.restart_note = result.is_ok();
        cx.notify();
    }

    /// Whether update checks are on.
    pub fn auto_update(&self, cx: &App) -> bool {
        cx.try_global::<Updater>().is_none_or(Updater::enabled)
    }

    /// Turns every update check on or off.
    pub fn toggle_auto_update(&mut self, cx: &mut Context<Self>) {
        if let Some(updater) = cx.try_global::<Updater>() {
            updater.set_enabled(!updater.enabled());
        }
        cx.notify();
    }

    pub fn form(&self) -> &Entity<ProfileForm> {
        &self.form
    }

    /// Height of everything inside the scroll area, padding included.
    pub fn content_height(&self) -> f32 {
        f32::from(self.scroll.bounds().size.height) + f32::from(self.scroll.max_offset().y)
    }

    /// The thumb's height and top, in pixels, when the content overflows.
    fn thumb(&self) -> Option<(f32, f32)> {
        let view = f32::from(self.scroll.bounds().size.height);
        let max = f32::from(self.scroll.max_offset().y);
        if view <= 0. || max <= 0. {
            return None;
        }
        let height = (view * view / (view + max)).clamp(THUMB_MIN.min(view), view);
        let scrolled = (-f32::from(self.scroll.offset().y) / max).clamp(0., 1.);
        Some((height, scrolled * (view - height)))
    }

    /// Scrolls so the thumb's middle is under `y`, a window coordinate.
    fn drag_thumb_to(&self, y: f32) {
        let Some((height, _)) = self.thumb() else {
            return;
        };
        let view = f32::from(self.scroll.bounds().size.height);
        let top = f32::from(self.scroll.bounds().origin.y);
        let max = f32::from(self.scroll.max_offset().y);
        let ratio = ((y - top - height / 2.) / (view - height)).clamp(0., 1.);
        let mut offset = self.scroll.offset();
        offset.y = px(-ratio * max);
        self.scroll.set_offset(offset);
    }

    /// The scrollbar: a track along the right edge with a thumb. Click or
    /// drag on it to scroll.
    fn scrollbar(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        let (height, top) = self.thumb()?;
        let view = self.scroll.bounds().size.height;
        Some(
            div()
                .id("settings-scrollbar")
                .absolute()
                .top_0()
                .right(px(BAR_INSET))
                .w(px(BAR_WIDTH))
                .h(view)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        this.drag_thumb_to(f32::from(e.position.y));
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                    if e.pressed_button == Some(MouseButton::Left) {
                        this.drag_thumb_to(f32::from(e.position.y));
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .debug_selector(|| "settings-scrollbar-thumb".into())
                        .absolute()
                        .top(px(top))
                        .w_full()
                        .h(px(height))
                        .rounded_full()
                        .bg(theme::muted())
                        .opacity(0.5),
                ),
        )
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_title = fl!("settings-title");
        if window_title != self.window_title {
            window.set_window_title(&window_title);
            self.window_title = window_title;
        }
        let selected = self.app.read(cx).language();
        let auto_update = self.auto_update(cx);
        let level = self.app.read(cx).log_level();
        let readout = self.app.read(cx).glass_to_glass(cx);
        let portmapper = self.app.read(cx).connection().portmapper;
        let levels = LogLevel::ALL.map(|l| {
            let id = format!("log-level-{}", l.as_str());
            let selector = id.clone();
            let b = button(
                id,
                l.as_str(),
                if l == level {
                    Kind::Primary
                } else {
                    Kind::Ghost
                },
            )
            .debug_selector(move || selector.clone());
            b.on_click(cx.listener(move |this, _, _, cx| {
                this.app.update(cx, |app, cx| app.set_log_level(l, cx));
                cx.notify();
            }))
        });
        let readout = if readout.is_empty() {
            muted(fl!("diagnostics-g2g-none"))
        } else {
            div()
                .flex()
                .flex_col()
                .children(readout.into_iter().map(|(name, d)| {
                    let ms = d.as_millis() as i64;
                    div().child(fl!("diagnostics-g2g", name = name.as_str(), ms = ms))
                }))
        };
        // The scroll area has no size before its first paint; ask for a
        // second frame so the scrollbar can appear.
        if self.scroll.bounds().size.height <= px(0.) {
            window.request_animation_frame();
        }
        let scrollbar = self.scrollbar(cx);
        let area = div()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .flex()
            .flex_col()
            .items_center()
            .px(px(PAD_X))
            .py(px(PAD_Y))
            .child(
                card()
                    .child(title(fl!("language-title")))
                    .child(language::picker(
                        selected,
                        cx,
                        true,
                        |this: &mut Self, language, _, cx| {
                            this.app
                                .update(cx, |app, cx| app.set_language(language, cx));
                        },
                    ))
                    .w(px(CARD_WIDTH)),
            )
            .child(
                card()
                    .mt_4()
                    .child(title(fl!("settings-profile")))
                    .child(self.form.clone())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .when(self.saved, |d| d.child(muted(fl!("settings-saved"))))
                            .child(
                                button_icon(
                                    "save-profile",
                                    Icon::Check,
                                    fl!("settings-save"),
                                    Kind::Primary,
                                )
                                .debug_selector(|| "save-profile".into())
                                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                            ),
                    )
                    .w(px(CARD_WIDTH)),
            )
            .child(
                card()
                    .mt_4()
                    .child(title(fl!("settings-updates")))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(muted(fl!("settings-auto-update")))
                            .child(
                                button(
                                    "toggle-auto-update",
                                    if auto_update {
                                        fl!("settings-on")
                                    } else {
                                        fl!("settings-off")
                                    },
                                    if auto_update {
                                        Kind::Primary
                                    } else {
                                        Kind::Ghost
                                    },
                                )
                                .debug_selector(|| "toggle-auto-update".into())
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.toggle_auto_update(cx)),
                                ),
                            ),
                    )
                    .w(px(CARD_WIDTH)),
            )
            .child(
                card()
                    .mt_4()
                    .child(title(fl!("settings-advanced")))
                    .child(muted(fl!("settings-relays")))
                    .child(muted(fl!("settings-relays-help")))
                    .child(self.relays.clone())
                    .when_some(self.relay_error.clone(), |d, url| {
                        d.child(
                            div()
                                .text_color(theme::danger())
                                .child(fl!("settings-relays-invalid", url = url.as_str())),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .when(self.restart_note, |d| {
                                d.child(muted(fl!("settings-restart-note")))
                            })
                            .child(
                                button_icon(
                                    "save-relays",
                                    Icon::Check,
                                    fl!("settings-save"),
                                    Kind::Ghost,
                                )
                                .debug_selector(|| "save-relays".into())
                                .on_click(cx.listener(|this, _, _, cx| this.save_relays(cx))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(muted(fl!("settings-portmapper")))
                            .child(
                                button(
                                    "toggle-portmapper",
                                    if portmapper {
                                        fl!("settings-on")
                                    } else {
                                        fl!("settings-off")
                                    },
                                    if portmapper {
                                        Kind::Primary
                                    } else {
                                        Kind::Ghost
                                    },
                                )
                                .debug_selector(|| "toggle-portmapper".into())
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_portmapper(cx))),
                            ),
                    )
                    .child(muted(fl!("settings-log-level")))
                    .child(div().flex().gap_1().children(levels))
                    .child(muted(fl!("diagnostics-no-telemetry")))
                    .child(readout)
                    .child(
                        div().flex().justify_end().child(
                            button_icon(
                                "copy-diagnostics",
                                Icon::Copy,
                                fl!("diagnostics-copy"),
                                Kind::Ghost,
                            )
                            .debug_selector(|| "copy-diagnostics".into())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.app.update(cx, |app, cx| app.copy_diagnostics(cx))
                            })),
                        ),
                    )
                    .w(px(CARD_WIDTH)),
            );
        let bar = super::titlebar::titlebar(fl!("settings-title"), window);
        tab_navigation(
            div()
                .size_full()
                .flex()
                .flex_col()
                .bg(theme::surface())
                .text_color(theme::text())
                .text_size(theme::text_size()),
            cx,
        )
        .children(bar)
        .child(
            div()
                .relative()
                .flex_1()
                .w_full()
                .min_h_0()
                .child(area)
                .children(scrollbar),
        )
    }
}
