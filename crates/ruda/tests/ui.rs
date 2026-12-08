//! View-model tests: the app window over a fake Room-state entity.

use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
use ruda::state::{
    Intent, JoinOutcome, JoinRequest, Joining, MemberLink, Phase, RoomStore, RoomView, Snapshot,
};
use ruda::ui::{AdmissionCard, FingerprintView, RudaApp, Sidebar, WaitingCard};
use ruda_proto::EndpointId;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const BIA: EndpointId = EndpointId([2; 32]);
const CAIO: EndpointId = EndpointId([3; 32]);

struct Harness<'a> {
    app: Entity<RudaApp>,
    store: Entity<RoomStore>,
    clock: Rc<Cell<Duration>>,
    intents: UnboundedReceiver<Intent>,
    cx: &'a mut VisualTestContext,
}

fn open(cx: &mut TestAppContext, phase: Phase) -> Harness<'_> {
    let clock = Rc::new(Cell::new(Duration::from_secs(10)));
    let (tx, intents) = unbounded_channel();
    let c = clock.clone();
    let store = cx.new(|_| {
        let mut store = RoomStore::new(move || c.get(), tx);
        store.set_snapshot(Snapshot {
            phase,
            offline: None,
            notice: None,
            avatars: Default::default(),
            ..Default::default()
        });
        store
    });
    let s = store.clone();
    let (app, cx) = cx.add_window_view(|_, cx| RudaApp::new(s, Some("Ana".into()), None, cx));
    Harness {
        app,
        store,
        clock,
        intents,
        cx,
    }
}

fn owner_room(requests: Vec<JoinRequest>) -> Phase {
    Phase::Room(RoomView {
        owner: true,
        members: vec!["Ana".into()],
        member_ids: vec![EndpointId([1; 32])],
        invite: "ruda://join/abc".into(),
        requests,
        ..Default::default()
    })
}

fn request(peer: EndpointId, name: &str, deadline_s: u64) -> JoinRequest {
    JoinRequest {
        peer,
        name: name.into(),
        deadline: Duration::from_secs(deadline_s),
    }
}

impl Harness<'_> {
    fn admission_cards(&mut self) -> Vec<AdmissionCard> {
        self.app
            .read_with(self.cx, |app, cx| app.admission_cards(cx))
    }

    fn waiting_card(&mut self) -> Option<WaitingCard> {
        self.app.read_with(self.cx, |app, cx| app.waiting_card(cx))
    }

    fn click(&mut self, selector: &'static str) {
        self.cx.run_until_parked();
        let bounds = self
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("no element {selector}"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
    }

    fn sent(&mut self) -> Vec<Intent> {
        let mut out = Vec::new();
        while let Ok(i) = self.intents.try_recv() {
            out.push(i);
        }
        out
    }
}

#[gpui::test]
fn admission_card_shows_name_and_countdown(cx: &mut TestAppContext) {
    let mut h = open(cx, owner_room(vec![request(BIA, "Bia", 100)]));
    assert_eq!(
        h.admission_cards(),
        [AdmissionCard {
            peer: BIA,
            name: "Bia".into(),
            countdown: "1:30".into(),
            fingerprint: FingerprintView {
                glyphs: ruda::fingerprint::glyphs(&BIA),
                names: ruda::fingerprint::names("en", &BIA),
            },
            known: false,
            nickname: None,
            badge: "First-time".into(),
            was: None,
        }]
    );
}

#[gpui::test]
fn admission_countdown_follows_the_clock_and_stops_at_zero(cx: &mut TestAppContext) {
    let mut h = open(cx, owner_room(vec![request(BIA, "Bia", 100)]));
    h.clock.set(Duration::from_millis(95_500));
    assert_eq!(h.admission_cards()[0].countdown, "0:05");
    h.clock.set(Duration::from_secs(101));
    assert_eq!(h.admission_cards()[0].countdown, "0:00");
}

#[gpui::test]
fn admission_cards_follow_the_room_state(cx: &mut TestAppContext) {
    let mut h = open(cx, owner_room(vec![request(BIA, "Bia", 100)]));
    h.store.update(h.cx, |s, cx| {
        s.set_snapshot(Snapshot {
            phase: owner_room(vec![request(BIA, "Bia", 100), request(CAIO, "Caio", 120)]),
            offline: None,
            notice: None,
            avatars: Default::default(),
            ..Default::default()
        });
        cx.notify();
    });
    let names: Vec<_> = h.admission_cards().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["Bia", "Caio"]);
}

#[gpui::test]
fn admit_and_deny_send_intents(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        owner_room(vec![request(BIA, "Bia", 100), request(CAIO, "Caio", 120)]),
    );
    h.click("admit-0");
    h.click("deny-1");
    assert_eq!(h.sent(), [Intent::Admit(BIA), Intent::Deny(CAIO)]);
}

