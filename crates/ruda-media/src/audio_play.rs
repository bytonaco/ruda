//! Viewer audio: one adaptive jitter buffer per Sharer, decoded and mixed.
//!
//! [`JitterBuffer`] is sans-IO: the caller passes packets and the time, and
//! is told what to play for the next 10 ms. It plays against the Sharer's
//! capture clock (each packet's `capture_ts_us`), so audio and video that
//! share that clock stay together without video ever waiting for audio.
//! [`AudioMixer`] adds the Opus decoders and sums the Shares being heard.

use ruda_codec::audio::{FRAME_LEN, FRAME_US, OpusDecoderStream};
use ruda_proto::{AudioPacket, ShareId};
use std::collections::BTreeMap;
use std::time::Duration;

/// Shortest and longest the buffer aims to hold.
pub const MIN_TARGET: Duration = Duration::from_millis(20);
pub const MAX_TARGET: Duration = Duration::from_millis(60);
/// Audio further behind the capture clock than this is dropped to catch up.
pub const MAX_LAG: Duration = Duration::from_millis(80);
/// Most packets held, whatever the clock says.
const MAX_PACKETS: usize = 32;
/// Frames concealed in a row before the buffer waits for audio again.
const MAX_CONCEAL: u32 = 5;

/// What to play for the next 10 ms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Playout {
    /// Decode this packet.
    Packet(Vec<u8>),
    /// The frame before this packet was lost: recover it from the packet's
    /// FEC data. The packet itself plays on the next call.
    Fec(Vec<u8>),
    /// A frame was lost and nothing recovers it.
    Conceal,
    /// Nothing to play: waiting for the buffer to fill.
    Silence,
}

struct Held {
    capture_ts_us: u64,
    opus: Vec<u8>,
}

/// Counters for diagnostics and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JitterStats {
    pub played: u64,
    pub recovered: u64,
    pub concealed: u64,
    /// Frames dropped to catch up with the capture clock.
    pub dropped_for_lag: u64,
    /// Packets that came too late to play.
    pub late: u64,
    pub underruns: u64,
}

