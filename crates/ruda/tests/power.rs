//! Which sleep the app holds off, from what the driver's snapshot says.

use ruda::power::{KeepAwake, keep_awake};
use ruda::state::{Phase, RoomView, ShareView, Snapshot};
use ruda_media::Tile;
use ruda_proto::{Delivery, EndpointId, PauseReason, ShareId, ShareStatus};

const BIA: EndpointId = EndpointId([2; 32]);
const SHARE: ShareId = ShareId(7);

fn in_room(room: RoomView) -> Snapshot {
    Snapshot {
        phase: Phase::Room(room),
        ..Default::default()
    }
}

/// A Room where Bia's Share is in `status`, watched or not.
fn bia_shares(owner: bool, watching: bool, status: ShareStatus) -> RoomView {
    RoomView {
        owner,
        shares: vec![ShareView {
            share_id: SHARE,
            sharer: BIA,
            name: "Bia".into(),
            watching,
            stall: Tile::Live,
            delivery: Delivery::Full,
            codec: ruda_proto::Codec::H264,
            unsupported: false,
            failed: false,
        }],
        statuses: vec![(BIA, status)],
        ..Default::default()
    }
}

const NONE: KeepAwake = KeepAwake {
    system: false,
    display: false,
};
const SYSTEM: KeepAwake = KeepAwake {
    system: true,
    display: false,
};
const DISPLAY: KeepAwake = KeepAwake {
    system: false,
    display: true,
};
const BOTH: KeepAwake = KeepAwake {
    system: true,
    display: true,
};

#[test]
fn outside_a_room_the_machine_may_sleep() {
    assert_eq!(keep_awake(&Snapshot::default()), NONE);
}

#[test]
fn sharing_holds_off_idle_system_and_display_sleep() {
    for owner in [false, true] {
        let room = RoomView {
            owner,
            sharing: true,
            ..Default::default()
        };
        assert_eq!(keep_awake(&in_room(room)), BOTH);
    }
}

#[test]
fn a_paused_share_is_still_sharing() {
    let room = RoomView {
        sharing: true,
        share_status: Some(ShareStatus::Paused(PauseReason::SourceClosed)),
        ..Default::default()
    };
    assert_eq!(keep_awake(&in_room(room)), BOTH);
}

#[test]
fn viewing_a_live_share_holds_off_display_sleep_only() {
    let room = bia_shares(false, true, ShareStatus::Live);
    assert_eq!(keep_awake(&in_room(room)), DISPLAY);
}

#[test]
fn a_share_not_watched_or_not_live_holds_nothing_off() {
    let room = bia_shares(false, false, ShareStatus::Live);
    assert_eq!(keep_awake(&in_room(room)), NONE);
    let room = bia_shares(false, true, ShareStatus::Paused(PauseReason::SourceClosed));
    assert_eq!(keep_awake(&in_room(room)), NONE);
    let room = bia_shares(false, true, ShareStatus::Minimised);
    assert_eq!(keep_awake(&in_room(room)), NONE);
}

#[test]
fn an_idle_room_owner_holds_off_idle_system_sleep_only() {
    let room = RoomView {
        owner: true,
        ..Default::default()
    };
    assert_eq!(keep_awake(&in_room(room)), SYSTEM);
    let room = bia_shares(true, true, ShareStatus::Live);
    assert_eq!(keep_awake(&in_room(room)), BOTH);
}

#[test]
fn an_idle_member_holds_nothing_off() {
    assert_eq!(keep_awake(&in_room(RoomView::default())), NONE);
}

#[test]
fn time_asleep_is_measured_on_the_wall_clock() {
    use ruda::power::SleepClock;
    use ruda::state::Intent;
    use std::time::{Duration, SystemTime};
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
    let mut clock = SleepClock::default();
    assert_eq!(clock.wake(t0), None, "no sleep seen");
    assert_eq!(clock.sleep(t0), Intent::SystemSleep);
    assert_eq!(
        clock.wake(t0 + Duration::from_secs(45)),
        Some(Intent::SystemWake {
            asleep: Duration::from_secs(45)
        })
    );
    assert_eq!(clock.wake(t0 + Duration::from_secs(50)), None, "once");
    clock.sleep(t0);
    assert_eq!(
        clock.wake(t0 - Duration::from_secs(5)),
        Some(Intent::SystemWake {
            asleep: Duration::ZERO
        }),
        "a clock set back"
    );
}
