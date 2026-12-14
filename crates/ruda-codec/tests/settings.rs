//! Which encoder settings a driver took: the GOP fallback, the line for
//! the log and the list the diagnostics report.

use ruda_codec::settings::{GOP_LENGTH, Recorder, opened, record_opened};

// Explicit and very large: 0 would let the encoder choose.
const _: () = assert!(GOP_LENGTH >= 1 << 24);

#[test]
fn accepted_gop_is_the_explicit_value() {
    let mut tried = Vec::new();
    let mut rec = Recorder::new("gop-ok");
    rec.gop(|v| {
        tried.push(v);
        true
    });
    assert_eq!(tried, [GOP_LENGTH]);
    assert!(rec.finish().refused.is_empty());
}

#[test]
fn refused_gop_falls_back_to_zero_and_is_named() {
    let mut tried = Vec::new();
    let mut rec = Recorder::new("gop-refused");
    rec.gop(|v| {
        tried.push(v);
        v == 0
    });
    assert_eq!(tried, [GOP_LENGTH, 0]);
    assert_eq!(rec.finish().refused, ["GOP length"]);
}

#[test]
fn recorder_names_each_refused_setting_in_order() {
    let mut rec = Recorder::new("two-refused");
    assert!(rec.set("low latency", true));
    assert!(!rec.set("temporal layers", false));
    rec.gop(|_| false);
    let s = rec.finish();
    assert_eq!(s.refused, ["temporal layers", "GOP length"]);
    assert_eq!(
        s.line(),
        "Video encoder two-refused refused: temporal layers, GOP length"
    );
}

#[test]
fn line_without_refusals_says_so() {
    let s = Recorder::new("all-ok").finish();
    assert_eq!(s.line(), "Video encoder all-ok refused: nothing");
}

#[test]
fn each_encoder_is_recorded_once() {
    let first = record_opened(Recorder::new("once-enc").finish());
    let again = record_opened(Recorder::new("once-enc").finish());
    assert!(first);
    assert!(!again);
    let n = opened().iter().filter(|s| s.name == "once-enc").count();
    assert_eq!(n, 1);
}