#[gpui::test]
fn joiner_sees_no_admission_cards(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        Phase::Room(RoomView {
            owner: false,
            members: vec!["Ana".into(), "Bia".into()],
            member_ids: vec![EndpointId([1; 32]), EndpointId([2; 32])],
            invite: "ruda://join/abc".into(),
            requests: vec![],
            ..Default::default()
        }),
    );
    assert!(h.admission_cards().is_empty());
    assert_eq!(h.waiting_card(), None);
}

#[gpui::test]
fn waiting_card_counts_down_and_cancels(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        Phase::Joining(Joining {
            deadline: Some(Duration::from_secs(130)),
        }),
    );
    assert_eq!(
        h.waiting_card(),
        Some(WaitingCard::Waiting {
            countdown: Some("2:00".into())
        })
    );
    h.click("cancel-join");
    assert_eq!(h.sent(), [Intent::Leave]);
}

#[gpui::test]
fn waiting_card_has_no_countdown_while_knocking(cx: &mut TestAppContext) {
    let mut h = open(cx, Phase::Joining(Joining { deadline: None }));
    assert_eq!(
        h.waiting_card(),
        Some(WaitingCard::Waiting { countdown: None })
    );
}

#[gpui::test]
fn waiting_card_shows_how_the_knock_ended(cx: &mut TestAppContext) {
    for outcome in [
        JoinOutcome::Declined,
        JoinOutcome::RoomFull,
        JoinOutcome::TimedOut,
    ] {
        let mut h = open(cx, Phase::JoinEnded(outcome));
        assert_eq!(h.waiting_card(), Some(WaitingCard::Ended(outcome)));
        h.click("dismiss-join");
        assert_eq!(h.sent(), [Intent::Leave]);
    }
}

#[gpui::test]
fn room_window_names_the_room_and_copies_the_invite(cx: &mut TestAppContext) {
    let mut h = open(cx, owner_room(vec![]));
    let title = h.app.read_with(h.cx, |app, cx| app.room_title(cx));
    assert_eq!(title.as_deref(), Some("Ana’s Room"));
    h.click("copy-invite");
    let copied = h.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(
        copied.as_deref(),
        Some(format!("{} ruda://join/abc", ruda::fl!("invite-share-message")).as_str())
    );
}

#[gpui::test]
fn admitted_joiner_leaves_the_waiting_card(cx: &mut TestAppContext) {
    let mut h = open(cx, Phase::Joining(Joining { deadline: None }));
    h.store.update(h.cx, |s, cx| {
        s.set_snapshot(Snapshot {
            phase: Phase::Room(RoomView {
                owner: false,
                members: vec!["Ana".into(), "Bia".into()],
                member_ids: vec![EndpointId([1; 32]), EndpointId([2; 32])],
                invite: "ruda://join/abc".into(),
                requests: vec![],
                ..Default::default()
            }),
            offline: None,
            notice: None,
            avatars: Default::default(),
            ..Default::default()
        });
        cx.notify();
    });
    assert_eq!(h.waiting_card(), None);
}

#[gpui::test]
fn sidebar_lists_members_count_and_waiting_requests(cx: &mut TestAppContext) {
    let h = open(
        cx,
        Phase::Room(RoomView {
            owner: true,
            members: vec!["Ana".into(), "Bia".into(), "Caio".into()],
            member_ids: vec![
                EndpointId([1; 32]),
                EndpointId([2; 32]),
                EndpointId([3; 32]),
            ],
            invite: "ruda://join/abc".into(),
            requests: vec![request(EndpointId([4; 32]), "Duda", 100)],
            ..Default::default()
        }),
    );
    let sidebar = h.app.read_with(h.cx, |app, cx| app.sidebar(cx));
    assert_eq!(
        sidebar,
        Some(Sidebar {
            members: vec!["Ana".into(), "Bia".into(), "Caio".into()],
            count: "3/8".into(),
            waiting: vec!["Duda".into()],
        })
    );
}

#[gpui::test]
fn member_sidebar_has_no_waiting_section(cx: &mut TestAppContext) {
    let h = open(
        cx,
        Phase::Room(RoomView {
            owner: false,
            members: vec!["Ana".into(), "Bia".into()],
            member_ids: vec![EndpointId([1; 32]), EndpointId([2; 32])],
            invite: "ruda://join/abc".into(),
            requests: vec![],
            ..Default::default()
        }),
    );
    let sidebar = h.app.read_with(h.cx, |app, cx| app.sidebar(cx)).unwrap();
    assert_eq!(sidebar.count, "2/8");
    assert!(sidebar.waiting.is_empty());
}

