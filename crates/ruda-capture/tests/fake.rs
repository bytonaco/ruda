use ruda_capture::fake::FakeCapture;
use ruda_capture::{Capture, GpuFrame};
use std::time::Duration;

const MS: Duration = Duration::from_millis(1);

fn ids(cap: &mut FakeCapture, times: &[u64]) -> Vec<Option<u64>> {
    times
        .iter()
        .map(|&t| {
            cap.poll(MS * t as u32).unwrap().map(|f| match f {
                GpuFrame::Fake { frame_id, .. } => frame_id,
                #[allow(unreachable_patterns)]
                _ => panic!("not a fake frame"),
            })
        })
        .collect()
}

#[test]
fn produces_one_frame_per_interval() {
    let mut cap = FakeCapture::new(50); // 20 ms
    assert_eq!(
        ids(&mut cap, &[0, 5, 20, 25, 40]),
        [Some(0), None, Some(1), None, Some(2)]
    );
}

#[test]
fn late_poll_yields_only_the_latest_frame() {
    let mut cap = FakeCapture::new(50);
    assert!(cap.poll(Duration::ZERO).unwrap().is_some());
    let Some(GpuFrame::Fake { capture_ts_us, .. }) = cap.poll(65 * MS).unwrap() else {
        panic!("frame due")
    };
    assert_eq!(capture_ts_us, 60_000);
    assert_eq!(cap.poll(70 * MS).unwrap(), None);
}
