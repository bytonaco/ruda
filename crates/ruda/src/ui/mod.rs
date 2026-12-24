//! The app window, prototype variant A (#14): first-run card, Home, the
//! joiner's waiting card and the Room window with admission cards.
//!
//! Views only read the [`RoomStore`] entity and send [`Intent`]s through
//! it; the view-model methods are what tests assert on.

mod field;
mod icons;
mod language;
mod layout;
mod popout;
mod profile_form;
mod settings;
mod share_dialog;
mod titlebar;
use crate::source_picker::GridItem;
use share_dialog::preset_name;
pub mod video;

pub use icons::{Assets, Icon, icon};
pub use layout::grid_rows;
pub use profile_form::ProfileForm;
pub use settings::SettingsView;
pub use titlebar::options as titlebar_options;

use crate::avatar;
use crate::diagnostics::Report;
use crate::fingerprint;
use crate::fl;
use crate::i18n::{self, Language};
use crate::link;
use crate::logging::{self, LogLevel};
use crate::network::{Connection, InvalidRelay, parse_relays};
use crate::peers::{display_name, format_date};
use crate::permissions;
use crate::profile;
use crate::share_dialog::{ShareDialog, share_timer};
use crate::sounds::{self, RoomSounds, Sound};
use crate::state::{
    Intent, InviteState, JoinOutcome, MemberLink, Phase, RoomStore, RoomView, ShareProblem,
};
use crate::theme;
use crate::update::Updater;
use crate::update_policy::Trigger;
use field::TextField;
use gpui::{
    AnyElement, AnyWindowHandle, App, ClipboardItem, Context, Entity, SharedString, Task, Window,
    WindowBounds, WindowHandle, WindowOptions, div, img, prelude::*, px, rgb, size,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use ruda_media::ShareSettings;
use ruda_proto::{Delivery, EndpointId, Invite, Preset, ShareId, initials, normalize_name};
use ruda_room::MAX_MEMBERS;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use video::Video;

/// One join request as the Room Owner's card shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionCard {
    pub peer: EndpointId,
    /// "Nickname (Profile name)" when they differ.
    pub name: String,
    pub countdown: String,
    pub fingerprint: FingerprintView,
    /// This device has shared a Room with them before.
    pub known: bool,
    pub nickname: Option<String>,
    /// "Known Peer", "Known Peer: <nickname>" or "First-time".
    pub badge: String,
    /// "was: <old name>" when the cached Profile name differs.
    pub was: Option<String>,
}

/// A Fingerprint as shown: the emoji, and their names to read aloud.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FingerprintView {
    pub glyphs: String,
    pub names: String,
}

impl FingerprintView {
    fn of(id: &EndpointId) -> Self {
        FingerprintView {
            glyphs: fingerprint::glyphs(id),
            names: fingerprint::names(&crate::i18n::current_language(), id),
        }
    }
}

/// One Known Peer in the Home list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownPeerRow {
    pub peer: EndpointId,
    /// "Nickname (Profile name)" when they differ.
    pub name: String,
    /// `YYYY-MM-DD`.
    pub last_seen: String,
}

/// One Known Peer the Room Owner can invite from the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteRow {
    pub peer: EndpointId,
    /// "Nickname (Profile name)" when they differ.
    pub name: String,
    /// How the offer went, once one was sent.
    pub status: Option<String>,
}

/// An Invite a Known Peer offered this Peer, with its Join and Dismiss.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferCard {
    pub from: EndpointId,
    /// "<name> invited you to a Room".
    pub title: String,
    /// Joining would leave the Room this Peer is in: ask first.
    pub confirm_leave: bool,
}

/// The joiner's card while knocking, and how the knock ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitingCard {
    /// `countdown` is `None` until the Room Owner has the request.
    Waiting {
        countdown: Option<String>,
    },
    Ended(JoinOutcome),
}

/// The Room sidebar: every Member, the count out of 8, and the Room
/// Owner's pending join requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sidebar {
    /// Room Owner first.
    pub members: Vec<String>,
    pub count: String,
    /// Names waiting for admission, oldest first.
    pub waiting: Vec<String>,
}

/// One Member in the sidebar: a red ring while sharing, and a Watch
/// toggle on another Member's Share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberRow {
    pub name: String,
    pub sharing: bool,
    pub watch: Option<WatchToggle>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchToggle {
    pub share_id: ShareId,
    /// Shows "Watching"; a click stops watching.
    pub watching: bool,
    /// Its codec is unknown here: the row says "Can't play this Share"
    /// instead of offering Watch.
    pub unsupported: bool,
}

/// The Room's bottom bar: Share screen or Stop sharing, and why the last
/// Share or Watch failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BottomBar {
    pub sharing: bool,
    pub error: Option<String>,
    /// While sharing: the live Share's preset, `Custom` after advanced
    /// changes.
    pub preset: Option<Preset>,
    /// While sharing: the Share timer, `h:mm:ss`.
    pub timer: Option<String>,
    /// While sharing: how many Viewers are watching, "2 Viewers".
    pub viewers: Option<String>,
}

/// One watched Share on the stage, with its Sharer's name chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub share_id: ShareId,
    pub name: String,
    /// A decoded frame is ready to draw.
    pub has_frame: bool,
    /// Frozen on the last frame, or dimmed and reconnecting.
    pub stall: ruda_media::Tile,
    /// How much of the Share our path gets.
    pub delivery: Delivery,
    /// Live, paused by its Sharer's closed Source, or minimised.
    pub status: ruda_proto::ShareStatus,
    /// The decoder gave out: "Can't play this Share · Retry".
    pub failed: bool,
}

/// `m:ss` left, rounded up so it reads 0:00 only once time is up.
pub fn countdown(left: Duration) -> String {
    let secs = left.as_millis().div_ceil(1000);
    format!("{}:{:02}", secs / 60, secs % 60)
}

pub struct RudaApp {
    store: Entity<RoomStore>,
    name: Option<String>,
    /// This Peer's own avatar: the 256x256 JPEG, if it has one.
    avatar: Option<Vec<u8>>,
    profile_path: Option<PathBuf>,
    language: Language,
    form: Entity<ProfileForm>,
    settings: Option<WindowHandle<SettingsView>>,
    log_level: LogLevel,
    /// Own Relays and the portmapper toggle; they apply at the next start.
    connection: Connection,
    /// Sounds for Room and Share events are on.
    sounds_on: bool,
    sounds: RoomSounds,
    /// Plays a sound; nothing until [`Self::play_sounds_with`].
    play_sound: Box<dyn Fn(Sound)>,
    invite_field: Entity<TextField>,
    invite_invalid: bool,
    /// The Known Peer being renamed, and its field.
    renaming: Option<(EndpointId, Entity<TextField>)>,
    copied: bool,
    /// The Invite was just reset; shown on its button until the next copy.
    invite_reset: bool,
    /// The sidebar's Known Peer list is open.
    inviting: bool,
    /// The offer whose Join waits for a click that confirms leaving the Room.
    confirm_leave: Option<EndpointId>,
    video: Entity<Video>,
    /// The Share filling the Room window, if any.
    fullscreen: Option<ShareId>,
    popouts: BTreeMap<ShareId, PopOut>,
    /// The open Share dialog.
    dialog: Option<ShareDialog>,
    /// The capture permission primer shows, before the first Share.
    primer: bool,
    /// The bottom bar's preset menu is open.
    preset_menu: bool,
    /// The Source grid of the dialog's Source tab, where the OS has no
    /// picker of its own.
    source_grid: Vec<GridItem>,
    /// The grid refresh loop, while the Source tab shows.
    grid_task: Option<Task<()>>,
    /// Lists the apps for per-app audio; the platform's, or a test's.
    audio_app_lister: fn() -> Vec<ruda_capture::audio_apps::App>,
    /// The per-app list refresh loop, while the dialog is in per-app mode.
    apps_task: Option<Task<()>>,
    _ticker: Task<()>,
}

/// One Share in its own window.
struct PopOut {
    /// Known once the window exists.
    handle: Option<AnyWindowHandle>,
    keep_on_top: bool,
}

impl RudaApp {
    /// `name` is the saved Profile name; `None` shows the first-run card,
    /// which saves to `profile_path` when given.
    pub fn new(
        store: Entity<RoomStore>,
        name: Option<String>,
        profile_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        init(cx);
        cx.observe(&store, |this: &mut Self, store, cx| {
            // Frames of Shares no longer watched are let go.
            let watched: Vec<ShareId> = match &store.read(cx).snapshot().phase {
                Phase::Room(room) => room
                    .shares
                    .iter()
                    .filter(|s| s.watching)
                    .map(|s| s.share_id)
                    .collect(),
                _ => Vec::new(),
            };
            this.video
                .update(cx, |v, cx| v.retain(|id| watched.contains(&id), cx));
            this.retain_layout(&watched, cx);
            let store = store.read(cx);
            // Followed while off too, so turning them on is silent.
            if let Some(sound) = this.sounds.next(store.now(), store.snapshot())
                && this.sounds_on
            {
                (this.play_sound)(sound);
            }
            cx.notify();
        })
        .detach();
        let video = cx.new(|_| Video::default());
        cx.observe(&video, |_, _, cx| cx.notify()).detach();
        let prefill = name.clone().unwrap_or_else(profile::os_name);
        let avatar = profile_path.as_deref().and_then(profile::load_avatar);
        let log_level = profile_path
            .as_deref()
            .map(logging::load_level)
            .unwrap_or_default();
        let language = profile_path
            .as_deref()
            .and_then(profile::load_language)
            .unwrap_or_default();
        let connection = profile_path
            .as_deref()
            .map(Connection::load)
            .unwrap_or_default();
        let sounds_on = profile_path.as_deref().is_none_or(sounds::load);
        let first_avatar = avatar.clone();
        let form = cx.new(|cx| ProfileForm::new(prefill, first_avatar, cx));
        let invite_field =
            cx.new(|cx| TextField::localized(String::new(), || fl!("home-join-placeholder"), cx));
        // Countdowns redraw once a second.
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        RudaApp {
            store,
            name,
            avatar,
            profile_path,
            language,
            form,
            settings: None,
            log_level,
            connection,
            sounds_on,
            sounds: RoomSounds::default(),
            play_sound: Box::new(|_| {}),
            invite_field,
            invite_invalid: false,
            renaming: None,
            copied: false,
            invite_reset: false,
            inviting: false,
            confirm_leave: None,
            video,
            fullscreen: None,
            popouts: BTreeMap::new(),
            dialog: None,
            primer: false,
            preset_menu: false,
            source_grid: Vec::new(),
            grid_task: None,
            audio_app_lister: crate::audio_apps::running_apps,
            apps_task: None,
            _ticker: ticker,
        }
    }

