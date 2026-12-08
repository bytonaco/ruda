//! Share audio between two stepped engines: the Sharer's capture and Opus,
//! datagrams over a pretend link, the Viewer's jitter buffer and mix.

use ruda_capture::audio::AudioCapture;
use ruda_capture::audio_apps::AppKey;
use ruda_capture::fake::FakeAudioCapture;
use ruda_media::Backend;
use ruda_media::{
    FakeBackend, FakeFaults, MediaEngine, MediaEvent, ScriptedBackend, ShareSettings,
};
use ruda_proto::{DATAGRAM_AUDIO, EndpointId, Preset, ShareId, decode_audio};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SHARE: ShareId = ShareId(9);
const VIEWER: EndpointId = EndpointId([2; 32]);
const MS: Duration = Duration::from_millis(1);

fn ms(t: u64) -> Duration {
    Duration::from_millis(t)
}

fn settings(audio: bool) -> ShareSettings {
    let mut s = ShareSettings::from_preset(Preset::Balanced);
    s.audio = audio;
    s
}

fn energy(pcm: &[f32]) -> f32 {
    pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len().max(1) as f32
}

/// Runs both engines for `ms` in 5 ms steps. `deliver` decides whether an
/// audio datagram sent at time `t` (ms) arrives; the Viewer plays 5 ms per
/// step. Returns the energy of what was played, per step.
fn run(
    sharer: &mut MediaEngine<FakeBackend>,
    viewer: &mut MediaEngine<FakeBackend>,
    from_ms: u64,
    to_ms: u64,
    deliver: impl Fn(u64, usize) -> bool,
) -> Vec<f32> {
    let mut heard = Vec::new();
    let mut n = 0;
    for t in (from_ms..to_ms).step_by(5) {
        let now = ms(t);
        sharer.step(now).unwrap();
        for (to, bytes) in sharer.outgoing_audio() {
            assert_eq!(to, VIEWER);
            assert_eq!(bytes[0], DATAGRAM_AUDIO);
            n += 1;
            if deliver(t, n) {
                viewer.receive_datagram(now + 3 * MS, to, &bytes);
            }
        }
        let mut out = vec![0.0; 480];
        viewer.pull_audio(now, &mut out);
        heard.push(energy(&out));
    }
    heard
}

fn pair(audio: bool) -> (MediaEngine<FakeBackend>, MediaEngine<FakeBackend>) {
    let mut sharer = MediaEngine::new(FakeBackend);
    let mut viewer = MediaEngine::new(FakeBackend);
    sharer.start_share_with(SHARE, &settings(audio)).unwrap();
    sharer.add_viewer(SHARE, VIEWER);
    viewer.watch(SHARE).unwrap();
    (sharer, viewer)
}

#[test]
fn has_audio_follows_the_toggle() {
    for audio in [false, true] {
        let mut sharer = MediaEngine::new(FakeBackend);
        sharer.start_share_with(SHARE, &settings(audio)).unwrap();
        let Some(MediaEvent::ShareState(state)) = sharer.poll_event() else {
            panic!("no ShareState")
        };
        assert_eq!(state.has_audio, audio);
        assert_eq!(sharer.share().unwrap().state().has_audio, audio);
    }
}

#[test]
fn audio_is_off_by_default_and_never_makes_a_preset_custom() {
    assert!(!ShareSettings::default().audio);
    let on = settings(true);
    assert_eq!(on.preset(), Preset::Balanced);
    assert_eq!(on.back_to(), None);
}

#[test]
fn without_the_toggle_nothing_is_sent() {
    let (mut sharer, mut viewer) = pair(false);
    let heard = run(&mut sharer, &mut viewer, 0, 500, |_, _| true);
    assert!(heard.iter().all(|e| *e == 0.0));
}

#[test]
fn a_viewer_hears_the_share() {
    let (mut sharer, mut viewer) = pair(true);
    let heard = run(&mut sharer, &mut viewer, 0, 1000, |_, _| true);
    // After the buffer fills, sound plays without a break.
    let tail = &heard[heard.len() / 2..];
    assert!(tail.iter().all(|e| *e > 0.01), "{tail:?}");
    let stats = viewer.audio_stats(SHARE).unwrap();
    assert_eq!(stats.concealed, 0);
    assert!(stats.played > 80);
}

