//! The Share dialog: Source, Quality, Audio and Advanced tabs, a live
//! upload estimate and Cancel / Start sharing (Apply while sharing).

use super::{Kind, RudaApp, button, card, muted, title};
use crate::fl;
use crate::share_dialog::{ShareDialog, Tab, mbps};
use crate::state::{Intent, STORE_HEVC_URL};
use crate::theme;
use gpui::{AnyElement, Context, Stateful, div, prelude::*, px};
use ruda_media::{CodecChoice, FPS_CHOICES, ResolutionCap, ShareSettings};
use ruda_proto::Preset;

pub(super) fn preset_name(preset: Preset) -> String {
    match preset {
        Preset::Smooth => fl!("preset-smooth"),
        Preset::Balanced => fl!("preset-balanced"),
        Preset::Light => fl!("preset-light"),
        Preset::Custom => fl!("preset-custom"),
    }
}

fn preset_desc(preset: Preset) -> String {
    match preset {
        Preset::Smooth => fl!("preset-smooth-desc"),
        Preset::Balanced => fl!("preset-balanced-desc"),
        Preset::Light => fl!("preset-light-desc"),
        Preset::Custom => String::new(),
    }
}

fn tab_label(tab: Tab) -> String {
    match tab {
        Tab::Source => fl!("share-tab-source"),
        Tab::Quality => fl!("share-tab-quality"),
        Tab::Audio => fl!("share-tab-audio"),
        Tab::Advanced => fl!("share-tab-advanced"),
    }
}

fn tab_slug(tab: Tab) -> &'static str {
    match tab {
        Tab::Source => "source",
        Tab::Quality => "quality",
        Tab::Audio => "audio",
        Tab::Advanced => "advanced",
    }
}

fn cap_label(cap: ResolutionCap) -> String {
    match cap {
        ResolutionCap::Native => fl!("cap-native"),
        ResolutionCap::P1440 => fl!("cap-1440"),
        ResolutionCap::P1080 => fl!("cap-1080"),
        ResolutionCap::P720 => fl!("cap-720"),
    }
}

fn codec_label(codec: CodecChoice) -> String {
    match codec {
        CodecChoice::Auto => fl!("adv-codec-auto"),
        CodecChoice::H264 => fl!("adv-codec-h264"),
        CodecChoice::Hevc => fl!("adv-codec-hevc"),
    }
}

/// A plain-text tooltip.
struct Hint(gpui::SharedString);

impl gpui::Render for Hint {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(theme::border())
            .bg(theme::elevated())
            .child(self.0.clone())
    }
}

/// Why HEVC cannot be picked, if it cannot: the tooltip text.
fn hevc_reason(dialog: &ShareDialog) -> Option<String> {
    let hevc = dialog.hevc();
    if hevc.available {
        None
    } else if hevc.encoder_missing {
        Some(fl!("adv-codec-hevc-no-encoder"))
    } else {
        Some(fl!(
            "adv-codec-hevc-blocked",
            names = hevc.blockers.join(", ")
        ))
    }
}

/// A choice in a row of them: filled while selected.
fn choice(
    id: &'static str,
    index: usize,
    label: impl Into<gpui::SharedString>,
    selected: bool,
) -> Stateful<gpui::Div> {
    let kind = if selected { Kind::Primary } else { Kind::Ghost };
    button((id, index), label, kind).debug_selector(move || format!("{id}-{index}"))
}

impl RudaApp {
    /// The open Share dialog, if any.
    pub fn share_dialog(&self) -> Option<&ShareDialog> {
        self.dialog.as_ref()
    }

