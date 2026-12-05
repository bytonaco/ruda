//! PROTOTYPE Sharer (Windows): GPUI pattern window -> WGC capture (BGRA) -> D3D11 video processor
//! (scale + BGRA->NV12) -> MF HW encode -> iroh (one uni stream per frame). Same wire as macOS.

use crate::Args;
use crate::common::*;
use crate::wcapture;
use crate::wcodec::{Encoded, Encoder, EncoderConfig, FrameMeta, mf_init_main};
use crate::wd3d::*;
use gpui::{App, Bounds, Context, Window, WindowBounds, WindowOptions, div, point, prelude::*, px, rgb, size};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;

#[derive(Default)]
struct SharerStats {
    arrived: u64,
    captured: u64,
    encoded: u64,
    bytes: u64,
    keys: u64,
    droppable: u64,
    tids: [u64; 4],
    bar_miss: u64,
    encode_ms: Series,
    d2c_ms: Series,
    wgc_ms: Series,
    convert_ms: Series,
    sent: u64,
}

pub fn run(args: Args) -> anyhow::Result<()> {
    mf_init_main();
    let preset = args.preset;
    let probe = args.probe_kbps.is_some();
    let ticket: iroh::EndpointAddr = serde_json::from_str(&std::fs::read_to_string(&args.ticket)?)?;

    let bar = Arc::new(Mutex::new(BarLayout::default()));
    let force_key = Arc::new(AtomicBool::new(true));
    let stats = Arc::new(Mutex::new(SharerStats::default()));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Encoded>();

    {
        let force_key = force_key.clone();
        let stats = stats.clone();
        let relay_only = args.relay_only;
        let hevc = args.hevc;
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            if let Err(e) = rt.block_on(net(ticket, relay_only, hevc, probe, rx, force_key, stats)) {
                eprintln!("net error: {e:#}");
                std::process::exit(1);
            }
        });
    }

    if let Some(kbps) = args.probe_kbps {
        let mut id = 0u64;
        loop {
            let t = now_us();
            let _ = tx.send(Encoded {
                id,
                key: false,
                droppable: false,
                temporal_id: -1,
                params: vec![],
                au: vec![0u8; (kbps as usize * 1000 / 8 / 30).max(1)],
                capture_us: t,
                encoded_us: t,
                bar: BarLayout::default(),
                draw_to_capture_ms: -1.0,
            });
            id += 1;
            std::thread::sleep(Duration::from_micros(33_333));
            if id % 150 == 0 {
                println!("[probe {kbps} kbps] sent {}", stats.lock().unwrap().sent);
            }
        }
    }

    // ---- capture + convert + encode ----
    let d3d = create(None)?;
    let (dw, dh) = wcapture::monitor_size();
    let h = preset.height.min(dh) & !1;
    let w = ((h as u64 * dw as u64 / dh as u64) as u32) & !1;
    let bps = args.bps.unwrap_or(preset.target_bps);
    let fps = args.fps.unwrap_or(preset.fps);
    let layers = std::env::var("LAYERS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    let seq = Arc::new(AtomicU64::new(0));
    let encoder = {
        let stats = stats.clone();
        Encoder::new(
            &d3d,
            EncoderConfig { width: w, height: h, fps, bps, hevc: args.hevc, temporal_layers: layers, log: true },
            Box::new(move |mut e: Encoded| {
                e.id = seq.fetch_add(1, Ordering::Relaxed);
                {
                    let mut s = stats.lock().unwrap();
                    s.encoded += 1;
                    s.bytes += e.au.len() as u64;
                    s.keys += e.key as u64;
                    s.droppable += e.droppable as u64;
                    if (0..4).contains(&e.temporal_id) {
                        s.tids[e.temporal_id as usize] += 1;
                    }
                    s.encode_ms.push((e.encoded_us - e.capture_us) as f64 / 1000.0);
                }
                let _ = tx.send(e);
            }),
        )?
    };
    let enc_name = encoder.name.clone();
    let vp = Vp::new(&d3d, dw, dh, w, h, true)?;
    let ring: Vec<_> = (0..8).map(|_| d3d.texture(w, h, DXGI_FORMAT_NV12, false)).collect::<Result<_, _>>()?;
    let _capture = {
        let bar = bar.clone();
        let stats = stats.clone();
        let force_key = force_key.clone();
        let encoder = encoder.clone();
        let d3d = d3d.clone();
        let vp = Sx(vp);
        let ring = Sx(ring);
        let mut reader = BarReader::new();
        let interval = 1_000_000 / fps as u64;
        let mut next_due = 0u64;
        let mut n = 0usize;
        wcapture::start(
            &d3d.clone(),
            Box::new(move |tex, sys_time| {
                let capture_us = now_us();
                // WGC SystemRelativeTime is the frame's display (QPC) time: positive = delivered before it reaches glass
                let wgc_ms = (sys_time - wcapture::qpc_100ns()) as f64 / 10_000.0;
                stats.lock().unwrap().arrived += 1;
                // throttle to the preset fps (WGC delivers at display rate while content changes)
                if capture_us + 2_000 < next_due {
                    return;
                }
                next_due = (next_due + interval).max(capture_us.saturating_sub(interval / 2));
                let layout = *bar.lock().unwrap();
                let d2c = reader.read(&d3d, tex, layout).map(|ms| age_ms(ms, capture_us));
                let t0 = now_us();
                let dst = &ring.0[n % ring.0.len()];
                n += 1;
                if let Err(e) = vp.0.blt(tex, 0, dst) {
                    eprintln!("VideoProcessorBlt: {e}");
                    return;
                }
                {
                    let mut s = stats.lock().unwrap();
                    s.captured += 1;
                    s.wgc_ms.push(wgc_ms);
                    s.convert_ms.push((now_us() - t0) as f64 / 1000.0);
                    match d2c {
                        Some(v) => s.d2c_ms.push(v),
                        None => s.bar_miss += 1,
                    }
                }
                let meta = FrameMeta { capture_us, bar: layout, draw_to_capture_ms: d2c.unwrap_or(-1.0) as f32 };
                encoder.encode(dst, meta, force_key.swap(false, Ordering::Relaxed), fps);
            }),
        )?
    };

    // ---- periodic print ----
    {
        let stats = stats.clone();
        let encoder = encoder.clone();
        let label = format!("{} {}x{}@{} {}kbps {} [{}]", preset.name, w, h, fps, bps / 1000, if args.hevc { "HEVC" } else { "H.264" }, enc_name);
        std::thread::spawn(move || {
            let mut last_cpu = cpu_time_us();
            let mut last = Instant::now();
            loop {
                std::thread::sleep(Duration::from_secs(5));
                let cpu = cpu_time_us();
                let el = last.elapsed().as_secs_f64();
                let mut s = stats.lock().unwrap();
                println!(
                    "[sharer {label}] wgc {:.0}fps cap {:.0}fps enc {:.0}fps sent {} | {:.0} kbps | key {} drop-layer {:.0}% tid {:?} busy-drop {} | encode {} ms | draw->capture {} ms | wgc frame-time ahead of callback {} ms | convert {} ms | bar-miss {} | CPU {:.0}%",
                    s.arrived as f64 / el,
                    s.captured as f64 / el,
                    s.encoded as f64 / el,
                    s.sent,
                    s.bytes as f64 * 8.0 / el / 1000.0,
                    s.keys,
                    if s.encoded > 0 { s.droppable as f64 * 100.0 / s.encoded as f64 } else { 0.0 },
                    s.tids,
                    encoder.busy_drops.swap(0, Ordering::Relaxed),
                    s.encode_ms.summary(),
                    s.d2c_ms.summary(),
                    s.wgc_ms.summary(),
                    s.convert_ms.summary(),
                    s.bar_miss,
                    (cpu - last_cpu) as f64 / 1e6 / el * 100.0
                );
                *s = SharerStats::default();
                last_cpu = cpu;
                last = Instant::now();
            }
        });
    }

    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds { origin: point(px(40.), px(60.)), size: size(px(CELL_PT * CELLS as f32 + 2. * BAR_PAD_PT + 40.), px(260.)) };
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // GPUI throttles inactive windows to 30 fps by default; the loopback always has one inactive
                inactive_frame_interval: None,
                ..Default::default()
            },
            |_, cx| cx.new(|_| Pattern { bar, start: Instant::now(), hwnd: None }),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