/// An adaptive jitter buffer for one Sharer's audio.
pub struct JitterBuffer {
    generation: Option<u32>,
    /// Packets by extended sequence number.
    packets: BTreeMap<u64, Held>,
    highest: Option<u64>,
    /// The next frame to play.
    next: Option<u64>,
    /// Smallest `arrival - capture_ts` seen, in microseconds: the clock
    /// offset plus the fastest the path ever was.
    base_us: Option<i64>,
    /// Recent worst network delay above `base_us`, in microseconds.
    jitter_us: f64,
    playing: bool,
    concealed_run: u32,
    stats: JitterStats,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl JitterBuffer {
    pub fn new() -> Self {
        JitterBuffer {
            generation: None,
            packets: BTreeMap::new(),
            highest: None,
            next: None,
            base_us: None,
            jitter_us: 0.0,
            playing: false,
            concealed_run: 0,
            stats: JitterStats::default(),
        }
    }

    pub fn stats(&self) -> JitterStats {
        self.stats
    }

    /// Drops everything held, e.g. when muted.
    pub fn reset(&mut self) {
        let stats = self.stats;
        *self = Self::new();
        self.stats = stats;
    }

    /// How much audio the buffer aims to hold now.
    pub fn target(&self) -> Duration {
        let want = Duration::from_micros(self.jitter_us as u64 + FRAME_US);
        want.clamp(MIN_TARGET, MAX_TARGET)
    }

    /// Audio held, in frames.
    pub fn buffered(&self) -> usize {
        self.packets.len()
    }

    fn extend(&self, seq: u32) -> u64 {
        match self.highest {
            None => u64::from(seq),
            Some(high) => {
                let diff = i64::from(seq.wrapping_sub(high as u32) as i32);
                high.saturating_add_signed(diff)
            }
        }
    }

    /// A packet arrived at `now`.
    pub fn push(&mut self, now: Duration, packet: &AudioPacket) {
        match self.generation {
            Some(g) if packet.generation < g => return,
            Some(g) if packet.generation > g => self.reset(),
            _ => {}
        }
        self.generation = Some(packet.generation);
        let ext = self.extend(packet.seq);
        let transit = now.as_micros() as i64 - packet.capture_ts_us as i64;
        let base = self.base_us.get_or_insert(transit);
        if transit < *base {
            *base = transit;
        } else {
            // Let the base follow slow clock drift upwards.
            *base += (transit - *base) / 1000;
        }
        let delay = (transit - *base) as f64;
        if delay > self.jitter_us {
            self.jitter_us = delay;
        } else {
            self.jitter_us -= (self.jitter_us - delay) / 200.0;
        }
        // Late packets still say how bad the path is.
        if self.next.is_some_and(|next| ext < next) {
            self.stats.late += 1;
            return;
        }
        self.highest = Some(self.highest.map_or(ext, |h| h.max(ext)));
        self.next.get_or_insert(ext);
        self.packets.entry(ext).or_insert(Held {
            capture_ts_us: packet.capture_ts_us,
            opus: packet.opus.clone(),
        });
        while self.packets.len() > MAX_PACKETS {
            if let Some((&oldest, _)) = self.packets.first_key_value() {
                self.packets.remove(&oldest);
                self.stats.dropped_for_lag += 1;
                if self.next.is_some_and(|n| n <= oldest) {
                    self.next = Some(oldest + 1);
                }
            }
        }
    }

    /// How far behind the Sharer's capture clock the packet is at `now`,
    /// beyond the path's best time.
    fn lag(&self, now: Duration, held: &Held) -> Duration {
        let base = self.base_us.unwrap_or(0);
        let live = now.as_micros() as i64 - base;
        Duration::from_micros(live.saturating_sub(held.capture_ts_us as i64).max(0) as u64)
    }

    /// What to play for the 10 ms starting at `now`.
    pub fn pull(&mut self, now: Duration) -> Playout {
        let Some(mut next) = self.next else {
            return Playout::Silence;
        };
        if !self.playing {
            let held = Duration::from_micros(self.packets.len() as u64 * FRAME_US);
            if held < self.target() {
                return Playout::Silence;
            }
            self.playing = true;
        }
        // Catch up: skip audio until the head is within the target of live.
        if let Some((_, head)) = self.packets.range(next..).next()
            && self.lag(now, head) > MAX_LAG
        {
            let target = self.target();
            while let Some((&s, h)) = self.packets.range(next..).next() {
                if self.lag(now, h) <= target {
                    break;
                }
                self.packets.remove(&s);
                self.stats.dropped_for_lag += 1;
                next = s + 1;
            }
            self.next = Some(next);
        }
        // Forget what is behind us.
        while let Some((&old, _)) = self.packets.first_key_value() {
            if old >= next {
                break;
            }
            self.packets.remove(&old);
        }
        if let Some(held) = self.packets.remove(&next) {
            self.next = Some(next + 1);
            self.concealed_run = 0;
            self.stats.played += 1;
            return Playout::Packet(held.opus);
        }
        if let Some(after) = self.packets.get(&(next + 1)) {
            self.next = Some(next + 1);
            self.concealed_run = 0;
            self.stats.recovered += 1;
            return Playout::Fec(after.opus.clone());
        }
        if self.packets.is_empty() {
            self.stats.underruns += 1;
            // The target was too small for this path.
            self.jitter_us = self.jitter_us.max(self.target().as_micros() as f64);
            self.concealed_run += 1;
            if self.concealed_run > MAX_CONCEAL {
                self.playing = false;
                self.next = Some(next);
                return Playout::Silence;
            }
        }
        self.stats.concealed += 1;
        self.next = Some(next + 1);
        Playout::Conceal
    }
}

struct Stream {
    jitter: JitterBuffer,
    decoder: OpusDecoderStream,
    /// Decoded audio not yet taken.
    ready: Vec<f32>,
    /// Muted by the Viewer for this Share.
    local_mute: bool,
    /// Muted while the Share's link is down.
    stall_mute: bool,
}

impl Stream {
    fn muted(&self) -> bool {
        self.local_mute || self.stall_mute
    }