    fn room<'a>(&self, cx: &'a App) -> Option<&'a RoomView> {
        match &self.store.read(cx).snapshot().phase {
            Phase::Room(room) => Some(room),
            _ => None,
        }
    }

    pub fn admission_cards(&self, cx: &App) -> Vec<AdmissionCard> {
        let now = self.store.read(cx).now();
        let Some(room) = self.room(cx).filter(|r| r.owner) else {
            return Vec::new();
        };
        let known = &self.store.read(cx).snapshot().known;
        room.requests
            .iter()
            .map(|r| {
                let cached = known.iter().find(|k| k.id == r.peer);
                let nickname = cached.and_then(|k| k.nickname.clone());
                let badge = match (cached, &nickname) {
                    (None, _) => fl!("admission-badge-first"),
                    (Some(_), None) => fl!("admission-badge-known"),
                    (Some(_), Some(nick)) => {
                        fl!("admission-badge-known-nickname", nickname = nick.as_str())
                    }
                };
                AdmissionCard {
                    peer: r.peer,
                    name: display_name(nickname.as_deref(), &r.name),
                    countdown: countdown(r.deadline.saturating_sub(now)),
                    fingerprint: FingerprintView::of(&r.peer),
                    known: cached.is_some(),
                    nickname,
                    badge,
                    was: cached
                        .filter(|k| k.name != r.name)
                        .map(|k| fl!("admission-was", name = k.name.as_str())),
                }
            })
            .collect()
    }

    /// This Peer's own Fingerprint, for the joiner to read out while the
    /// Room Owner decides.
    pub fn own_fingerprint(&self, cx: &App) -> Option<FingerprintView> {
        let id = self.store.read(cx).snapshot().local?;
        Some(FingerprintView::of(&id))
    }

    /// Known Peers, most recently seen first.
    pub fn known_peers(&self, cx: &App) -> Vec<KnownPeerRow> {
        let mut known = self.store.read(cx).snapshot().known.clone();
        known.sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then(a.name.cmp(&b.name)));
        known
            .into_iter()
            .map(|k| KnownPeerRow {
                peer: k.id,
                name: display_name(k.nickname.as_deref(), &k.name),
                last_seen: format_date(k.last_seen),
            })
            .collect()
    }

    /// Known Peers the Room Owner can still invite: not in the Room yet.
    pub fn invitable_peers(&self, cx: &App) -> Vec<InviteRow> {
        let Some(room) = self.room(cx).filter(|r| r.owner) else {
            return Vec::new();
        };
        let mut known = self.store.read(cx).snapshot().known.clone();
        known.sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then(a.name.cmp(&b.name)));
        known
            .into_iter()
            .filter(|k| !room.member_ids.contains(&k.id))
            .map(|k| InviteRow {
                peer: k.id,
                name: display_name(k.nickname.as_deref(), &k.name),
                status: room.invites.iter().find(|(id, _)| *id == k.id).map(
                    |(_, state)| match state {
                        InviteState::Sending => fl!("invite-peer-sending"),
                        InviteState::Sent => fl!("invite-peer-sent"),
                        InviteState::Failed => fl!("invite-peer-failed"),
                    },
                ),
            })
            .collect()
    }

    /// Offers the Room Owner's Invite to a Known Peer.
    pub fn invite_known_peer(&mut self, peer: EndpointId, cx: &mut Context<Self>) {
        self.send(Intent::InviteKnownPeer(peer), cx);
    }

    /// Invites Known Peers offered this Peer, oldest first.
    pub fn invite_offers(&self, cx: &App) -> Vec<OfferCard> {
        self.store
            .read(cx)
            .snapshot()
            .offers
            .iter()
            .map(|o| OfferCard {
                from: o.from,
                title: fl!("invite-offer-title", name = o.name.as_str()),
                confirm_leave: self.confirm_leave == Some(o.from),
            })
            .collect()
    }

    /// Join knocks with the offered Invite. Inside a Room it asks first:
    /// the second click leaves that Room and knocks.
    pub fn join_offer(&mut self, from: EndpointId, cx: &mut Context<Self>) {
        let Some(name) = self.name.clone() else {
            return;
        };
        let Some(invite) = self
            .store
            .read(cx)
            .snapshot()
            .offers
            .iter()
            .find(|o| o.from == from)
            .map(|o| o.invite.clone())
        else {
            return;
        };
        if self.room(cx).is_some() && self.confirm_leave != Some(from) {
            self.confirm_leave = Some(from);
            cx.notify();
            return;
        }
        self.confirm_leave = None;
        self.copied = false;
        self.send(Intent::Join { invite, name }, cx);
    }

    pub fn dismiss_offer(&mut self, from: EndpointId, cx: &mut Context<Self>) {
        if self.confirm_leave == Some(from) {
            self.confirm_leave = None;
        }
        self.send(Intent::DismissInvite(from), cx);
    }

    /// The cards that float over Home and the Room for each offer.
    fn offers_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cards = self.invite_offers(cx);
        if cards.is_empty() {
            return None;
        }
        let items = cards.into_iter().enumerate().map(|(i, c)| {
            let from = c.from;
            let (label, hint) = if c.confirm_leave {
                (
                    fl!("invite-offer-leave-and-join"),
                    fl!("invite-offer-leave-first"),
                )
            } else {
                (fl!("invite-offer-join"), fl!("invite-offer-body"))
            };
            card()
                .w(px(320.))
                .child(title(c.title))
                .child(muted(hint))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button_icon(("join-offer", i), Icon::LogIn, label, Kind::Primary)
                                .debug_selector(move || format!("join-offer-{i}"))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.join_offer(from, cx)),
                                ),
                        )
                        .child(
                            button_icon(
                                ("dismiss-offer", i),
                                Icon::X,
                                fl!("invite-offer-dismiss"),
                                Kind::Ghost,
                            )
                            .debug_selector(move || format!("dismiss-offer-{i}"))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.dismiss_offer(from, cx)),
                            ),
                        ),
                )
        });
        Some(
            div()
                .absolute()
                .top_2()
                .right_2()
                .flex()
                .flex_col()
                .gap_2()
                .children(items)
                .into_any_element(),
        )
    }

    /// Gives a Known Peer a local Nickname; blank clears it.
    pub fn set_nickname(&mut self, peer: EndpointId, nickname: String, cx: &mut Context<Self>) {
        self.send(Intent::SetNickname { peer, nickname }, cx);
    }

    /// Deletes a Known Peer and its avatar.
    pub fn forget(&mut self, peer: EndpointId, cx: &mut Context<Self>) {
        self.send(Intent::Forget(peer), cx);
    }

    fn start_rename(&mut self, peer: EndpointId, cx: &mut Context<Self>) {
        let current = self
            .store
            .read(cx)
            .snapshot()
            .known
            .iter()
            .find(|k| k.id == peer)
            .and_then(|k| k.nickname.clone())
            .unwrap_or_default();
        let field = cx
            .new(|cx| TextField::new(current, fl!("known-peers-nickname-placeholder").into(), cx));
        self.renaming = Some((peer, field));
        cx.notify();
    }

    fn finish_rename(&mut self, cx: &mut Context<Self>) {
        if let Some((peer, field)) = self.renaming.take() {
            let text = field.read(cx).text(cx);
            self.set_nickname(peer, text, cx);
        }
        cx.notify();
    }

    /// The Home card listing Known Peers.
    fn known_peers_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.known_peers(cx);
        let avatars = self.store.read(cx).snapshot().avatars.clone();
        let names: BTreeMap<EndpointId, String> = self
            .store
            .read(cx)
            .snapshot()
            .known
            .iter()
            .map(|k| (k.id, k.name.clone()))
            .collect();
        let items = rows.into_iter().enumerate().map(|(i, row)| {
            let peer = row.peer;
            let profile_name = names.get(&peer).cloned().unwrap_or_default();
            let editing = self
                .renaming
                .as_ref()
                .filter(|(p, _)| *p == peer)
                .map(|(_, f)| f.clone());
            let mut line = div()
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .child(avatar_view(
                    &profile_name,
                    Some(peer),
                    avatars.get(&peer).map(|a| &a[..]),
                    24.,
                ));
            line = match editing {
                Some(field) => line.child(div().flex_1().child(field)).child(
                    button_icon(
                        ("save-nickname", i),
                        Icon::Check,
                        fl!("known-peers-save"),
                        Kind::Primary,
                    )
                    .debug_selector(move || format!("save-nickname-{i}"))
                    .on_click(cx.listener(|this, _, _, cx| this.finish_rename(cx))),
                ),
                None => line
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(shown_name(&row.name))
                            .child(
                                div()
                                    .text_size(theme::small_size())
                                    .text_color(theme::muted())
                                    .child(fl!("known-peers-last-seen", date = row.last_seen)),
                            ),
                    )
                    .child(
                        button_icon(
                            ("rename", i),
                            Icon::Pencil,
                            fl!("known-peers-rename"),
                            Kind::Ghost,
                        )
                        .debug_selector(move || format!("rename-{i}"))
                        .on_click(cx.listener(move |this, _, _, cx| this.start_rename(peer, cx))),
                    ),
            };
            line.child(
                button_icon(
                    ("forget", i),
                    Icon::Trash,
                    fl!("known-peers-forget"),
                    Kind::Danger,
                )
                .debug_selector(move || format!("forget-{i}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.renaming.as_ref().is_some_and(|(p, _)| *p == peer) {
                        this.renaming = None;
                    }
                    this.forget(peer, cx)
                })),
            )
        });
        let empty = items.len() == 0;
        card()
            .child(title(fl!("known-peers-title")))
            .when(empty, |d| d.child(describe(fl!("known-peers-empty"))))
            .child(
                div()
                    .id("known-peers-list")
                    .flex()
                    .flex_col()
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .children(items),
            )
            .into_any_element()
    }

    pub fn sidebar(&self, cx: &App) -> Option<Sidebar> {
        let room = self.room(cx)?;
        Some(Sidebar {
            members: room.members.clone(),
            count: fl!(
                "room-member-count",
                count = room.members.len(),
                max = MAX_MEMBERS
            ),
            waiting: if room.owner {
                room.requests.iter().map(|r| r.name.clone()).collect()
            } else {
                Vec::new()
            },
        })
    }

    /// Where decoded frames go to be drawn.
    pub fn video(&self) -> Entity<Video> {
        self.video.clone()
    }

    pub fn member_rows(&self, cx: &App) -> Vec<MemberRow> {
        let Some(room) = self.room(cx) else {
            return Vec::new();
        };
        room.members
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let id = room.member_ids.get(i).copied();
                let share = room.shares.iter().find(|s| Some(s.sharer) == id);
                MemberRow {
                    name: name.clone(),
                    sharing: share.is_some() || (room.sharing && id == room.local),
                    watch: share.map(|s| WatchToggle {
                        share_id: s.share_id,
                        watching: s.watching,
                        unsupported: s.unsupported,
                    }),
                }
            })
            .collect()
    }

    /// What each Member's Share captures, parallel to
    /// [`member_rows`](Self::member_rows): "Window · Docs". Empty for a
    /// Member who is not sharing or has not said yet.
    pub fn member_sources(&self, cx: &App) -> Vec<Option<String>> {
        let Some(room) = self.room(cx) else {
            return Vec::new();
        };
        room.member_ids
            .iter()
            .map(|id| {
                let view = if Some(*id) == room.local {
                    room.share_source.as_ref().filter(|_| room.sharing)
                } else {
                    room.sources.iter().find(|(s, _)| s == id).map(|(_, v)| v)
                };
                view.map(share_dialog::source_chip)
            })
            .collect()
    }

    pub fn bottom_bar(&self, cx: &App) -> Option<BottomBar> {
        let room = self.room(cx)?;
        let now = self.store.read(cx).now();
        Some(BottomBar {
            sharing: room.sharing,
            preset: room.share_settings.as_ref().map(ShareSettings::preset),
            timer: room
                .share_started
                .filter(|_| room.sharing)
                .map(|at| share_timer(now.saturating_sub(at))),
            viewers: room
                .sharing
                .then(|| fl!("share-viewer-count", count = room.viewers)),
            error: room.share_error.as_ref().map(|e| match e {
                ShareProblem::NoHardware => fl!("share-no-hardware"),
                ShareProblem::Failed(error) => fl!("share-failed", error = error.as_str()),
                ShareProblem::EncoderFailed(_) => fl!("share-encoder-failed"),
                ShareProblem::CaptureRevoked => fl!("share-capture-revoked"),
            }),
        })
    }

    /// The bottom bar's error is fixed in the OS settings: "Open
    /// Settings" instead of "Copy diagnostics".
    fn error_opens_settings(&self, cx: &App) -> bool {
        self.room(cx)
            .is_some_and(|room| room.share_error == Some(ShareProblem::CaptureRevoked))
    }

    /// The Viewers' "Share ended" toast: a watched Share ended.
    pub fn share_ended_toast(&self, cx: &App) -> Option<String> {
        self.room(cx)
            .filter(|room| room.share_ended)
            .map(|_| fl!("share-ended"))
    }

    /// The "Audio stopped" toast: the Share's audio was lost, video goes on.
    pub fn audio_toast(&self, cx: &App) -> Option<String> {
        self.room(cx)
            .filter(|room| room.audio_stopped)
            .map(|_| fl!("audio-stopped"))
    }

    pub fn tiles(&self, cx: &App) -> Vec<Tile> {
        let Some(room) = self.room(cx) else {
            return Vec::new();
        };
        room.shares
            .iter()
            .filter(|s| s.watching && !self.popouts.contains_key(&s.share_id))
            .map(|s| self.tile(room, s, cx))
            .collect()
    }

    fn tile(&self, room: &RoomView, s: &crate::state::ShareView, cx: &App) -> Tile {
        Tile {
            share_id: s.share_id,
            name: s.name.clone(),
            has_frame: self.video.read(cx).frame(s.share_id).is_some(),
            stall: s.stall,
            delivery: s.delivery,
            status: room
                .statuses
                .iter()
                .find(|(sharer, _)| *sharer == s.sharer)
                .map_or(ruda_proto::ShareStatus::Live, |(_, status)| *status),
            failed: s.failed,
        }
    }

    /// The watched Share's tile state wherever it shows: grid, fullscreen
    /// or pop-out.
    fn watched_tile(&self, share_id: ShareId, cx: &App) -> Option<Tile> {
        let room = self.room(cx)?;
        let s = room
            .shares
            .iter()
            .find(|s| s.share_id == share_id && s.watching)?;
        Some(self.tile(room, s, cx))
    }

    /// The note over a watched Share in any view, as [`Self::tile_note`].
    pub fn share_note(&self, share_id: ShareId, cx: &App) -> Option<String> {
        tile_note(&self.watched_tile(share_id, cx)?)
    }

    /// Whether a watched Share shows dimmed in any view.
    pub fn share_dimmed(&self, share_id: ShareId, cx: &App) -> bool {
        self.watched_tile(share_id, cx)
            .is_some_and(|t| tile_dimmed(&t))
    }

    /// "Your window closed" while this Peer's Share is paused because its
    /// Source is gone; Change Source and Stop Share follow it as buttons.
    pub fn source_closed_note(&self, cx: &App) -> Option<String> {
        let room = self.room(cx)?;
        if !matches!(room.share_status, Some(ruda_proto::ShareStatus::Paused(_))) {
            return None;
        }
        Some(match room.share_source.as_ref().map(|s| s.kind) {
            Some(ruda_proto::SourceKind::Display) => fl!("share-display-closed"),
            _ => fl!("share-window-closed"),
        })
    }

    /// The note over tile `i`: "Reconnecting…" once it has dimmed, or
    /// "Connection too slow for this Share" while its Sharer has paused
    /// our path.
    pub fn tile_note(&self, i: usize, cx: &App) -> Option<String> {
        let tile = self.tiles(cx).into_iter().nth(i)?;
        tile_note(&tile)
    }

    /// The badge on tile `i`: "weak connection" on base layer only.
    pub fn tile_badge(&self, i: usize, cx: &App) -> Option<String> {
        let tile = self.tiles(cx).into_iter().nth(i)?;
        tile_badge(tile.delivery)
    }

    /// Non-blocking advice for the Sharer: "N Viewer can't keep up ·
    /// Switch to Light", "upload limited". Rudá never changes the preset.
    pub fn share_hint(&self, cx: &App) -> Option<String> {
        let room = self.room(cx)?;
        let hint = room.hint;
        let mut parts = Vec::new();
        if hint.cant_keep_up > 0 {
            parts.push(fl!("share-hint-cant-keep-up", count = hint.cant_keep_up));
        }
        if hint.switch_to_light {
            parts.push(fl!("share-hint-switch-light"));
        }
        if hint.upload_limited {
            parts.push(fl!("share-hint-upload-limited"));
        }
        (room.sharing && !parts.is_empty()).then(|| parts.join(" · "))
    }

    /// The Share filling the Room window.
    pub fn fullscreen(&self) -> Option<ShareId> {
        self.fullscreen
    }

    pub fn enter_fullscreen(&mut self, share_id: ShareId, cx: &mut Context<Self>) {
        self.fullscreen = Some(share_id);
        cx.notify();
    }

    pub fn exit_fullscreen(&mut self, cx: &mut Context<Self>) {
        self.fullscreen = None;
        cx.notify();
    }

    /// Shares showing in their own windows.
    pub fn popped_out(&self) -> Vec<ShareId> {
        self.popouts.keys().copied().collect()
    }

    pub fn keep_on_top(&self, share_id: ShareId) -> bool {
        self.popouts.get(&share_id).is_some_and(|p| p.keep_on_top)
    }

    /// Moves a Share from the grid into its own window. The same decoded
    /// frames feed it; nothing is re-subscribed.
    pub fn pop_out(&mut self, share_id: ShareId, cx: &mut Context<Self>) {
        let keep_on_top = self.keep_on_top(share_id);
        self.open_popout(share_id, keep_on_top, cx);
    }

    /// Reopens the pop-out window as (not) always above other windows.
    pub fn set_keep_on_top(&mut self, share_id: ShareId, on: bool, cx: &mut Context<Self>) {
        if self.popouts.contains_key(&share_id) {
            self.open_popout(share_id, on, cx);
        }
    }

    /// Closes the pop-out and puts the Share back in the grid.
    pub fn back_to_room(&mut self, share_id: ShareId, cx: &mut Context<Self>) {
        if let Some(handle) = self.popouts.remove(&share_id).and_then(|p| p.handle) {
            close_window(handle, cx);
        }
        cx.notify();
    }

    /// Stops receiving a Share. It is then shown nowhere, and the layout
    /// drops it when the Room state confirms.
    pub fn stop_watching(&mut self, share_id: ShareId, cx: &mut Context<Self>) {
        self.send(Intent::Unwatch(share_id), cx);
    }

    fn open_popout(&mut self, share_id: ShareId, keep_on_top: bool, cx: &mut Context<Self>) {
        let Some(name) = self.room(cx).and_then(|r| {
            r.shares
                .iter()
                .find(|s| s.share_id == share_id && s.watching)
                .map(|s| s.name.clone())
        }) else {
            return;
        };
        let old = self.popouts.remove(&share_id);
        let app = cx.entity().downgrade();
        let video = self.video.clone();
        popout::open(app, video, share_id, name, keep_on_top, cx);
        self.popouts.insert(
            share_id,
            PopOut {
                handle: None,
                keep_on_top,
            },
        );
        if let Some(handle) = old.and_then(|o| o.handle) {
            close_window(handle, cx);
        }
        if self.fullscreen == Some(share_id) {
            self.fullscreen = None;
        }
        cx.notify();
    }

    fn popout_opened(
        &mut self,
        share_id: ShareId,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        match self.popouts.get_mut(&share_id) {
            Some(p) if p.handle.is_none() => p.handle = Some(window),
            // Already closed or replaced before the window came up.
            _ => close_window(window, cx),
        }
    }

    /// The pop-out window went away on its own (the user closed it): the
    /// Share returns to the grid.
    fn popout_closed(
        &mut self,
        share_id: ShareId,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self.popouts.get(&share_id).is_some_and(|p| {
            p.handle
                .is_some_and(|h| h.window_id() == window.window_id())
        }) {
            self.popouts.remove(&share_id);
            cx.notify();
        }
    }

    /// Forgets layout of Shares no longer watched; their pop-outs close.
    fn retain_layout(&mut self, watched: &[ShareId], cx: &mut Context<Self>) {
        if self.fullscreen.is_some_and(|id| !watched.contains(&id)) {
            self.fullscreen = None;
        }
        let gone: Vec<ShareId> = self
            .popouts
            .keys()
            .filter(|id| !watched.contains(id))
            .copied()
            .collect();
        for id in gone {
            if let Some(handle) = self.popouts.remove(&id).and_then(|p| p.handle) {
                close_window(handle, cx);
            }
        }
    }

    /// Each Members row's link note, Room Owner first: `None` when fine.
    pub fn member_links(&self, cx: &App) -> Vec<Option<String>> {
        let Some(room) = self.room(cx) else {
            return Vec::new();
        };
        room.members
            .iter()
            .enumerate()
            .map(
                |(i, name)| match room.links.get(i).copied().unwrap_or_default() {
                    MemberLink::Ok => None,
                    MemberLink::Reconnecting => Some(fl!("room-member-reconnecting")),
                    MemberLink::CantReach => Some(fl!("room-cant-reach", name = name.as_str())),
                },
            )
            .collect()
    }

    /// The Room-wide notice while links are down: the Room Owner's
    /// countdown, or this Member reconnecting.
    pub fn room_banner(&self, cx: &App) -> Option<String> {
        let now = self.store.read(cx).now();
        let room = self.room(cx)?;
        if let Some(ends_at) = room.owner_away {
            let time = countdown(ends_at.saturating_sub(now));
            return Some(fl!("room-owner-away", time = time));
        }
        room.reconnecting.then(|| fl!("room-reconnecting"))
    }

    pub fn waiting_card(&self, cx: &App) -> Option<WaitingCard> {
        let store = self.store.read(cx);
        match &store.snapshot().phase {
            Phase::Joining(j) => Some(WaitingCard::Waiting {
                countdown: j.deadline.map(|d| countdown(d.saturating_sub(store.now()))),
            }),
            Phase::JoinEnded(outcome) => Some(WaitingCard::Ended(*outcome)),
            Phase::Home | Phase::Room(_) => None,
        }
    }

    /// The Room's name: its Room Owner's, as no other is sent yet.
    pub fn room_title(&self, cx: &App) -> Option<String> {
        let owner = self.room(cx)?.members.first()?;
        Some(fl!("room-name", owner = owner.as_str()))
    }

    /// A `ruda://` link was opened: put it in the join field, ready to Join.
    pub fn open_link(&mut self, url: &str, cx: &mut Context<Self>) {
        self.invite_field
            .update(cx, |f, cx| f.set_text(url.trim().to_string(), cx));
        self.invite_invalid = false;
        cx.notify();
    }

    pub fn invite_text(&self, cx: &App) -> String {
        self.invite_field.read(cx).text(cx)
    }

    fn send(&self, intent: Intent, cx: &App) {
        self.store.read(cx).send(intent);
    }

    /// The first-run card's Continue.
    fn save_name(&mut self, cx: &mut Context<Self>) {
        let (name, avatar) = {
            let form = self.form.read(cx);
            (form.name(cx), form.avatar().map(<[u8]>::to_vec))
        };
        if name.is_empty() {
            return;
        }
        self.save_profile(name, avatar, cx);
    }

    /// Keeps the Profile on this device and tells the Room driver, which
    /// sends it to everyone live.
    pub fn save_profile(&mut self, name: String, avatar: Option<Vec<u8>>, cx: &mut Context<Self>) {
        let name = normalize_name(&name);
        if name.is_empty() {
            return;
        }
        if let Some(path) = &self.profile_path {
            if let Err(e) = profile::save(path, &name) {
                eprintln!("could not save the Profile: {e}");
            }
            if let Err(e) = profile::save_avatar(path, avatar.as_deref()) {
                eprintln!("could not save the avatar: {e}");
            }
        }
        self.send(
            Intent::SetProfile {
                name: name.clone(),
                avatar: avatar.clone(),
            },
            cx,
        );
        self.name = Some(name);
        self.avatar = avatar;
        cx.notify();
    }

    /// The saved connection settings.
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Keeps own Relays (blank for n0's) and the portmapper choice on this
    /// device. They apply the next time Rudá starts. A bad URL changes
    /// nothing.
    pub fn set_connection(
        &mut self,
        relays: &str,
        portmapper: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), InvalidRelay> {
        let connection = Connection {
            relays: parse_relays(relays)?,
            portmapper,
        };
        if let Some(path) = &self.profile_path
            && let Err(e) = connection.save(path)
        {
            tracing::warn!("could not save the connection settings: {e}");
        }
        self.connection = connection;
        cx.notify();
        Ok(())
    }

    /// Each Members row's relayed note, Room Owner first: set while that
    /// connection goes through a Relay.
    pub fn member_relay_tips(&self, cx: &App) -> Vec<Option<String>> {
        let Some(room) = self.room(cx) else {
            return Vec::new();
        };
        (0..room.members.len())
            .map(|i| {
                room.relayed
                    .get(i)
                    .copied()
                    .unwrap_or(false)
                    .then(|| fl!("member-relayed-tip"))
            })
            .collect()
    }

    /// "Your relay is unreachable · Settings", while the user's own Relays
    /// are set and none answers. n0's are never a fallback.
    pub fn relay_banner(&self, cx: &App) -> Option<String> {
        self.store
            .read(cx)
            .snapshot()
            .relay_unreachable
            .then(|| fl!("relay-unreachable"))
    }

    /// The note under a weak or paused tile when our path to its Sharer is
    /// relayed: it points at the own-Relay setting.
    pub fn tile_relay_hint(&self, i: usize, cx: &App) -> Option<String> {
        let tile = self.tiles(cx).into_iter().nth(i)?;
        if tile.delivery == Delivery::Full {
            return None;
        }
        let room = self.room(cx)?;
        let sharer = room
            .shares
            .iter()
            .find(|s| s.share_id == tile.share_id)?
            .sharer;
        let at = room.member_ids.iter().position(|id| *id == sharer)?;
        room.relayed
            .get(at)
            .copied()
            .unwrap_or(false)
            .then(|| fl!("tile-relay-hint"))
    }

    /// Hands every sound to `play` from now on.
    pub fn play_sounds_with(&mut self, play: impl Fn(Sound) + 'static) {
        self.play_sound = Box::new(play);
    }

    /// Whether sounds for Room and Share events are on.
    pub fn sounds_on(&self) -> bool {
        self.sounds_on
    }

    /// Turns every sound on or off and keeps the choice for next time.
    pub fn set_sounds(&mut self, on: bool, cx: &mut Context<Self>) {
        self.sounds_on = on;
        if let Some(path) = &self.profile_path
            && let Err(e) = sounds::save(path, on)
        {
            tracing::warn!("could not save the sounds choice: {e}");
        }
        cx.notify();
    }

    /// The level of the log file.
    pub fn log_level(&self) -> LogLevel {
        self.log_level
    }

    /// Changes the level of the running log and keeps it for next time.
    pub fn set_log_level(&mut self, level: LogLevel, cx: &mut Context<Self>) {
        self.log_level = level;
        logging::set_level(level);
        if let Some(path) = &self.profile_path
            && let Err(e) = logging::save_level(path, level)
        {
            tracing::warn!("could not save the log level: {e}");
        }
        cx.notify();
    }

    /// The text of "Copy diagnostics". It stays on this device until the
    /// user pastes it somewhere.
    pub fn diagnostics_report(&self, cx: &App) -> String {
        let store = self.store.read(cx);
        let log_dir = self.profile_path.as_deref().map(logging::log_dir);
        Report {
            snapshot: store.snapshot().clone(),
            glass_to_glass: store.glass_to_glass(),
            encoders: ruda_codec::settings::opened()
                .iter()
                .map(|e| e.line())
                .collect(),
            log_level: self.log_level.as_str().into(),
            log_dir: log_dir.as_ref().map(|d| d.display().to_string()),
            log_tail: log_dir
                .as_deref()
                .and_then(logging::latest_log)
                .unwrap_or_default(),
        }
        .to_text()
    }

    /// Puts the diagnostics report on the clipboard.
    pub fn copy_diagnostics(&mut self, cx: &mut Context<Self>) {
        let report = self.diagnostics_report(cx);
        cx.write_to_clipboard(ClipboardItem::new_string(report));
    }

    /// Latest glass-to-glass of each watched Share, for the diagnostics view.
    pub fn glass_to_glass(&self, cx: &App) -> Vec<(String, Duration)> {
        self.store.read(cx).glass_to_glass()
    }

    /// This Peer's saved Profile name, once it has one.
    pub fn profile_name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The language choice: System, or one of the shipped locales.
    pub fn language(&self) -> Language {
        self.language
    }

    /// Switches the UI language live and keeps the choice on this device.
    /// Every window redraws in the new language.
    pub fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.language = language;
        i18n::set_language(language);
        if let Some(path) = &self.profile_path
            && let Err(e) = profile::save_language(path, language)
        {
            eprintln!("could not save the language: {e}");
        }
        cx.refresh_windows();
        cx.notify();
    }

    /// The quiet "Restart to update" label, once an update is downloaded.
    pub fn update_indicator(&self, cx: &App) -> Option<String> {
        cx.try_global::<Updater>()?.ready_version()?;
        Some(fl!("update-restart"))
    }

    /// The indicator was clicked: apply the update and restart.
    pub fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        if let Some(updater) = cx.try_global::<Updater>().cloned()
            && updater.apply(Trigger::Click)
        {
            cx.quit();
        }
    }

    /// Opens the settings window, or brings it forward.
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.name.clone() else {
            return;
        };
        if let Some(handle) = self.settings
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        let app = cx.entity();
        let avatar = self.avatar.clone();
        let bounds = gpui::Bounds::centered(
            None,
            size(px(settings::WINDOW_WIDTH), px(settings::WINDOW_HEIGHT)),
            cx,
        );
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(titlebar::options(fl!("settings-title"))),
                ..Default::default()
            },
            move |_, cx| cx.new(|cx| SettingsView::new(app, name, avatar, cx)),
        );
        cx.spawn(async move |this, cx| {
            if let Ok(handle) = opened.await {
                let _ = this.update(cx, |app, _| app.settings = Some(handle));
            }
        })
        .detach();
    }

    fn create_room(&mut self, cx: &mut Context<Self>) {
        if let Some(name) = self.name.clone() {
            self.copied = false;
            self.send(Intent::CreateRoom { name }, cx);
        }
    }

    fn join(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.name.clone() else {
            return;
        };
        // The field may hold a whole copied Invite message: take its link.
        let text = self.invite_field.read(cx).text(cx);
        let link = link::find_invite(&text).unwrap_or(text.trim());
        match Invite::parse(link) {
            Ok(invite) => {
                self.invite_invalid = false;
                self.copied = false;
                self.invite_field
                    .update(cx, |f, cx| f.set_text(String::new(), cx));
                self.send(Intent::Join { invite, name }, cx);
            }
            Err(_) => self.invite_invalid = true,
        }
        cx.notify();
    }

    fn copy_invite(&mut self, cx: &mut Context<Self>) {
        if let Some(invite) = self.room(cx).map(|r| r.invite.clone()) {
            // One line in the sender's language, then the untranslated link.
            let message = format!("{} {invite}", fl!("invite-share-message"));
            cx.write_to_clipboard(ClipboardItem::new_string(message));
            self.copied = true;
            self.invite_reset = false;
            cx.notify();
        }
    }

    fn first_run(&self, cx: &mut Context<Self>) -> AnyElement {
        card()
            .w(px(360.))
            .child(title(fl!("first-run-title")))
            .child(describe(fl!("first-run-body")))
            .child(self.form.clone())
            .child(muted(fl!("language-title")))
            .child(language::picker(
                self.language,
                cx,
                false,
                |this: &mut Self, language, _, cx| this.set_language(language, cx),
            ))
            .child(
                div().flex().justify_end().child(
                    button_icon(
                        "save-name",
                        Icon::Check,
                        fl!("first-run-continue"),
                        Kind::Primary,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.save_name(cx))),
                ),
            )
            .into_any_element()
    }

    /// The unreachable-Relay banner; a click opens Settings.
    fn relay_banner_view(&self, text: String, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("relay-banner")
            .debug_selector(|| "relay-banner".into())
            .text_color(theme::danger())
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx)))
            .child(text)
    }

    fn home(&self, cx: &mut Context<Self>) -> AnyElement {
        let offline = self.store.read(cx).snapshot().offline.clone();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .w(px(420.))
            .when_some(self.relay_banner(cx), |d, text| {
                d.child(self.relay_banner_view(text, cx))
            })
            .when_some(offline, |d, error| {
                d.child(
                    div()
                        .text_color(theme::danger())
                        .child(fl!("home-offline", error = error)),
                )
            })
            .child(
                card()
                    .child(title(fl!("home-start-title")))
                    .child(describe(fl!("home-start-body")))
                    .child(
                        div().flex().child(
                            button_icon(
                                "create-room",
                                Icon::Plus,
                                fl!("home-create"),
                                Kind::Primary,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.create_room(cx))),
                        ),
                    ),
            )
            .child(
                card()
                    .child(title(fl!("home-join-title")))
                    .child(describe(fl!("home-join-body")))
                    .child(
                        div()
                            .text_size(theme::small_size())
                            .text_color(theme::muted())
                            .debug_selector(|| "join-ip-warning".into())
                            .child(fl!("home-join-ip-warning")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_1().child(self.invite_field.clone()))
                            .child(
                                button_icon("join", Icon::LogIn, fl!("home-join"), Kind::Ghost)
                                    .on_click(cx.listener(|this, _, _, cx| this.join(cx))),
                            ),
                    )
                    .when(self.invite_invalid, |d| {
                        d.child(
                            div()
                                .text_size(theme::small_size())
                                .text_color(theme::danger())
                                .child(fl!("home-invite-invalid")),
                        )
                    }),
            )
            .child(self.known_peers_card(cx))
            .child(
                div().flex().justify_end().child(
                    button_icon(
                        "open-settings",
                        Icon::Sliders,
                        fl!("settings-open"),
                        Kind::Ghost,
                    )
                    .debug_selector(|| "open-settings".into())
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
                ),
            )
            .into_any_element()
    }

    /// One Share filling the whole window, with an Exit control.
    fn fullscreen_view(
        &self,
        share_id: ShareId,
        name: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let picture = share_picture(self.video.read(cx).picture(share_id));
        let dimmed = self.share_dimmed(share_id, cx);
        let note = self.share_note(share_id, cx);
        div()
            .size_full()
            .relative()
            .bg(gpui::black())
            .child(
                div()
                    .size_full()
                    .when(dimmed, |d| d.opacity(0.4))
                    .child(picture),
            )
            .when_some(note, |d, note| {
                d.child(picture_note(note, "fullscreen-note"))
            })
            .child(name_chip(&name))
            .child(
                div()
                    .absolute()
                    .top_2()
                    .right_2()
                    .flex()
                    .gap_1()
                    .child(
                        button_icon(
                            "stop-watching-fullscreen",
                            Icon::X,
                            fl!("tile-stop-watching"),
                            Kind::Danger,
                        )
                        .bg(theme::elevated())
                        .debug_selector(|| "stop-watching-fullscreen".into())
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.stop_watching(share_id, cx)),
                        ),
                    )
                    .child(
                        button_icon(
                            "exit-fullscreen",
                            Icon::Minimize,
                            fl!("tile-exit-fullscreen"),
                            Kind::Primary,
                        )
                        .debug_selector(|| "exit-fullscreen".into())
                        .on_click(cx.listener(|this, _, _, cx| this.exit_fullscreen(cx))),
                    ),
            )
            .into_any_element()
    }

    fn waiting(&self, model: WaitingCard, cx: &mut Context<Self>) -> AnyElement {
        let card = card().w(px(360.));
        let back = |label: String, id: &'static str, cx: &mut Context<Self>| {
            div().flex().justify_end().child(
                button(id, label, Kind::Ghost)
                    .debug_selector(|| id.into())
                    .on_click(cx.listener(|this, _, _, cx| this.send(Intent::Leave, cx))),
            )
        };
        match model {
            WaitingCard::Waiting { countdown } => card
                .child(title(fl!("waiting-title")))
                .child(describe(fl!("waiting-body")))
                .child(div().text_color(theme::accent()).child(match countdown {
                    Some(time) => fl!("waiting-time-left", time = time),
                    None => fl!("waiting-knocking"),
                }))
                .when_some(self.own_fingerprint(cx), |d, own| {
                    d.child(muted(fl!("waiting-fingerprint")))
                        .child(div().text_size(px(22.)).child(own.glyphs))
                        .child(
                            div()
                                .text_size(theme::small_size())
                                .text_color(theme::muted())
                                .child(own.names),
                        )
                })
                .child(back(fl!("waiting-cancel"), "cancel-join", cx)),
            WaitingCard::Ended(outcome) => {
                let (head, mut body) = outcome_text(outcome);
                if outcome == JoinOutcome::Incompatible
                    && let Some(notice) = self
                        .store
                        .read(cx)
                        .snapshot()
                        .notice
                        .as_ref()
                        .map(|n| n.text())
                {
                    body = notice;
                }
                let actions = back(fl!("join-back"), "dismiss-join", cx).when(
                    outcome == JoinOutcome::Disconnected,
                    |d| {
                        d.gap_2().child(
                            button_icon("rejoin", Icon::Refresh, fl!("join-rejoin"), Kind::Primary)
                                .debug_selector(|| "rejoin".into())
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.send(Intent::Rejoin, cx)),
                                ),
                        )
                    },
                );
                card.child(title(head)).child(describe(body)).child(actions)
            }
        }
        .into_any_element()
    }

    fn room_window(&self, room: &RoomView, cx: &mut Context<Self>) -> AnyElement {
        let name = self.room_title(cx).unwrap_or_default();
        let Some(model) = self.sidebar(cx) else {
            return div().into_any_element();
        };
        let copy_label = if self.copied {
            fl!("room-invite-copied")
        } else {
            fl!("room-copy-invite")
        };
        let (leave_id, leave_label, leave_icon) = if room.owner {
            ("end-room", fl!("room-end"), Icon::Power)
        } else {
            ("leave-room", fl!("room-leave"), Icon::LogOut)
        };
        let owner = room.owner;
        let ids = room.member_ids.clone();
        let avatars = self.store.read(cx).snapshot().avatars.clone();
        let person = |name: &str, id: Option<EndpointId>| {
            let jpeg = id.and_then(|id| avatars.get(&id));
            div()
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .child(avatar_view(name, id, jpeg.map(|a| &a[..]), 24.))
                .child(div().flex_1().min_w_0().truncate().child(shown_name(name)))
        };
        let notes = self.member_links(cx);
        let sources = self.member_sources(cx);
        let relay_tips = self.member_relay_tips(cx);
        let members =
            self.member_rows(cx)
                .into_iter()
                .enumerate()
                .map(|(i, row)| {
                    let ring = if row.sharing {
                        theme::danger()
                    } else {
                        gpui::transparent_black().into()
                    };
                    let head = div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().rounded_full().border_2().border_color(ring).child(
                            avatar_view(
                                &row.name,
                                ids.get(i).copied(),
                                ids.get(i).and_then(|id| avatars.get(id)).map(|a| &a[..]),
                                24.,
                            ),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .child(div().truncate().child(shown_name(&row.name)))
                                .when_some(sources.get(i).cloned().flatten(), |d, chip| {
                                    d.child(
                                        div()
                                            .debug_selector(move || format!("member-source-{i}"))
                                            .truncate()
                                            .text_size(theme::small_size())
                                            .text_color(theme::muted())
                                            .child(chip),
                                    )
                                }),
                        )
                        .when_some(relay_tips.get(i).cloned().flatten(), |d, tip| {
                            d.child(
                                div()
                                    .id(("relayed", i))
                                    .debug_selector(move || format!("relayed-{i}"))
                                    .text_color(theme::muted())
                                    .child("⇄")
                                    .tooltip(move |_, cx| {
                                        cx.new(|_| TextTip(tip.clone().into())).into()
                                    }),
                            )
                        })
                        .when_some(notes.get(i).cloned().flatten(), |d, note| {
                            d.child(muted(note))
                        })
                        .when(i == 0, |d| d.child(muted(fl!("room-owner")).flex_none()));
                    let has_actions =
                        (owner && i > 0 && ids.get(i).is_some()) || row.watch.is_some();
                    // Buttons go on their own line, under the name, so a long
                    // name or window title keeps the whole row width.
                    let actions = div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl(px(36.))
                        .when(owner && i > 0 && ids.get(i).is_some(), |d| {
                            let target = ids.get(i).copied();
                            d.child(
                                button_icon(
                                    ("remove", i),
                                    Icon::UserMinus,
                                    fl!("room-remove"),
                                    Kind::Ghost,
                                )
                                .debug_selector(move || format!("remove-{i}"))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(id) = target {
                                            this.send(Intent::Remove(id), cx)
                                        }
                                    },
                                )),
                            )
                        })
                        .when(row.watch.is_some_and(|t| t.unsupported), |d| {
                            d.child(
                                muted(fl!("member-cant-play"))
                                    .debug_selector(move || format!("cant-play-{i}")),
                            )
                        })
                        .when_some(row.watch.filter(|t| !t.unsupported), |d, toggle| {
                            let (label, kind, intent) = if toggle.watching {
                                (
                                    fl!("member-watching"),
                                    Kind::Primary,
                                    Intent::Unwatch(toggle.share_id),
                                )
                            } else {
                                (
                                    fl!("member-watch"),
                                    Kind::Ghost,
                                    Intent::Watch(toggle.share_id),
                                )
                            };
                            d.child(
                                button_icon(("watch", i), Icon::Eye, label, kind)
                                    .debug_selector(move || format!("watch-{i}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.send(intent.clone(), cx)
                                    })),
                            )
                        });
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .py_1()
                        .child(head)
                        .when(has_actions, |d| d.child(actions))
                });
        let waiting = model
            .waiting
            .iter()
            .zip(&room.requests)
            .map(|(w, r)| person(w, Some(r.peer)).child(muted(fl!("room-waiting-badge"))));
        let section = |label: String| {
            div()
                .text_size(theme::small_size())
                .text_color(theme::muted())
                .pb_1()
                .child(label)
        };
        let sidebar = div()
            .flex()
            .flex_col()
            .w(px(240.))
            .h_full()
            .px_3()
            .pt_3()
            .gap_2()
            .bg(theme::elevated())
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(title(name).flex_1().min_w_0().truncate())
                    .child(muted(model.count.clone()).flex_none().whitespace_nowrap()),
            )
            .child(
                button_icon(
                    "copy-invite",
                    if self.copied { Icon::Check } else { Icon::Copy },
                    copy_label,
                    Kind::Ghost,
                )
                .debug_selector(|| "copy-invite".into())
                .on_click(cx.listener(|this, _, _, cx| this.copy_invite(cx))),
            )
            .when(room.owner, |d| {
                d.child(
                    button_icon(
                        "reset-invite",
                        if self.invite_reset {
                            Icon::Check
                        } else {
                            Icon::Refresh
                        },
                        if self.invite_reset {
                            fl!("room-invite-was-reset")
                        } else {
                            fl!("room-reset-invite")
                        },
                        Kind::Ghost,
                    )
                    .debug_selector(|| "reset-invite".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.copied = false;
                        this.invite_reset = true;
                        this.send(Intent::ResetInvite, cx)
                    })),
                )
            })
            .when(room.owner, |d| {
                let rows = self.invitable_peers(cx);
                let empty = rows.is_empty();
                let sending = fl!("invite-peer-sending");
                let list = rows.into_iter().enumerate().map(|(i, row)| {
                    let peer = row.peer;
                    let can_send = row.status.as_deref() != Some(sending.as_str());
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .py_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(shown_name(&row.name)))
                                .when_some(row.status.clone(), |d, s| {
                                    d.child(
                                        div()
                                            .text_size(theme::small_size())
                                            .text_color(theme::muted())
                                            .child(s),
                                    )
                                }),
                        )
                        .when(can_send, |d| {
                            d.child(
                                button(("invite-peer", i), fl!("invite-peer-send"), Kind::Ghost)
                                    .debug_selector(move || format!("invite-peer-{i}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.invite_known_peer(peer, cx)
                                    })),
                            )
                        })
                });
                d.child(
                    div()
                        .id("invite-known-peer")
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .h(px(CONTROL_HEIGHT))
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(theme::muted())
                        .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
                        .focusable()
                        .tab_stop(true)
                        .focus_visible(|s| s.bg(theme::raised()))
                        .child(icon(
                            if self.inviting {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            },
                            ICON_SIZE,
                            theme::muted(),
                        ))
                        .child(fl!("invite-peer"))
                        .debug_selector(|| "invite-known-peer".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.inviting = !this.inviting;
                            cx.notify()
                        })),
                )
                .when(self.inviting, |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .when(empty, |d| d.child(muted(fl!("invite-peer-none"))))
                            .children(list),
                    )
                })
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(section(fl!("room-members")))
                    .children(members),
            )
            .when(!model.waiting.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .child(section(fl!("room-waiting")))
                        .children(waiting),
                )
            })
            .child(div().flex_1())
            // As tall as the bottom bar beside it, with the same top line, so
            // the two buttons sit on one row.
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(px(BOTTOM_BAR_HEIGHT))
                    .mx(px(-12.))
                    .px_3()
                    .border_t_1()
                    .border_color(theme::border())
                    .child(
                        button_icon(leave_id, leave_icon, leave_label, Kind::Danger)
                            .debug_selector(move || leave_id.into())
                            .w_full()
                            .on_click(cx.listener(|this, _, _, cx| this.send(Intent::Leave, cx))),
                    ),
            );
        if let Some(share_id) = self.fullscreen
            && let Some(name) = room
                .shares
                .iter()
                .find(|s| s.share_id == share_id && s.watching)
                .map(|s| s.name.clone())
        {
            return self.fullscreen_view(share_id, name, cx);
        }
        let tiles = self.tiles(cx);
        let video = self.video.read(cx);
        let mut elements = tiles.iter().enumerate().map(|(i, t)| {
            let share_id = t.share_id;
            let has_audio = room.audio_shares.contains(&share_id);
            let muted = room.muted_shares.contains(&share_id);
            let dimmed = tile_dimmed(t);
            let picture = div()
                .size_full()
                .when(dimmed, |d| d.opacity(0.4))
                .child(share_picture(video.picture(share_id)));
            let selector = if matches!(t.status, ruda_proto::ShareStatus::Paused(_)) {
                "tile-paused"
            } else if t.status == ruda_proto::ShareStatus::Minimised {
                "tile-minimised"
            } else if t.failed {
                "tile-cant-play"
            } else if dimmed {
                "tile-reconnecting"
            } else {
                "tile-too-slow"
            };
            let note = tile_note(t).map(|note| {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .debug_selector(move || format!("{selector}-{i}"))
                    .child(note)
                    .when(t.failed, |d| {
                        d.gap_2().child(
                            button_icon(
                                ("retry-tile", i),
                                Icon::Refresh,
                                fl!("tile-retry"),
                                Kind::Ghost,
                            )
                            .bg(theme::elevated())
                            .debug_selector(move || format!("retry-tile-{i}"))
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.send(Intent::RetryWatch(share_id), cx),
                            )),
                        )
                    })
            });
            let badge = tile_badge(t.delivery).map(|badge| {
                div()
                    .absolute()
                    .bottom_2()
                    .right_2()
                    .px_2()
                    .rounded_md()
                    .bg(theme::elevated())
                    .text_color(theme::danger())
                    .debug_selector(move || format!("tile-badge-{i}"))
                    .child(badge)
            });
            let relay_hint = self.tile_relay_hint(i, cx).map(|hint| {
                div()
                    .id(("tile-relay-hint", i))
                    .absolute()
                    .bottom_2()
                    .left_2()
                    .px_2()
                    .rounded_md()
                    .bg(theme::elevated())
                    .text_color(theme::muted())
                    .cursor_pointer()
                    .debug_selector(move || format!("tile-relay-hint-{i}"))
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx)))
                    .child(hint)
            });
            let group = SharedString::from(format!("tile-{i}"));
            let controls = div()
                .absolute()
                .top_2()
                .right_2()
                .flex()
                .gap_1()
                .child(
                    button_icon(
                        ("fullscreen", i),
                        Icon::Maximize,
                        fl!("tile-fullscreen"),
                        Kind::Ghost,
                    )
                    .bg(theme::elevated())
                    .debug_selector(move || format!("fullscreen-{i}"))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.enter_fullscreen(share_id, cx)),
                    ),
                )
                .when(has_audio, |d| {
                    d.child(
                        button_icon(
                            ("mute", i),
                            if muted { Icon::VolumeOff } else { Icon::Volume },
                            if muted {
                                fl!("tile-unmute")
                            } else {
                                fl!("tile-mute")
                            },
                            Kind::Ghost,
                        )
                        .bg(theme::elevated())
                        .debug_selector(move || format!("mute-{i}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send(Intent::MuteShare(share_id, !muted), cx)
                        })),
                    )
                })
                .child(
                    button_icon(
                        ("pop-out", i),
                        Icon::External,
                        fl!("tile-pop-out"),
                        Kind::Ghost,
                    )
                    .bg(theme::elevated())
                    .debug_selector(move || format!("pop-out-{i}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.pop_out(share_id, cx))),
                )
                .child(
                    button_icon(
                        ("stop-watching", i),
                        Icon::X,
                        fl!("tile-stop-watching"),
                        Kind::Danger,
                    )
                    .bg(theme::elevated())
                    .debug_selector(move || format!("stop-watching-{i}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.stop_watching(share_id, cx))),
                )
                .opacity(0.)
                .group_hover(group.clone(), |s| s.opacity(1.));
            div()
                .group(group)
                .relative()
                .flex_1()
                .min_w(px(160.))
                .h_full()
                .bg(gpui::black())
                .rounded_md()
                .overflow_hidden()
                .child(picture)
                .children(note)
                .children(badge)
                .children(relay_hint)
                .child(name_chip(&t.name))
                .child(controls)
                .into_any_element()
        });
        let mut tile_elements: Vec<AnyElement> = Vec::new();
        for n in grid_rows(tiles.len()) {
            let row: Vec<AnyElement> = elements.by_ref().take(n).collect();
            tile_elements.push(
                div()
                    .flex_1()
                    .flex()
                    .gap_2()
                    .children(row)
                    .into_any_element(),
            );
        }
        let bar = self.bottom_bar(cx).unwrap_or(BottomBar {
            sharing: false,
            error: None,
            preset: None,
            timer: None,
            viewers: None,
        });
        let share_button = if bar.sharing {
            button_icon(
                "stop-sharing",
                Icon::Square,
                fl!("share-stop"),
                Kind::Danger,
            )
            .debug_selector(|| "stop-sharing".into())
            .on_click(cx.listener(|this, _, _, cx| this.send(Intent::StopSharing, cx)))
        } else {
            button_icon(
                "share-screen",
                Icon::MonitorUp,
                fl!("share-screen"),
                Kind::Primary,
            )
            .debug_selector(|| "share-screen".into())
            .on_click(cx.listener(|this, _, _, cx| this.open_share_dialog(cx)))
        };
        let bottom_bar = div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .h(px(BOTTOM_BAR_HEIGHT))
            .border_t_1()
            .border_color(theme::border())
            .bg(theme::elevated())
            .child(share_button)
            .when(bar.sharing, |d| {
                d.child(
                    button_icon(
                        "change-source",
                        Icon::Swap,
                        fl!("source-change"),
                        Kind::Ghost,
                    )
                    .debug_selector(|| "change-source".into())
                    .on_click(cx.listener(|this, _, _, cx| this.change_source(cx))),
                )
            })
            .when_some(bar.preset, |d, preset| {
                d.child(
                    button("preset-menu", preset_name(preset), Kind::Ghost)
                        .debug_selector(|| "preset-menu".into())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_preset_menu(cx))),
                )
                .when(self.preset_menu, |d| {
                    d.children([Preset::Smooth, Preset::Balanced, Preset::Light].map(|p| {
                        button(
                            ("preset-pick", p as usize),
                            preset_name(p),
                            if bar.preset == Some(p) {
                                Kind::Primary
                            } else {
                                Kind::Ghost
                            },
                        )
                        .debug_selector(move || format!("preset-pick-{}", p as usize))
                        .on_click(cx.listener(move |this, _, _, cx| this.apply_preset(p, cx)))
                    }))
                })
            })
            .when_some(bar.timer, |d, timer| {
                d.child(
                    div()
                        .debug_selector(|| "share-timer".into())
                        .text_color(theme::danger())
                        .child(timer),
                )
            })
            .when_some(bar.viewers, |d, viewers| {
                d.child(
                    div()
                        .text_color(theme::muted())
                        .debug_selector(|| "viewer-count".into())
                        .child(viewers),
                )
            })
            .when_some(self.source_closed_note(cx), |d, note| {
                d.child(
                    div()
                        .text_color(theme::danger())
                        .debug_selector(|| "source-closed".into())
                        .child(note),
                )
                .child(
                    button_icon(
                        "source-closed-change",
                        Icon::Swap,
                        fl!("source-change"),
                        Kind::Ghost,
                    )
                    .debug_selector(|| "source-closed-change".into())
                    .on_click(cx.listener(|this, _, _, cx| this.change_source(cx))),
                )
                .child(
                    button_icon(
                        "source-closed-stop",
                        Icon::Square,
                        fl!("share-stop"),
                        Kind::Ghost,
                    )
                    .debug_selector(|| "source-closed-stop".into())
                    .on_click(cx.listener(|this, _, _, cx| this.send(Intent::StopSharing, cx))),
                )
            })
            .when_some(self.share_hint(cx), |d, hint| {
                d.child(
                    div()
                        .text_color(theme::muted())
                        .debug_selector(|| "share-hint".into())
                        .child(hint),
                )
            })
            .when_some(bar.error, |d, error| {
                let action = if self.error_opens_settings(cx) {
                    button_icon(
                        "open-capture-settings",
                        Icon::External,
                        fl!("share-open-settings"),
                        Kind::Ghost,
                    )
                    .debug_selector(|| "open-capture-settings".into())
                    .on_click(|_, _, cx| cx.open_url(permissions::capture_settings_url()))
                } else {
                    button_icon(
                        "copy-diagnostics",
                        Icon::Copy,
                        fl!("diagnostics-copy"),
                        Kind::Ghost,
                    )
                    .debug_selector(|| "copy-diagnostics".into())
                    .on_click(cx.listener(|this, _, _, cx| this.copy_diagnostics(cx)))
                };
                d.child(div().text_color(theme::danger()).child(error))
                    .child(action)
            });
        let banner = self.room_banner(cx);
        let toast = self.audio_toast(cx).map(|text| {
            div()
                .id("audio-stopped-toast")
                .debug_selector(|| "audio-stopped-toast".into())
                .cursor_pointer()
                .px_3()
                .py_1()
                .text_color(theme::danger())
                .child(format!("{text} ✕"))
                .on_click(cx.listener(|this, _, _, cx| this.send(Intent::DismissAudioStopped, cx)))
        });
        let notice = self
            .store
            .read(cx)
            .snapshot()
            .notice
            .as_ref()
            .map(|n| n.text());
        let content = if tile_elements.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .flex_col()
                .gap_2()
                .child(muted(fl!("room-stage-empty")))
        } else {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_2()
                .p_2()
                .children(tile_elements)
        };
        let stage = div()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .when_some(self.relay_banner(cx), |d, text| {
                d.child(self.relay_banner_view(text, cx))
            })
            .when_some(banner, |d, banner| {
                d.child(div().text_color(theme::danger()).child(banner))
            })
            .when_some(toast, |d, toast| d.child(toast))
            .when_some(self.share_ended_toast(cx), |d, text| {
                d.child(
                    div()
                        .id("share-ended-toast")
                        .debug_selector(|| "share-ended-toast".into())
                        .cursor_pointer()
                        .px_3()
                        .py_1()
                        .text_color(theme::muted())
                        .child(format!("{text} ✕"))
                        .on_click(
                            cx.listener(|this, _, _, cx| this.send(Intent::DismissShareEnded, cx)),
                        ),
                )
            })
            .child(content.when_some(notice, |d, notice| {
                d.child(div().text_color(theme::danger()).child(notice))
            }))
            .child(bottom_bar);
        let cards = self
            .admission_cards(cx)
            .into_iter()
            .enumerate()
            .map(|(i, c)| {
                let peer = c.peer;
                card()
                    .w(px(260.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(avatar_view(
                                &c.name,
                                Some(c.peer),
                                avatars.get(&c.peer).map(|a| &a[..]),
                                32.,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .child(c.name.clone())
                                    .when_some(c.was.clone(), |d, was| d.child(muted(was)))
                                    .child(muted(fl!("admission-title"))),
                            )
                            .child(div().text_color(theme::muted()).child(c.countdown)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(if c.known {
                                div().text_color(theme::accent()).child(c.badge.clone())
                            } else {
                                div().text_color(theme::danger()).child(c.badge.clone())
                            })
                            .child(div().text_size(px(20.)).child(c.fingerprint.glyphs.clone()))
                            .child(
                                div()
                                    .text_size(theme::small_size())
                                    .text_color(theme::muted())
                                    .child(c.fingerprint.names.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                button_icon(
                                    ("deny", i),
                                    Icon::X,
                                    fl!("admission-deny"),
                                    Kind::Ghost,
                                )
                                .debug_selector(move || format!("deny-{i}"))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.send(Intent::Deny(peer), cx),
                                )),
                            )
                            .child(
                                button_icon(
                                    ("admit", i),
                                    Icon::Check,
                                    fl!("admission-admit"),
                                    Kind::Primary,
                                )
                                .debug_selector(move || format!("admit-{i}"))
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.send(Intent::Admit(peer), cx),
                                )),
                            ),
                    )
            });
        div()
            .size_full()
            .flex()
            .child(sidebar)
            .child(stage)
            .child(
                div()
                    .absolute()
                    .top_3()
                    .right_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(cards),
            )
            .into_any_element()
    }
}