struct Pattern {
    bar: Arc<Mutex<BarLayout>>,
    start: Instant,
    hwnd: Option<windows::Win32::Foundation::HWND>,
}

impl Render for Pattern {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        if self.hwnd.is_none() {
            self.hwnd = own_windows().first().copied();
        }
        if let Some(h) = self.hwnd {
            // barcode position in monitor-normalised coords, from physical pixels
            let (cx0, cy0) = client_origin(h);
            let (_, m) = primary_monitor();
            let (mw, mh) = ((m.right - m.left) as f32, (m.bottom - m.top) as f32);
            let sc = window.scale_factor();
            *self.bar.lock().unwrap() = BarLayout {
                x0: ((cx0 - m.left) as f32 + (BAR_PAD_PT + CELL_PT / 2.) * sc) / mw,
                y0: ((cy0 - m.top) as f32 + (BAR_PAD_PT + CELL_PT / 2.) * sc) / mh,
                pitch: CELL_PT * sc / mw,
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
    let (mut ctl_tx, ctl_rx) = conn.open_bi().await?;
    ctl_tx.write_all(b"H").await?;
    tokio::spawn(sharer_control(ctl_tx, ctl_rx, force_key.clone()));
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
            let _ = s.set_priority((e.id as i32).wrapping_mul(2) + (!e.droppable) as i32);
            if s.write_all(&buf).await.is_ok() {
                let _ = s.finish();
            }
        });
    }
    Ok(())
}