    /// Decodes the next 10 ms into `ready`.
    fn refill(&mut self, now: Duration) {
        let mut frame = vec![0.0; FRAME_LEN];
        let ok = match self.jitter.pull(now) {
            Playout::Packet(p) => self.decoder.decode(&p, &mut frame).is_ok(),
            Playout::Fec(p) => self.decoder.decode_fec(&p, &mut frame).is_ok(),
            Playout::Conceal => self.decoder.conceal(&mut frame).is_ok(),
            Playout::Silence => false,
        };
        if !ok {
            frame.fill(0.0);
        }
        self.ready.extend(frame);
    }
}

/// Mixes the audio of every Share the Viewer hears into one stereo
/// 48 kHz stream.
#[derive(Default)]
pub struct AudioMixer {
    streams: BTreeMap<ShareId, Stream>,
}

impl AudioMixer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts hearing `share`: subscribing implies audio.
    pub fn add(&mut self, share: ShareId) {
        if self.streams.contains_key(&share) {
            return;
        }
        if let Ok(decoder) = OpusDecoderStream::new() {
            self.streams.insert(
                share,
                Stream {
                    jitter: JitterBuffer::new(),
                    decoder,
                    ready: Vec::new(),
                    local_mute: false,
                    stall_mute: false,
                },
            );
        }
    }

