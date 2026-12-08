//! Per-preset latency statistics and budgets for `ruda-bench`.
//!
//! The bench times each frame from its capture stamp to the moment the
//! Viewer's decoder hands it over, on one pipeline clock, over an
//! in-process loopback. That covers encode, wire framing, decode and the
//! decoder-to-display handoff; the drawn-pixel-to-capture and render-wait
//! stages of the latency-loop prototype's glass-to-glass number are outside
//! it (see `docs/testing.md`).

use ruda_proto::Preset;
use std::time::Duration;

/// Which platform's budget table applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Windows,
}

impl Os {
    pub fn current() -> Option<Os> {
        if cfg!(target_os = "macos") {
            Some(Os::MacOs)
        } else if cfg!(target_os = "windows") {
            Some(Os::Windows)
        } else {
            None
        }
    }
}

/// Upper bounds, in milliseconds, for one preset on one platform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Budget {
    pub p50_ms: f64,
    pub p95_ms: f64,
}

/// Recorded budgets for the capture-to-decoded latency on loopback.
///
/// Derived from the latency-loop prototype (M4 Mac: glass-to-glass p50 58-66,
/// p95 66-75 ms, release budget about 70 ms; NVIDIA Windows box: p50 17,
/// p95 18 ms, release budget about 25 ms) by taking the release p50 budget
/// less the stages the bench cannot see (macOS: ScreenCaptureKit
/// draw-to-capture about 30 ms; Windows: about 9 ms draw-to-capture plus
/// about 5 ms render and readback), and leaving p95 about 1.5x p50.
/// `Custom` has no budget.
pub fn budget(os: Os, preset: Preset) -> Option<Budget> {
    let (p50_ms, p95_ms) = match (os, preset) {
        (_, Preset::Custom) => return None,
        (Os::MacOs, _) => (40.0, 60.0),
        (Os::Windows, Preset::Smooth) => (11.0, 17.0),
        (Os::Windows, _) => (12.0, 18.0),
    };
    Some(Budget { p50_ms, p95_ms })
}

/// Percentiles of one run, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stats {
    pub count: usize,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

/// Nearest-rank percentiles of `samples`; `None` when there are none.
pub fn summarize(samples: &[Duration]) -> Option<Stats> {
    if samples.is_empty() {
        return None;
    }
    let mut ms: Vec<f64> = samples.iter().map(|d| d.as_secs_f64() * 1e3).collect();
    ms.sort_by(f64::total_cmp);
    let rank = |p: f64| ms[((p * ms.len() as f64).ceil() as usize).clamp(1, ms.len()) - 1];
    Some(Stats {
        count: ms.len(),
        p50_ms: rank(0.50),
        p95_ms: rank(0.95),
        max_ms: ms[ms.len() - 1],
    })
}

/// What a run broke, one line per bound; empty when it is within budget.
pub fn violations(stats: &Stats, budget: &Budget) -> Vec<String> {
    let mut out = Vec::new();
    if stats.p50_ms > budget.p50_ms {
        out.push(format!(
            "p50 {:.1} ms over budget {:.1} ms",
            stats.p50_ms, budget.p50_ms
        ));
    }
    if stats.p95_ms > budget.p95_ms {
        out.push(format!(
            "p95 {:.1} ms over budget {:.1} ms",
            stats.p95_ms, budget.p95_ms
        ));
    }
    out
}

/// Parses `smooth`, `balanced` or `light`.
pub fn parse_preset(name: &str) -> Option<Preset> {
    match name {
        "smooth" => Some(Preset::Smooth),
        "balanced" => Some(Preset::Balanced),
        "light" => Some(Preset::Light),
        _ => None,
    }
}

pub fn preset_name(preset: Preset) -> &'static str {
    match preset {
        Preset::Smooth => "smooth",
        Preset::Balanced => "balanced",
        Preset::Light => "light",
        Preset::Custom => "custom",
    }
}

pub const PRESETS: [Preset; 3] = [Preset::Smooth, Preset::Balanced, Preset::Light];

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: &[u64]) -> Vec<Duration> {
        v.iter().map(|&m| Duration::from_millis(m)).collect()
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        let s = summarize(&ms(&(1..=100).collect::<Vec<_>>())).unwrap();
        assert_eq!(
            (s.count, s.p50_ms, s.p95_ms, s.max_ms),
            (100, 50.0, 95.0, 100.0)
        );
    }

    #[test]
    fn a_single_sample_is_every_percentile() {
        let s = summarize(&ms(&[7])).unwrap();
        assert_eq!((s.p50_ms, s.p95_ms, s.max_ms), (7.0, 7.0, 7.0));
    }

    #[test]
    fn no_samples_have_no_stats() {
        assert_eq!(summarize(&[]), None);
    }

    #[test]
    fn a_run_over_budget_names_each_broken_bound() {
        let b = Budget {
            p50_ms: 10.0,
            p95_ms: 20.0,
        };
        let ok = Stats {
            count: 1,
            p50_ms: 10.0,
            p95_ms: 20.0,
            max_ms: 30.0,
        };
        assert!(violations(&ok, &b).is_empty());
        let bad = Stats {
            p50_ms: 11.0,
            p95_ms: 21.0,
            ..ok
        };
        assert_eq!(violations(&bad, &b).len(), 2);
        let p95_only = Stats { p95_ms: 21.0, ..ok };
        assert_eq!(violations(&p95_only, &b).len(), 1);
    }

    #[test]
    fn every_preset_but_custom_has_a_budget_per_platform() {
        for os in [Os::MacOs, Os::Windows] {
            for p in PRESETS {
                let b = budget(os, p).unwrap();
                assert!(b.p50_ms < b.p95_ms);
            }
            assert_eq!(budget(os, Preset::Custom), None);
        }
        // Release budgets are about 70 ms (macOS) and 25 ms (Windows) p50
        // glass to glass; the bench's share stays inside them.
        assert!(budget(Os::MacOs, Preset::Balanced).unwrap().p50_ms <= 70.0);
        assert!(budget(Os::Windows, Preset::Balanced).unwrap().p50_ms <= 25.0);
    }

    #[test]
    fn preset_names_round_trip() {
        for p in PRESETS {
            assert_eq!(parse_preset(preset_name(p)), Some(p));
        }
        assert_eq!(parse_preset("custom"), None);
    }
}
