//! A Share in its own window: Keep on top and Back to Room.
//!
//! It draws from the same [`Video`] entity as the Room window, so one decode
//! serves every window showing the Share.

use super::video::Video;
use super::{Icon, Kind, RudaApp, button_icon, name_chip, picture_note, share_picture};
use crate::{fl, theme};
use gpui::{
    App, Bounds, Context, Entity, Render, SharedString, TitlebarOptions, WeakEntity, Window,
    WindowBounds, WindowKind, WindowOptions, div, prelude::*, px, size,
};
use ruda_proto::ShareId;

struct PopOutView {
    app: WeakEntity<RudaApp>,
    video: Entity<Video>,
    share_id: ShareId,
    name: String,
    keep_on_top: bool,
}

/// Opens the window; `None` if the platform refuses.
pub(super) fn open(
    app: WeakEntity<RudaApp>,
    video: Entity<Video>,
    share_id: ShareId,
    name: String,
    keep_on_top: bool,
    cx: &mut App,
) {
    let bounds = Bounds::centered(None, size(px(640.), px(400.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // Frames are drawn the moment they decode, focused or not.
        inactive_frame_interval: None,
        window_min_size: Some(size(px(240.), px(160.))),
        kind: if keep_on_top {
            WindowKind::PopUp
        } else {
            WindowKind::Normal
        },
        titlebar: Some(TitlebarOptions {
            title: Some(name.clone().into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        super::video::exclude_from_capture(window);
        let window_handle = window.window_handle();
        let weak = app.clone();
        let opened = app.clone();
        // The window exists only now; tell the Room window which it is.
        cx.defer(move |cx| {
            opened
                .update(cx, |app, cx| app.popout_opened(share_id, window_handle, cx))
                .ok();
        });
        cx.new(|cx| {
            // Snapshots change the stall note: redraw with the Room window.
            if let Some(app) = app.upgrade() {
                cx.observe(&app, |_, _, cx| cx.notify()).detach();
            }
            // Closing the window with its own close button sends the Share
            // back to the Room grid.
            cx.on_release(move |_, cx| {
                weak.update(cx, |app, cx| app.popout_closed(share_id, window_handle, cx))
                    .ok();
            })
            .detach();
            PopOutView {
                app,
                video,
                share_id,
                name,
                keep_on_top,
            }
        })
    })
    .detach_and_log_err(cx);
}

impl Render for PopOutView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let share_id = self.share_id;
        let picture = share_picture(self.video.read(cx).picture(share_id));
        // Stalls dim here as on the grid tile.
        let (dimmed, note) = self
            .app
            .upgrade()
            .map(|app| {
                let app = app.read(cx);
                (app.share_dimmed(share_id, cx), app.share_note(share_id, cx))
            })
            .unwrap_or_default();
        let on_top = self.keep_on_top;
        let group = SharedString::from("popout");
        let controls = div()
            .absolute()
            .top_2()
            .right_2()
            .flex()
            .gap_1()
            .child(
                button_icon(
                    "keep-on-top",
                    Icon::Pin,
                    fl!("popout-keep-on-top"),
                    if on_top { Kind::Primary } else { Kind::Ghost },
                )
                .debug_selector(|| "keep-on-top".into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let on = !this.keep_on_top;
                    this.app
                        .update(cx, |app, cx| app.set_keep_on_top(share_id, on, cx))
                        .ok();
                })),
            )
            .child(
                button_icon(
                    "back-to-room",
                    Icon::ArrowLeft,
                    fl!("popout-back-to-room"),
                    Kind::Ghost,
                )
                .bg(theme::elevated())
                .debug_selector(|| "back-to-room".into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.app
                        .update(cx, |app, cx| app.back_to_room(share_id, cx))
                        .ok();
                })),
            )
            .child(
                button_icon(
                    "popout-stop-watching",
                    Icon::X,
                    fl!("tile-stop-watching"),
                    Kind::Danger,
                )
                .bg(theme::elevated())
                .debug_selector(|| "popout-stop-watching".into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.app
                        .update(cx, |app, cx| app.stop_watching(share_id, cx))
                        .ok();
                })),
            )
            .opacity(0.)
            .group_hover(group.clone(), |s| s.opacity(1.));
        div()
            .group(group)
            .size_full()
            .relative()
            .bg(gpui::black())
            .text_color(theme::text())
            .text_size(theme::text_size())
            .child(
                div()
                    .size_full()
                    .when(dimmed, |d| d.opacity(0.4))
                    .child(picture),
            )
            .when_some(note, |d, note| d.child(picture_note(note, "popout-note")))
            .child(name_chip(&self.name))
            .child(controls)
    }
}
