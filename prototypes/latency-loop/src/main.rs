//! PROTOTYPE — throwaway. Answers "Prototype the end-to-end latency loop" (joaotonaco/ruda#17).
//!
//! Windows: same commands; plus `probe` (encoder/decoder capability inventory).
//!   env: ADAPTER=<name substring>  ENCODER=<MFT name substring>  LAYERS=N  RC=<rate-control mode>  GOP=N
//!        VIEW=none (viewer: no readback/img(), zero-copy lower bound)  POLL=1 (viewer: poll like macOS)
//! Cross-machine: the Viewer pings the Sharer over the control stream and corrects for clock offset.
//!
//! Loopback on one Mac (two terminals):
//!   cargo run --release -- view                       # writes latency.ticket, opens Viewer window
//!   cargo run --release -- share --preset balanced    # opens pattern window, captures, sends
//! Probe relay/path throughput without video: share --probe KBPS
//! Flags: --preset smooth|balanced|light  --bps N  --fps N  --hevc  --relay-only
//!        --decoders N (viewer: N concurrent decode sessions)  --csv FILE  --ticket FILE

#[cfg(target_os = "macos")]
mod capture;
#[cfg(target_os = "macos")]
mod codec;
mod common;
#[cfg(target_os = "macos")]
mod ffi;
#[cfg(target_os = "macos")]
mod sharer;
#[cfg(target_os = "macos")]
mod viewer;
#[cfg(windows)]
mod wcapture;
#[cfg(windows)]
mod wcodec;
#[cfg(windows)]
mod wd3d;
#[cfg(windows)]
mod wprobe;
#[cfg(windows)]
mod wsharer;
#[cfg(windows)]
mod wviewer;

pub struct Args {
    pub preset: common::Preset,
    pub bps: Option<u32>,
    pub fps: Option<u32>,
    pub hevc: bool,
    pub relay_only: bool,
    pub decoders: usize,
    pub csv: String,
    pub ticket: String,
    pub probe_kbps: Option<u32>,
}

fn main() -> anyhow::Result<()> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mode = argv.first().cloned().unwrap_or_default();
    let get = |k: &str| argv.iter().position(|a| a == k).and_then(|i| argv.get(i + 1)).cloned();
    let has = |k: &str| argv.iter().any(|a| a == k);
    let pname = get("--preset").unwrap_or("balanced".into());
    let preset = *common::PRESETS.iter().find(|p| p.name == pname).ok_or_else(|| anyhow::anyhow!("unknown preset {pname}"))?;
    let args = Args {
        preset,
        bps: get("--bps").map(|v| v.parse()).transpose()?,
        fps: get("--fps").map(|v| v.parse()).transpose()?,
        hevc: has("--hevc"),
        relay_only: has("--relay-only"),
        decoders: get("--decoders").map(|v| v.parse()).transpose()?.unwrap_or(1),
        csv: get("--csv").unwrap_or("latency.csv".into()),
        ticket: get("--ticket").unwrap_or("latency.ticket".into()),
        probe_kbps: get("--probe").map(|v| v.parse()).transpose()?,
    };
    #[cfg(target_os = "macos")]
    match mode.as_str() {
        "share" => return sharer::run(args),
        "view" => return viewer::run(args),
        _ => {}
    }
    #[cfg(windows)]
    match mode.as_str() {
        "share" => return wsharer::run(args),
        "view" => return wviewer::run(args),
        "probe" => return wprobe::run(),
        _ => {}
    }
    let _ = args;
    anyhow::bail!("usage: latency-loop view|share|probe [flags] (probe: Windows only; got {mode:?})")
}