/// A Share's picture, or a note while no frame has decoded yet.
fn share_picture(picture: Option<AnyElement>) -> AnyElement {
    match picture {
        Some(picture) => picture,
        None => div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(muted(fl!("tile-waiting")))
            .into_any_element(),
    }
}

/// A stalled tile keeps its last frame (nothing new reaches the slot) and
/// dims once it reconnects; a failed or paused one dims too.
fn tile_dimmed(tile: &Tile) -> bool {
    tile.stall.dimmed() || tile.failed || matches!(tile.status, ruda_proto::ShareStatus::Paused(_))
}

/// The note over a dimmed picture, centred, for the fullscreen and pop-out
/// views.
pub(crate) fn picture_note(note: String, selector: &'static str) -> gpui::Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .debug_selector(move || selector.into())
        .child(note)
}

/// "Reconnecting…" over a dimmed tile, else "Connection too slow for this
/// Share" while its Sharer has paused our path.
fn tile_note(tile: &Tile) -> Option<String> {
    if let ruda_proto::ShareStatus::Paused(_) = tile.status {
        Some(fl!("tile-paused-by", name = tile.name.as_str()))
    } else if tile.status == ruda_proto::ShareStatus::Minimised {
        Some(fl!("tile-minimised"))
    } else if tile.failed {
        Some(fl!("tile-cant-play"))
    } else if tile.stall.dimmed() {
        Some(fl!("tile-reconnecting"))
    } else if tile.delivery == Delivery::Paused {
        Some(fl!("tile-too-slow"))
    } else {
        None
    }
}