#[test]
fn only_subscribed_viewers_get_audio() {
    let (mut sharer, _viewer) = pair(true);
    sharer.remove_viewer(SHARE, VIEWER);
    sharer.step(500 * MS).unwrap();
    assert!(sharer.outgoing_audio().is_empty());
}

#[test]
fn a_lost_packet_is_recovered_without_a_gap() {
    let (mut sharer, mut viewer) = pair(true);
    run(&mut sharer, &mut viewer, 0, 1000, |_, n| n != 40);
    let stats = viewer.audio_stats(SHARE).unwrap();
    assert_eq!((stats.recovered, stats.concealed), (1, 0));
}

#[test]
fn muting_is_local_and_unmuting_resumes() {
    let (mut sharer, mut viewer) = pair(true);
    run(&mut sharer, &mut viewer, 0, 500, |_, _| true);
    viewer.set_audio_muted(SHARE, true);
    assert!(viewer.audio_muted(SHARE));
    let heard = run(&mut sharer, &mut viewer, 500, 800, |_, _| true);
    assert!(heard.iter().all(|e| *e == 0.0));
    viewer.set_audio_muted(SHARE, false);
    let heard = run(&mut sharer, &mut viewer, 800, 1300, |_, _| true);
    assert!(heard.last().is_some_and(|e| *e > 0.01));
}

#[test]
fn a_dropped_link_mutes_audio_at_once() {
    let (mut sharer, mut viewer) = pair(true);
    run(&mut sharer, &mut viewer, 0, 500, |_, _| true);
    viewer.stalled(SHARE, 500 * MS);
    viewer.step(500 * MS).unwrap();
    let mut out = vec![0.0; 480];
    viewer.pull_audio(505 * MS, &mut out);
    assert_eq!(energy(&out), 0.0);
}

#[test]
fn audio_catches_up_instead_of_delaying() {
    let (mut sharer, mut viewer) = pair(true);
    // The Viewer's playout stalls for 400 ms while audio keeps arriving.
    for t in (0..400).step_by(5) {
        sharer.step(ms(t)).unwrap();
        for (to, bytes) in sharer.outgoing_audio() {
            viewer.receive_datagram(ms(t) + 3 * MS, to, &bytes);
        }
    }
    let mut out = vec![0.0; 480];
    viewer.pull_audio(400 * MS, &mut out);
    assert!(viewer.audio_stats(SHARE).unwrap().dropped_for_lag > 20);
}

#[test]
fn audio_packets_carry_the_capture_clock() {
    let (mut sharer, _viewer) = pair(true);
    sharer.step(100 * MS).unwrap();
    let stamps: Vec<u64> = sharer
        .outgoing_audio()
        .iter()
        .map(|(_, b)| decode_audio(b).unwrap().capture_ts_us)
        .collect();
    assert_eq!(stamps.len(), 10);
    assert!(stamps.windows(2).all(|w| w[1] - w[0] == 10_000));
}

fn scripted(faults: &FakeFaults) -> MediaEngine<ScriptedBackend> {
    let mut sharer = MediaEngine::new(ScriptedBackend::new(faults.clone()));
    sharer.start_share_with(SHARE, &settings(true)).unwrap();
    sharer.add_viewer(SHARE, VIEWER);
    sharer
}

fn drain(sharer: &mut MediaEngine<ScriptedBackend>) -> Vec<MediaEvent> {
    std::iter::from_fn(|| sharer.poll_event()).collect()
}

