//! PROTOTYPE: wire format, clock, barcode and stats shared by Sharer and Viewer.

#[cfg(target_os = "macos")]
use crate::ffi::*;
use std::time::{SystemTime, UNIX_EPOCH};

pub const ALPN: &[u8] = b"ruda/prototype/latency-loop/0";

/// Wall clock in microseconds. Same machine: exact. Two machines: needs NTP-aligned clocks.
pub fn now_us() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as u64
}

#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub name: &'static str,
    pub height: u32,
    pub fps: u32,
    pub target_bps: u32,
    pub floor_bps: u32,
}

pub const PRESETS: [Preset; 3] = [
    Preset { name: "smooth", height: 1080, fps: 60, target_bps: 8_000_000, floor_bps: 3_000_000 },
    Preset { name: "balanced", height: 1440, fps: 30, target_bps: 5_000_000, floor_bps: 1_500_000 },
    Preset { name: "light", height: 720, fps: 30, target_bps: 1_500_000, floor_bps: 500_000 },
];

// ---------------- barcode ----------------
// 2 marker cells (white, black) + 32 timestamp bits (ms, low 32) + 8 checksum bits.
pub const CELLS: usize = 42;
pub const CELL_PT: f32 = 16.0;
pub const BAR_PAD_PT: f32 = 8.0;

pub fn barcode_bits(ms: u32) -> [bool; CELLS] {
    let mut bits = [false; CELLS];
    bits[0] = true;
    bits[1] = false;
    for i in 0..32 {
        bits[2 + i] = (ms >> (31 - i)) & 1 == 1;
    }
    let sum = ms.to_be_bytes().iter().fold(0u8, |a, b| a.wrapping_add(*b)) ^ 0xA5;
    for i in 0..8 {
        bits[34 + i] = (sum >> (7 - i)) & 1 == 1;
    }
    bits
}

/// Where the barcode sits, normalised to the captured display (0..1).
#[derive(Clone, Copy, Debug, Default)]
pub struct BarLayout {
    pub x0: f32,
    pub y0: f32,
    pub pitch: f32,
}

/// Reads the barcode from any luma source `y(x, y) -> 0..255` of size `w x h`. Returns ms low-32 or None.
pub fn read_barcode_luma(w: usize, h: usize, l: BarLayout, luma: impl Fn(usize, usize) -> u8) -> Option<u32> {
    if l.pitch <= 0.0 {
        return None;
    }
    let (wf, hf) = (w as f32, h as f32);
    let mut bits = [false; CELLS];
    for (i, bit) in bits.iter_mut().enumerate() {
        let x = ((l.x0 + l.pitch * i as f32) * wf) as isize;
        let y = (l.y0 * hf) as isize;
        if x < 1 || y < 1 || x as f32 >= wf - 1.0 || y as f32 >= hf - 1.0 {
            return None;
        }
        // 3x3 average
        let mut s = 0u32;
        for dy in -1..=1 {
            for dx in -1..=1 {
                s += luma((x + dx) as usize, (y + dy) as usize) as u32;
            }
        }
        *bit = s / 9 > 128;
    }
    if !bits[0] || bits[1] {
        return None;
    }
    let mut ms = 0u32;
    for i in 0..32 {
        ms = (ms << 1) | bits[2 + i] as u32;
    }
    (barcode_bits(ms) == bits).then_some(ms)
}

/// Reads the barcode from the Y plane of a 420f pixel buffer. Returns ms low-32 or None.
#[cfg(target_os = "macos")]
pub unsafe fn read_barcode(pb: *mut std::ffi::c_void, l: BarLayout) -> Option<u32> {
    unsafe {
        CVPixelBufferLockBaseAddress(pb, 1);
        let base = CVPixelBufferGetBaseAddressOfPlane(pb, 0);
        let stride = CVPixelBufferGetBytesPerRowOfPlane(pb, 0);
        let w = CVPixelBufferGetWidthOfPlane(pb, 0);
        let h = CVPixelBufferGetHeightOfPlane(pb, 0);
        let r = if base.is_null() { None } else { read_barcode_luma(w, h, l, |x, y| *base.add(y * stride + x)) };
        CVPixelBufferUnlockBaseAddress(pb, 1);
        r
    }
}