/// "weak connection" while our path gets the base layer only.
fn tile_badge(delivery: Delivery) -> Option<String> {
    match delivery {
        Delivery::Weak => Some(fl!("tile-weak")),
        Delivery::VeryWeak => Some(fl!("tile-very-weak")),
        Delivery::Full | Delivery::Paused => None,
    }
}

fn name_chip(name: &str) -> gpui::Div {
    div()
        .absolute()
        .bottom_2()
        .left_2()
        .px_2()
        .rounded_sm()
        .bg(theme::elevated())
        .text_size(theme::small_size())
        .child(name.to_string())
}

fn close_window(handle: AnyWindowHandle, cx: &mut App) {
    // The window may be mid-update (a click in it asked for this).
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    });
}

fn outcome_text(outcome: JoinOutcome) -> (String, String) {
    match outcome {
        JoinOutcome::Declined => (fl!("join-declined"), fl!("join-declined-body")),
        JoinOutcome::RoomFull => (fl!("join-room-full"), fl!("join-room-full-body")),
        JoinOutcome::TimedOut => (fl!("join-timed-out"), fl!("join-timed-out-body")),
        JoinOutcome::Unreachable => (fl!("join-unreachable"), fl!("join-unreachable-body")),
        JoinOutcome::Incompatible => (fl!("join-incompatible"), fl!("join-incompatible-body")),
        JoinOutcome::RoomEnded => (fl!("join-room-ended"), fl!("join-room-ended-body")),
        JoinOutcome::Removed => (fl!("join-removed"), fl!("join-removed-body")),
        JoinOutcome::Refused => (fl!("join-refused"), fl!("join-refused-body")),
        JoinOutcome::Disconnected => (fl!("join-disconnected"), fl!("join-disconnected-body")),
    }
}

