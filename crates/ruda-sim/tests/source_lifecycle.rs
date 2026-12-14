//! A Share survives its Source closing, minimising and resizing, and Viewers
//! are told why the picture changed.

use ruda_media::{RESIZE_DEBOUNCE, Source, SourceKind, SourceStatus};
use ruda_proto::{PauseReason, ShareStatus};
use ruda_room::JoinState;
use ruda_sim::{PeerIx, Sim, check};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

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

fn status(sim: &Sim, peer: PeerIx) -> ShareStatus {
    sim.shares_seen(peer)[0].1.state
}

#[test]
fn a_closed_source_pauses_the_share_with_no_timeout_until_change_source() {
    check("source_closed", |sim| {
        let (owner, m) = room(sim, 1);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
        sim.watch(m[0], share);
        assert!(sim.run_until(2 * SECOND, |s| s.shown(m[0], share).len() >= 10));

        sim.set_source_status(owner, SourceStatus::Closed);
        let paused = ShareStatus::Paused(PauseReason::SourceClosed);
        assert!(sim.run_until(SECOND, |s| status(s, m[0]) == paused));

        // The encoder idles: no frames, and no timeout ends the Share.
        sim.run_for(SECOND / 2);
        let shown = sim.shown(m[0], share).len();
        sim.run_for(60 * SECOND);
        assert_eq!(sim.shown(m[0], share).len(), shown);
        assert_eq!(status(sim, m[0]), paused);
        assert_eq!(sim.shares_seen(m[0]).len(), 1);

        // Change Source resumes the same Share with a keyframe.
        let keyframes = sim.keyframe_times(owner).len();
        sim.change_source(
            owner,
            Source {
                kind: SourceKind::Window,
                id: 9,
                name: "Docs".into(),
                app: None,
                size: (1280, 720),
            },
        );
        assert!(sim.run_until(SECOND, |s| status(s, m[0]) == ShareStatus::Live));
        assert!(sim.run_until(2 * SECOND, |s| s.shown(m[0], share).len() > shown + 10));
        assert!(sim.keyframe_times(owner).len() > keyframes);
        assert_eq!(sim.decode_errors(m[0]), 0);
    });
}

#[test]
fn a_minimised_source_shows_a_label_and_restoring_sends_an_idr() {
    check("source_minimised", |sim| {
        let (owner, m) = room(sim, 1);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
        sim.watch(m[0], share);
        assert!(sim.run_until(2 * SECOND, |s| s.shown(m[0], share).len() >= 10));

        sim.set_source_status(owner, SourceStatus::Minimised);
        assert!(sim.run_until(SECOND, |s| status(s, m[0]) == ShareStatus::Minimised));
        sim.run_for(SECOND);
        let shown = sim.shown(m[0], share).len();
        sim.run_for(5 * SECOND);
        assert_eq!(sim.shown(m[0], share).len(), shown);

        let keyframes = sim.keyframe_times(owner).len();
        sim.set_source_status(owner, SourceStatus::Live);
        assert!(sim.run_until(SECOND, |s| status(s, m[0]) == ShareStatus::Live));
        assert!(sim.run_until(SECOND, |s| s.shown(m[0], share).len() > shown));
        assert_eq!(sim.keyframe_times(owner).len(), keyframes + 1);
        assert_eq!(sim.decode_errors(m[0]), 0);
    });
}

#[test]
fn a_resized_source_reconfigures_the_encoder_once_after_the_debounce() {
    check("source_resized", |sim| {
        let (owner, m) = room(sim, 1);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(m[0]).len() == 1));
        sim.watch(m[0], share);
        assert!(sim.run_until(2 * SECOND, |s| s.shown(m[0], share).len() >= 10));
        let size = |s: &Sim| {
            let state = s.shares_seen(m[0])[0].1;
            (state.width, state.height)
        };
        assert_eq!(size(sim), (2560, 1440));
        let keyframes = sim.keyframe_times(owner).len();

        // A drag-resize: sizes keep changing, so the debounce keeps waiting.
        for width in [2000, 1800, 1600] {
            sim.resize_source(owner, (width, 900));
            sim.run_for(RESIZE_DEBOUNCE / 2);
        }
        assert_eq!(size(sim), (2560, 1440));
        assert_eq!(sim.keyframe_times(owner).len(), keyframes);

        // It settles: one reconfigure, one IDR, same Share and generation.
        sim.run_for(RESIZE_DEBOUNCE + SECOND / 4);
        assert_eq!(size(sim), (1600, 900));
        assert_eq!(sim.keyframe_times(owner).len(), keyframes + 1);
        let seen = &sim.shares_seen(m[0]);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].1.generation, 0);
        assert_eq!(seen[0].1.state, ShareStatus::Live);
        let shown = sim.shown(m[0], share).len();
        sim.run_for(SECOND);
        assert!(sim.shown(m[0], share).len() > shown + 10);
        assert_eq!(sim.decode_errors(m[0]), 0);
    });
}

