//! PROTOTYPE Sharer: GPUI pattern window -> SCK capture -> VT encode -> iroh (one uni stream per frame).

use crate::codec::{Encoded, Encoder, FrameMeta};
use crate::common::*;
use crate::Args;
use gpui::{App, Bounds, Context, Window, WindowBounds, WindowOptions, div, point, prelude::*, px, rgb, size};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct SharerStats {
    captured: u64,
    encoded: u64,
    bytes: u64,
    keys: u64,
    droppable: u64,
    bar_miss: u64,
    encode_ms: Series,
    d2c_ms: Series,
    sent: u64,
}

pub fn run(args: Args) -> anyhow::Result<()> {
    let preset = args.preset;
    let probe = args.probe_kbps.is_some();
    let ticket: iroh::EndpointAddr = serde_json::from_str(&std::fs::read_to_string(&args.ticket)?)?;

    let bar = Arc::new(Mutex::new(BarLayout::default()));
    let force_key = Arc::new(AtomicBool::new(true));
    let stats = Arc::new(Mutex::new(SharerStats::default()));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Encoded>();

    // ---- network thread ----
    {
        let force_key = force_key.clone();
        let stats = stats.clone();
        let relay_only = args.relay_only;
        let hevc = args.hevc;
        let probe = probe;
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            if let Err(e) = rt.block_on(net(ticket, relay_only, hevc, probe, rx, force_key, stats)) {
                eprintln!("net error: {e:#}");
                std::process::exit(1);
            }
        });
    }

    if let Some(kbps) = args.probe_kbps {
        // constant-rate dummy frames at 30 fps, no capture/encode
        let mut id = 0u64;
        loop {
            let t = now_us();
            let _ = tx.send(Encoded {
                id,
                key: false,
                droppable: false,
                params: vec![],
                au: vec![0u8; (kbps as usize * 1000 / 8 / 30).max(1)],
                capture_us: t,
                encoded_us: t,
                bar: BarLayout::default(),
                draw_to_capture_ms: -1.0,
            });
            id += 1;
            stats.lock().unwrap().encoded += 1;
            std::thread::sleep(Duration::from_micros(33_333));
            if id % 150 == 0 {
                let s = stats.lock().unwrap();
                println!("[probe {kbps} kbps] sent {}", s.sent);
            }
        }
    }

    // ---- capture + encode ----
    let (dw, dh) = crate::capture::main_display_px();
    let h = preset.height.min(dh) & !1;
    let w = ((h as u64 * dw as u64 / dh as u64) as u32) & !1;
    let bps = args.bps.unwrap_or(preset.target_bps);
    let fps = args.fps.unwrap_or(preset.fps);
    let seq = Arc::new(AtomicU64::new(0));
    let encoder = {
        let stats = stats.clone();
        Encoder::new(
            w,
            h,
            fps,
            bps,
            args.hevc,
            Box::new(move |mut e: Encoded| {
                e.id = seq.fetch_add(1, Ordering::Relaxed);
                {
                    let mut s = stats.lock().unwrap();
                    s.encoded += 1;
                    s.bytes += e.au.len() as u64;
                    s.keys += e.key as u64;
                    s.droppable += e.droppable as u64;
                    s.encode_ms.push((e.encoded_us - e.capture_us) as f64 / 1000.0);
                }
                let _ = tx.send(e);
            }),
        )?
    };
    {
        let bar = bar.clone();
        let stats = stats.clone();
        let force_key = force_key.clone();
        crate::capture::start(
            w,
            h,
            fps,
            Box::new(move |pb| {
                let capture_us = now_us();
                let layout = *bar.lock().unwrap();
                let d2c = unsafe { read_barcode(pb, layout) }.map(|ms| age_ms(ms, capture_us));
                {
                    let mut s = stats.lock().unwrap();
                    s.captured += 1;
                    match d2c {
                        Some(v) => s.d2c_ms.push(v),
                        None => s.bar_miss += 1,
                    }
                }
                let meta = FrameMeta { id: 0, capture_us, bar: layout, draw_to_capture_ms: d2c.unwrap_or(-1.0) as f32 };
                encoder.encode(pb, meta, force_key.swap(false, Ordering::Relaxed), fps);
            }),
        )?;
    }

    // ---- periodic print ----
    {
        let stats = stats.clone();
        let label = format!("{} {}x{}@{} {}kbps {}", preset.name, w, h, fps, bps / 1000, if args.hevc { "HEVC" } else { "H.264" });
        std::thread::spawn(move || {
            let mut last_cpu = cpu_time_us();
            let mut last = Instant::now();
            loop {
                std::thread::sleep(Duration::from_secs(5));
                let cpu = cpu_time_us();
                let el = last.elapsed().as_secs_f64();
                let mut s = stats.lock().unwrap();
                println!(
                    "[sharer {label}] cap {:.0}fps enc {:.0}fps sent {} | {:.0} kbps | key {} drop-layer {:.0}% | encode p50/p95/max {} ms | draw->capture {} ms | bar-miss {} | CPU {:.0}%",
                    s.captured as f64 / el,
                    s.encoded as f64 / el,
                    s.sent,
                    s.bytes as f64 * 8.0 / el / 1000.0,
                    s.keys,
                    if s.encoded > 0 { s.droppable as f64 * 100.0 / s.encoded as f64 } else { 0.0 },
                    s.encode_ms.summary(),
                    s.d2c_ms.summary(),
                    s.bar_miss,
                    (cpu - last_cpu) as f64 / 1e6 / el * 100.0
                );
                *s = SharerStats::default();
                last_cpu = cpu;
                last = Instant::now();
            }
        });
    }

    // ---- GPUI pattern window ----
    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds { origin: point(px(40.), px(60.)), size: size(px(CELL_PT * CELLS as f32 + 2. * BAR_PAD_PT + 40.), px(260.)) };
        cx.open_window(
            WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), ..Default::default() },
            |_, cx| cx.new(|_| Pattern { bar, start: Instant::now() }),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