impl Render for RudaApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar = titlebar::titlebar(fl!("app-title"), window);
        tab_navigation(div().size_full().flex().flex_col().bg(theme::surface()), cx)
            .children(bar)
            .child(self.content(cx))
    }
}

impl RudaApp {
    /// The window below the title bar.
    fn content(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let indicator = self.update_indicator(cx);
        let root = div()
            .flex_1()
            .w_full()
            .min_h_0()
            .relative()
            .bg(theme::surface())
            .text_color(theme::text())
            .text_size(theme::text_size())
            .when_some(indicator, |d, label| {
                d.child(
                    div().absolute().bottom_2().right_2().child(
                        button("restart-to-update", label, Kind::Ghost)
                            .debug_selector(|| "restart-to-update".into())
                            .on_click(cx.listener(|this, _, _, cx| this.restart_to_update(cx))),
                    ),
                )
            });
        let centered = |el: AnyElement| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(el)
        };
        if self.name.is_none() {
            return root.child(centered(self.first_run(cx)));
        }
        if let Some(model) = self.waiting_card(cx) {
            return root.child(centered(self.waiting(model, cx)));
        }
        let offers = self.offers_overlay(cx);
        match self.room(cx).cloned() {
            Some(room) => {
                let dialog = self.dialog.is_some().then(|| self.share_dialog_view(cx));
                let primer = self.primer.then(|| self.primer_view(cx));
                root.child(self.room_window(&room, cx))
                    .children(dialog)
                    .children(primer)
            }
            None => root.child(centered(self.home(cx))),
        }
        .when_some(offers, |d, o| d.child(o))
    }
}

