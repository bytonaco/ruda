//! The Share dialog: Source, Quality, Audio and Advanced tabs, a live
//! upload estimate and Cancel / Start sharing (Apply while sharing).

use super::{Kind, RudaApp, button, card, muted, title};
use crate::fl;
use crate::permissions;
use crate::share_dialog::{ShareDialog, Tab, mbps};
use crate::source_picker::{self, GridItem};
use crate::state::{Intent, STORE_HEVC_URL, SourceView};
use crate::theme;
use gpui::{AnyElement, Context, Stateful, div, prelude::*, px};
use ruda_capture::audio_apps::App;
use ruda_media::{CodecChoice, FPS_CHOICES, ResolutionCap, ShareSettings, Source, SourceKind};
use ruda_proto::Preset;
use std::time::Duration;

/// "Window · Docs": what a Share captures, as chips and the tab show it.
pub fn source_chip(view: &SourceView) -> String {
    let kind = match view.kind {
        ruda_proto::SourceKind::Display => fl!("source-display"),
        ruda_proto::SourceKind::Window => fl!("source-window"),
    };
    if view.name.is_empty() {
        kind
    } else {
        fl!("source-chip", kind = kind, name = view.name.as_str())
    }
}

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
    /// Before the first Share where the OS asks for capture permission,
    /// the primer comes first. Without a Profile folder to remember it in,
    /// there is no primer.
    pub fn open_share_dialog(&mut self, cx: &mut Context<Self>) {
        let seen = self
            .profile_path
            .as_deref()
            .is_none_or(permissions::primer_seen);
        if permissions::primer_due(permissions::os_asks(), seen) {
            self.primer = true;
            cx.notify();
            return;
        }
        let Some(room) = self.room(cx) else { return };
        let sharing = room.sharing;
        let settings = room.share_settings.unwrap_or_default();
        let viewers = room.members.len().saturating_sub(1);
        let hevc = room.hevc.clone();
        let mut dialog = ShareDialog::new(settings, sharing, viewers)
            .with_hevc(hevc)
            .with_audio_apps(room.share_audio_apps.clone());
        dialog.set_current(room.share_source.clone().filter(|_| sharing));
        let per_app = dialog.per_app();
        self.dialog = Some(dialog);
        self.preset_menu = false;
        if per_app {
            self.watch_audio_apps(cx);
        }
        cx.notify();
    }

    /// Where the per-app list comes from; tests pretend a process table.
    pub fn set_audio_app_lister(&mut self, lister: fn() -> Vec<App>) {
        self.audio_app_lister = lister;
    }

    /// Refreshes the per-app list about once a second while the dialog is
    /// open in per-app mode.
    fn watch_audio_apps(&mut self, cx: &mut Context<Self>) {
        if self.apps_task.is_some() {
            return;
        }
        let lister = self.audio_app_lister;
        self.apps_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let apps = cx
                    .background_executor()
                    .spawn(async move { lister() })
                    .await;
                let open = this
                    .update(cx, |app, cx| {
                        let open = app.dialog.as_ref().is_some_and(ShareDialog::per_app);
                        if open {
                            app.edit_dialog(cx, |d| d.refresh_apps(apps));
                        } else {
                            app.apps_task = None;
                        }
                        open
                    })
                    .unwrap_or(false);
                if !open {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        }));
    }

    fn set_per_app(&mut self, on: bool, cx: &mut Context<Self>) {
        self.edit_dialog(cx, |d| d.set_per_app(on));
        if on {
            self.watch_audio_apps(cx);
        }
    }

    /// The per-app audio switch and, when on, the list of apps.
    fn per_app_rows(&self, dialog: &ShareDialog, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if !dialog.audio() {
            return Vec::new();
        }
        let on = dialog.per_app();
        let mut out = vec![
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(100.)).child(fl!("adv-per-app")))
                .child(
                    choice("adv-per-app", 0, if on { "✓" } else { "–" }, on)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_per_app(!on, cx))),
                )
                .into_any_element(),
        ];
        if !on {
            return out;
        }
        out.push(muted(fl!("adv-per-app-desc")).into_any_element());
        let rows = dialog.app_rows();
        if rows.is_empty() {
            out.push(muted(fl!("audio-app-none")).into_any_element());
        }
        for (i, row) in rows.into_iter().enumerate() {
            let key = row.key.clone();
            let label = if row.running {
                None
            } else {
                Some(fl!("audio-app-gone"))
            };
            out.push(
                div()
                    .id(("audio-app", i))
                    .debug_selector(move || format!("audio-app-{i}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .child(div().w(px(16.)).child(if row.checked { "✓" } else { "" }))
                    .child(div().flex_1().child(row.name.clone()))
                    .children(row.playing.then(|| {
                        div()
                            .debug_selector(move || format!("audio-app-playing-{i}"))
                            .child(muted(fl!("audio-app-playing")))
                    }))
                    .children(label.map(muted))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_dialog(cx, |d| d.toggle_app(&key))
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// The Source picked in the open Share dialog, if any.
    pub fn picked_source(&self) -> Option<&Source> {
        self.dialog.as_ref().and_then(ShareDialog::picked)
    }

    /// Picks a Source in the open dialog: Start sharing, or Apply, uses it.
    pub fn pick_source(&mut self, source: Source, cx: &mut Context<Self>) {
        self.edit_dialog(cx, |d| d.pick_source(source));
    }

    /// The Source grid as last drawn.
    pub fn source_grid(&self) -> Vec<Source> {
        self.source_grid.iter().map(|i| i.source.clone()).collect()
    }

    /// Fills the grid, e.g. from a refresh.
    pub fn set_source_grid(&mut self, items: Vec<GridItem>, cx: &mut Context<Self>) {
        self.source_grid = items;
        cx.notify();
    }

    /// The bottom bar's Change Source. Where the OS has a picker it opens
    /// and the pick changes the live Share at once; elsewhere the dialog
    /// opens on its Source tab, where Apply changes it.
    pub(super) fn change_source(&mut self, cx: &mut Context<Self>) {
        if source_picker::SYSTEM_PICKER {
            self.open_system_picker(false, cx);
        } else {
            self.open_share_dialog(cx);
            self.select_source_tab(cx);
        }
    }

    /// Opens the system picker; the pick goes to the open dialog, or to the
    /// live Share when `into_dialog` is false.
    fn open_system_picker(&mut self, into_dialog: bool, cx: &mut Context<Self>) {
        let (tx, rx) = std::sync::mpsc::channel();
        if !source_picker::open_system(move |source| {
            let _ = tx.send(source);
        }) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                match rx.try_recv() {
                    Ok(Some(source)) => {
                        let _ = this.update(cx, |app, cx| {
                            if into_dialog {
                                app.pick_source(source, cx);
                            } else {
                                app.send(Intent::PickSource(source), cx);
                            }
                        });
                        return;
                    }
                    Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await
                    }
                }
            }
        })
        .detach();
    }

    /// Shows the Source tab; without a system picker its grid starts
    /// refreshing, about once a second, while the dialog is open.
    fn select_source_tab(&mut self, cx: &mut Context<Self>) {
        self.edit_dialog(cx, |d| d.select_tab(Tab::Source));
        if source_picker::SYSTEM_PICKER || self.grid_task.is_some() {
            return;
        }
        self.grid_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let items = cx
                    .background_executor()
                    .spawn(async { source_picker::grid_items() })
                    .await;
                let open = this
                    .update(cx, |app, cx| {
                        let open = app.dialog.is_some();
                        if open {
                            app.set_source_grid(items, cx);
                        } else {
                            app.grid_task = None;
                        }
                        open
                    })
                    .unwrap_or(false);
                if !open {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
        }));
    }

    /// The primer's Continue: it is not shown again, and the Share dialog
    /// opens.
    pub fn primer_continue(&mut self, cx: &mut Context<Self>) {
        self.primer = false;
        if let Some(path) = self.profile_path.as_deref()
            && let Err(e) = permissions::save_primer_seen(path)
        {
            tracing::warn!("could not remember the capture primer: {e}");
        }
        self.open_share_dialog(cx);
    }

    pub(super) fn primer_view(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000099))
            .child(
                card()
                    .w(px(420.))
                    .gap_3()
                    .debug_selector(|| "capture-primer".into())
                    .child(title(fl!("primer-title")))
                    .child(muted(fl!("primer-body")))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                button(
                                    "primer-open-settings",
                                    fl!("share-open-settings"),
                                    Kind::Ghost,
                                )
                                .debug_selector(|| "primer-open-settings".into())
                                .on_click(|_, _, cx| cx.open_url(permissions::PRIMER_SETTINGS_URL)),
                            )
                            .child(
                                button("primer-continue", fl!("primer-continue"), Kind::Primary)
                                    .debug_selector(|| "primer-continue".into())
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.primer_continue(cx)),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub fn close_share_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = None;
        cx.notify();
    }

    /// Start sharing, or Apply while sharing.
    pub fn confirm_share_dialog(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.take() {
            for intent in dialog.intents() {
                self.send(intent, cx);
            }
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
        // The Share's audio stays as it is.
        let audio = self
            .room(cx)
            .and_then(|r| r.share_settings)
            .is_some_and(|s| s.audio);
        let mut settings = ShareSettings::from_preset(preset);
        settings.audio = audio;
        self.send(Intent::ApplyShare(settings), cx);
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
            .on_click(cx.listener(move |this, _, _, cx| {
                if tab == Tab::Source {
                    this.select_source_tab(cx);
                } else {
                    this.edit_dialog(cx, |d| d.select_tab(tab));
                }
            }))
        });
        let body = match dialog.tab() {
            Tab::Source => self.source_tab(&dialog, cx),
            Tab::Audio => self.audio_tab(&dialog, cx),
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

    fn audio_tab(&self, dialog: &ShareDialog, cx: &mut Context<Self>) -> AnyElement {
        let on = dialog.audio();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(fl!("share-audio-switch")))
                    .child(
                        choice("share-audio", 0, if on { "✓" } else { "–" }, on).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.edit_dialog(cx, |d| d.set_audio(!on))
                            }),
                        ),
                    ),
            )
            .child(muted(fl!("share-audio-desc")))
            // macOS denies the audio tap silently: no sound, no error.
            .when(on && permissions::os_asks(), |d| {
                d.child(
                    div()
                        .id("share-audio-permissions")
                        .debug_selector(|| "share-audio-permissions".into())
                        .cursor_pointer()
                        .text_color(theme::muted())
                        .child(fl!("share-audio-check-permissions"))
                        .on_click(|_, _, cx| cx.open_url(permissions::PRIMER_SETTINGS_URL)),
                )
            })
            .into_any_element()
    }

    fn source_tab(&self, dialog: &ShareDialog, cx: &mut Context<Self>) -> AnyElement {
        let shown = match dialog.source() {
            Some(view) => source_chip(&view),
            None => fl!("source-main-display"),
        };
        let current = div()
            .debug_selector(|| "source-current".into())
            .child(fl!("source-current", name = shown));
        if source_picker::SYSTEM_PICKER {
            return div()
                .flex()
                .flex_col()
                .gap_2()
                .child(current)
                .child(
                    button("source-choose", fl!("source-choose"), Kind::Primary)
                        .debug_selector(|| "source-choose".into())
                        .on_click(cx.listener(|this, _, _, cx| this.open_system_picker(true, cx))),
                )
                .into_any_element();
        }
        let picked = dialog.picked().cloned();
        let card_for = |i: usize, item: &GridItem| {
            let selected = picked
                .as_ref()
                .is_some_and(|p| p.kind == item.source.kind && p.id == item.source.id);
            let source = item.source.clone();
            let kind = match item.source.kind {
                SourceKind::Display => fl!("source-display"),
                SourceKind::Window => fl!("source-window"),
            };
            div()
                .id(("source-card", i))
                .debug_selector(move || format!("source-card-{i}"))
                .w(px(130.))
                .flex()
                .flex_col()
                .gap_1()
                .p_1()
                .rounded_sm()
                .border_1()
                .border_color(if selected {
                    theme::accent()
                } else {
                    theme::border()
                })
                .cursor_pointer()
                .child(match &item.thumb {
                    Some(image) => gpui::img(image.clone())
                        .w(px(120.))
                        .h(px(68.))
                        .object_fit(gpui::ObjectFit::Contain)
                        .into_any_element(),
                    None => div().w(px(120.)).h(px(68.)).into_any_element(),
                })
                .child(
                    div()
                        .text_size(theme::small_size())
                        .overflow_hidden()
                        .child(item.source.name.clone()),
                )
                .child(muted(kind))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_source(source.clone(), cx)))
        };
        let cards: Vec<_> = self
            .source_grid
            .iter()
            .enumerate()
            .map(|(i, item)| card_for(i, item))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(current)
            .child(if cards.is_empty() {
                muted(fl!("source-none-found")).into_any_element()
            } else {
                div()
                    .id("source-grid")
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .max_h(px(260.))
                    .overflow_y_scroll()
                    .children(cards)
                    .into_any_element()
            })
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
            .children(self.per_app_rows(dialog, cx))
            .into_any_element()
    }
}