#[gpui::test]
fn opening_a_link_fills_the_invite_field_on_the_home_screen(cx: &mut TestAppContext) {
    let h = open(cx, Phase::Home);
    h.app
        .update(h.cx, |app, cx| app.open_link("ruda://join/abc", cx));
    let text = h.app.read_with(h.cx, |app, cx| app.invite_text(cx));
    assert_eq!(text, "ruda://join/abc");
}

#[gpui::test]
fn a_second_link_replaces_the_first(cx: &mut TestAppContext) {
    let h = open(cx, Phase::Home);
    h.app
        .update(h.cx, |app, cx| app.open_link("ruda://join/abc", cx));
    h.app
        .update(h.cx, |app, cx| app.open_link("ruda://join/def", cx));
    let text = h.app.read_with(h.cx, |app, cx| app.invite_text(cx));
    assert_eq!(text, "ruda://join/def");
}

#[gpui::test]
fn owner_removes_a_member_and_resets_the_invite(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        Phase::Room(RoomView {
            owner: true,
            members: vec!["Ana".into(), "Bia".into()],
            member_ids: vec![EndpointId([1; 32]), BIA],
            invite: "ruda://join/abc".into(),
            requests: vec![],
            ..Default::default()
        }),
    );
    h.click("remove-1");
    h.click("reset-invite");
    h.click("end-room");
    assert_eq!(
        h.sent(),
        [Intent::Remove(BIA), Intent::ResetInvite, Intent::Leave]
    );
}

#[gpui::test]
fn a_member_has_no_owner_controls(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        Phase::Room(RoomView {
            owner: false,
            members: vec!["Ana".into(), "Bia".into()],
            member_ids: vec![EndpointId([1; 32]), BIA],
            invite: "ruda://join/abc".into(),
            requests: vec![],
            ..Default::default()
        }),
    );
    h.cx.run_until_parked();
    assert!(h.cx.debug_bounds("remove-1").is_none());
    assert!(h.cx.debug_bounds("reset-invite").is_none());
    h.click("leave-room");
    assert_eq!(h.sent(), [Intent::Leave]);
}

#[gpui::test]
fn removed_and_refused_have_their_own_end_cards(cx: &mut TestAppContext) {
    for outcome in [JoinOutcome::Removed, JoinOutcome::Refused] {
        let mut h = open(cx, Phase::JoinEnded(outcome));
        assert_eq!(h.waiting_card(), Some(WaitingCard::Ended(outcome)));
    }
}

fn member_room(links: Vec<MemberLink>, owner_away: Option<Duration>) -> Phase {
    Phase::Room(RoomView {
        owner: false,
        members: vec!["Ana".into(), "Bia".into(), "Caio".into()],
        member_ids: vec![EndpointId([1; 32]), BIA, CAIO],
        invite: "ruda://join/abc".into(),
        links,
        owner_away,
        ..Default::default()
    })
}

#[gpui::test]
fn sidebar_rows_show_reconnecting_and_cant_reach(cx: &mut TestAppContext) {
    let h = open(
        cx,
        member_room(
            vec![
                MemberLink::Reconnecting,
                MemberLink::Ok,
                MemberLink::CantReach,
            ],
            None,
        ),
    );
    let rows = h.app.read_with(h.cx, |app, cx| app.member_links(cx));
    assert_eq!(
        rows,
        [
            Some("Reconnecting…".to_string()),
            None,
            Some("Can’t reach Caio".to_string())
        ]
    );
    assert_eq!(h.app.read_with(h.cx, |app, cx| app.room_banner(cx)), None);
}

#[gpui::test]
fn owner_drop_counts_down_to_the_room_ending(cx: &mut TestAppContext) {
    // The clock reads 10 s; the Room ends at 35 s.
    let h = open(
        cx,
        member_room(
            vec![MemberLink::Reconnecting, MemberLink::Ok, MemberLink::Ok],
            Some(Duration::from_secs(35)),
        ),
    );
    let banner = h.app.read_with(h.cx, |app, cx| app.room_banner(cx));
    assert_eq!(
        banner.as_deref(),
        Some("Owner disconnected · Room ends in 0:25")
    );
}

#[gpui::test]
fn disconnected_from_room_offers_rejoin(cx: &mut TestAppContext) {
    let mut h = open(cx, Phase::JoinEnded(JoinOutcome::Disconnected));
    assert_eq!(
        h.waiting_card(),
        Some(WaitingCard::Ended(JoinOutcome::Disconnected))
    );
    h.click("rejoin");
    h.click("dismiss-join");
    assert_eq!(h.sent(), [Intent::Rejoin, Intent::Leave]);
}