/// Height of the bar under the tiles; the sidebar's footer matches it.
const BOTTOM_BAR_HEIGHT: f32 = 44.;

#[derive(Clone, Copy)]
enum Kind {
    Primary,
    Ghost,
    Danger,
}

impl Kind {
    /// The colour of the label, and of the icon beside it.
    fn text_color(self) -> gpui::Rgba {
        match self {
            Kind::Primary => theme::on_accent(),
            Kind::Ghost => theme::text(),
            Kind::Danger => theme::danger(),
        }
    }
}

/// Moves keyboard focus to the next or previous control.
mod nav {
    gpui::actions!(ruda_ui, [FocusNextControl, FocusPrevControl]);
}
pub use nav::{FocusNextControl, FocusPrevControl};

/// Sets up gpui-component and Rudá's theme on it. Safe to call again.
pub fn init(cx: &mut App) {
    if !cx.has_global::<gpui_component::Theme>() {
        gpui_component::init(cx);
        theme::apply(cx);
    }
}

/// Binds Tab and Shift-Tab to [`FocusNextControl`] and [`FocusPrevControl`].
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("tab", FocusNextControl, None),
        gpui::KeyBinding::new("shift-tab", FocusPrevControl, None),
    ]);
}

/// Makes `root` move focus on Tab and Shift-Tab.
fn tab_navigation<T: 'static, E: InteractiveElement>(root: E, cx: &mut Context<T>) -> E {
    root.on_action(cx.listener(|_: &mut T, _: &FocusNextControl, window, cx| window.focus_next(cx)))
        .on_action(cx.listener(|_: &mut T, _: &FocusPrevControl, window, cx| window.focus_prev(cx)))
}

