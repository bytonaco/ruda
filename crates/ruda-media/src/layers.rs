//! Per-Viewer layer and pause policy. Sans-IO: the caller passes the time
//! and what it measured of each Viewer's path.
//!
//! A Viewer whose estimate stays under the preset floor gets the base
//! layer only (`Weak`), and `VeryWeak` once base frames miss their
//! deadline too. If even the base layer queues for too long, the Viewer is
//! paused: no video, only metadata, while probe bursts measure the path,
//! and it is resubscribed on base layer once they arrive on time. Every
//! decision comes from measured delay and capacity; the path kind (direct
//! or relayed) is never an input.

use crate::ShareSettings;
use ruda_proto::{Delivery, EndpointId, Preset};
use std::collections::BTreeMap;
use std::time::Duration;

/// Under the floor this long: base layer only.
pub const WEAK_AFTER: Duration = Duration::from_secs(2);
/// At [`RECOVER_FACTOR`] × floor this long: both layers again.
pub const RECOVER_AFTER: Duration = Duration::from_secs(5);
/// Estimate, in tenths of the floor, that counts as recovered.
const RECOVER_TENTHS: u64 = 12;
/// Base frames reset this recently: very weak.
pub const VERY_WEAK_FOR: Duration = Duration::from_secs(2);
/// Queueing delay on base layer only that pauses, once it lasts
/// [`PAUSE_AFTER`].
pub const PAUSE_DELAY: Duration = Duration::from_millis(500);
pub const PAUSE_AFTER: Duration = Duration::from_secs(2);
/// A paused Viewer's probes count as on time under this queueing delay.
pub const PROBE_ON_TIME: Duration = Duration::from_millis(200);
/// Probes on time this long resubscribe a paused Viewer.
pub const RESUME_AFTER: Duration = Duration::from_secs(5);
/// A probe burst starts this often.
const PROBE_EVERY: Duration = Duration::from_secs(1);
/// Base-layer-sized probes per burst, at the base layer's frame rate.
const PROBE_BURST: u8 = 4;
/// Falling back within this of a recovery doubles the next wait.
const RELAPSE_WINDOW: Duration = Duration::from_secs(30);
const MAX_RELAPSES: u32 = 4;

/// Whether a Viewer on `delivery` gets frames of `layer`.
pub(crate) fn carries(delivery: Delivery, layer: u8) -> bool {
    match delivery {
        Delivery::Full => true,
        Delivery::Weak | Delivery::VeryWeak => layer == 0,
        Delivery::Paused => false,
    }
}

/// What the Sharer measured of one Viewer's path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PathSample {
    /// Delay-based estimate, bits per second.
    pub estimate: u32,
    /// How long frames to this Viewer wait beyond the path's round trip.
    pub queue_delay: Duration,
    /// Frames reset on deadline so far on this connection.
    pub resets: u64,
}

/// Non-blocking advice for the Sharer. Rudá never changes the preset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SharerHint {
    /// Viewers not getting every frame: "N Viewer can't keep up".
    pub cant_keep_up: usize,
    /// Light would help: "Switch to Light".
    pub switch_to_light: bool,
    /// Every Viewer of two or more is held back, so the bottleneck is
    /// likely the Sharer's own upload: "upload limited".
    pub upload_limited: bool,
}

#[derive(Debug)]
struct ViewerLayers {
    delivery: Delivery,
    since: Since,
    resets: Option<u64>,
    last_reset: Option<Duration>,
    recovered_at: Option<Duration>,
    relapses: u32,
    next_probe: Duration,
    burst_left: u8,
}

/// When each running condition started holding.
#[derive(Debug, Default)]
struct Since {
    below_floor: Option<Duration>,
    recovered: Option<Duration>,
    queueing: Option<Duration>,
    probes_on_time: Option<Duration>,
}

/// `since` starts when `holds` does and clears when it stops; true once it
/// has held for `long`.
fn held(since: &mut Option<Duration>, holds: bool, now: Duration, long: Duration) -> bool {
    if !holds {
        *since = None;
        return false;
    }
    now.saturating_sub(*since.get_or_insert(now)) >= long
}

impl ViewerLayers {
    fn enter(&mut self, delivery: Delivery, now: Duration) {
        self.delivery = delivery;
        self.since = Since::default();
        if delivery == Delivery::Paused {
            self.next_probe = now;
            self.burst_left = PROBE_BURST;
        }
    }
}

/// Decides, per Viewer of one Share, which layers it gets.
#[derive(Debug)]
pub struct LayerSelector {
    preset: Preset,
    floor: u32,
    fps: u32,
    viewers: BTreeMap<EndpointId, ViewerLayers>,
}

impl LayerSelector {
    pub fn for_preset(preset: Preset) -> Self {
        Self::for_settings(&ShareSettings::from_preset(preset))
    }

