//! `ruda-bench`: runs the real capture, encode, wire and decode pipeline of
//! this machine in one process and checks the latency against the recorded
//! per-preset budgets.
//!
//! ```text
//! ruda-bench [--preset smooth|balanced|light|all] [--duration SECS] [--warmup SECS] [--no-check]
//! ```
//!
//! Keep something moving on the main display while it runs (a video or a
//! clock): capture only delivers frames when the screen changes.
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
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        presets: PRESETS.to_vec(),
        duration: Duration::from_secs(20),
        warmup: Duration::from_secs(2),
        check: true,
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
            eprintln!(
                "ruda-bench: {e}\nusage: ruda-bench [--preset smooth|balanced|light|all] [--duration SECS] [--warmup SECS] [--no-check]"
            );
            return ExitCode::from(2);
        }
    };
    run(args)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn run(_: Args) -> ExitCode {
    eprintln!("ruda-bench: skipped: no hardware pipeline on this OS");
    ExitCode::from(3)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn run(args: Args) -> ExitCode {
    use ruda_bench::{Os, budget, preset_name, summarize, violations};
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
        let end = args.warmup + args.duration;
        while start.elapsed() < end {
            for (_, out) in sharer.outgoing(clock()) {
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
        if viewer.decode_errors() > 0 {
            eprintln!(
                "ruda-bench: {name}: {} decode errors",
                viewer.decode_errors()
            );
            failed = true;
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
