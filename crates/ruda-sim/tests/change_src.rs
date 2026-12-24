//! Change Source mid-Share: Viewers see one continuous Share.

use ruda_media::{Source, SourceKind};
use ruda_proto::{Preset, ShareStatus, SourceKind as WireKind};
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

fn window(name: &str) -> Source {
    Source {
        kind: SourceKind::Window,
        id: 42,
        name: name.into(),
        app: None,
        size: (1280, 720),
    }
}

#[test]
fn changing_source_keeps_one_share_and_bumps_the_generation() {
    check("changing_source_keeps_one_share", |sim| {
        let (owner, m) = room(sim, 2);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).len() == 1)));
        sim.watch(m[0], share);
        assert!(sim.run_until(2 * SECOND, |s| s.shown(m[0], share).len() >= 10));
        let before = sim.shown(m[0], share).len();
        assert_eq!(sim.shares_seen(m[0])[0].1.generation, 0);
        let keyframes = sim.keyframe_times(owner).len();

        sim.change_source(owner, window("Docs"));
        assert!(sim.run_until(SECOND, |s| {
            m.iter().all(|&p| s.shares_seen(p)[0].1.generation == 1)
        }));

        // Same Share id and still Live for everyone: no new Share, no end.
        for &p in &m {
            let seen = sim.shares_seen(p);
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0].1.share_id, share);
            assert_eq!(seen[0].1.state, ShareStatus::Live);
            assert_eq!((seen[0].1.width, seen[0].1.height), (1280, 720));
        }
        // An IDR was forced at the switch and the Viewer keeps showing.
        assert!(sim.run_until(2 * SECOND, |s| s.shown(m[0], share).len() > before + 10));
        assert!(sim.keyframe_times(owner).len() > keyframes);
        assert_eq!(sim.decode_errors(m[0]), 0);
        // Everyone is told what the Source is, and the name stays.
        for &p in &m {
            let source = sim.source_seen(p, owner).expect("source");
            assert_eq!(source.kind, WireKind::Window);
            assert_eq!(source.name, "Docs");
            assert_eq!(source.generation, 1);
        }
    });
}

#[test]
fn a_member_who_joins_after_a_change_learns_the_new_source() {
    check("late_joiner_learns_source", |sim| {
        let (owner, _) = room(sim, 1);
        sim.start_share(owner).unwrap();
        sim.run_for(SECOND / 2);
        sim.change_source(owner, window("Slides"));
        sim.run_for(SECOND / 2);
        let invite = sim.invite(owner);
        let late = sim.add_joiner("Late", invite);
        assert!(sim.run_until(SECOND, |s| s.requests(owner) == [late]));
        sim.admit(owner, late);
        assert!(sim.run_until(2 * SECOND, |s| s.source_seen(late, owner).is_some()));
        assert_eq!(sim.source_seen(late, owner).unwrap().name, "Slides");
        assert_eq!(sim.shares_seen(late)[0].1.generation, 1);
    });
}

#[test]
fn changing_the_preset_keeps_every_viewer_watching() {
    check("changing_preset_keeps_viewers", |sim| {
        let (owner, m) = room(sim, 2);
        let share = sim.start_share(owner).unwrap();
        assert!(sim.run_until(SECOND, |s| m.iter().all(|&p| s.shares_seen(p).len() == 1)));
        for &p in &m {
            sim.watch(p, share);
        }
        assert!(sim.run_until(2 * SECOND, |s| {
            m.iter().all(|&p| s.shown(p, share).len() >= 10)
        }));

        for (generation, preset) in [(1, Preset::Light), (2, Preset::Smooth)] {
            let before: Vec<_> = m.iter().map(|&p| sim.shown(p, share).len()).collect();
            sim.apply_preset(owner, preset);
            assert!(sim.run_until(2 * SECOND, |s| {
                m.iter()
                    .zip(&before)
                    .all(|(&p, &n)| s.shown(p, share).len() > n + 10)
            }));
            for &p in &m {
                let seen = sim.shares_seen(p);
                assert_eq!(seen.len(), 1);
                assert_eq!(seen[0].1.share_id, share);
                assert_eq!(seen[0].1.state, ShareStatus::Live);
                assert_eq!(seen[0].1.preset, preset);
                assert_eq!(seen[0].1.generation, generation);
                assert_eq!(sim.decode_errors(p), 0);
            }
        }
    });
}
