use super::{App, AppKey, Grouping, Process, group_all};
use crate::Error;
use crate::audio::{AudioCapture, PcmChunk};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// stamp, padded with silence, and clamped to -1..1.
pub fn mix(streams: Vec<Vec<PcmChunk>>) -> Vec<PcmChunk> {
    let mut streams: Vec<Vec<PcmChunk>> = streams.into_iter().filter(|s| !s.is_empty()).collect();
    if streams.len() <= 1 {
        return streams.pop().unwrap_or_default();
    }
    let start = streams
        .iter()
        .map(|s| s[0].capture_ts_us)
        .min()
        .unwrap_or_default();
    let mut out: Vec<f32> = Vec::new();
    for stream in streams {
        let samples = stream.into_iter().flat_map(|c| c.samples);
        for (i, s) in samples.enumerate() {
            if i < out.len() {
                out[i] += s;
            } else {
                out.push(s);
            }
        }
    }
    for s in &mut out {
        *s = s.clamp(-1.0, 1.0);
    }
    vec![PcmChunk {
        capture_ts_us: start,
        samples: out,
    }]
}

/// How often a per-app capture re-reads the process table: how late a
/// relaunched app, or a helper that starts, joins the mix.
pub const RESCAN: Duration = Duration::from_secs(1);

/// What a platform gives a per-app capture.
pub trait AppAudio: Send {
    /// What one tap captures: a process-tree root on Windows, a set of
    /// audio processes on macOS.
    type Target: Clone + Ord + Send;
    fn grouping(&self) -> Grouping;
    /// Every process now. Window and playing flags may be left false.
    fn processes(&mut self) -> Result<Vec<Process>, Error>;
    /// The taps that cover `apps`, the checked ones running now.
    fn targets(&mut self, apps: &[App]) -> Vec<Self::Target>;
    fn open(&mut self, target: &Self::Target) -> Result<Box<dyn AudioCapture>, Error>;
}

/// A capture of only the checked apps' sound, mixed. System sounds are
/// left out. A checked app that quits drops from the mix silently and is
/// tapped again when it relaunches; a tap that fails to open is retried
/// at the next rescan.
pub struct PerAppCapture<P: AppAudio> {
    platform: P,
    checked: BTreeSet<AppKey>,
    own_pid: u32,
    taps: BTreeMap<P::Target, Box<dyn AudioCapture>>,
    scanned: Option<Duration>,
}

impl<P: AppAudio> PerAppCapture<P> {
    /// Captures the apps in `checked`, never `own_pid`'s.
    pub fn new(platform: P, checked: BTreeSet<AppKey>, own_pid: u32) -> Self {
        PerAppCapture {
            platform,
            checked,
            own_pid,
            taps: BTreeMap::new(),
            scanned: None,
        }
    }

    fn rescan(&mut self) {
        // A table that cannot be read keeps the taps as they are.
        let Ok(processes) = self.platform.processes() else {
            return;
        };
        let apps: Vec<App> = group_all(&processes, self.platform.grouping(), self.own_pid)
            .into_iter()
            .filter(|a| self.checked.contains(&a.key))
            .collect();
        let want: BTreeSet<P::Target> = self.platform.targets(&apps).into_iter().collect();
        self.taps.retain(|t, _| want.contains(t));
        for target in want {
            if !self.taps.contains_key(&target)
                && let Ok(tap) = self.platform.open(&target)
            {
                self.taps.insert(target, tap);
            }
        }
    }
}

impl<P: AppAudio> AudioCapture for PerAppCapture<P> {
    fn poll(&mut self, now: Duration) -> Result<Vec<PcmChunk>, Error> {
        if self
            .scanned
            .is_none_or(|at| now.saturating_sub(at) >= RESCAN)
        {
            self.scanned = Some(now);
            self.rescan();
        }
        let mut streams = Vec::with_capacity(self.taps.len());
        // A tap that fails belongs to an app that quit: it leaves quietly.
        self.taps.retain(|_, tap| match tap.poll(now) {
            Ok(chunks) => {
                streams.push(chunks);
                true
            }
            Err(_) => false,
        });
        Ok(mix(streams))
    }
}
