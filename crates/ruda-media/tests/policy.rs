use ruda_media::{KEYFRAME_MERGE, KeyframeGate, Slot};
use std::time::Duration;

const MS: Duration = Duration::from_millis(1);

/// Feeds one frame every `interval` up to `until`, requesting keyframes at
/// `requests`; returns the times of frames encoded as IDR.
fn idr_times(requests: &[u64], interval: u64, until: u64) -> Vec<u64> {
    let mut gate = KeyframeGate::new();
    let mut idrs = Vec::new();
    for t in (0..=until).step_by(interval as usize) {
        for &r in requests {
            if r <= t && r > t.saturating_sub(interval) {
                gate.request();
            }
        }
        if gate.take(MS * t as u32) {
            idrs.push(t);
        }
    }
    idrs
}

#[test]
fn first_frame_is_an_idr() {
    assert_eq!(idr_times(&[], 10, 1000), [0]);
}

#[test]
fn a_request_after_the_merge_window_is_served_at_once() {
    assert_eq!(idr_times(&[700], 10, 1000), [0, 700]);
}

#[test]
fn requests_inside_the_window_merge_into_one_idr() {
    assert_eq!(KEYFRAME_MERGE, 500 * MS);
    assert_eq!(idr_times(&[100, 200, 300, 400], 10, 2000), [0, 500]);
    assert_eq!(
        idr_times(&[600, 610, 900, 1000, 1050], 10, 2000),
        [0, 600, 1100]
    );
}

#[test]
fn slot_keeps_only_the_latest_value() {
    let slot = Slot::new();
    assert_eq!(slot.put(1, Duration::ZERO), None);
    assert_eq!(slot.put(2, MS), Some(1));
    assert_eq!(slot.take(3 * MS), Some(2));
    assert_eq!(slot.take(4 * MS), None);
    let stats = slot.stats();
    assert_eq!(stats.displaced, 1);
    assert_eq!(stats.max_wait, 2 * MS);
}

#[test]
fn closed_slot_wakes_a_waiting_taker() {
    let slot = std::sync::Arc::new(Slot::<u32>::new());
    let s = slot.clone();
    let taker = std::thread::spawn(move || s.wait_take(Duration::from_secs(5), || Duration::ZERO));
    std::thread::sleep(Duration::from_millis(20));
    slot.close();
    assert_eq!(taker.join().unwrap(), None);
    assert!(slot.is_closed());
}
