//! Delay-based rate control. Sans-IO: the caller passes the time.
//!
//! Each Viewer's Feedback gives, per frame, when its first and last bytes
//! arrived on the Viewer's clock; the Sharer knows when it sent it. The
//! change in one-way delay to the first byte between consecutive frames
//! feeds a GCC-style trendline, so a big frame's own transfer is not
//! queueing: a rising queue is over-use and cuts that Viewer's estimate to
//! 85% of what it received; so does a frame that never arrived while a
//! newer one did: the link shed it, as when a newer frame replaced an
//! enhancement frame it had not carried yet. A shed while the path's wire
//! rate, from first to last byte, is well above the send rate was a burst
//! the path had room for, and cuts nothing. An older Peer reports one time
//! for both bytes: no wire rate, and every shed cuts. Otherwise the
//! estimate ramps up. The encoder runs at the slowest
//! subscribed Viewer's estimate, capped by the preset target and held at
//! the floor; below the floor is the layer policy's business. Only the
//! bitrate changes: never fps, resolution or keyframes.

use ruda_proto::{EndpointId, Feedback, Preset};
use ruda_transport::{Path, Stats};
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

/// Lowest bitrate a Quality Preset keeps before the layer policy steps in.
pub fn preset_floor(preset: Preset) -> u32 {
    match preset {
        Preset::Smooth => 3_000_000,
        Preset::Balanced => 1_500_000,
        Preset::Light => 500_000,
        Preset::Custom => crate::preset_bitrate(preset) / 100 * 35,
    }
}

/// Sent frames remembered per Viewer, to match Feedback against.
const SENT_MEMORY: usize = 256;
/// Delay samples in the trendline window.
const TREND_WINDOW: usize = 20;
/// Weight of the previous value when smoothing accumulated delay.
const SMOOTHING: f64 = 0.9;
/// Scales the trendline slope into milliseconds, as in GCC.
const TREND_GAIN: f64 = 4.0;
/// Receive rate is measured over this much arrival time.
const RATE_WINDOW_MS: f64 = 500.0;
/// Share of the received rate an over-used path is cut to.
const BACKOFF: f64 = 0.85;
/// Growth per second far from, and near, the last cut.
const FAST_RAMP: f64 = 1.5;
const SLOW_RAMP: f64 = 1.08;
/// No estimate goes lower than this.
const MIN_ESTIMATE: f64 = 50_000.0;
/// Share of the estimate kept per cut when nothing arrives any more.
const DARK_CUT: f64 = 0.5;
/// After a cut, the queue gets this long (or two RTTs) to drain.
const MIN_HOLD: Duration = Duration::from_millis(300);
/// A frame shed while the path's wire rate is at least this many times
/// the send rate was a burst the path had room for, not a path that
/// cannot keep up.
const HEADROOM: f64 = 1.25;
/// Bytes of a frame that arrive with its first byte: one packet.
const FIRST_PACKET: u32 = 1200;
/// Wire time a wire-rate measurement needs before it is trusted.
const MIN_WIRE_MS: f64 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Signal {
    Normal,
    Overuse,
    Underuse,
}

/// GCC's trendline over-use detector with an adaptive threshold.
#[derive(Debug)]
struct Detector {
    prev: Option<(f64, f64)>,
    first_recv_ms: Option<f64>,
    acc_ms: f64,
    smoothed_ms: f64,
    samples: VecDeque<(f64, f64)>,
    deltas: u32,
    threshold_ms: f64,
    last_sample_ms: Option<f64>,
    overuse_ms: f64,
    overuse_count: u32,
    prev_trend: f64,
    signal: Signal,
}

impl Detector {
    fn new() -> Self {
        Detector {
            prev: None,
            first_recv_ms: None,
            acc_ms: 0.0,
            smoothed_ms: 0.0,
            samples: VecDeque::new(),
            deltas: 0,
            threshold_ms: 12.5,
            last_sample_ms: None,
            overuse_ms: 0.0,
            overuse_count: 0,
            prev_trend: 0.0,
            signal: Signal::Normal,
        }
    }

