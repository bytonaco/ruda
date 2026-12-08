//! The settings window. For now it holds the Profile section.

use super::field::TextField;
use super::language;
use super::profile_form::ProfileForm;
use super::{Kind, RudaApp, button, card, muted, title};
use crate::fl;
use crate::logging::LogLevel;
use crate::theme;
use crate::update::Updater;
use gpui::{App, Context, Entity, IntoElement, Render, Window, div, prelude::*, px};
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
}

impl SettingsView {
    pub fn new(
        app: Entity<RudaApp>,
        name: String,
        avatar: Option<Vec<u8>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let form = cx.new(|cx| ProfileForm::new(name, avatar, cx));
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
        let relays =
            cx.new(|cx| TextField::localized(text, || fl!("settings-relays-placeholder"), cx));
        SettingsView {
            app,
            form,
            saved: false,
            relays,
            relay_error: None,
            restart_note: false,
            _ticker: ticker,
            window_title: String::new(),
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
        let text = self.relays.read(cx).text().to_string();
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
        div()
            .size_full()
            .bg(theme::surface())
            .text_color(theme::text())
            .text_size(theme::text_size())
            .p_4()
            .child(
                card()
                    .child(title(fl!("language-title")))
                    .child(language::picker(
                        selected,
                        cx,
                        |this: &mut Self, language, _, cx| {
                            this.app
                                .update(cx, |app, cx| app.set_language(language, cx));
                        },
                    ))
                    .w(px(380.)),
            )
            .child(
                card()
                    .mt_3()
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
                                button("save-profile", fl!("settings-save"), Kind::Primary)
                                    .debug_selector(|| "save-profile".into())
                                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                            ),
                    )
                    .w(px(380.)),
            )
            .child(
                card()
                    .mt_3()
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
                    .w(px(380.)),
            )
            .child(
                card()
                    .mt_3()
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
                                button("save-relays", fl!("settings-save"), Kind::Ghost)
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
                            button("copy-diagnostics", fl!("diagnostics-copy"), Kind::Ghost)
                                .debug_selector(|| "copy-diagnostics".into())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.app.update(cx, |app, cx| app.copy_diagnostics(cx))
                                })),
                        ),
                    )
                    .w(px(380.)),
            )
    }
}