    /// Opens the Share dialog on the live Share's settings, or Balanced.
    pub fn open_share_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(room) = self.room(cx) else { return };
        let sharing = room.sharing;
        let settings = room.share_settings.unwrap_or_default();
        let viewers = room.members.len().saturating_sub(1);
        let hevc = room.hevc.clone();
        self.dialog = Some(ShareDialog::new(settings, sharing, viewers).with_hevc(hevc));
        self.preset_menu = false;
        cx.notify();
    }

    pub fn close_share_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        cx.notify();
    }

    /// Start sharing, or Apply while sharing.
    pub fn confirm_share_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.take() {
            self.send(dialog.confirm(), cx);
        }
        cx.notify();
    }

    fn edit_dialog(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut ShareDialog)) {
        if let Some(dialog) = &mut self.dialog {
            edit(dialog);
            cx.notify();
        }
    }

    pub(super) fn toggle_preset_menu(&mut self, cx: &mut Context<Self>) {
        self.preset_menu = !self.preset_menu;
        cx.notify();
    }

    /// The bottom bar's preset menu: carries on sharing with `preset`.
    pub(super) fn apply_preset(&mut self, preset: Preset, cx: &mut Context<Self>) {
        self.preset_menu = false;
        self.send(Intent::ApplyShare(ShareSettings::from_preset(preset)), cx);
        cx.notify();
    }

    pub(super) fn share_dialog_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(dialog) = self.dialog.clone() else {
            return div().into_any_element();
        };
        let tabs = Tab::ALL.map(|tab| {
            let selected = dialog.tab() == tab;
            let slug = tab_slug(tab);
            button(
                ("share-tab", tab as usize),
                tab_label(tab),
                if selected { Kind::Primary } else { Kind::Ghost },
            )
            .debug_selector(move || format!("share-tab-{slug}"))
            .on_click(
                cx.listener(move |this, _, _, cx| this.edit_dialog(cx, |d| d.select_tab(tab))),
            )
        });
        let body = match dialog.tab() {
            Tab::Source => muted(fl!("share-source-placeholder")).into_any_element(),
            Tab::Audio => muted(fl!("share-audio-placeholder")).into_any_element(),
            Tab::Quality => self.quality_tab(&dialog, cx),
            Tab::Advanced => self.advanced_tab(&dialog, cx),
        };
        let confirm_label = if dialog.sharing() {
            fl!("share-apply")
        } else {
            fl!("share-start")
        };
        let footer = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .debug_selector(|| "share-upload".into())
                    .child(muted(fl!(
                        "share-upload-estimate",
                        rate = dialog.upload_label()
                    ))),
            )
            .child(
                button("share-cancel", fl!("share-cancel"), Kind::Ghost)
                    .debug_selector(|| "share-cancel".into())
                    .on_click(cx.listener(|this, _, _, cx| this.close_share_dialog(cx))),
            )
            .child(
                button("share-confirm", confirm_label, Kind::Primary)
                    .debug_selector(|| "share-confirm".into())
                    .on_click(cx.listener(|this, _, _, cx| this.confirm_share_dialog(cx))),
            );
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000099))
            .child(
                card()
                    .w(px(460.))
                    .gap_3()
                    .child(title(fl!("share-dialog-title")))
                    .child(div().flex().gap_1().children(tabs))
                    .child(div().min_h(px(150.)).child(body))
                    .child(footer),
            )
            .into_any_element()
    }

    fn quality_tab(&self, dialog: &ShareDialog, cx: &mut Context<Self>) -> AnyElement {
        let current = dialog.preset();
        let cards = [Preset::Smooth, Preset::Balanced, Preset::Light].map(|preset| {
            let selected = current == preset;
            div()
                .id(("preset-card", preset as usize))
                .debug_selector(move || format!("preset-card-{}", preset as usize))
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_sm()
                .border_1()
                .border_color(if selected {
                    theme::accent()
                } else {
                    theme::border()
                })
                .cursor_pointer()
                .child(preset_name(preset))
                .child(muted(preset_desc(preset)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.edit_dialog(cx, |d| d.pick_preset(preset))
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().flex().gap_2().children(cards))
            .when(current == Preset::Custom, |d| {
                d.child(muted(preset_name(Preset::Custom)))
            })
            .when_some(dialog.back_to(), |d, preset| {
                d.child(
                    button(
                        "back-to-preset",
                        fl!("preset-back", preset = preset_name(preset)),
                        Kind::Ghost,
                    )
                    .debug_selector(|| "back-to-preset".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.edit_dialog(cx, ShareDialog::back_to_preset)
                    })),
                )
            })
            .into_any_element()
    }

    fn advanced_tab(&self, dialog: &ShareDialog, cx: &mut Context<Self>) -> AnyElement {
        let s = *dialog.settings();
        let row = |label: String| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(100.)).child(label))
        };
        let caps = ResolutionCap::ALL.iter().enumerate().map(|(i, cap)| {
            let cap = *cap;
            choice("adv-cap", i, cap_label(cap), s.cap == cap).on_click(
                cx.listener(move |this, _, _, cx| this.edit_dialog(cx, |d| d.set_cap(cap))),
            )
        });
        let fps = FPS_CHOICES.iter().enumerate().map(|(i, fps)| {
            let fps = *fps;
            choice("adv-fps", i, fps.to_string(), s.fps == fps).on_click(
                cx.listener(move |this, _, _, cx| this.edit_dialog(cx, |d| d.set_fps(fps))),
            )
        });
        let hevc_reason = hevc_reason(dialog);
        let codecs = CodecChoice::ALL.iter().enumerate().map(|(i, codec)| {
            let codec = *codec;
            let disabled = codec == CodecChoice::Hevc && !dialog.hevc_enabled();
            let item = choice("adv-codec", i, codec_label(codec), s.codec == codec);
            if disabled {
                // Unavailable: muted, no click, and a tooltip saying why.
                let reason = gpui::SharedString::from(hevc_reason.clone().unwrap_or_default());
                item.opacity(0.4)
                    .cursor_default()
                    .debug_selector(|| "adv-codec-hevc-disabled".into())
                    .tooltip(move |_, cx| cx.new(|_| Hint(reason.clone())).into())
            } else {
                item.on_click(
                    cx.listener(move |this, _, _, cx| this.edit_dialog(cx, |d| d.set_codec(codec))),
                )
            }
        });
        let store_link =
            (dialog.hevc().store_extension_missing && !dialog.hevc_enabled()).then(|| {
                button(
                    "adv-codec-install",
                    fl!("adv-codec-hevc-install"),
                    Kind::Ghost,
                )
                .debug_selector(|| "adv-codec-install".into())
                .on_click(cx.listener(|_, _, _, cx| cx.open_url(STORE_HEVC_URL)))
            });
        let bitrate = row(fl!("adv-bitrate"))
            .child(
                choice(
                    "adv-bitrate-auto",
                    0,
                    fl!("adv-bitrate-auto"),
                    s.bitrate.is_none(),
                )
                .on_click(
                    cx.listener(|this, _, _, cx| this.edit_dialog(cx, |d| d.set_bitrate(None))),
                ),
            )
            .child(choice("adv-bitrate-down", 0, "−", false).on_click(
                cx.listener(|this, _, _, cx| this.edit_dialog(cx, |d| d.step_bitrate(-1))),
            ))
            .child(
                div()
                    .debug_selector(|| "adv-bitrate-value".into())
                    .child(mbps(u64::from(s.target_bitrate()))),
            )
            .child(choice("adv-bitrate-up", 0, "+", false).on_click(
                cx.listener(|this, _, _, cx| this.edit_dialog(cx, |d| d.step_bitrate(1))),
            ));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row(fl!("adv-resolution")).children(caps))
            .child(row(fl!("adv-fps")).children(fps))
            .child(bitrate)
            .child(row(fl!("adv-codec")).children(codecs))
            .children(store_link)
            .child(row(fl!("adv-cursor")).child(
                choice("adv-cursor", 0, if s.cursor { "✓" } else { "–" }, s.cursor).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.edit_dialog(cx, |d| d.set_cursor(!s.cursor))
                    }),
                ),
            ))
            .into_any_element()
    }
}
