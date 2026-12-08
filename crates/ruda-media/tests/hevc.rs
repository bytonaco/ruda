//! HEVC in the media pipeline: the Codec setting, a Share that starts on
//! HEVC and falls back to H.264, and a Viewer that gives up on HEVC.

use ruda_capture::GpuFrame;
use ruda_codec::{Decoder, Error as CodecError};
use ruda_media::{CodecChoice, FakeBackend, MediaEngine, MediaEvent, ShareReceiver, ShareSettings};
use ruda_proto::{Codec, EndpointId, KeyframeReason, ShareId, ShareStatus};
use std::time::Duration;

const SHARE: ShareId = ShareId(9);
const VIEWER: EndpointId = EndpointId([2; 32]);
const MS: Duration = Duration::from_millis(1);

fn hevc_settings() -> ShareSettings {
    let mut s = ShareSettings::default();
    s.codec = CodecChoice::Hevc;
    s
}

/// Runs both engines for `ms` milliseconds, handing frames from the Sharer
/// to the Viewer; returns the frame ids the Viewer showed.
fn run(
    sharer: &mut MediaEngine<FakeBackend>,
    viewer: &mut MediaEngine<FakeBackend>,
    from: u64,
    ms: u64,
) -> Vec<u64> {
    let mut shown = Vec::new();
    for t in (from..from + ms).step_by(5) {
        let now = MS * t as u32;
        sharer.step(now).unwrap();
        for (_, out) in sharer.outgoing(now) {
            viewer.receive(now, &out.bytes);
        }
        if let Some(GpuFrame::Fake { frame_id, .. }) =
            viewer.display(SHARE).and_then(|d| d.take(now))
        {
            shown.push(frame_id);
        }
    }
    shown
}

#[test]
fn auto_is_h264_and_hevc_is_asked_for() {
    assert_eq!(CodecChoice::default(), CodecChoice::Auto);
    assert_eq!(CodecChoice::Auto.requested(), Codec::H264);
    assert_eq!(CodecChoice::H264.requested(), Codec::H264);
    assert_eq!(CodecChoice::Hevc.requested(), Codec::Hevc);
    // A codec choice is an advanced change: the preset turns Custom.
    assert_eq!(hevc_settings().preset(), ruda_proto::Preset::Custom);
    // Auto and an explicit H.264 are different settings but both H.264.
    let mut s = ShareSettings::default();
    s.codec = CodecChoice::H264;
    assert_eq!(s.requested_codec(), Codec::H264);
}

#[test]
fn a_hevc_share_announces_hevc_and_a_hevc_viewer_decodes_it() {
    let mut sharer = MediaEngine::new(FakeBackend);
    let mut viewer = MediaEngine::new(FakeBackend);
    sharer.start_share_with(SHARE, &hevc_settings()).unwrap();
    assert_eq!(sharer.share().unwrap().state().codec, Codec::Hevc);
    let Some(MediaEvent::ShareState(state)) = sharer.poll_event() else {
        panic!("no ShareState event")
    };
    assert_eq!(state.codec, Codec::Hevc);
    sharer.add_viewer(SHARE, VIEWER);
    viewer.watch_codec(SHARE, Codec::Hevc).unwrap();
    let shown = run(&mut sharer, &mut viewer, 0, 400);
    assert!(shown.len() > 5, "{shown:?}");
    assert_eq!(viewer.decode_errors(), 0);
}

#[test]
fn switching_to_h264_bumps_the_generation_and_restarts_on_an_idr() {
    let mut sharer = MediaEngine::new(FakeBackend);
    let mut viewer = MediaEngine::new(FakeBackend);
    sharer.start_share_with(SHARE, &hevc_settings()).unwrap();
    while sharer.poll_event().is_some() {}
    sharer.add_viewer(SHARE, VIEWER);
    viewer.watch_codec(SHARE, Codec::Hevc).unwrap();
    let before = run(&mut sharer, &mut viewer, 0, 300);
    assert!(!before.is_empty());
    let idrs = sharer.share().unwrap().keyframes();

    sharer.switch_codec(SHARE, Codec::H264).unwrap();
    let Some(MediaEvent::ShareState(state)) = sharer.poll_event() else {
        panic!("no ShareState event")
    };
    assert_eq!(
        (state.codec, state.generation, state.state),
        (Codec::H264, 1, ShareStatus::Live)
    );
    // The Viewer retargets once it hears the new ShareState.
    viewer.retarget(SHARE, Codec::H264).unwrap();
    let after = run(&mut sharer, &mut viewer, 300, 400);
    assert!(
        after.last() > before.last(),
        "frames go on after the switch"
    );
    assert!(sharer.share().unwrap().keyframes() > idrs, "an IDR follows");
    assert_eq!(viewer.decode_errors(), 0);
}

/// Fails every keyframe, as a decoder whose extension was uninstalled.
struct Broken;

impl Decoder for Broken {
    fn decode(&mut self, _: &[u8]) -> Result<GpuFrame, CodecError> {
        Err(CodecError::Backend("no HEVC".into()))
    }
}

#[test]
fn a_viewer_that_keeps_failing_gives_up_after_the_retry_budget() {
    let mut sharer = MediaEngine::new(FakeBackend);
    sharer.start_share_with(SHARE, &hevc_settings()).unwrap();
    sharer.add_viewer(SHARE, VIEWER);
    let mut receiver = ShareReceiver::new(SHARE, Broken);
    let mut asked = 0;
    let mut gave_up_at = None;
    // An IDR every 500 ms, the Sharer's merge window, answers each ask.
    for t in (0..8000).step_by(5) {
        let now = MS * t;
        sharer.step(now).unwrap();
        for (_, out) in sharer.outgoing(now) {
            let outcome = receiver.receive(now, &out.bytes);
            if outcome.keyframe_needed == Some(KeyframeReason::DecoderReset) {
                asked += 1;
                sharer.keyframe_request(SHARE);
            }
            if outcome.gave_up && gave_up_at.is_none() {
                gave_up_at = Some(now);
            }
        }
    }
    // Three retries, then the fourth failure inside 10 s is the last.
    assert_eq!(asked, 3, "{asked} IDR requests");
    let at = gave_up_at.expect("gave up");
    assert!(at < Duration::from_secs(10), "{at:?}");
}

#[test]
fn failures_spread_over_more_than_ten_seconds_never_exhaust_the_budget() {
    let mut sharer = MediaEngine::new(FakeBackend);
    sharer.start_share_with(SHARE, &hevc_settings()).unwrap();
    sharer.add_viewer(SHARE, VIEWER);
    let mut receiver = ShareReceiver::new(SHARE, Broken);
    let mut gave_up = false;
    for t in (0..60_000).step_by(5) {
        let now = MS * t;
        sharer.step(now).unwrap();
        for (_, out) in sharer.outgoing(now) {
            gave_up |= receiver.receive(now, &out.bytes).gave_up;
        }
        // Keyframes only every 6 s: at most three failures in any ten seconds.
        if t % 6000 == 0 {
            sharer.keyframe_request(SHARE);
        }
    }
    assert!(!gave_up);
}
