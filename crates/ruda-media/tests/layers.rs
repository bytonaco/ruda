//! The per-Viewer layer and pause policy, driven by measured samples.

use ruda_media::{LayerSelector, PathSample, SharerHint, preset_floor};
use ruda_proto::{Delivery, EndpointId, Preset};
use std::time::Duration;

const MS: Duration = Duration::from_millis(1);
const SECOND: Duration = Duration::from_secs(1);
const A: EndpointId = EndpointId([1; 32]);
const B: EndpointId = EndpointId([2; 32]);

fn floor() -> u32 {
    preset_floor(Preset::Balanced)
}

fn sample(estimate: u32) -> PathSample {
    PathSample {
        estimate,
        queue_delay: Duration::ZERO,
        resets: 0,
    }
}

/// Feeds `s` every 50 ms from `from` for `d`; returns the changes seen.
fn feed(
    layers: &mut LayerSelector,
    viewer: EndpointId,
    from: Duration,
    d: Duration,
    s: impl Fn(Duration) -> PathSample,
) -> Vec<(Duration, Delivery)> {
    let mut changes = Vec::new();
    let mut t = from;
    while t < from + d {
        if let Some(delivery) = layers.update(viewer, t, s(t)) {
            changes.push((t, delivery));
        }
        t += 50 * MS;
    }
    changes
}

fn selector() -> LayerSelector {
    let mut layers = LayerSelector::for_preset(Preset::Balanced);
    layers.add_viewer(A);
    layers
}

#[test]
fn a_viewer_below_the_floor_for_over_two_seconds_gets_base_layer_only() {
    let mut layers = selector();
    assert_eq!(layers.delivery(A), Some(Delivery::Full));
    assert!(layers.sends(A, 0) && layers.sends(A, 1));

    let below = |_| sample(floor() - 1);
    let changes = feed(&mut layers, A, Duration::ZERO, 4 * SECOND, below);
    assert_eq!(changes.len(), 1, "{changes:?}");
    let (at, delivery) = changes[0];
    assert_eq!(delivery, Delivery::Weak);
    assert!(at > 2 * SECOND && at <= 2 * SECOND + 100 * MS, "{at:?}");
    assert!(layers.sends(A, 0));
    assert!(!layers.sends(A, 1));
}

#[test]
fn a_short_dip_below_the_floor_changes_nothing() {
    let mut layers = selector();
    let dip = |t: Duration| sample(if t < 1500 * MS { floor() / 2 } else { floor() });
    assert!(feed(&mut layers, A, Duration::ZERO, 2 * SECOND, dip).is_empty());
    let low = |_| sample(floor() / 2);
    let changes = feed(&mut layers, A, 2 * SECOND, 1500 * MS, low);
    assert!(changes.is_empty(), "the 2 s count restarted: {changes:?}");
}

/// A selector whose Viewer `A` went to base layer at 2 s and is now at 3 s.
fn weak() -> LayerSelector {
    let mut layers = selector();
    feed(&mut layers, A, Duration::ZERO, 3 * SECOND, |_| {
        sample(floor() / 2)
    });
    assert_eq!(layers.delivery(A), Some(Delivery::Weak));
    layers
}

#[test]
fn recovers_after_five_seconds_at_one_point_two_times_the_floor() {
    let mut layers = weak();
    let near = |_| sample(floor() * 115 / 100);
    assert!(feed(&mut layers, A, 3 * SECOND, 10 * SECOND, near).is_empty());

    let above = |_| sample(floor() * 12 / 10);
    let changes = feed(&mut layers, A, 13 * SECOND, 6 * SECOND, above);
    assert_eq!(changes.len(), 1, "{changes:?}");
    let (at, delivery) = changes[0];
    assert_eq!(delivery, Delivery::Full);
    assert!(at >= 18 * SECOND && at < 18 * SECOND + 100 * MS, "{at:?}");
    assert!(layers.sends(A, 1));
}

#[test]
fn a_relapse_soon_after_recovery_still_recovers_after_5_s() {
    let mut layers = weak();
    let above = |_| sample(floor() * 2);
    feed(&mut layers, A, 3 * SECOND, 6 * SECOND, above);
    assert_eq!(layers.delivery(A), Some(Delivery::Full));
    feed(&mut layers, A, 9 * SECOND, 3 * SECOND, |_| {
        sample(floor() / 2)
    });
    assert_eq!(layers.delivery(A), Some(Delivery::Weak));

    let changes = feed(&mut layers, A, 12 * SECOND, 12 * SECOND, above);
    let (at, delivery) = changes[0];
    assert_eq!(delivery, Delivery::Full);
    assert!(
        at >= 17 * SECOND && at < 17 * SECOND + 100 * MS,
        "recovered after {:?}",
        at - 12 * SECOND
    );
}