    /// One frame: sent at `send_ms` (Sharer clock), arrived at `recv_ms`
    /// (Viewer clock).
    fn frame(&mut self, send_ms: f64, recv_ms: f64) {
        let Some((prev_send, prev_recv)) = self.prev else {
            self.prev = Some((send_ms, recv_ms));
            self.first_recv_ms = Some(recv_ms);
            return;
        };
        if send_ms <= prev_send || recv_ms < prev_recv {
            return;
        }
        self.prev = Some((send_ms, recv_ms));
        let gradient = (recv_ms - prev_recv) - (send_ms - prev_send);
        self.deltas = self.deltas.saturating_add(1);
        self.acc_ms += gradient;
        self.smoothed_ms = SMOOTHING * self.smoothed_ms + (1.0 - SMOOTHING) * self.acc_ms;
        let t = recv_ms - self.first_recv_ms.unwrap_or(recv_ms);
        self.samples.push_back((t, self.smoothed_ms));
        if self.samples.len() > TREND_WINDOW {
            self.samples.pop_front();
        }
        let since = self
            .last_sample_ms
            .map_or(0.0, |last| (recv_ms - last).min(100.0));
        self.last_sample_ms = Some(recv_ms);
        if self.samples.len() < TREND_WINDOW {
            return;
        }
        let trend = f64::from(self.deltas.min(60)) * slope(&self.samples) * TREND_GAIN;
        self.detect(trend, since);
        self.adapt(trend, since);
    }

    fn detect(&mut self, trend: f64, since: f64) {
        if trend > self.threshold_ms {
            self.overuse_ms += since;
            self.overuse_count += 1;
            if self.overuse_ms > 10.0 && self.overuse_count > 1 && trend >= self.prev_trend {
                self.overuse_ms = 0.0;
                self.overuse_count = 0;
                self.signal = Signal::Overuse;
            }
        } else {
            self.overuse_ms = 0.0;
            self.overuse_count = 0;
            self.signal = if trend < -self.threshold_ms {
                Signal::Underuse
            } else {
                Signal::Normal
            };
        }
        self.prev_trend = trend;
    }

    fn adapt(&mut self, trend: f64, since: f64) {
        let size = trend.abs();
        if size > self.threshold_ms + 15.0 {
            return;
        }
        let k = if size < self.threshold_ms {
            0.039
        } else {
            0.0087
        };
        self.threshold_ms =
            (self.threshold_ms + k * (size - self.threshold_ms) * since).clamp(6.0, 600.0);
    }
}

/// Least-squares slope of `(x, y)` points; 0 when undefined.
fn slope(points: &VecDeque<(f64, f64)>) -> f64 {
    let n = points.len() as f64;
    let (sx, sy) = points
        .iter()
        .fold((0.0, 0.0), |(sx, sy), (x, y)| (sx + x, sy + y));
    let (mx, my) = (sx / n, sy / n);
    let (num, den) = points.iter().fold((0.0, 0.0), |(num, den), (x, y)| {
        (num + (x - mx) * (y - my), den + (x - mx) * (x - mx))
    });
    if den > 0.0 && (num / den).is_finite() {
        num / den
    } else {
        0.0
    }
}

/// A frame sent to one Viewer.
#[derive(Debug)]
struct Sent {
    frame_id: u64,
    at: Duration,
    bytes: usize,
    acked: bool,
    /// Already judged arrived or lost.
    judged: bool,
}

/// One Viewer's estimate and what it was derived from.
#[derive(Debug)]
struct ViewerRate {
    estimate: f64,
    detector: Detector,
    sent: VecDeque<Sent>,
    last_seq: Option<u32>,
    /// Arrivals in the receive-rate window: (Viewer ms, bytes).
    arrivals: VecDeque<(f64, u32)>,
    /// Frames in the receive-rate window that took wire time: (last byte
    /// Viewer ms, bytes after the first packet, first to last byte ms).
    /// An older Peer reports none.
    wire: VecDeque<(f64, u32, f64)>,
    last_update: Option<Duration>,
    last_cut: Option<f64>,
    hold_until: Duration,
    rtt: Duration,
    path: Option<Path>,
    resets: Option<u64>,
    stalls: u64,
    /// When the newest frame the Viewer acknowledged was sent.
    acked: Option<Duration>,
    /// When Feedback last acknowledged a frame, on the Sharer's clock.
    last_ack: Option<Duration>,
    /// Left out of the encoder bitrate: the layer policy paused it.
    paused: bool,
}

