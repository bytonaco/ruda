//! Share scenarios with fake capture and codecs, each run over many seeds.

use ruda_media::{KEYFRAME_MERGE, preset_fps};
use ruda_proto::{KeyframeReason, Preset, ShareStatus};
use ruda_room::{JoinState, ShareError};
use ruda_sim::{PeerIx, Sim, check};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);

/// A Room Owner with `n` admitted Members.
fn room(sim: &mut Sim, n: usize) -> (PeerIx, Vec<PeerIx>) {
    let owner = sim.add_owner("Owner");
    let invite = sim.invite(owner);
    let members = (0..n)
        .map(|i| {
            let joiner = sim.add_joiner(&format!("Peer {i}"), invite.clone());
            assert!(sim.run_until(SECOND, |s| s.requests(owner) == [joiner]));
            sim.admit(owner, joiner);
            assert!(sim.run_until(SECOND, |s| matches!(
                s.join_state(joiner),
                JoinState::Admitted(_)
            )));
            joiner
        })
        .collect();
    (owner, members)
}

fn frame_interval() -> Duration {
    SECOND / preset_fps(Preset::Balanced)
}

#[test]
fn subscribed_viewer_decodes_frames_others_get_metadata_only() {
    check(
        "subscribed_viewer_decodes_frames_others_get_metadata_only",
        |sim| {
            let (owner, m) = room(sim, 2);
            let share = sim.start_share(owner).unwrap();
            assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).len() == 1)));
            let (sharer, state) = sim.shares_seen(m[1])[0];
            assert_eq!((sharer, state.share_id), (owner, share));
            assert_eq!(state.state, ShareStatus::Live);
            assert_eq!(state.fps, 30);

            sim.watch(m[0], share);
            assert!(sim.run_until(2 * SECOND, |s| s.shown(m[0], share).len() >= 30));
            let shown = sim.shown(m[0], share);
            assert!(shown.windows(2).all(|w| w[1] == w[0] + 1), "{shown:?}");
            assert_eq!(sim.decode_errors(m[0]), 0);
            assert_eq!(sim.frames_received(m[1]), 0);
        },
    );
}

#[test]
fn one_share_per_member() {
    check("one_share_per_member", |sim| {
        let (owner, _) = room(sim, 1);
        sim.start_share(owner).unwrap();
        assert_eq!(sim.start_share(owner), Err(ShareError::AlreadySharing));
    });
}

#[test]
fn stopping_a_share_tells_every_member() {
    check("stopping_a_share_tells_every_member", |sim| {
        let (owner, m) = room(sim, 2);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| !s.shares_seen(m[0]).is_empty()));
        sim.watch(m[0], share);
        assert!(sim.run_until(2 * SECOND, |s| !s.shown(m[0], share).is_empty()));
        sim.stop_share(owner);
        assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).is_empty())));
        let received = sim.frames_received(m[0]);
        sim.run_for(SECOND);
        assert_eq!(sim.frames_received(m[0]), received);
        assert!(sim.start_share(owner).is_ok());
    });
}

#[test]
fn no_frame_waits_longer_than_one_frame_interval() {
    check("no_frame_waits_longer_than_one_frame_interval", |sim| {
        let (owner, m) = room(sim, 3);
        let share = sim.start_share(owner).unwrap();
        sim.run_for(100 * MS);
        for &p in &m {
            sim.watch(p, share);
        }
        sim.run_for(5 * SECOND);
        for &p in &m {
            assert!(sim.shown(p, share).len() > 100);
        }
        assert!(sim.max_slot_wait() <= frame_interval());
        // Links delay at most 80 ms: nothing beyond that may pile up.
        let bound = (80 * MS).div_duration_f64(frame_interval()).ceil() as u64 + 2;
        assert!(
            sim.max_frames_in_flight() <= bound,
            "{} frames in flight",
            sim.max_frames_in_flight()
        );
    });
}

#[test]
fn keyframe_requests_merge_to_one_per_window() {
    check("keyframe_requests_merge_to_one_per_window", |sim| {
        let (owner, m) = room(sim, 3);
        let share = sim.start_share(owner).unwrap();
        sim.run_for(SECOND);
        // Staggered subscribes, then a storm of loss reports.
        for &p in &m {
            sim.watch(p, share);
            sim.run_for(100 * MS);
        }
        for _ in 0..40 {
            for &p in &m {
                sim.request_keyframe(p, share, KeyframeReason::Loss);
            }
            sim.run_for(50 * MS);
        }
        sim.run_for(SECOND);
        let idrs = sim.keyframe_times(owner);
        assert!(
            idrs.windows(2).all(|w| w[1] - w[0] >= KEYFRAME_MERGE),
            "{idrs:?}"
        );
        // First IDR, then about 2.3 s of merged requests.
        assert!(idrs.len() <= 7, "{idrs:?}");
        assert!(idrs.len() >= 4, "{idrs:?}");
        for &p in &m {
            assert_eq!(sim.decode_errors(p), 0);
        }
    });
}