#[test]
fn a_loopback_error_drops_audio_and_says_so_while_video_goes_on() {
    let faults = FakeFaults::new();
    let mut sharer = scripted(&faults);
    // The test plays the transport: it takes video as it is made, so the
    // first IDR is not overwritten by a delta.
    for t in (0..40).step_by(5) {
        sharer.step(ms(t)).unwrap();
        assert!(!sharer.outgoing(ms(t)).is_empty() || t > 0);
    }
    assert!(sharer.share().unwrap().state().has_audio);
    drain(&mut sharer);

    faults.fail_audio();
    sharer.step(40 * MS).unwrap();
    let events = drain(&mut sharer);
    assert!(
        events.contains(&MediaEvent::AudioStopped { share_id: SHARE }),
        "{events:?}"
    );
    // The Share is told it has no audio any more.
    assert!(!sharer.share().unwrap().state().has_audio);
    // The toast fires once.
    sharer.step(45 * MS).unwrap();
    assert!(!drain(&mut sharer).contains(&MediaEvent::AudioStopped { share_id: SHARE }));
    // Video carries on; audio does not.
    let mut video = 0;
    for t in (50..400).step_by(5) {
        sharer.step(ms(t)).unwrap();
        video += sharer.outgoing(ms(t)).len();
    }
    assert!(video > 0, "no video after the audio stopped");
    assert!(sharer.outgoing_audio().is_empty());
}

#[test]
fn audio_that_cannot_start_says_so_too() {
    let faults = FakeFaults::new();
    faults.fail_audio();
    let mut sharer = MediaEngine::new(ScriptedBackend::new(faults));
    sharer.start_share_with(SHARE, &settings(true)).unwrap();
    assert!(drain(&mut sharer).contains(&MediaEvent::AudioStopped { share_id: SHARE }));
    assert!(!sharer.share().unwrap().state().has_audio);
}

/// A backend that remembers which apps each audio capture was asked for:
/// `None` for all audio.
#[derive(Clone, Default)]
struct AppsBackend(Arc<Mutex<Vec<Option<Vec<String>>>>>);

impl Backend for AppsBackend {
    type Capture = ruda_capture::fake::FakeCapture;
    type Encoder = ruda_codec::fake::FakeEncoder;
    type Decoder = ruda_codec::fake::FakeDecoder;

    fn capture(&mut self, preset: Preset) -> Result<Self::Capture, ruda_media::Error> {
        FakeBackend.capture(preset)
    }

    fn encoder(
        &mut self,
        preset: Preset,
        size: (u32, u32),
    ) -> Result<Self::Encoder, ruda_media::Error> {
        FakeBackend.encoder(preset, size)
    }

    fn decoder(&mut self) -> Result<Self::Decoder, ruda_media::Error> {
        FakeBackend.decoder()
    }

    fn audio_capture(
        &mut self,
        _: &ShareSettings,
    ) -> Result<Box<dyn AudioCapture>, ruda_media::Error> {
        self.0.lock().unwrap().push(None);
        Ok(Box::new(FakeAudioCapture::new()))
    }

    fn app_audio_capture(
        &mut self,
        _: &ShareSettings,
        apps: &BTreeSet<AppKey>,
    ) -> Result<Box<dyn AudioCapture>, ruda_media::Error> {
        let keys = apps.iter().map(|k| k.0.clone()).collect();
        self.0.lock().unwrap().push(Some(keys));
        Ok(Box::new(FakeAudioCapture::new()))
    }
}

fn keys(names: &[&str]) -> BTreeSet<AppKey> {
    names.iter().map(|n| AppKey((*n).into())).collect()
}

#[test]
fn per_app_audio_captures_the_checked_apps_and_follows_changes_mid_share() {
    let backend = AppsBackend::default();
    let mut sharer = MediaEngine::new(backend.clone());
    sharer.set_audio_apps(Some(keys(&["discord"])));
    sharer.start_share_with(SHARE, &settings(true)).unwrap();
    assert!(sharer.share().unwrap().state().has_audio);
    // Checking another app while sharing taps again; the same set does not.
    sharer.set_audio_apps(Some(keys(&["discord", "spotify"])));
    sharer.set_audio_apps(Some(keys(&["discord", "spotify"])));
    // Back to all audio.
    sharer.set_audio_apps(None);
    let owned = |v: &[&str]| Some(v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert_eq!(
        *backend.0.lock().unwrap(),
        [owned(&["discord"]), owned(&["discord", "spotify"]), None]
    );
    assert!(sharer.share().unwrap().state().has_audio);
}