impl ViewerRate {
    fn new(estimate: f64) -> Self {
        ViewerRate {
            estimate,
            detector: Detector::new(),
            sent: VecDeque::new(),
            last_seq: None,
            arrivals: VecDeque::new(),
            wire: VecDeque::new(),
            last_update: None,
            last_cut: None,
            hold_until: Duration::ZERO,
            rtt: Duration::ZERO,
            path: None,
            resets: None,
            stalls: 0,
            acked: None,
            last_ack: None,
            paused: false,
        }
    }

    /// Restarts on a new path: nothing measured on the old one says
    /// anything about it. A path that got better (relayed to direct, as
    /// when hole-punching succeeds) keeps the estimate, held at `floor`
    /// at least: the detector cuts it if the new path carries less. Any
    /// other change starts at `floor`.
    fn restart(&mut self, floor: f64, better: bool, now: Duration) {
        self.estimate = if better {
            self.estimate.max(floor)
        } else {
            floor
        };
        self.detector = Detector::new();
        self.arrivals.clear();
        self.wire.clear();
        // Frames still on the old path say nothing of the new one either.
        for s in &mut self.sent {
            s.judged = true;
        }
        self.last_cut = None;
        self.last_update = Some(now);
        self.hold_until = now;
    }

    /// Bits per second the Viewer received over the rate window.
    fn received_bps(&self) -> Option<f64> {
        let (first, _) = *self.arrivals.front()?;
        let (last, _) = *self.arrivals.back()?;
        let span = last - first;
        if span < 100.0 {
            return None;
        }
        let bytes: f64 = self
            .arrivals
            .iter()
            .skip(1)
            .map(|(_, b)| f64::from(*b))
            .sum();
        Some(bytes * 8.0 * 1000.0 / span)
    }

    /// Bits per second the path carried while frames were on the wire,
    /// from their first and last byte times; `None` until it is measured.
    fn wire_bps(&self) -> Option<f64> {
        let (bytes, ms) = self.wire.iter().fold((0.0, 0.0), |(b, t), (_, bytes, ms)| {
            (b + f64::from(*bytes), t + ms)
        });
        (ms >= MIN_WIRE_MS).then(|| bytes * 8.0 * 1000.0 / ms)
    }

    /// Bits per second sent over the rate window up to `now`.
    fn sent_bps(&self, now: Duration) -> f64 {
        let window = Duration::from_secs_f64(RATE_WINDOW_MS / 1000.0);
        let bytes: usize = self
            .sent
            .iter()
            .filter(|s| s.at + window > now)
            .map(|s| s.bytes)
            .sum();
        bytes as f64 * 8.0 * 1000.0 / RATE_WINDOW_MS
    }

    /// Whether the path carries well more than is sent to it: a frame it
    /// shed then went in a burst, as behind one big frame.
    fn has_headroom(&self, now: Duration) -> bool {
        self.wire_bps()
            .is_some_and(|wire| wire >= HEADROOM * self.sent_bps(now))
    }

    fn cut(&mut self, now: Duration) {
        // Arrivals older than the rate window say nothing of a path that
        // has gone dark since: halve instead.
        let fresh = self.last_ack.is_some_and(|at| {
            now <= at + Duration::from_secs_f64(RATE_WINDOW_MS / 1000.0) + self.rtt
        });
        let received = if fresh {
            self.received_bps().unwrap_or(self.estimate)
        } else {
            self.estimate * DARK_CUT / BACKOFF
        };
        self.estimate = self.estimate.min(BACKOFF * received);
        self.last_cut = Some(self.estimate);
        self.hold_until = now + MIN_HOLD.max(self.rtt * 2);
    }

    fn update(&mut self, now: Duration) {
        let dt = self
            .last_update
            .map_or(Duration::ZERO, |last| now.saturating_sub(last))
            .min(Duration::from_secs(1));
        self.last_update = Some(now);
        if now < self.hold_until {
            return;
        }
        match self.detector.signal {
            Signal::Overuse => self.cut(now),
            Signal::Underuse => {}
            Signal::Normal => {
                let near = self.last_cut.is_some_and(|c| self.estimate <= c * 1.2);
                let ramp = if near { SLOW_RAMP } else { FAST_RAMP };
                self.estimate *= ramp.powf(dt.as_secs_f64());
            }
        }
    }
}

