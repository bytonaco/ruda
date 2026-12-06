//! PROTOTYPE (Windows) — claim: WASAPI process loopback in include-tree mode captures browser and
//! Electron helper processes (Chrome, Edge, Discord) when grouped by app.
//! Run while each app plays sound: cargo run --release --bin loopback -- [exe ...]
//! (default: chrome.exe msedge.exe Discord.exe).
//!
//! Prints, per app: the process tree (with Chromium `--type`/`--utility-sub-type`), which pids own
//! an audio session on the default render device, and the level (dBFS RMS, 3 s) heard by
//! process-loopback clients for each grouping. Process loopback has no "this pid only" mode: it is
//! always include-tree or exclude-tree.
#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only");
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    win::run()
}

#[cfg(windows)]
mod win {
    use std::collections::{HashMap, VecDeque};
    use std::time::{Duration, Instant};
    use wasapi::*;

    #[derive(Debug, Clone)]
    struct Proc {
        pid: u32,
        ppid: u32,
        name: String,
        cmd: String,
    }

    fn processes() -> anyhow::Result<Vec<Proc>> {
        // CIM gives command lines (Chromium process types), which Toolhelp does not.
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId)`t$($_.ParentProcessId)`t$($_.Name)`t$($_.CommandLine)\" }",
            ])
            .output()?;
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(4, '\t');
                Some(Proc {
                    pid: f.next()?.trim().parse().ok()?,
                    ppid: f.next()?.trim().parse().ok()?,
                    name: f.next()?.to_string(),
                    cmd: f.next().unwrap_or("").to_string(),
                })
            })
            .collect())
    }

    fn kind(cmd: &str) -> String {
        let arg = |k: &str| cmd.split_whitespace().find_map(|a| a.strip_prefix(k)).map(|s| s.trim_matches('"').to_string());
        match (arg("--type="), arg("--utility-sub-type=")) {
            (None, _) => "main".into(),
            (Some(t), Some(s)) => format!("{t} ({s})"),
            (Some(t), None) => t,
        }
    }

    fn is_descendant(procs: &HashMap<u32, Proc>, mut pid: u32, root: u32) -> bool {
        for _ in 0..64 {
            if pid == root {
                return true;
            }
            match procs.get(&pid) {
                Some(p) if p.ppid != pid => pid = p.ppid,
                _ => return false,
            }
        }
        false
    }

    /// (pid, state, peak) of every session on the default render device.
    fn sessions() -> anyhow::Result<Vec<(u32, SessionState, f32)>> {
        let dev = DeviceEnumerator::new()?.get_default_device(Direction::Render)?;
        let mut v = vec![];
        for c in &dev.get_iaudiosessionmanager()?.get_audiosessionenumerator()? {
            let c = c?;
            let peak = c.get_audiometerinformation().and_then(|m| m.get_peak_value()).unwrap_or(0.0);
            v.push((c.get_process_id()?, c.get_state()?, peak));
        }
        Ok(v)
    }

    /// dBFS RMS heard by a process-loopback client over `secs`.
    fn level(pid: u32, include_tree: bool, secs: f32) -> anyhow::Result<f32> {
        let fmt = WaveFormat::new(32, 32, SampleType::Float, 48000, 2, None);
        let mut ac = AudioClient::new_application_loopback_client(pid, include_tree)?;
        ac.initialize_client(&fmt, Direction::Capture, StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 }, None)?;
        let ev = ac.set_get_eventhandle()?;
        let cap = ac.get_audiocaptureclient()?;
        let mut q: VecDeque<u8> = VecDeque::new();
        ac.start_stream()?;
        let (mut sum, mut n) = (0f64, 0u64);
        let end = Instant::now() + Duration::from_secs_f32(secs);
        while Instant::now() < end {
            // An idle loopback client gets no events; time out and keep counting silence.
            let _ = ev.wait_for_event(200);
            if cap.get_next_packet_size()?.unwrap_or(0) > 0 {
                cap.read_from_device_to_deque(&mut q)?;
            }
            while q.len() >= 4 {
                let s = f32::from_le_bytes([q.pop_front().unwrap(), q.pop_front().unwrap(), q.pop_front().unwrap(), q.pop_front().unwrap()]) as f64;
                sum += s * s;
                n += 1;
            }
        }
        ac.stop_stream()?;
        let rms = if n == 0 { 0.0 } else { (sum / n as f64).sqrt() };
        Ok(if rms <= 1e-9 { f32::NEG_INFINITY } else { 20.0 * rms.log10() as f32 })
    }

    fn show(r: anyhow::Result<f32>) -> String {
        match r {
            Ok(db) if db.is_finite() => format!("{db:6.1} dBFS"),
            Ok(_) => "silent".into(),
            Err(e) => format!("error: {e}"),
        }
    }

    pub fn run() -> anyhow::Result<()> {
        initialize_mta().ok()?;
        let mut targets: Vec<String> = std::env::args().skip(1).collect();
        if targets.is_empty() {
            targets = vec!["chrome.exe".into(), "msedge.exe".into(), "Discord.exe".into()];
        }
        let procs: HashMap<u32, Proc> = processes()?.into_iter().map(|p| (p.pid, p)).collect();
        let sess = sessions()?;
        println!("== render sessions (default device)");
        for (pid, st, peak) in &sess {
            let name = procs.get(pid).map(|p| p.name.as_str()).unwrap_or("?");
            println!("  pid {pid:6} {name:24} {st:?} peak {peak:.3}");
        }

        for exe in &targets {
            let mine: Vec<&Proc> = procs.values().filter(|p| p.name.eq_ignore_ascii_case(exe)).collect();
            println!("\n== {exe}: {} processes", mine.len());
            if mine.is_empty() {
                continue;
            }
            // Roots: processes of this exe whose parent is not the same exe.
            let roots: Vec<&Proc> = mine
                .iter()
                .copied()
                .filter(|p| procs.get(&p.ppid).map(|pp| !pp.name.eq_ignore_ascii_case(exe)).unwrap_or(true))
                .collect();
            for r in &roots {
                let parent = procs.get(&r.ppid).map(|p| p.name.clone()).unwrap_or("<exited>".into());
                println!("  root pid {} (parent {} {parent})", r.pid, r.ppid);
            }
            let mut sorted = mine.clone();
            sorted.sort_by_key(|p| p.pid);
            for p in &sorted {
                let s = sess.iter().find(|(pid, ..)| *pid == p.pid);
                let under: Vec<u32> = roots.iter().filter(|r| is_descendant(&procs, p.pid, r.pid)).map(|r| r.pid).collect();
                println!(
                    "    pid {:6} ppid {:6} {:40} under root {:?}{}",
                    p.pid,
                    p.ppid,
                    kind(&p.cmd),
                    under,
                    s.map(|(_, st, pk)| format!("  <- SESSION {st:?} peak {pk:.3}")).unwrap_or_default()
                );
            }
            // Sessions owned by any process of this app, or by a non-exe descendant of a root.
            let owners: Vec<u32> = sess
                .iter()
                .map(|(pid, ..)| *pid)
                .filter(|pid| *pid != 0 && (mine.iter().any(|p| p.pid == *pid) || roots.iter().any(|r| is_descendant(&procs, *pid, r.pid))))
                .collect();
            println!("  session owners: {owners:?}");
            for r in &roots {
                println!("  include-tree root {:6}            -> {}", r.pid, show(level(r.pid, true, 3.0)));
            }
            for o in &owners {
                println!("  include-tree session owner {:6}   -> {}", o, show(level(*o, true, 3.0)));
            }
        }
        // The basic "Share audio" toggle: everything except Rudá = exclude-tree on our own pid.
        println!("\n== exclude-tree on own pid {} (all except Rudá) -> {}", std::process::id(), show(level(std::process::id(), false, 3.0)));
        Ok(())
    }
}
