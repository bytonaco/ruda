//! Change Source mid-Share: one continuous Share, a new generation, an IDR.

use ruda_media::{FakeBackend, MediaEngine, MediaEvent, ShareSettings, Source, SourceKind};
use ruda_proto::{EndpointId, ShareId, decode_video_frame};
use std::time::Duration;

const SHARE: ShareId = ShareId(9);
const VIEWER: EndpointId = EndpointId([2; 32]);
const MS: Duration = Duration::from_millis(1);

fn window(id: u64, size: (u32, u32)) -> Source {
    Source {
        kind: SourceKind::Window,
        id,
        name: format!("Window {id}"),
        app: None,
        size,
    }
}

fn drain(engine: &mut MediaEngine<FakeBackend>) -> Vec<MediaEvent> {
    std::iter::from_fn(|| engine.poll_event()).collect()
}

/// Steps the Sharer to `until` and returns (generation, keyframe) of each
/// frame sent to the Viewer.
fn run(engine: &mut MediaEngine<FakeBackend>, from: u64, until: u64) -> Vec<(u32, bool, Vec<u8>)> {
    let mut out = Vec::new();
    for t in (from..until).step_by(5) {
        engine.step(MS * t as u32).unwrap();
        for (_, o) in engine.outgoing(MS * t as u32) {
            let (header, _) = decode_video_frame(&o.bytes).unwrap();
            out.push((header.generation, header.is_keyframe(), o.bytes));
        }
    }
    out
}

#[test]
fn a_share_starts_on_the_chosen_source_and_says_so() {
    let mut engine = MediaEngine::new(FakeBackend);
    let source = window(7, (1280, 720));
    engine
        .start_share_from(SHARE, &ShareSettings::default(), Some(&source))
        .unwrap();
    let events = drain(&mut engine);
    assert!(
        matches!(&events[0], MediaEvent::ShareState(s) if s.width == 1280 && s.generation == 0)
    );
    assert_eq!(
        events[1],
        MediaEvent::ShareSource {
            share_id: SHARE,
            generation: 0,
            source,
        }
    );
}

#[test]
fn without_a_choice_the_share_is_the_main_display() {
    let mut engine = MediaEngine::new(FakeBackend);
    engine
        .start_share(SHARE, ruda_proto::Preset::Balanced)
        .unwrap();
    let source = engine.source().unwrap();
    assert_eq!(source.kind, SourceKind::Display);
}

#[test]
fn change_source_bumps_the_generation_and_forces_a_keyframe() {
    let mut engine = MediaEngine::new(FakeBackend);
    engine
        .start_share_from(
            SHARE,
            &ShareSettings::default(),
            Some(&window(1, (1920, 1080))),
        )
        .unwrap();
    engine.add_viewer(SHARE, VIEWER);
    drain(&mut engine);
    let before = run(&mut engine, 0, 1000);
    assert!(before.len() > 10);
    assert!(before.iter().all(|(g, _, _)| *g == 0));
    assert!(before[0].1, "the first frame is an IDR");
    assert!(before[1..].iter().all(|(_, key, _)| !key));

    let next = window(2, (1000, 500));
    engine.change_source(SHARE, &next).unwrap();
    let events = drain(&mut engine);
    assert!(matches!(&events[0], MediaEvent::ShareState(s)
            if s.generation == 1 && (s.width, s.height) == (1000, 500) && s.share_id == SHARE));
    assert_eq!(
        events[1],
        MediaEvent::ShareSource {
            share_id: SHARE,
            generation: 1,
            source: next,
        }
    );

    // Time goes on: the first frame after the switch is an IDR of the new
    // generation, then deltas. The Viewer is still the same one.
    let after = run(&mut engine, 1000, 2000);
    assert!(after.len() > 10);
    assert!(after.iter().all(|(g, _, _)| *g == 1));
    assert!(after[0].1);
    assert!(after[1..].iter().all(|(_, key, _)| !key));
}

#[test]
fn a_viewer_drops_the_old_generation_and_sees_one_share() {
    let mut sharer = MediaEngine::new(FakeBackend);
    let mut viewer = MediaEngine::new(FakeBackend);
    sharer
        .start_share_from(
            SHARE,
            &ShareSettings::default(),
            Some(&window(1, (1920, 1080))),
        )
        .unwrap();
    sharer.add_viewer(SHARE, VIEWER);
    viewer.watch(SHARE).unwrap();
    let display = viewer.display(SHARE).unwrap();
    let old = run(&mut sharer, 0, 500);
    for (_, _, bytes) in &old {
        viewer.receive(MS * 500, bytes);
    }
    assert!(display.take(MS * 500).is_some());

    sharer.change_source(SHARE, &window(2, (800, 600))).unwrap();
    let new = run(&mut sharer, 500, 1000);
    let first_new = new[0].2.clone();
    viewer.receive(MS * 1000, &first_new);
    assert!(display.take(MS * 1000).is_some());

    // A late frame of the old Source is dropped, not shown.
    viewer.receive(MS * 1001, &old.last().unwrap().2);
    assert!(display.take(MS * 1001).is_none());
    // The Share is one: it never asked for a new subscription or an end.
    assert_eq!(viewer.decode_errors(), 0);
}

#[test]
fn changing_without_a_share_does_nothing() {
    let mut engine = MediaEngine::new(ruda_media::NoMedia);
    // No Share: changing is a no-op.
    assert!(engine.change_source(SHARE, &window(1, (10, 10))).is_ok());
}
