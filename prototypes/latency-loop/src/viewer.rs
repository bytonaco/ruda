//! PROTOTYPE Viewer: iroh accept -> reorder -> VT decode (420f IOSurface) -> GPUI surface().
//! `--decoders N` adds N-1 extra decode sessions on their own threads to model N concurrent Shares.

use crate::codec::Decoder;
use crate::common::*;
use crate::Args;
use gpui::{App, Bounds, Context, SharedString, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size};
use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use std::collections::BTreeMap;
use std::io::Write;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Latest {
    pb: *mut std::ffi::c_void,
    stamp_ms: Option<u32>,
    decoded_us: u64,
    row: String,
}
unsafe impl Send for Latest {}

#[derive(Default)]
struct ViewerStats {
    frames: u64,
    rendered: u64,
    superseded: u64,
    bytes: u64,
    keys: u64,
    skipped: u64,
    bar_miss: u64,
    encode: Series,
    net: Series,
    decode: Series,
    render: Series,
    g2g: Series,
    d2c: Series,
    extra_decode: Series,
    path: String,
    overlay: String,
}

pub fn run(args: Args) -> anyhow::Result<()> {
    let stats = Arc::new(Mutex::new(ViewerStats::default()));
    let latest: Arc<Mutex<Option<Latest>>> = Arc::new(Mutex::new(None));
    let (frame_tx, frame_rx) = mpsc::channel::<(u64, Vec<u8>)>();
    let (key_tx, key_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let csv = Arc::new(Mutex::new(std::fs::File::create(&args.csv)?));
    writeln!(csv.lock().unwrap(), "id,key,droppable,bytes,draw_to_capture_ms,encode_ms,net_ms,decode_ms,render_wait_ms,glass_to_glass_ms")?;

    // ---- network thread ----
    {
        let stats = stats.clone();
        let ticket = args.ticket.clone();
        let relay_only = args.relay_only;
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            if let Err(e) = rt.block_on(net(ticket, relay_only, frame_tx, key_rx, stats)) {
                eprintln!("net error: {e:#}");
                std::process::exit(1);
            }
        });
    }

    // ---- extra decoders (concurrency test) ----
    let mut extra: Vec<mpsc::Sender<Arc<Vec<u8>>>> = vec![];
    for i in 1..args.decoders.max(1) {
        let (tx, rx) = mpsc::channel::<Arc<Vec<u8>>>();
        extra.push(tx);
        let stats = stats.clone();
        std::thread::Builder::new().name(format!("dec{i}")).spawn(move || {
            let mut d = Decoder::new();
            for buf in rx {
                let h = FrameHeader::read(&buf);
                let (params, au) = read_payload(&buf[HEADER_LEN..]);
                let t = now_us();
                if let Ok(Some(f)) = d.decode(&params, au, h.flags & F_HEVC != 0) {
                    stats.lock().unwrap().extra_decode.push((now_us() - t) as f64 / 1000.0);
                    unsafe { crate::ffi::CFRelease(f.pb as _) };
                }
            }
        })?;
    }

    // ---- decode thread: reorder, decode, read barcode, hand to GPUI ----
    {
        let stats = stats.clone();
        let latest = latest.clone();
        let csv = csv.clone();
        std::thread::spawn(move || {
            let mut dec = Decoder::new();
            let mut pending: BTreeMap<u64, (u64, Vec<u8>)> = BTreeMap::new();
            let mut next: u64 = 0;
            let mut last_base: Option<u32> = None;
            let mut stuck_since: Option<Instant> = None;
            let mut last_key_req = Instant::now() - Duration::from_secs(1);
            loop {
                let item = frame_rx.recv_timeout(Duration::from_millis(10));
                if let Ok((recv_us, buf)) = item {
                    let h = FrameHeader::read(&buf);
                    if h.flags & F_PROBE != 0 {
                        let mut s = stats.lock().unwrap();
                        s.frames += 1;
                        s.bytes += buf.len() as u64;
                        s.net.push((recv_us as f64 - h.encoded_us as f64) / 1000.0);
                        continue;
                    }
                    if h.id >= next {
                        pending.insert(h.id, (recv_us, buf));
                    }
                } else if matches!(item, Err(mpsc::RecvTimeoutError::Disconnected)) {
                    return;
                }
                loop {
                    // decode the oldest pending frame that is decodable; drop anything older
                    let pick = pending.iter().find_map(|(&id, (_, b))| {
                        let h = FrameHeader::read(b);
                        let key = h.flags & F_KEY != 0;
                        let ok = key
                            || match last_base {
                                None => false,
                                Some(lb) if h.flags & F_DROPPABLE != 0 => h.base_seq == lb,
                                Some(lb) => h.base_seq == lb + 1,
                            };
                        ok.then_some(id)
                    });
                    let Some(id) = pick else {
                        if !pending.is_empty() {
                            let since = *stuck_since.get_or_insert_with(Instant::now);
                            if since.elapsed() > Duration::from_millis(2000) && last_key_req.elapsed() > Duration::from_millis(2000) {
                                last_key_req = Instant::now();
                                let _ = key_tx.send(());
                            }
                        }
                        break;
                    };
                    stuck_since = None;
                    let skipped = id.saturating_sub(next);
                    while pending.first_key_value().map(|(&k, _)| k < id).unwrap_or(false) {
                        pending.pop_first();
                    }
                    let (recv_us, buf) = pending.pop_first().unwrap().1;
                    next = id + 1;
                    let h = FrameHeader::read(&buf);
                    let key = h.flags & F_KEY != 0;
                    stats.lock().unwrap().skipped += skipped;
                    if h.flags & F_DROPPABLE == 0 {
                        last_base = Some(h.base_seq);
                    }
                    let shared = Arc::new(buf);
                    for tx in &extra {
                        let _ = tx.send(shared.clone());
                    }
                    let (params, au) = read_payload(&shared[HEADER_LEN..]);
                    let t0 = now_us();
                    let out = match dec.decode(&params, au, h.flags & F_HEVC != 0) {
                        Ok(o) => o,
                        Err(e) => {
                            eprintln!("decode: {e:#}");
                            last_base = None;
                            continue;
                        }
                    };
                    let decoded_us = now_us();
                    let Some(f) = out else { continue };
                    let stamp = unsafe { read_barcode(f.pb, h.bar) };
                    let encode_ms = h.encode_us as f64 / 1000.0;
                    let off = CLOCK_OFFSET_US.load(std::sync::atomic::Ordering::Relaxed);
                    let net_ms = (recv_us as f64 + off as f64 - h.encoded_us as f64) / 1000.0;
                    let decode_ms = (decoded_us - t0) as f64 / 1000.0;
                    {
                        let mut s = stats.lock().unwrap();
                        s.frames += 1;
                        s.bytes += au.len() as u64;
                        s.keys += key as u64;
                        s.encode.push(encode_ms);
                        s.net.push(net_ms);
                        s.decode.push(decode_ms);
                        if h.draw_to_capture_ms >= 0.0 {
                            s.d2c.push(h.draw_to_capture_ms as f64);
                        }
                        if stamp.is_none() {
                            s.bar_miss += 1;
                        }
                    }
                    let row = format!(
                        "{},{},{},{},{:.2},{:.2},{:.2},{:.2}",
                        h.id,
                        key as u8,
                        (h.flags & F_DROPPABLE != 0) as u8,
                        au.len(),
                        h.draw_to_capture_ms,
                        encode_ms,
                        net_ms,
                        decode_ms
                    );
                    let prev = latest.lock().unwrap().replace(Latest { pb: f.pb, stamp_ms: stamp, decoded_us, row });
                    if let Some(p) = prev {
                        stats.lock().unwrap().superseded += 1;
                        let _ = writeln!(csv.lock().unwrap(), "{},,", p.row);
                        unsafe { crate::ffi::CFRelease(p.pb as _) };
                    }
                }
            }
        });
    }

    // ---- periodic print ----
    {
        let stats = stats.clone();
        let decoders = args.decoders.max(1);
        std::thread::spawn(move || {
            let mut last_cpu = cpu_time_us();
            let mut last = Instant::now();
            loop {
                std::thread::sleep(Duration::from_secs(5));
                let cpu = cpu_time_us();
                let el = last.elapsed().as_secs_f64();
                let mut s = stats.lock().unwrap();
                let line = format!(
                    "path {} | recv {:.0}fps shown {:.0}fps | {:.0} kbps | key {} skipped {} superseded {} bar-miss {} | CPU {:.0}% ({} decoder{})\n\
                     p50/p95/max ms  draw->cap {} | encode {} | net {} | decode {} | render-wait {} | GLASS-TO-GLASS {}{}",
                    s.path,
                    s.frames as f64 / el,
                    s.rendered as f64 / el,
                    s.bytes as f64 * 8.0 / el / 1000.0,
                    s.keys,
                    s.skipped,
                    s.superseded,
                    s.bar_miss,
                    (cpu - last_cpu) as f64 / 1e6 / el * 100.0,
                    decoders,
                    if decoders > 1 { "s" } else { "" },
                    s.d2c.summary(),
                    s.encode.summary(),
                    s.net.summary(),
                    s.decode.summary(),
                    s.render.summary(),
                    s.g2g.summary(),
                    if decoders > 1 { format!(" | extra decode {}", s.extra_decode.summary()) } else { String::new() },
                );
                println!("[viewer] {line}");
                let path = std::mem::take(&mut s.path);
                *s = ViewerStats { path, overlay: line, ..Default::default() };
                last_cpu = cpu;
                last = Instant::now();
            }
        });
    }

    gpui_platform::application().run(move |cx: &mut App| {
        let bounds = Bounds { origin: gpui::point(px(820.), px(340.)), size: size(px(960.), px(600.)) };
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // GPUI throttles inactive windows to 30 fps by default; the loopback always has one inactive
                inactive_frame_interval: None,
                ..Default::default()
            },
            |_, cx| cx.new(|_| Viewer { latest, stats, csv, current: None }),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

struct Viewer {
    latest: Arc<Mutex<Option<Latest>>>,
    stats: Arc<Mutex<ViewerStats>>,
    csv: Arc<Mutex<std::fs::File>>,
    current: Option<CFRetained<CVPixelBuffer>>,
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        window.request_animation_frame();
        if let Some(l) = self.latest.lock().unwrap().take() {
            let now = now_us();
            let render_ms = (now - l.decoded_us) as f64 / 1000.0;
            let g2g = l.stamp_ms.map(|ms| age_ms(ms, now_sharer_us()));
            {
                let mut s = self.stats.lock().unwrap();
                s.rendered += 1;
                s.render.push(render_ms);
                if let Some(g) = g2g {
                    s.g2g.push(g);
                }
            }
            let _ = writeln!(self.csv.lock().unwrap(), "{},{:.2},{}", l.row, render_ms, g2g.map(|g| format!("{g:.2}")).unwrap_or_default());
            // takes ownership of the +1 retain from the decoder
            self.current = Some(unsafe { CFRetained::from_raw(NonNull::new_unchecked(l.pb as *mut CVPixelBuffer)) });
        }
        let overlay: SharedString = self.stats.lock().unwrap().overlay.clone().into();
        let mut root = div().size_full().bg(rgb(0x21252b)).flex().flex_col();
        root = match &self.current {
            Some(pb) => root.child(gpui::surface(pb.clone()).flex_1().w_full()),
            None => root.child(div().flex_1().text_color(rgb(0xabb2bf)).child("waiting for Share…")),
        };
        root.child(div().p_1().text_xs().text_color(rgb(0x98c379)).bg(rgb(0x181a1f)).child(overlay))
    }
}