// ---------------- cross-machine clock ----------------
// Control stream (Viewer -> Sharer): b'K' = keyframe request, b'P' + t1(u64 le) = clock ping.
// Sharer -> Viewer: b'Q' + t1 + t2 (u64 le each) = pong with the Sharer's clock at reply.
// The Viewer keeps the offset from the lowest-RTT sample: sharer_clock = viewer_clock + offset.

/// Viewer's current estimate of (sharer_clock - viewer_clock), microseconds. 0 until the first pong.
pub static CLOCK_OFFSET_US: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
pub static CLOCK_RTT_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Viewer clock expressed in the Sharer's clock.
pub fn now_sharer_us() -> u64 {
    (now_us() as i64 + CLOCK_OFFSET_US.load(std::sync::atomic::Ordering::Relaxed)) as u64
}

/// Viewer side of the control stream: forwards keyframe requests, pings every 250 ms, applies pongs.
pub async fn viewer_control(
    mut ctl_tx: iroh::endpoint::SendStream,
    mut ctl_rx: iroh::endpoint::RecvStream,
    mut key_rx: tokio::sync::mpsc::UnboundedReceiver<()>,
) {
    use std::sync::atomic::Ordering;
    tokio::spawn(async move {
        let mut sync = ClockSync::default();
        let mut b = [0u8; 17];
        while ctl_rx.read_exact(&mut b).await.is_ok() {
            if b[0] != b'Q' {
                break;
            }
            let t1 = u64::from_le_bytes(b[1..9].try_into().unwrap());
            let t2 = u64::from_le_bytes(b[9..17].try_into().unwrap());
            sync.pong(t1, t2, now_us());
            CLOCK_OFFSET_US.store(sync.offset_us, Ordering::Relaxed);
            CLOCK_RTT_US.store(sync.rtt_us, Ordering::Relaxed);
        }
    });
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(250));
    loop {
        let msg = tokio::select! {
            k = key_rx.recv() => match k { Some(()) => vec![b'K'], None => break },
            _ = tick.tick() => { let mut m = vec![b'P']; m.extend_from_slice(&now_us().to_le_bytes()); m }
        };
        if ctl_tx.write_all(&msg).await.is_err() {
            break;
        }
    }
}