struct Pattern {
    bar: Arc<Mutex<BarLayout>>,
    start: Instant,
}

impl Render for Pattern {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        // layout of the barcode in display-normalised coords
        let b = window.bounds();
        let vp = window.viewport_size();
        if let Some(d) = window.display(cx) {
            let ds = d.bounds().size;
            let (dw, dh) = (f32::from(ds.width), f32::from(ds.height));
            let top = f32::from(b.origin.y) + f32::from(b.size.height) - f32::from(vp.height);
            let left = f32::from(b.origin.x);
            *self.bar.lock().unwrap() = BarLayout {
                x0: (left + BAR_PAD_PT + CELL_PT / 2.) / dw,
                y0: (top + BAR_PAD_PT + CELL_PT / 2.) / dh,
                pitch: CELL_PT / dw,
            };
        }
        let now = now_us();
        let bits = barcode_bits((now / 1000) as u32);
        let t = self.start.elapsed().as_secs_f32();
        let x = (t * 300.) % (CELL_PT * CELLS as f32);
        div()
            .size_full()
            .bg(rgb(0x000000))
            .child(
                div()
                    .absolute()
                    .left(px(BAR_PAD_PT))
                    .top(px(BAR_PAD_PT))
                    .flex()
                    .children(bits.iter().map(|&on| div().w(px(CELL_PT)).h(px(CELL_PT)).bg(rgb(if on { 0xffffff } else { 0x000000 })))),
            )
            .child(div().absolute().left(px(BAR_PAD_PT + x)).top(px(48.)).w(px(40.)).h(px(40.)).bg(rgb(0xe5c07b)))
            .child(
                div()
                    .absolute()
                    .left(px(BAR_PAD_PT))
                    .top(px(100.))
                    .text_color(rgb(0xabb2bf))
                    .text_sm()
                    .child(format!("Rudá latency loop · {} ms · The quick brown fox jumps over the lazy dog 0123456789", now / 1000 % 100_000)),
            )
    }
}

async fn net(
    addr: iroh::EndpointAddr,
    relay_only: bool,
    hevc: bool,
    probe: bool,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<Encoded>,
    force_key: Arc<AtomicBool>,
    stats: Arc<Mutex<SharerStats>>,
) -> anyhow::Result<()> {
    let mut b = iroh::Endpoint::builder(iroh::endpoint::presets::N0);
    if relay_only {
        b = b.clear_ip_transports();
    }
    let ep = b.bind().await?;
    println!("connecting to {} ...", addr.id);
    let conn = ep.connect(addr, ALPN).await?;
    println!("connected");
    // control stream: viewer writes b'K' to request a keyframe
    let (mut ctl_tx, mut ctl_rx) = conn.open_bi().await?;
    ctl_tx.write_all(b"H").await?;
    {
        let force_key = force_key.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 1];
            let mut last = Instant::now() - Duration::from_secs(1);
            while ctl_rx.read_exact(&mut buf).await.is_ok() {
                // merged + capped at one keyframe per 500 ms
                if buf[0] == b'K' && last.elapsed() >= Duration::from_millis(500) {
                    last = Instant::now();
                    force_key.store(true, Ordering::Relaxed);
                }
            }
        });
    }
    force_key.store(true, Ordering::Relaxed); // IDR on subscribe
    let mut base_seq: u32 = 0;
    let mut first = true;
    while let Some(e) = rx.recv().await {
        if !e.droppable && !first {
            base_seq += 1;
        }
        first = false;
        let conn = conn.clone();
        let mut buf = Vec::with_capacity(HEADER_LEN + e.au.len() + 256);
        let h = FrameHeader {
            id: e.id,
            flags: (e.key as u8 * F_KEY) | (e.droppable as u8 * F_DROPPABLE) | (hevc as u8 * F_HEVC) | (probe as u8 * F_PROBE),
            capture_us: e.capture_us,
            encoded_us: e.encoded_us,
            sent_us: now_us(),
            bar: e.bar,
            base_seq,
            height: 0,
            encode_us: (e.encoded_us - e.capture_us) as u32,
            draw_to_capture_ms: e.draw_to_capture_ms,
        };
        h.write(&mut buf);
        write_payload(&mut buf, &e.params, &e.au);
        stats.lock().unwrap().sent += 1;
        tokio::spawn(async move {
            let Ok(mut s) = conn.open_uni().await else { return };
            // newer frames first; base layer above enhancement layer
            let _ = s.set_priority((e.id as i32).wrapping_mul(2) + (!e.droppable) as i32);
            if s.write_all(&buf).await.is_ok() {
                let _ = s.finish();
            }
        });
    }
    Ok(())
}