/// Picks the encoder bitrate of one Share from its Viewers' paths.
#[derive(Debug)]
pub struct RateController {
    target: u32,
    floor: u32,
    viewers: BTreeMap<EndpointId, ViewerRate>,
}

impl RateController {
    /// `target` is the preset's bitrate; the encoder never goes below
    /// `floor`.
    pub fn new(target: u32, floor: u32) -> Self {
        RateController {
            target,
            floor: floor.min(target),
            viewers: BTreeMap::new(),
        }
    }

    pub fn for_preset(preset: Preset) -> Self {
        Self::new(crate::preset_bitrate(preset), preset_floor(preset))
    }

    /// Rate control for a Share's settings: a Custom floor is 35% of the
    /// target.
    pub fn for_settings(settings: &crate::ShareSettings) -> Self {
        Self::new(settings.target_bitrate(), settings.floor_bitrate())
    }

    /// New settings mid-Share. A Viewer at the old target had headroom and
    /// takes the new one; a slower path keeps its estimate.
    pub fn retarget(&mut self, target: u32, floor: u32) {
        let (old, new) = (f64::from(self.target), f64::from(target));
        self.target = target;
        self.floor = floor.min(target);
        for v in self.viewers.values_mut() {
            if v.estimate >= old {
                v.estimate = new;
            }
            v.estimate = v.estimate.min(new);
        }
    }

    /// Drops what was sent, when frame ids start over.
    pub fn forget_sent(&mut self) {
        for v in self.viewers.values_mut() {
            v.sent.clear();
            v.acked = None;
        }
    }

    pub fn target(&self) -> u32 {
        self.target
    }

    pub fn floor(&self) -> u32 {
        self.floor
    }

    /// A new Viewer starts at the target and backs off if its path can't
    /// carry it.
    pub fn add_viewer(&mut self, viewer: EndpointId) {
        let target = f64::from(self.target);
        self.viewers
            .entry(viewer)
            .or_insert_with(|| ViewerRate::new(target));
    }

    pub fn remove_viewer(&mut self, viewer: EndpointId) {
        self.viewers.remove(&viewer);
    }

    /// `frame_id` is not evidence about the path: the link shedding it
    /// says nothing, as with an idle repeat a newer one replaces.
    pub fn not_judged(&mut self, viewer: EndpointId, frame_id: u64) {
        if let Some(v) = self.viewers.get_mut(&viewer)
            && let Some(s) = v.sent.iter_mut().find(|s| s.frame_id == frame_id)
        {
            s.judged = true;
        }
    }

    /// A frame of `bytes` went to `viewer` at `now`.
    pub fn on_sent(&mut self, viewer: EndpointId, frame_id: u64, bytes: usize, now: Duration) {
        if let Some(v) = self.viewers.get_mut(&viewer) {
            v.sent.push_back(Sent {
                frame_id,
                at: now,
                bytes,
                acked: false,
                judged: false,
            });
            if v.sent.len() > SENT_MEMORY {
                v.sent.pop_front();
            }
        }
    }