async fn net(
    ticket_path: String,
    relay_only: bool,
    frame_tx: mpsc::Sender<(u64, Vec<u8>)>,
    mut key_rx: tokio::sync::mpsc::UnboundedReceiver<()>,
    stats: Arc<Mutex<ViewerStats>>,
) -> anyhow::Result<()> {
    let mut b = iroh::Endpoint::builder(iroh::endpoint::presets::N0).alpns(vec![ALPN.to_vec()]);
    if relay_only {
        b = b.clear_ip_transports();
    }
    let ep = b.bind().await?;
    ep.online().await;
    let addr = ep.addr();
    std::fs::write(&ticket_path, serde_json::to_string(&addr)?)?;
    println!("ticket written to {ticket_path} ({})", addr.id);
    println!("now run:  cargo run --release -- share --ticket {ticket_path} --preset balanced");
    let incoming = ep.accept().await.ok_or_else(|| anyhow::anyhow!("endpoint closed"))?;
    let conn = incoming.accept()?.await?;
    println!("Sharer connected: {}", conn.remote_id());

    // path monitor
    {
        let conn = conn.clone();
        let stats = stats.clone();
        tokio::spawn(async move {
            loop {
                let desc = conn
                    .paths()
                    .iter()
                    .filter(|p| p.is_selected())
                    .map(|p| format!("{} {:?}", if p.is_relay() { "RELAY" } else { "DIRECT" }, p.remote_addr()))
                    .collect::<Vec<_>>()
                    .join(",");
                stats.lock().unwrap().path = desc;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }
    // control stream
    let (ctl_tx, mut ctl_rx) = conn.accept_bi().await?;
    let mut hello = [0u8; 1];
    ctl_rx.read_exact(&mut hello).await?;
    tokio::spawn(viewer_control(ctl_tx, ctl_rx, key_rx));
    loop {
        let mut s = conn.accept_uni().await?;
        let frame_tx = frame_tx.clone();
        tokio::spawn(async move {
            if let Ok(buf) = s.read_to_end(32 << 20).await {
                let _ = frame_tx.send((now_us(), buf));
            }
        });
    }
}