/// Sharer side of the control stream: merges keyframe requests (≤ 1 per 500 ms), answers pings.
pub async fn sharer_control(
    mut ctl_tx: iroh::endpoint::SendStream,
    mut ctl_rx: iroh::endpoint::RecvStream,
    force_key: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::time::{Duration, Instant};
    let mut buf = [0u8; 1];
    let mut last = Instant::now() - Duration::from_secs(1);
    while ctl_rx.read_exact(&mut buf).await.is_ok() {
        if buf[0] == b'K' {
            if last.elapsed() >= Duration::from_millis(500) {
                last = Instant::now();
                force_key.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        } else if buf[0] == b'P' {
            let mut t1 = [0u8; 8];
            if ctl_rx.read_exact(&mut t1).await.is_err() {
                break;
            }
            let mut msg = vec![b'Q'];
            msg.extend_from_slice(&t1);
            msg.extend_from_slice(&now_us().to_le_bytes());
            if ctl_tx.write_all(&msg).await.is_err() {
                break;
            }
        }
    }
}

#[derive(Default)]
pub struct ClockSync {
    best_rtt_us: Option<u64>,
    pub offset_us: i64,
    pub rtt_us: u64,
}

impl ClockSync {
    pub fn pong(&mut self, t1: u64, t2: u64, t4: u64) {
        let rtt = t4.saturating_sub(t1);
        // keep the tightest sample, but let it age so drift is tracked
        let take = match self.best_rtt_us {
            None => true,
            Some(b) => rtt <= b + b / 4 + 200,
        };
        if take {
            self.best_rtt_us = Some(self.best_rtt_us.map(|b| b.min(rtt)).unwrap_or(rtt));
            self.offset_us = t2 as i64 - ((t1 + t4) / 2) as i64;
            self.rtt_us = rtt;
        }
    }
}

/// ms delta between a 32-bit ms stamp and now, handling wrap.
pub fn age_ms(stamp_ms: u32, now_us: u64) -> f64 {
    let now_ms = (now_us / 1000) as u32;
    now_ms.wrapping_sub(stamp_ms) as i32 as f64 + (now_us % 1000) as f64 / 1000.0
}

// ---------------- wire ----------------
// One QUIC uni stream per frame: [header][param sets][access unit (AVCC)].
pub const F_KEY: u8 = 1;
pub const F_DROPPABLE: u8 = 2;
pub const F_HEVC: u8 = 4;
pub const F_PROBE: u8 = 8;

#[derive(Clone, Debug, Default)]
pub struct FrameHeader {
    pub id: u64,
    pub flags: u8,
    pub capture_us: u64,
    pub encoded_us: u64,
    pub sent_us: u64,
    pub bar: BarLayout,
    /// index of the base-layer frame this frame is (or depends on)
    pub base_seq: u32,
    pub height: u32,
    pub encode_us: u32,
    pub draw_to_capture_ms: f32,
}

pub const HEADER_LEN: usize = 8 + 1 + 8 + 8 + 8 + 12 + 4 + 4 + 4 + 4;

impl FrameHeader {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.id.to_le_bytes());
        out.push(self.flags);
        out.extend_from_slice(&self.capture_us.to_le_bytes());
        out.extend_from_slice(&self.encoded_us.to_le_bytes());
        out.extend_from_slice(&self.sent_us.to_le_bytes());
        out.extend_from_slice(&self.bar.x0.to_le_bytes());
        out.extend_from_slice(&self.bar.y0.to_le_bytes());
        out.extend_from_slice(&self.bar.pitch.to_le_bytes());
        out.extend_from_slice(&self.base_seq.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.encode_us.to_le_bytes());
        out.extend_from_slice(&self.draw_to_capture_ms.to_le_bytes());
    }
    pub fn read(b: &[u8]) -> Self {
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let f32_at = |o: usize| f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        FrameHeader {
            id: u64_at(0),
            flags: b[8],
            capture_us: u64_at(9),
            encoded_us: u64_at(17),
            sent_us: u64_at(25),
            bar: BarLayout { x0: f32_at(33), y0: f32_at(37), pitch: f32_at(41) },
            base_seq: u32_at(45),
            height: u32_at(49),
            encode_us: u32_at(53),
            draw_to_capture_ms: f32_at(57),
        }
    }
}

/// Param sets and AU are length-prefixed: u8 count, then (u16 len, bytes)*, then AU rest.
pub fn write_payload(out: &mut Vec<u8>, params: &[Vec<u8>], au: &[u8]) {
    out.push(params.len() as u8);
    for p in params {
        out.extend_from_slice(&(p.len() as u16).to_le_bytes());
        out.extend_from_slice(p);
    }
    out.extend_from_slice(au);
}

pub fn read_payload(b: &[u8]) -> (Vec<Vec<u8>>, &[u8]) {
    let n = b[0] as usize;
    let mut o = 1;
    let mut params = Vec::new();
    for _ in 0..n {
        let l = u16::from_le_bytes([b[o], b[o + 1]]) as usize;
        o += 2;
        params.push(b[o..o + l].to_vec());
        o += l;
    }
    (params, &b[o..])
}

// ---------------- stats ----------------
#[derive(Default)]
pub struct Series(pub Vec<f64>);

impl Series {
    pub fn push(&mut self, v: f64) {
        self.0.push(v);
    }
    pub fn summary(&self) -> String {
        if self.0.is_empty() {
            return "   -".into();
        }
        let mut v = self.0.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
        format!("{:5.1}/{:5.1}/{:5.1}", p(0.5), p(0.95), v[v.len() - 1])
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Process CPU time (user+sys) in microseconds.
#[cfg(windows)]
pub fn cpu_time_us() -> u64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).unwrap() };
    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) / 10;
    t(k) + t(u)
}

/// Process CPU time (user+sys) in microseconds.
#[cfg(target_os = "macos")]
pub fn cpu_time_us() -> u64 {
    unsafe {
        let mut r: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut r);
        let t = |tv: libc::timeval| tv.tv_sec as u64 * 1_000_000 + tv.tv_usec as u64;
        t(r.ru_utime) + t(r.ru_stime)
    }
}
