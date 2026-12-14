//! `ruda-bench`: runs the real capture, encode, wire and decode pipeline of
//! this machine in one process and checks the latency against the recorded
//! per-preset budgets.
//!
//! ```text
//! ruda-bench [--preset smooth|balanced|light|all] [--duration SECS] [--warmup SECS] [--no-check]
//! ruda-bench --scenario text-pages [--preset ...] [--still SECS] [--max-qp preset|off|N]
//! ```
//!
//! Keep something moving on the main display while it runs (a video or a
//! clock): capture only delivers frames when the screen changes.
//!
//! `--scenario text-pages` feeds generated pages of text to the encoder and
//! decoder (page A still, then page B still) and reports the first frame
//! after the change and the settled picture. It captures nothing, so it
//! needs no Screen Recording permission and no motion on screen.
//!
//! Exit codes: 0 within budget, 1 over budget or too few frames, 2 usage,
//! 3 skipped (no permission or hardware; a skip is not a pass).

use ruda_bench::{PRESETS, parse_preset};
use ruda_proto::Preset;
use std::process::ExitCode;
use std::time::Duration;

struct Args {
    presets: Vec<Preset>,
    duration: Duration,
    warmup: Duration,
    check: bool,
    scenario: Option<Scenario>,
    still: Duration,
    max_qp: MaxQp,
}

/// Which max QP the `text-pages` encoder gets.
#[derive(Clone, Copy)]
enum MaxQp {
    /// The preset's own, as in a Share.
    Preset,
    Set(Option<u8>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    TextPages,
}

const USAGE: &str = "usage: ruda-bench [--preset smooth|balanced|light|all] [--duration SECS] [--warmup SECS] [--no-check]\n       ruda-bench --scenario text-pages [--preset ...] [--still SECS] [--max-qp preset|off|N]";

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        presets: PRESETS.to_vec(),
        duration: Duration::from_secs(20),
        warmup: Duration::from_secs(2),
        check: true,
        scenario: None,
        still: Duration::from_secs(2),
        max_qp: MaxQp::Preset,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--preset" => {
                let v = value("--preset")?;
                args.presets = if v == "all" {
                    PRESETS.to_vec()
                } else {
                    vec![parse_preset(&v).ok_or(format!("unknown preset `{v}`"))?]
                };
            }
            "--duration" => args.duration = secs(&value("--duration")?)?,
            "--warmup" => args.warmup = secs(&value("--warmup")?)?,
            "--no-check" => args.check = false,
            "--scenario" => {
                args.scenario = match value("--scenario")?.as_str() {
                    "text-pages" => Some(Scenario::TextPages),
                    other => return Err(format!("unknown scenario `{other}`")),
                };
            }
            "--still" => args.still = secs(&value("--still")?)?,
            "--max-qp" => {
                args.max_qp = match value("--max-qp")?.as_str() {
                    "preset" => MaxQp::Preset,
                    "off" => MaxQp::Set(None),
                    n => MaxQp::Set(Some(
                        n.parse::<u8>()
                            .ok()
                            .filter(|q| (1..=51).contains(q))
                            .ok_or(format!("`{n}` is not `preset`, `off` or a QP of 1 to 51"))?,
                    )),
                };
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    Ok(args)
}