    /// The floor and frame rate of a Sharer's own settings.
    pub fn for_settings(settings: &ShareSettings) -> Self {
        LayerSelector {
            preset: settings.preset(),
            floor: settings.floor_bitrate(),
            fps: settings.fps.max(1),
            viewers: BTreeMap::new(),
        }
    }

    pub fn preset(&self) -> Preset {
        self.preset
    }

    /// A new Viewer starts on both layers.
    pub fn add_viewer(&mut self, viewer: EndpointId) {
        self.viewers.entry(viewer).or_insert(ViewerLayers {
            delivery: Delivery::Full,
            since: Since::default(),
            resets: None,
            last_reset: None,
            recovered_at: None,
            relapses: 0,
            next_probe: Duration::ZERO,
            burst_left: PROBE_BURST,
        });
    }

    pub fn remove_viewer(&mut self, viewer: EndpointId) {
        self.viewers.remove(&viewer);
    }

    pub fn delivery(&self, viewer: EndpointId) -> Option<Delivery> {
        self.viewers.get(&viewer).map(|v| v.delivery)
    }

    /// Whether `viewer` gets frames of `layer`.
    pub fn sends(&self, viewer: EndpointId, layer: u8) -> bool {
        self.delivery(viewer).is_some_and(|d| carries(d, layer))
    }

    /// Takes a new sample of `viewer`'s path; returns its new delivery if
    /// it changed.
    pub fn update(
        &mut self,
        viewer: EndpointId,
        now: Duration,
        sample: PathSample,
    ) -> Option<Delivery> {
        let floor = u64::from(self.floor);
        let v = self.viewers.get_mut(&viewer)?;
        let reset = v.resets.is_some_and(|r| sample.resets > r);
        v.resets = Some(sample.resets);
        if reset {
            v.last_reset = Some(now);
        }
        let estimate = u64::from(sample.estimate);
        let before = v.delivery;
        match v.delivery {
            Delivery::Full => {
                // Strictly over 2 s.
                let over = WEAK_AFTER + Duration::from_nanos(1);
                if held(&mut v.since.below_floor, estimate < floor, now, over) {
                    if v.recovered_at.is_some_and(|at| now < at + RELAPSE_WINDOW) {
                        v.relapses = (v.relapses + 1).min(MAX_RELAPSES);
                    } else {
                        v.relapses = 0;
                    }
                    v.enter(Delivery::Weak, now);
                }
            }
            Delivery::Weak | Delivery::VeryWeak => {
                let queueing = sample.queue_delay > PAUSE_DELAY;
                let wait = RECOVER_AFTER * (1 << v.relapses);
                let recovered = estimate * 10 >= floor * RECOVER_TENTHS;
                if held(&mut v.since.queueing, queueing, now, PAUSE_AFTER) {
                    v.enter(Delivery::Paused, now);
                } else if held(&mut v.since.recovered, recovered, now, wait) {
                    v.recovered_at = Some(now);
                    v.enter(Delivery::Full, now);
                } else {
                    let recent = v.last_reset.is_some_and(|at| now < at + VERY_WEAK_FOR);
                    v.delivery = if recent {
                        Delivery::VeryWeak
                    } else {
                        Delivery::Weak
                    };
                }
            }
            Delivery::Paused => {
                let on_time = sample.queue_delay < PROBE_ON_TIME;
                if held(&mut v.since.probes_on_time, on_time, now, RESUME_AFTER) {
                    v.last_reset = None;
                    v.enter(Delivery::Weak, now);
                }
            }
        }
        (v.delivery != before).then_some(v.delivery)
    }

    /// Whether a probe should go to `viewer` now: only a paused Viewer is
    /// probed, in bursts at the base layer's frame rate.
    pub fn probe_due(&mut self, viewer: EndpointId, now: Duration) -> bool {
        let spacing = Duration::from_secs(2) / self.fps;
        let Some(v) = self.viewers.get_mut(&viewer) else {
            return false;
        };
        if v.delivery != Delivery::Paused || now < v.next_probe {
            return false;
        }
        v.burst_left -= 1;
        if v.burst_left == 0 {
            v.burst_left = PROBE_BURST;
            v.next_probe = now + PROBE_EVERY;
        } else {
            v.next_probe = now + spacing;
        }
        true
    }

    /// Bytes in one probe: a base-layer frame at the floor.
    pub fn probe_bytes(&self) -> usize {
        let fps = u64::from(self.fps);
        (u64::from(self.floor) / 8 * 12 / 10 / fps) as usize
    }

    pub fn hint(&self) -> SharerHint {
        let cant_keep_up = self
            .viewers
            .values()
            .filter(|v| v.delivery != Delivery::Full)
            .count();
        SharerHint {
            cant_keep_up,
            switch_to_light: cant_keep_up > 0 && self.preset != Preset::Light,
            upload_limited: self.viewers.len() >= 2 && cant_keep_up == self.viewers.len(),
        }
    }
}
