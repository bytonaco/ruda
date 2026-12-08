//! The Profile form: a name and an avatar (an image or a colour). The
//! first-run card and the settings window both show it.

use super::field::TextField;
use super::{Kind, avatar_view, button, muted};
use crate::avatar;
use crate::fl;
use crate::theme;
use gpui::{
    App, Context, Entity, IntoElement, PathPromptOptions, Render, Window, div, prelude::*, px, rgb,
};
use ruda_proto::normalize_name;

/// Largest picked file read into memory.
const MAX_FILE: u64 = 32 * 1024 * 1024;

pub struct ProfileForm {
    name_field: Entity<TextField>,
    /// The 256x256 JPEG the Profile will send, if any.
    avatar: Option<Vec<u8>>,
    /// The last picked file could not be used.
    image_error: bool,
}

impl ProfileForm {
    pub fn new(name: String, avatar: Option<Vec<u8>>, cx: &mut Context<Self>) -> Self {
        let name_field = cx.new(|cx| TextField::localized(name, || fl!("first-run-name"), cx));
        ProfileForm {
            name_field,
            avatar,
            image_error: false,
        }
    }

    /// The name as it will be sent. Empty means the form is not ready.
    pub fn name(&self, cx: &App) -> String {
        normalize_name(self.name_field.read(cx).text())
    }

    pub fn avatar(&self) -> Option<&[u8]> {
        self.avatar.as_deref()
    }

    pub fn image_error(&self) -> bool {
        self.image_error
    }

    /// Uses a picked image file's bytes as the avatar. Returns whether it
    /// could be used.
    pub fn set_image(&mut self, bytes: &[u8], cx: &mut Context<Self>) -> bool {
        let ok = match avatar::from_image(bytes) {
            Ok(jpeg) => {
                self.avatar = Some(jpeg);
                true
            }
            Err(_) => false,
        };
        self.image_error = !ok;
        cx.notify();
        ok
    }

    /// Uses a palette colour as the avatar.
    pub fn set_colour(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(colour) = avatar::PALETTE.get(index) {
            self.avatar = Some(avatar::solid(*colour));
            self.image_error = false;
            cx.notify();
        }
    }

    fn pick_image(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let bytes = std::fs::metadata(path)
                .ok()
                .filter(|m| m.len() <= MAX_FILE)
                .and_then(|_| std::fs::read(path).ok());
            let _ = this.update(cx, |form, cx| {
                if !bytes.is_some_and(|b| form.set_image(&b, cx)) {
                    form.image_error = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl Render for ProfileForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let typed = self.name_field.read(cx).text().to_string();
        let swatches = avatar::PALETTE.iter().enumerate().map(|(i, c)| {
            let fill = rgb(u32::from_be_bytes([0, c[0], c[1], c[2]]));
            div()
                .id(("swatch", i))
                .size(px(18.))
                .rounded_full()
                .bg(fill)
                .cursor_pointer()
                .border_1()
                .border_color(theme::border())
                .on_click(cx.listener(move |this, _, _, cx| this.set_colour(i, cx)))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.name_field.clone())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(avatar_view(&typed, None, self.avatar.as_deref(), 56.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div().flex().child(
                                    button("pick-image", fl!("profile-choose-image"), Kind::Ghost)
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.pick_image(cx)),
                                        ),
                                ),
                            )
                            .child(div().flex().flex_wrap().gap_1().children(swatches)),
                    ),
            )
            .when(self.image_error, |d| {
                d.child(
                    div()
                        .text_size(theme::small_size())
                        .text_color(theme::danger())
                        .child(fl!("profile-image-error")),
                )
            })
            .child(muted(fl!("first-run-note")))
    }
}