fn secs(v: &str) -> Result<Duration, String> {
    v.parse::<u64>()
        .map(Duration::from_secs)
        .map_err(|_| format!("`{v}` is not a whole number of seconds"))
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("ruda-bench: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match args.scenario {
        Some(Scenario::TextPages) => text_pages(args),
        None => run(args),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn text_pages(_: Args) -> ExitCode {
    eprintln!("ruda-bench: skipped: no hardware pipeline on this OS");
    ExitCode::from(3)
}

/// Page A still, then page B still, per preset, through the real encoder
/// and decoder. Pictures are generated, so no capture permission is needed;
/// it has no latency budget and nothing is timed.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn text_pages(args: Args) -> ExitCode {
    use ruda_bench::native::NativePipeline;
    use ruda_bench::scenario::{self, Plan, text_page};
    use ruda_bench::{preset_name, show};
    use std::time::Instant;

    const SIZE: (u32, u32) = (1920, 1080);
    println!(
        "text-pages {}x{}: page A still, then page B still ({} s each); dB is luma PSNR against the generated page",
        SIZE.0,
        SIZE.1,
        args.still.as_secs()
    );
    println!(
        "preset    A dB   first KB  first dB  settled KB  settled dB  frames to settle  dropped"
    );
    let (a, b) = (text_page(SIZE.0, SIZE.1, 1), text_page(SIZE.0, SIZE.1, 2));
    let mut failed = false;
    for preset in args.presets {
        let built = match args.max_qp {
            MaxQp::Preset => NativePipeline::new(preset, SIZE),
            MaxQp::Set(qp) => NativePipeline::with_max_qp(preset, SIZE, qp),
        };
        let mut pipeline = match built {
            Ok(p) => p,
            Err(e) => {
                eprintln!("ruda-bench: skipped: {e}");
                return ExitCode::from(3);
            }
        };
        let fps = pipeline.fps();
        let frames = (args.still.as_secs() as usize * fps as usize).max(1);
        let plan = Plan {
            still_a: frames,
            still_b: frames,
        };
        // Keep the encoder's real-time rate: one frame per interval.
        let start = Instant::now();
        let pace = |n: usize| {
            let at = Duration::from_secs_f64(n as f64 / f64::from(fps));
            if let Some(wait) = at.checked_sub(start.elapsed()) {
                std::thread::sleep(wait);
            }
        };
        let name = preset_name(preset);
        let records = match scenario::run(&mut pipeline, &a, &b, plan, pace) {
            Ok(r) => r,
            Err(e) => {
                println!("{name:<9} failed: {e}");
                failed = true;
                continue;
            }
        };
        let r = scenario::report(&records);
        let kb = |s: Option<scenario::Shot>| s.map(|s| s.bytes as f64 / 1000.0);
        let db = |s: Option<scenario::Shot>| s.and_then(|s| s.psnr_db);
        println!(
            "{name:<9} {:>5} {:>10} {:>9} {:>11} {:>11} {:>17} {:>8}",
            show(db(r.before), 1),
            show(kb(r.first), 1),
            show(db(r.first), 1),
            show(kb(r.settled), 1),
            show(db(r.settled), 1),
            r.frames_to_settle
                .map_or_else(|| "-".to_string(), |n| n.to_string()),
            r.dropped,
        );
    }
    // What each encoder took, so a cap the driver refused is not read as a
    // cap that did nothing.
    for opened in ruda_codec::settings::opened() {
        println!("{}", opened.line());
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn run(_: Args) -> ExitCode {
    eprintln!("ruda-bench: skipped: no hardware pipeline on this OS");
    ExitCode::from(3)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn run(args: Args) -> ExitCode {
    use ruda_bench::{
        Os, bitrate_bps, budget, preset_name, show, summarize, summarize_sizes, violations,
    };
    use ruda_media::{GpuFrame, MediaEngine, NativeBackend};
    use ruda_proto::{EndpointId, ShareId};
    use std::sync::{Arc, mpsc};
    use std::time::Instant;

    #[cfg(target_os = "macos")]
    use ruda_capture::macos::ScreenCapture;
    #[cfg(target_os = "windows")]
    use ruda_capture::windows::ScreenCapture;

    const SHARE: ShareId = ShareId(1);
    const MIN_FRAMES: usize = 30;

    if let Err(e) = ScreenCapture::probe() {
        eprintln!("ruda-bench: skipped: {e}");
        return ExitCode::from(3);
    }
    let Some(os) = Os::current() else {
        eprintln!("ruda-bench: skipped: no budgets for this OS");
        return ExitCode::from(3);
    };
    let mut failed = false;
    println!("preset    frames   p50 ms   p95 ms   max ms  budget p50/p95  result");
    let mut details = Vec::new();
    for preset in args.presets {
        let start = Instant::now();
        let clock = Arc::new(move || start.elapsed());
        let (woke_tx, woke) = mpsc::channel();
        let mut sharer = MediaEngine::threaded(NativeBackend, clock.clone(), Arc::new(|_, _| {}));
        let mut viewer = MediaEngine::threaded(
            NativeBackend,
            clock.clone(),
            Arc::new(move |_, _| {
                let _ = woke_tx.send(());
            }),
        );
        if let Err(e) = sharer.start_share(SHARE, preset) {
            eprintln!("ruda-bench: skipped: {e}");
            return ExitCode::from(3);
        }
        sharer.add_viewer(SHARE, EndpointId([2; 32]));
        if let Err(e) = viewer.watch(SHARE) {
            eprintln!("ruda-bench: skipped: {e}");
            sharer.stop_share(SHARE);
            return ExitCode::from(3);
        }
        let Some(display) = viewer.display(SHARE) else {
            eprintln!("ruda-bench: skipped: the watched Share has no display");
            sharer.stop_share(SHARE);
            return ExitCode::from(3);
        };
        let mut samples = Vec::new();
        // Sizes of the frames sent after the warm-up, and the encoder's
        // drops since then: read off the wire frames, outside the latency
        // timing of each frame.
        let mut sizes = Vec::new();
        let mut sent_bytes = 0u64;
        let handle = sharer.share();
        let mut dropped_at_warmup = None;
        let end = args.warmup + args.duration;
        while start.elapsed() < end {
            if dropped_at_warmup.is_none() && start.elapsed() >= args.warmup {
                dropped_at_warmup = Some(handle.as_ref().map_or(0, |h| h.dropped_frames()));
            }
            for (_, out) in sharer.outgoing(clock()) {
                if start.elapsed() >= args.warmup {
                    sizes.push(out.bytes.len());
                    sent_bytes += out.bytes.len() as u64;
                }
                viewer.receive(clock(), &out.bytes);
            }
            if woke.recv_timeout(Duration::from_millis(1)).is_ok()
                && let Some(frame) = display.take(clock())
            {
                let now = clock();
                if now >= args.warmup {
                    let ts = Duration::from_micros(GpuFrame::capture_ts_us(&frame));
                    samples.push(now.saturating_sub(ts));
                }
            }
        }
        let dropped = handle.as_ref().map(|h| {
            h.dropped_frames()
                .saturating_sub(dropped_at_warmup.unwrap_or(0))
        });
        sharer.stop_share(SHARE);
        let name = preset_name(preset);
        let (Some(stats), true) = (summarize(&samples), samples.len() >= MIN_FRAMES) else {
            println!(
                "{name:<9} {:>6}   too few frames: move something on the main display",
                samples.len()
            );
            failed = true;
            continue;
        };
        let Some(bound) = budget(os, preset) else {
            println!("{name:<9} no budget for this preset");
            failed = true;
            continue;
        };
        let broken = violations(&stats, &bound);
        println!(
            "{name:<9} {:>6} {:>8.1} {:>8.1} {:>8.1}  {:>6.0}/{:<6.0}  {}",
            stats.count,
            stats.p50_ms,
            stats.p95_ms,
            stats.max_ms,
            bound.p50_ms,
            bound.p95_ms,
            if broken.is_empty() {
                "ok".to_string()
            } else {
                broken.join("; ")
            }
        );
        failed |= args.check && !broken.is_empty();
        let kb = |b: usize| Some(b as f64 / 1000.0);
        let size = summarize_sizes(&sizes);
        details.push(format!(
            "{name:<9} {:>6} {:>9} {:>9} {:>9} {:>8} {:>10}  {:>8}",
            sizes.len(),
            show(size.and_then(|s| kb(s.p50_bytes)), 1),
            show(size.and_then(|s| kb(s.p95_bytes)), 1),
            show(size.and_then(|s| kb(s.max_bytes)), 1),
            dropped.map_or_else(|| "-".to_string(), |d| d.to_string()),
            show(
                bitrate_bps(sent_bytes, args.duration).map(|b| b / 1000.0),
                0
            ),
            // A live screen has no reference picture, and VideoToolbox and
            // Media Foundation do not report a QP here: missing, not zero.
            show(None, 1),
        ));
        if viewer.decode_errors() > 0 {
            eprintln!(
                "ruda-bench: {name}: {} decode errors",
                viewer.decode_errors()
            );
            failed = true;
        }
    }
    if !details.is_empty() {
        println!();
        println!(
            "preset      sent   size p50   size p95   size max  dropped  kbit/s avg  quality dB   (sizes in KB)"
        );
        for line in &details {
            println!("{line}");
        }
        println!("quality is `-` on a live screen; `--scenario text-pages` measures PSNR.");
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
