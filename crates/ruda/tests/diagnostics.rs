//! Clock sync, the glass-to-glass readout and the report text.

use ruda::diagnostics::{ClockSync, Report, glass_to_glass, tail};
use ruda::state::Snapshot;
use std::time::Duration;

#[test]
fn the_quickest_exchange_sets_the_offset() {
    let mut sync = ClockSync::default();
    assert_eq!(sync.best(), None);
    // Remote clock is 1000 us ahead. A slow exchange with a lopsided path
    // reads 1900; a quick symmetric one reads 1000.
    sync.observe(0, 2_400, 2_400, 1_000);
    sync.observe(10_000, 11_050, 11_060, 10_110);
    let best = sync.best().unwrap();
    assert_eq!(best.rtt_us, 100);
    assert_eq!(best.offset_us, 1_000);
}

#[test]
fn an_old_exchange_ages_out_of_the_window() {
    let mut sync = ClockSync::default();
    sync.observe(0, 1_000, 1_000, 10); // rtt 10, offset ~ 995
    for i in 1..=8u64 {
        let t0 = i * 1_000_000;
        sync.observe(t0, t0 + 5_050, t0 + 5_050, t0 + 100);
    }
    assert_eq!(sync.best().unwrap().offset_us, 5_000);
}

#[test]
fn a_reply_that_came_before_the_ask_is_ignored() {
    let mut sync = ClockSync::default();
    sync.observe(500, 0, 0, 100);
    assert_eq!(sync.best(), None);
}

#[test]
fn glass_to_glass_moves_the_capture_onto_our_clock() {
    // Captured at 5_000 us on a clock 1_000 us ahead of ours: 4_000 us ours.
    // Shown at 30_000 us.
    assert_eq!(
        glass_to_glass(5_000, 30_000, 1_000),
        Duration::from_micros(26_000)
    );
    // A clock behind ours.
    assert_eq!(
        glass_to_glass(5_000, 30_000, -1_000),
        Duration::from_micros(24_000)
    );
    // Never negative.
    assert_eq!(glass_to_glass(50_000, 30_000, 0), Duration::ZERO);
}

#[test]
fn tail_keeps_whole_lines_from_the_end() {
    assert_eq!(tail("a\nb\nc\n", 100), "a\nb\nc\n");
    assert_eq!(tail("aaaa\nbbbb\ncccc\n", 8), "cccc\n");
    assert_eq!(tail("héllo wörld", 4), "rld");
}

#[test]
fn an_empty_report_still_says_what_build_it_is() {
    let text = Report {
        snapshot: Snapshot::default(),
        glass_to_glass: Vec::new(),
        encoders: Vec::new(),
        log_level: "info".into(),
        log_dir: None,
        log_tail: String::new(),
    }
    .to_text();
    let head = format!("Rudá {} (protocol v1.0)\n", env!("CARGO_PKG_VERSION"));
    assert!(text.starts_with(&head), "{text}");
    assert!(text.contains("State: home"));
    assert!(text.contains("Log level: info"));
}

#[test]
fn the_report_lists_each_opened_encoder_and_what_it_refused() {
    let text = Report {
        snapshot: Snapshot::default(),
        glass_to_glass: Vec::new(),
        encoders: vec!["Video encoder X (H264) refused: GOP length".into()],
        log_level: "info".into(),
        log_dir: None,
        log_tail: String::new(),
    }
    .to_text();
    assert!(
        text.contains("Video encoder X (H264) refused: GOP length\n"),
        "{text}"
    );
}
