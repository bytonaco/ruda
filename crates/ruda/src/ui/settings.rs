//! The settings window. For now it holds the Profile section.

use super::language;
use super::profile_form::ProfileForm;
use super::{Kind, RudaApp, button, card, muted, title};
use crate::fl;
use crate::theme;
use crate::update::Updater;
use gpui::{App, Context, Entity, IntoElement, Render, Window, div, prelude::*, px};

pub struct SettingsView {
    app: Entity<RudaApp>,
    form: Entity<ProfileForm>,
    saved: bool,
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
        SettingsView {
            app,
            form,
            saved: false,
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
    }
}
