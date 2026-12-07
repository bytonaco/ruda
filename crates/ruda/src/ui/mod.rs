//! The app window, prototype variant A (#14): first-run card, Home, the
//! joiner's waiting card and the Room window with admission cards.
//!
//! Views only read the [`RoomStore`] entity and send [`Intent`]s through
//! it; the view-model methods are what tests assert on.

mod field;

use crate::fl;
use crate::profile;
use crate::state::{Intent, JoinOutcome, MemberLink, Phase, RoomStore, RoomView};
use crate::theme;
use field::TextField;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, SharedString, Stateful, Task, Window, div,
    prelude::*, px,
};
use ruda_proto::{EndpointId, Invite};
use ruda_room::MAX_MEMBERS;
use std::path::PathBuf;
use std::time::Duration;

/// One join request as the Room Owner's card shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionCard {
    pub peer: EndpointId,
    pub name: String,
    pub countdown: String,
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

/// `m:ss` left, rounded up so it reads 0:00 only once time is up.
pub fn countdown(left: Duration) -> String {
    let secs = left.as_millis().div_ceil(1000);
    format!("{}:{:02}", secs / 60, secs % 60)
}

pub struct RudaApp {
    store: Entity<RoomStore>,
    name: Option<String>,
    profile_path: Option<PathBuf>,
    name_field: Entity<TextField>,
    invite_field: Entity<TextField>,
    invite_invalid: bool,
    copied: bool,
    _ticker: Task<()>,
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
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        let prefill = name.clone().unwrap_or_else(profile::os_name);
        let name_field = cx.new(|cx| TextField::new(prefill, fl!("first-run-name").into(), cx));
        let invite_field =
            cx.new(|cx| TextField::new(String::new(), fl!("home-join-placeholder").into(), cx));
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
            profile_path,
            name_field,
            invite_field,
            invite_invalid: false,
            copied: false,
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
        room.requests
            .iter()
            .map(|r| AdmissionCard {
                peer: r.peer,
                name: r.name.clone(),
                countdown: countdown(r.deadline.saturating_sub(now)),
            })
            .collect()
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
        self.invite_field.read(cx).text().to_string()
    }

    fn send(&self, intent: Intent, cx: &App) {
        self.store.read(cx).send(intent);
    }

    fn save_name(&mut self, cx: &mut Context<Self>) {
        let name = self.name_field.read(cx).text().trim().to_string();
        if name.is_empty() {
            return;
        }
        if let Some(path) = &self.profile_path
            && let Err(e) = profile::save(path, &name)
        {
            eprintln!("could not save the Profile: {e}");
        }
        self.name = Some(name);
        cx.notify();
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
        match Invite::parse(self.invite_field.read(cx).text().trim()) {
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
            cx.write_to_clipboard(ClipboardItem::new_string(invite));
            self.copied = true;
            cx.notify();
        }
    }

    fn first_run(&self, cx: &mut Context<Self>) -> AnyElement {
        card()
            .w(px(360.))
            .child(title(fl!("first-run-title")))
            .child(muted(fl!("first-run-body")))
            .child(self.name_field.clone())
            .child(muted(fl!("first-run-note")))
            .child(
                div().flex().justify_end().child(
                    button("save-name", fl!("first-run-continue"), Kind::Primary)
                        .on_click(cx.listener(|this, _, _, cx| this.save_name(cx))),
                ),
            )
            .into_any_element()
    }

    fn home(&self, cx: &mut Context<Self>) -> AnyElement {
        let offline = self.store.read(cx).snapshot().offline.clone();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w(px(420.))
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
                    .child(muted(fl!("home-start-body")))
                    .child(
                        div().flex().child(
                            button("create-room", fl!("home-create"), Kind::Primary)
                                .on_click(cx.listener(|this, _, _, cx| this.create_room(cx))),
                        ),
                    ),
            )
            .child(
                card()
                    .child(title(fl!("home-join-title")))
                    .child(muted(fl!("home-join-body")))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_1().child(self.invite_field.clone()))
                            .child(
                                button("join", fl!("home-join"), Kind::Ghost)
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
                .child(muted(fl!("waiting-body")))
                .child(div().text_color(theme::accent()).child(match countdown {
                    Some(time) => fl!("waiting-time-left", time = time),
                    None => fl!("waiting-knocking"),
                }))
                .child(back(fl!("waiting-cancel"), "cancel-join", cx)),
            WaitingCard::Ended(outcome) => {
                let (head, mut body) = outcome_text(outcome);
                if outcome == JoinOutcome::Incompatible
                    && let Some(notice) = self.store.read(cx).snapshot().notice.clone()
                {
                    body = notice;
                }
                let actions = back(fl!("join-back"), "dismiss-join", cx).when(
                    outcome == JoinOutcome::Disconnected,
                    |d| {
                        d.gap_2().child(
                            button("rejoin", fl!("join-rejoin"), Kind::Primary)
                                .debug_selector(|| "rejoin".into())
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.send(Intent::Rejoin, cx)),
                                ),
                        )
                    },
                );
                card.child(title(head)).child(muted(body)).child(actions)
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
        let (leave_id, leave_label) = if room.owner {
            ("end-room", fl!("room-end"))
        } else {
            ("leave-room", fl!("room-leave"))
        };
        let owner = room.owner;
        let ids = room.member_ids.clone();
        let person = |name: &str| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .child(avatar(name))
                .child(div().flex_1().child(name.to_string()))
        };
        let notes = self.member_links(cx);
        let members = model.members.iter().enumerate().map(|(i, m)| {
            let target = ids.get(i).copied();
            let note = notes.get(i).cloned().flatten();
            person(m)
                .when_some(note, |d, note| d.child(muted(note)))
                .when(i == 0, |d| d.child(muted(fl!("room-owner"))))
                .when(owner && i > 0 && target.is_some(), |d| {
                    d.child(
                        button(("remove", i), fl!("room-remove"), Kind::Ghost)
                            .debug_selector(move || format!("remove-{i}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(id) = target {
                                    this.send(Intent::Remove(id), cx)
                                }
                            })),
                    )
                })
        });
        let waiting = model
            .waiting
            .iter()
            .map(|w| person(w).child(muted(fl!("room-waiting-badge"))));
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
            .p_3()
            .gap_3()
            .bg(theme::elevated())
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(title(name))
                    .child(muted(model.count.clone())),
            )
            .child(
                button("copy-invite", copy_label, Kind::Ghost)
                    .debug_selector(|| "copy-invite".into())
                    .on_click(cx.listener(|this, _, _, cx| this.copy_invite(cx))),
            )
            .when(room.owner, |d| {
                d.child(
                    button("reset-invite", fl!("room-reset-invite"), Kind::Ghost)
                        .debug_selector(|| "reset-invite".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.copied = false;
                            this.send(Intent::ResetInvite, cx)
                        })),
                )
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
            .child(
                button(leave_id, leave_label, Kind::Danger)
                    .debug_selector(move || leave_id.into())
                    .on_click(cx.listener(|this, _, _, cx| this.send(Intent::Leave, cx))),
            );
        let stage = div()
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .flex_col()
            .gap_2()
            .when_some(self.room_banner(cx), |d, banner| {
                d.child(div().text_color(theme::danger()).child(banner))
            })
            .child(muted(fl!("room-stage-empty")))
            .when_some(
                self.store.read(cx).snapshot().notice.clone(),
                |d, notice| d.child(div().text_color(theme::danger()).child(notice)),
            );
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
                            .child(avatar(&c.name))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .child(c.name.clone())
                                    .child(muted(fl!("admission-title"))),
                            )
                            .child(div().text_color(theme::muted()).child(c.countdown)),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                button(("deny", i), fl!("admission-deny"), Kind::Ghost)
                                    .debug_selector(move || format!("deny-{i}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.send(Intent::Deny(peer), cx)
                                    })),
                            )
                            .child(
                                button(("admit", i), fl!("admission-admit"), Kind::Primary)
                                    .debug_selector(move || format!("admit-{i}"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.send(Intent::Admit(peer), cx)
                                    })),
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .size_full()
            .bg(theme::surface())
            .text_color(theme::text())
            .text_size(theme::text_size());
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
        match self.room(cx).cloned() {
            Some(room) => root.child(self.room_window(&room, cx)),
            None => root.child(centered(self.home(cx))),
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Primary,
    Ghost,
    Danger,
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    kind: Kind,
) -> Stateful<gpui::Div> {
    let base = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(26.))
        .px_3()
        .rounded_sm()
        .border_1()
        .cursor_pointer()
        .child(label.into());
    match kind {
        Kind::Primary => base
            .bg(theme::accent())
            .border_color(theme::accent())
            .text_color(theme::on_accent()),
        Kind::Ghost => base
            .border_color(theme::border())
            .hover(|s| s.bg(theme::raised())),
        Kind::Danger => base
            .border_color(theme::danger())
            .text_color(theme::danger())
            .hover(|s| s.bg(theme::raised())),
    }
}

fn card() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .bg(theme::elevated())
        .border_1()
        .border_color(theme::border())
        .rounded_md()
}

fn title(text: impl Into<SharedString>) -> gpui::Div {
    div().text_size(theme::title_size()).child(text.into())
}

fn muted(text: impl Into<SharedString>) -> gpui::Div {
    div().text_color(theme::muted()).child(text.into())
}

/// Coloured initials; the colour follows the name for now.
fn avatar(name: &str) -> gpui::Div {
    let initial: String = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(24.))
        .rounded_full()
        .bg(theme::raised())
        .text_size(theme::small_size())
        .child(initial)
}