    pub fn on_feedback(&mut self, viewer: EndpointId, now: Duration, fb: &Feedback) {
        let Some(v) = self.viewers.get_mut(&viewer) else {
            return;
        };
        if v.last_seq
            .is_some_and(|last| fb.seq.wrapping_sub(last) as i32 <= 0)
        {
            return;
        }
        v.last_seq = Some(fb.seq);
        v.stalls += u64::from(fb.stalls);
        for f in &fb.frames {
            let Some(entry) = v.sent.iter_mut().find(|s| s.frame_id == f.frame_id) else {
                continue;
            };
            entry.acked = true;
            let sent = entry.at;
            v.acked = v.acked.max(Some(sent));
            v.last_ack = Some(now);
            let recv_ms = f.last_recv_us as f64 / 1000.0;
            // The first byte waited out any queue ahead of the frame but
            // not the frame's own transfer: a big frame is not a queue.
            // An older Peer reports its last byte for both.
            let first_ms = f.first_recv_us.min(f.last_recv_us) as f64 / 1000.0;
            v.detector.frame(sent.as_secs_f64() * 1000.0, first_ms);
            v.arrivals.push_back((recv_ms, f.bytes));
            while v
                .arrivals
                .front()
                .is_some_and(|(t, _)| *t < recv_ms - RATE_WINDOW_MS || *t > recv_ms)
            {
                v.arrivals.pop_front();
            }
            let span_ms = recv_ms - first_ms;
            if span_ms > 0.0 {
                v.wire
                    .push_back((recv_ms, f.bytes.saturating_sub(FIRST_PACKET), span_ms));
            }
            while v
                .wire
                .front()
                .is_some_and(|(t, ..)| *t < recv_ms - RATE_WINDOW_MS || *t > recv_ms)
            {
                v.wire.pop_front();
            }
        }
        // A frame sent before one that arrived would have arrived first,
        // unless it was reset on the way.
        let mut lost = false;
        if let Some(newest) = v.acked {
            for s in v.sent.iter_mut().filter(|s| !s.judged && s.at <= newest) {
                s.judged = true;
                lost |= !s.acked && s.at < newest;
            }
        }
        if lost && now >= v.hold_until && !v.has_headroom(now) {
            v.cut(now);
            // The bytes a shed frame took before its reset make the
            // received rate read low: growth stays slow up to the rate
            // the path was cut back from, not just past the cut.
            v.last_cut = Some(v.estimate / BACKOFF);
        }
        v.update(now);
        self.clamp(viewer);
    }

    /// The Viewer's connection stats: RTT, deadline resets and path.
    pub fn on_stats(&mut self, viewer: EndpointId, now: Duration, stats: &Stats) {
        let floor = f64::from(self.floor);
        let Some(v) = self.viewers.get_mut(&viewer) else {
            return;
        };
        v.rtt = stats.rtt;
        if let Some(old) = v.path.filter(|p| *p != stats.path) {
            let better = old == Path::Relayed && stats.path == Path::Direct;
            v.restart(floor, better, now);
        }
        v.path = Some(stats.path);
        // A frame reset on its deadline behind a burst the path had room
        // for says nothing against the path, as with a shed frame.
        if v.resets.is_some_and(|r| stats.resets > r) && now >= v.hold_until && !v.has_headroom(now)
        {
            v.cut(now);
        }
        v.resets = Some(stats.resets);
        self.clamp(viewer);
    }

    fn clamp(&mut self, viewer: EndpointId) {
        let target = f64::from(self.target);
        if let Some(v) = self.viewers.get_mut(&viewer) {
            v.estimate = if v.estimate.is_nan() {
                target
            } else {
                v.estimate.clamp(MIN_ESTIMATE.min(target), target)
            };
        }
    }

    /// A Viewer's delay-based estimate, in bits per second.
    pub fn estimate(&self, viewer: EndpointId) -> Option<u32> {
        self.viewers.get(&viewer).map(|v| v.estimate as u32)
    }

    /// Stalls a Viewer has reported so far.
    pub fn stalls(&self, viewer: EndpointId) -> Option<u64> {
        self.viewers.get(&viewer).map(|v| v.stalls)
    }

    /// How long the oldest frame `viewer` has not acknowledged has waited
    /// beyond what one round trip and one Feedback interval explain: time
    /// queued, or lost to a deadline reset.
    pub fn queue_delay(&self, viewer: EndpointId, now: Duration) -> Option<Duration> {
        let v = self.viewers.get(&viewer)?;
        let oldest = v
            .sent
            .iter()
            .map(|s| s.at)
            .find(|at| v.acked.is_none_or(|acked| *at > acked));
        Some(oldest.map_or(Duration::ZERO, |at| {
            now.saturating_sub(at)
                .saturating_sub(v.rtt + crate::FEEDBACK_INTERVAL)
        }))
    }

    /// A paused Viewer gets no video, so it no longer holds the encoder
    /// bitrate down; its estimate goes on from probes.
    pub fn set_paused(&mut self, viewer: EndpointId, paused: bool) {
        if let Some(v) = self.viewers.get_mut(&viewer) {
            v.paused = paused;
        }
    }

    /// The encoder bitrate: the slowest unpaused Viewer's estimate, between
    /// the floor and the target.
    pub fn bitrate(&self) -> u32 {
        self.viewers
            .values()
            .filter(|v| !v.paused)
            .map(|v| v.estimate as u32)
            .min()
            .unwrap_or(self.target)
            .clamp(self.floor, self.target)
    }
}