    pub fn remove(&mut self, share: ShareId) {
        self.streams.remove(&share);
    }

    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }

    /// Mutes `share` for this Viewer only.
    pub fn set_local_mute(&mut self, share: ShareId, mute: bool) {
        if let Some(s) = self.streams.get_mut(&share) {
            s.local_mute = mute;
            Self::flush_if_muted(s);
        }
    }

    pub fn local_mute(&self, share: ShareId) -> bool {
        self.streams.get(&share).is_some_and(|s| s.local_mute)
    }

    /// Mutes `share` while its link is down; unmuting starts afresh.
    pub fn set_stall_mute(&mut self, share: ShareId, mute: bool) {
        if let Some(s) = self.streams.get_mut(&share) {
            s.stall_mute = mute;
            Self::flush_if_muted(s);
        }
    }

    fn flush_if_muted(s: &mut Stream) {
        if s.muted() {
            s.jitter.reset();
            s.ready.clear();
        }
    }

    pub fn stats(&self, share: ShareId) -> Option<JitterStats> {
        self.streams.get(&share).map(|s| s.jitter.stats())
    }

    /// A packet arrived. Ignored for Shares not heard or muted.
    pub fn push(&mut self, now: Duration, packet: &AudioPacket) {
        if let Some(s) = self.streams.get_mut(&packet.share_id)
            && !s.muted()
        {
            s.jitter.push(now, packet);
        }
    }

    /// Fills `out` (interleaved stereo, 48 kHz) with the sum of every
    /// unmuted Share, for the time starting at `now`.
    pub fn mix(&mut self, now: Duration, out: &mut [f32]) {
        out.fill(0.0);
        for s in self.streams.values_mut().filter(|s| !s.muted()) {
            while s.ready.len() < out.len() {
                s.refill(now);
            }
            let n = out.len();
            for (o, v) in out.iter_mut().zip(s.ready.drain(..n)) {
                *o += v;
            }
        }
        for o in out.iter_mut() {
            *o = o.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy)]
    struct Ms;
    const MS: Ms = Ms;
    impl std::ops::Mul<Ms> for u64 {
        type Output = Duration;
        fn mul(self, _: Ms) -> Duration {
            Duration::from_millis(self)
        }
    }

    fn packet(seq: u32, ts_ms: u64) -> AudioPacket {
        AudioPacket {
            share_id: ShareId(1),
            generation: 0,
            seq,
            capture_ts_us: ts_ms * 1000,
            opus: vec![seq as u8],
        }
    }

    /// Feeds one packet per 10 ms with `delay` ms of path time, and pulls
    /// one frame per 10 ms, returning what each pull played.
    fn run(
        jb: &mut JitterBuffer,
        packets: u32,
        delay: impl Fn(u32) -> u64,
        lost: impl Fn(u32) -> bool,
    ) -> Vec<Playout> {
        let mut events: Vec<(u64, AudioPacket)> = (0..packets)
            .filter(|&s| !lost(s))
            .map(|s| (u64::from(s) * 10 + delay(s), packet(s, u64::from(s) * 10)))
            .collect();
        events.sort_by_key(|(at, _)| *at);
        let mut out = Vec::new();
        let mut events = events.into_iter().peekable();
        for tick in 0..u64::from(packets) {
            let now = tick * 10;
            while let Some((_, p)) = events.next_if(|(at, _)| *at <= now) {
                jb.push(now * MS, &p);
            }
            out.push(jb.pull(now * MS));
        }
        out
    }

    fn played(out: &[Playout]) -> Vec<u8> {
        out.iter()
            .filter_map(|p| match p {
                Playout::Packet(b) => Some(b[0]),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_steady_stream_plays_in_order_after_filling_to_the_target() {
        let mut jb = JitterBuffer::new();
        let out = run(&mut jb, 100, |_| 5, |_| false);
        let seqs = played(&out);
        assert!(seqs.len() >= 95, "{} played", seqs.len());
        assert_eq!(seqs, (0..seqs.len() as u8).collect::<Vec<u8>>());
        // It waited for the target before the first sound.
        let silent = out.iter().take_while(|p| **p == Playout::Silence).count();
        assert!((1..=3).contains(&silent), "{silent} silent frames first");
        assert_eq!(jb.stats().concealed, 0);
    }

    #[test]
    fn target_stays_between_20_and_60_ms() {
        let mut jb = JitterBuffer::new();
        run(&mut jb, 200, |_| 5, |_| false);
        assert_eq!(jb.target(), MIN_TARGET);
        // Wild jitter: 0 to 150 ms.
        let mut jb = JitterBuffer::new();
        run(&mut jb, 200, |s| u64::from(s % 7) * 25, |_| false);
        assert_eq!(jb.target(), MAX_TARGET);
    }

    #[test]
    fn jitter_raises_the_target_and_calm_lowers_it_again() {
        let mut jb = JitterBuffer::new();
        run(&mut jb, 100, |s| u64::from(s % 2) * 30, |_| false);
        assert!(jb.target() >= 35 * MS, "{:?}", jb.target());
        // Calm path: the peak decays.
        for s in 100..1500u32 {
            let now = u64::from(s) * 10 + 5;
            jb.push(now * MS, &packet(s, u64::from(s) * 10));
            jb.pull(now * MS);
        }
        assert!(jb.target() <= 30 * MS, "{:?}", jb.target());
    }

    #[test]
    fn a_lost_packet_is_recovered_from_the_next_ones_fec() {
        let mut jb = JitterBuffer::new();
        let out = run(&mut jb, 50, |_| 5, |s| s == 20);
        assert_eq!(
            out.iter().filter(|p| matches!(p, Playout::Fec(_))).count(),
            1
        );
        assert_eq!(jb.stats().recovered, 1);
        assert_eq!(jb.stats().concealed, 0);
    }

    #[test]
    fn two_lost_packets_conceal_the_first() {
        let mut jb = JitterBuffer::new();
        let out = run(&mut jb, 50, |_| 5, |s| s == 20 || s == 21);
        // 20 is concealed; 21 is recovered from 22.
        assert_eq!(out.iter().filter(|p| **p == Playout::Conceal).count(), 1);
        assert_eq!(jb.stats().recovered, 1);
    }

    #[test]
    fn late_and_duplicate_packets_are_not_played_twice() {
        let mut jb = JitterBuffer::new();
        for s in 0..8u64 {
            jb.push(s * 10 * MS, &packet(s as u32, s * 10));
            jb.pull(s * 10 * MS);
        }
        let held = jb.buffered();
        jb.push(80 * MS, &packet(1, 10));
        assert_eq!(jb.stats().late, 1);
        jb.push(80 * MS, &packet(9, 90));
        jb.push(80 * MS, &packet(9, 90));
        assert_eq!(jb.buffered(), held + 1);
    }

    #[test]
    fn a_backlog_past_80_ms_is_dropped_to_catch_up() {
        let mut jb = JitterBuffer::new();
        // Steady stream, then the playout side stalls for 300 ms.
        for s in 0..10u32 {
            let now = u64::from(s) * 10 + 5;
            jb.push(now * MS, &packet(s, u64::from(s) * 10));
            jb.pull(now * MS);
        }
        for s in 10..40u32 {
            jb.push((u64::from(s) * 10 + 5) * MS, &packet(s, u64::from(s) * 10));
        }
        assert!(matches!(jb.pull(405 * MS), Playout::Packet(_)));
        let dropped = jb.stats().dropped_for_lag;
        assert!(dropped >= 20, "dropped {dropped}");
        // What is left is within the target of live.
        assert!(jb.buffered() * 10 <= 80, "{} frames left", jb.buffered());
    }

    #[test]
    fn a_new_generation_starts_over_and_an_old_one_is_ignored() {
        let mut jb = JitterBuffer::new();
        jb.push(1 * MS, &packet(5, 0));
        let mut newer = packet(0, 0);
        newer.generation = 1;
        jb.push(2 * MS, &newer);
        assert_eq!(jb.buffered(), 1);
        jb.push(3 * MS, &packet(6, 10));
        assert_eq!(jb.buffered(), 1);
    }

    #[test]
    fn sequence_numbers_wrap() {
        let mut jb = JitterBuffer::new();
        let start = u32::MAX - 5;
        for i in 0..12u32 {
            let now = u64::from(i) * 10 + 5;
            jb.push(now * MS, &packet(start.wrapping_add(i), u64::from(i) * 10));
            jb.pull(now * MS);
        }
        let s = jb.stats();
        assert_eq!((s.late, s.concealed), (0, 0));
        assert!(s.played >= 8);
    }

    #[test]
    fn a_long_silence_waits_for_audio_instead_of_concealing_forever() {
        let mut jb = JitterBuffer::new();
        for s in 0..5u32 {
            jb.push((u64::from(s) * 10 + 5) * MS, &packet(s, u64::from(s) * 10));
        }
        let outs: Vec<_> = (0..30).map(|t| jb.pull((100 + t * 10) * MS)).collect();
        assert_eq!(outs.last(), Some(&Playout::Silence));
        assert!(outs.iter().filter(|p| **p == Playout::Conceal).count() <= 5);
    }

    fn tone(frame: usize) -> Vec<f32> {
        (0..480)
            .flat_map(|i| {
                let t = (frame * 480 + i) as f32 / 48_000.0;
                let s = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5;
                [s, s]
            })
            .collect()
    }

    fn feed(mixer: &mut AudioMixer, enc: &mut ruda_codec::audio::OpusEncoderStream, n: u32) {
        for i in 0..n {
            let p = AudioPacket {
                share_id: ShareId(1),
                generation: 0,
                seq: i,
                capture_ts_us: u64::from(i) * 10_000,
                opus: enc.encode(&tone(i as usize)).unwrap(),
            };
            mixer.push((u64::from(i) * 10 + 2) * MS, &p);
        }
    }

    fn energy(pcm: &[f32]) -> f32 {
        pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32
    }

    #[test]
    fn the_mixer_plays_a_watched_share_and_mutes_it_locally() {
        let mut enc = ruda_codec::audio::OpusEncoderStream::new(128_000).unwrap();
        let mut mixer = AudioMixer::new();
        mixer.add(ShareId(1));
        feed(&mut mixer, &mut enc, 30);
        let mut out = vec![0.0; 960 * 10];
        mixer.mix(50 * MS, &mut out);
        assert!(energy(&out[960 * 5..]) > 0.05);

        mixer.set_local_mute(ShareId(1), true);
        assert!(mixer.local_mute(ShareId(1)));
        feed(&mut mixer, &mut enc, 30);
        mixer.mix(50 * MS, &mut out);
        assert_eq!(energy(&out), 0.0);

        mixer.set_local_mute(ShareId(1), false);
        feed(&mut mixer, &mut enc, 30);
        mixer.mix(50 * MS, &mut out);
        assert!(energy(&out[960 * 5..]) > 0.05);
    }

    #[test]
    fn shares_not_watched_make_no_sound() {
        let mut enc = ruda_codec::audio::OpusEncoderStream::new(128_000).unwrap();
        let mut mixer = AudioMixer::new();
        feed(&mut mixer, &mut enc, 30);
        let mut out = vec![0.0; 960];
        mixer.mix(50 * MS, &mut out);
        assert_eq!(energy(&out), 0.0);
        assert!(mixer.is_empty());
    }
}