/// Corner radius of avatars: the same as buttons.
const AVATAR_RADIUS: gpui::Pixels = px(6.);

/// Height of every button.
const CONTROL_HEIGHT: f32 = 28.;
/// Size of the icon in a button.
const ICON_SIZE: f32 = 14.;

/// A button: gpui-component's, in the colours of its [`Kind`], at one
/// height for all.
fn control(id: impl Into<gpui::ElementId>, kind: Kind) -> Button {
    let button = Button::new(id)
        .small()
        .h(px(CONTROL_HEIGHT))
        .px_2()
        .gap_1()
        .rounded(theme::radius());
    match kind {
        Kind::Primary => button.primary(),
        Kind::Ghost => button.outline(),
        Kind::Danger => button.danger().outline(),
    }
}

fn button(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, kind: Kind) -> Button {
    control(id, kind).label(label)
}

/// Settings' smaller button: 24 px tall.
fn compact(button: Button) -> Button {
    button.xsmall().h(px(COMPACT_HEIGHT))
}

fn button_compact(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    kind: Kind,
) -> Button {
    compact(control(id, kind).label(label))
}

fn button_icon_compact(
    id: impl Into<gpui::ElementId>,
    glyph: Icon,
    label: impl Into<SharedString>,
    kind: Kind,
) -> Button {
    compact(
        control(id, kind)
            .child(icon(glyph, ICON_SIZE, kind.text_color()))
            .child(label.into()),
    )
}