#[test]
fn late_base_frames_reset_on_deadline_make_it_very_weak() {
    let mut layers = weak();
    // A base frame reset every 200 ms from 3 s on.
    let resets = |t: Duration| PathSample {
        resets: ((t - 3 * SECOND).as_millis() / 200) as u64,
        ..sample(floor() / 2)
    };
    let changes = feed(&mut layers, A, 3 * SECOND, SECOND, resets);
    assert_eq!(changes, [(3 * SECOND + 200 * MS, Delivery::VeryWeak)]);
    assert!(layers.sends(A, 0) && !layers.sends(A, 1));

    // The last reset was at 3.8 s; none for 2 s is weak again.
    let quiet = |_| PathSample {
        resets: 4,
        ..sample(floor() / 2)
    };
    let changes = feed(&mut layers, A, 4 * SECOND, 3 * SECOND, quiet);
    assert_eq!(changes.len(), 1, "{changes:?}");
    let (at, delivery) = changes[0];
    assert_eq!(delivery, Delivery::Weak);
    assert!(at >= 5800 * MS && at < 5900 * MS, "{at:?}");
}

#[test]
fn resets_while_on_both_layers_are_rate_control_business() {
    let mut layers = selector();
    let resets = |t: Duration| PathSample {
        resets: (t.as_millis() / 100) as u64,
        ..sample(floor() * 2)
    };
    assert!(feed(&mut layers, A, Duration::ZERO, 5 * SECOND, resets).is_empty());
}

fn slow(t: Duration) -> PathSample {
    let _ = t;
    PathSample {
        queue_delay: 600 * MS,
        ..sample(floor() / 4)
    }
}

#[test]
fn queueing_delay_over_500_ms_for_2_s_on_base_layer_pauses_the_viewer() {
    let mut layers = weak();
    let changes = feed(&mut layers, A, 3 * SECOND, 3 * SECOND, slow);
    assert_eq!(changes.len(), 1, "{changes:?}");
    let (at, delivery) = changes[0];
    assert_eq!(delivery, Delivery::Paused);
    assert!(at >= 5 * SECOND && at < 5 * SECOND + 100 * MS, "{at:?}");
    assert!(!layers.sends(A, 0) && !layers.sends(A, 1));
}

#[test]
fn queueing_delay_on_both_layers_does_not_pause() {
    let mut layers = selector();
    let delayed = |_| PathSample {
        queue_delay: 900 * MS,
        ..sample(floor())
    };
    assert!(feed(&mut layers, A, Duration::ZERO, 5 * SECOND, delayed).is_empty());
}

fn paused() -> LayerSelector {
    let mut layers = weak();
    feed(&mut layers, A, 3 * SECOND, 3 * SECOND, slow);
    assert_eq!(layers.delivery(A), Some(Delivery::Paused));
    layers
}

#[test]
fn a_paused_viewer_gets_probe_bursts_and_nothing_else_is_probed() {
    let mut layers = paused();
    assert!(!layers.probe_due(B, 6 * SECOND));
    let due: Vec<_> = (0..60)
        .map(|i| 6 * SECOND + i * 50 * MS)
        .filter(|t| layers.probe_due(A, *t))
        .collect();
    // Bursts of base-layer frames, about one a second.
    assert!((8..=16).contains(&due.len()), "{due:?}");
    assert!(layers.probe_bytes() > 0);
}

#[test]
fn probes_on_time_for_five_seconds_resubscribe_on_base_layer() {
    let mut layers = paused();
    let late = |t: Duration| PathSample {
        queue_delay: if t < 9 * SECOND {
            300 * MS
        } else {
            Duration::ZERO
        },
        ..sample(floor() / 4)
    };
    let changes = feed(&mut layers, A, 6 * SECOND, 20 * SECOND, late);
    let (at, delivery) = changes[0];
    assert_eq!(delivery, Delivery::Weak);
    assert!(at >= 14 * SECOND && at < 14 * SECOND + 100 * MS, "{at:?}");
    assert!(layers.sends(A, 0) && !layers.sends(A, 1));
}

#[test]
fn the_path_kind_plays_no_part() {
    // A sample has no "relayed" field: only measured delay and capacity.
    let PathSample {
        estimate: _,
        queue_delay: _,
        resets: _,
    } = sample(0);
}

#[test]
fn the_sharer_is_hinted_and_its_preset_is_left_alone() {
    let mut layers = LayerSelector::for_preset(Preset::Balanced);
    layers.add_viewer(A);
    layers.add_viewer(B);
    assert_eq!(layers.hint(), SharerHint::default());

    feed(&mut layers, A, Duration::ZERO, 3 * SECOND, |_| {
        sample(floor() / 2)
    });
    assert_eq!(
        layers.hint(),
        SharerHint {
            cant_keep_up: 1,
            switch_to_light: true,
            upload_limited: false,
        }
    );
    feed(&mut layers, B, Duration::ZERO, 3 * SECOND, |_| {
        sample(floor() / 2)
    });
    assert_eq!(
        layers.hint(),
        SharerHint {
            cant_keep_up: 2,
            switch_to_light: true,
            upload_limited: true,
        }
    );
    assert_eq!(layers.preset(), Preset::Balanced);

    let mut light = LayerSelector::for_preset(Preset::Light);
    light.add_viewer(A);
    let low = |_| sample(preset_floor(Preset::Light) / 2);
    feed(&mut light, A, Duration::ZERO, 3 * SECOND, low);
    assert!(!light.hint().switch_to_light);
    assert_eq!(light.hint().cant_keep_up, 1);
}