mod resize_keeps_the_codec {
    use super::*;
    use ruda_proto::{Caps, Codec};

    fn both() -> Caps {
        Caps(Caps::HEVC_DECODE.0 | Caps::HEVC_ENCODE.0)
    }

    /// An HEVC Share with one Viewer watching it.
    fn hevc_share(sim: &mut Sim) -> (PeerIx, PeerIx, ruda_proto::ShareId) {
        let owner = sim.add_owner_with_caps("Owner", both());
        let invite = sim.invite(owner);
        let viewer = sim.add_joiner_with_caps("Ana", invite, both());
        assert!(sim.run_until(SECOND, |s| s.requests(owner) == [viewer]));
        sim.admit(owner, viewer);
        assert!(sim.run_until(SECOND, |s| matches!(
            s.join_state(viewer),
            JoinState::Admitted(_)
        )));
        assert!(sim.run_until(SECOND, |s| s.hevc_blockers(owner).is_empty()));
        let share = sim.start_share_codec(owner, Codec::Hevc).unwrap();
        assert!(sim.run_until(SECOND, |s| s.shares_seen(viewer).len() == 1));
        sim.watch(viewer, share);
        assert!(sim.run_until(2 * SECOND, |s| s.shown(viewer, share).len() >= 10));
        (owner, viewer, share)
    }

    fn codec(sim: &Sim, viewer: PeerIx) -> Codec {
        sim.shares_seen(viewer)[0].1.codec
    }

    #[test]
    fn a_resized_hevc_share_stays_hevc_for_its_viewers() {
        check("a_resized_hevc_share_stays_hevc", |sim| {
            let (owner, viewer, share) = hevc_share(sim);
            let keyframes = sim.keyframe_times(owner).len();
            sim.resize_source(owner, (1600, 900));
            sim.run_for(RESIZE_DEBOUNCE + SECOND / 4);
            let state = sim.shares_seen(viewer)[0].1;
            assert_eq!((state.width, state.height), (1600, 900));
            assert_eq!(state.generation, 0);
            assert_eq!(codec(sim, viewer), Codec::Hevc);
            assert_eq!(sim.keyframe_times(owner).len(), keyframes + 1);
            let shown = sim.shown(viewer, share).len();
            sim.run_for(SECOND);
            assert!(sim.shown(viewer, share).len() > shown + 10);
            assert_eq!(sim.decode_errors(viewer), 0);
        });
    }

    #[test]
    fn a_reconfigure_that_fails_once_recovers_and_the_share_goes_on() {
        check("a_reconfigure_that_fails_once_recovers", |sim| {
            let (owner, viewer, share) = hevc_share(sim);
            sim.fail_reconfigures(owner, 1);
            sim.resize_source(owner, (1600, 900));
            sim.run_for(RESIZE_DEBOUNCE + SECOND);
            assert!(sim.sharing(owner));
            assert_eq!(sim.share_failure(owner), None);
            let state = sim.shares_seen(viewer)[0].1;
            assert_eq!((state.width, state.height), (1600, 900));
            assert_eq!(codec(sim, viewer), Codec::Hevc);
            let shown = sim.shown(viewer, share).len();
            sim.run_for(SECOND);
            assert!(sim.shown(viewer, share).len() > shown + 10);
            assert_eq!(sim.decode_errors(viewer), 0);
        });
    }

    #[test]
    fn a_reconfigure_that_keeps_failing_ends_the_share_past_the_budget() {
        check("a_reconfigure_that_keeps_failing_ends_the_share", |sim| {
            let (owner, _, _) = hevc_share(sim);
            sim.fail_reconfigures(owner, 100);
            sim.resize_source(owner, (1600, 900));
            sim.run_for(RESIZE_DEBOUNCE + 2 * SECOND);
            assert!(!sim.sharing(owner));
            assert!(sim.share_failure(owner).is_some());
        });
    }
}