const COMPACT_HEIGHT: f32 = 24.;

/// A button with an icon before its label.
fn button_icon(
    id: impl Into<gpui::ElementId>,
    glyph: Icon,
    label: impl Into<SharedString>,
    kind: Kind,
) -> Button {
    control(id, kind)
        .child(icon(glyph, ICON_SIZE, kind.text_color()))
        .child(label.into())
}

/// A small hover note.
struct TextTip(SharedString);

impl Render for TextTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_2()
            .max_w(px(260.))
            .bg(theme::elevated())
            .border_1()
            .border_color(theme::border())
            .rounded_md()
            .text_size(theme::small_size())
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

fn card() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .bg(theme::elevated())
        .border_1()
        .border_color(theme::ring())
        .rounded(theme::radius_lg())
}

fn title(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(theme::title_size())
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(text.into())
}

/// A card's description: closer to its title than the content below it.
fn describe(text: impl Into<SharedString>) -> gpui::Div {
    muted(text).mt(px(-6.))
}

fn muted(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_color(theme::muted())
        .line_height(gpui::relative(1.4))
        .child(text.into())
}

/// What to show for a Member's name: a Peer whose name was cut to nothing
/// still gets a label.
fn shown_name(name: &str) -> String {
    if name.is_empty() {
        fl!("profile-unnamed")
    } else {
        name.to_string()
    }
}

/// A circle: the avatar image when there is one, else the initials on a
/// colour derived from the EndpointId. The fallback also covers the moment
/// before an image loads. `id` is `None` for a Profile not yet in a Room.
fn avatar_view(name: &str, id: Option<EndpointId>, jpeg: Option<&[u8]>, side: f32) -> gpui::Div {
    let circle = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(side))
        .rounded(AVATAR_RADIUS)
        .overflow_hidden();
    if let Some(jpeg) = jpeg {
        let image = Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Jpeg,
            jpeg.to_vec(),
        ));
        return circle.child(
            img(image)
                .size_full()
                .rounded(AVATAR_RADIUS)
                .object_fit(gpui::ObjectFit::Cover),
        );
    }
    let fill: gpui::Hsla = id.map_or(theme::raised().into(), |id| {
        let [r, g, b] = avatar::colour_of(id);
        rgb(u32::from_be_bytes([0, r, g, b])).into()
    });
    circle
        .bg(fill)
        .text_color(theme::on_accent())
        .text_size(px(side * 0.42))
        .child(initials(name))
}
