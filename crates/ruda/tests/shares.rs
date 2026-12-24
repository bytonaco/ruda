//! Shares through the Room driver over the in-memory transport, with fake
//! capture and codecs: Share screen, Watch, frames shown, Stop sharing.

use ruda::session::RoomDriver;
use ruda::state::{Intent, Phase, RoomView, ShareProblem};
use ruda_media::{Backend, FakeBackend, MediaEngine, NoMedia};
use ruda_proto::{Caps, EndpointId, Invite};
use ruda_transport::mem::{MemEndpoint, MemNetwork};
use std::time::Duration;

const ANA: EndpointId = EndpointId([1; 32]);
const BIA: EndpointId = EndpointId([2; 32]);

struct World<B: Backend> {
    net: MemNetwork,
    ana: RoomDriver<MemEndpoint, B>,
    bia: RoomDriver<MemEndpoint, B>,
}

fn entropy(seed: u8) -> Box<dyn FnMut() -> [u8; 16] + Send> {
    let mut n = seed;
    Box::new(move || {
        n = n.wrapping_add(1);
        [n; 16]
    })
}

/// Ana's Room with Bia admitted.
fn room<B: Backend>(backend: impl Fn() -> B) -> World<B> {
    let net = MemNetwork::new(1);
    let ana = RoomDriver::with_media(net.endpoint(ANA), entropy(0), MediaEngine::new(backend()));
    let bia = RoomDriver::with_media(net.endpoint(BIA), entropy(100), MediaEngine::new(backend()));
    let mut w = World { net, ana, bia };
    w.ana
        .handle(w.now(), Intent::CreateRoom { name: "Ana".into() });
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    let name = "Bia".into();
    w.bia.handle(w.now(), Intent::Join { invite, name });
    w.run(100);
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(100);
    w
}

impl<B: Backend> World<B> {
    fn run(&mut self, ms: u64) {
        let end = self.net.now() + Duration::from_millis(ms);
        while self.net.now() < end {
            let t = self.net.now() + Duration::from_millis(5);
            self.net.advance_to(t);
            self.ana.poll(t);
            self.bia.poll(t);
        }
    }

    fn now(&self) -> Duration {
        self.net.now()
    }
}

fn view<T: ruda_transport::Transport, B: Backend>(s: &RoomDriver<T, B>) -> RoomView {
    match s.snapshot().phase {
        Phase::Room(room) => room,
        other => panic!("not in a Room: {other:?}"),
    }
}

#[test]
fn a_share_reaches_members_and_a_watcher_sees_its_frames() {
    let mut w = room(|| FakeBackend);
    w.ana.handle(w.now(), Intent::ShareScreen);
    w.run(100);
    assert!(view(&w.ana).sharing);
    let shares = view(&w.bia).shares;
    assert_eq!(shares.len(), 1);
    assert_eq!((shares[0].sharer, shares[0].watching), (ANA, false));
    assert_eq!(shares[0].name, "Ana");
    let share_id = shares[0].share_id;

    w.bia.handle(w.now(), Intent::Watch(share_id));
    // The IDR for a new Viewer waits out the 500 ms merge window.
    w.run(800);
    assert!(view(&w.bia).shares[0].watching);
    let display = w
        .bia
        .display(share_id)
        .expect("a decode for the watched Share");
    assert!(display.take(w.now()).is_some(), "a decoded frame to show");
    assert_eq!(view(&w.bia).member_ids, [ANA, BIA]);

    w.bia.handle(w.now(), Intent::Unwatch(share_id));
    w.run(50);
    assert!(!view(&w.bia).shares[0].watching);
    assert!(w.bia.display(share_id).is_none());
}

#[test]
fn the_sharer_counts_its_viewers() {
    let mut w = room(|| FakeBackend);
    w.ana.handle(w.now(), Intent::ShareScreen);
    w.run(100);
    assert_eq!(view(&w.ana).viewers, 0);
    let share_id = view(&w.bia).shares[0].share_id;

    w.bia.handle(w.now(), Intent::Watch(share_id));
    w.run(100);
    assert_eq!(view(&w.ana).viewers, 1);
    assert_eq!(view(&w.bia).viewers, 0);

    w.bia.handle(w.now(), Intent::Unwatch(share_id));
    w.run(100);
    assert_eq!(view(&w.ana).viewers, 0);
}

#[test]
fn stop_sharing_ends_the_share_for_everyone() {
    let mut w = room(|| FakeBackend);
    w.ana.handle(w.now(), Intent::ShareScreen);
    w.run(100);
    let share_id = view(&w.bia).shares[0].share_id;
    w.bia.handle(w.now(), Intent::Watch(share_id));
    w.run(100);
    w.ana.handle(w.now(), Intent::StopSharing);
    w.run(100);
    assert!(!view(&w.ana).sharing);
    assert!(view(&w.bia).shares.is_empty());
    assert!(w.bia.display(share_id).is_none());
}

#[test]
fn without_hardware_video_a_share_shows_why() {
    let mut w = room(|| NoMedia);
    w.ana.handle(w.now(), Intent::ShareScreen);
    w.run(100);
    let ana = view(&w.ana);
    assert!(!ana.sharing);
    assert_eq!(ana.share_error, Some(ShareProblem::NoHardware));
    assert!(view(&w.bia).shares.is_empty());
}

#[test]
fn custom_settings_start_a_custom_share_and_apply_keeps_it() {
    use ruda_media::{ResolutionCap, ShareSettings};
    use ruda_proto::Preset;
    let mut w = room(|| FakeBackend);
    let mut custom = ShareSettings::default();
    custom.cap = ResolutionCap::P720;
    w.ana.handle(w.now(), Intent::StartShare(custom));
    w.run(100);
    let ana = view(&w.ana);
    assert!(ana.sharing);
    assert_eq!(ana.share_settings, Some(custom));
    assert!(ana.share_started.is_some());
    let first = view(&w.bia).shares[0].share_id;
    w.bia.handle(w.now(), Intent::Watch(first));
    w.run(100);

    let smooth = ShareSettings::from_preset(Preset::Smooth);
    w.ana.handle(w.now(), Intent::ApplyShare(smooth));
    w.run(100);
    let ana = view(&w.ana);
    assert!(ana.sharing);
    assert_eq!(ana.share_settings.unwrap().preset(), Preset::Smooth);
    let shares = view(&w.bia).shares;
    assert_eq!(shares.len(), 1);
    // The same Share: Bia stays on it and sees the new picture.
    assert_eq!(shares[0].share_id, first);
    let display = w.bia.display(first).expect("still watching");
    let _ = display.take(w.now());
    w.run(200);
    assert!(display.take(w.now()).is_some());

    w.ana.handle(w.now(), Intent::StopSharing);
    w.run(100);
    assert_eq!(view(&w.ana).share_started, None);
}

#[test]
fn hevc_is_offered_only_when_both_ends_decode_it() {
    use ruda_media::{CodecChoice, ShareSettings};
    use ruda_proto::Codec;
    let mut w = room(|| FakeBackend);
    w.run(100);
    let hevc = view(&w.ana).hevc;
    assert!(hevc.available, "{hevc:?}");
    let mut settings = ShareSettings::default();
    settings.codec = CodecChoice::Hevc;
    w.ana.handle(w.now(), Intent::StartShare(settings));
    w.run(100);
    let shares = view(&w.bia).shares;
    assert_eq!(shares[0].codec, Codec::Hevc);
    // Bia decodes it, so watching works.
    w.bia.handle(w.now(), Intent::Watch(shares[0].share_id));
    w.run(900);
    let display = w.bia.display(shares[0].share_id).unwrap();
    assert!(display.take(w.now()).is_some());
}

#[test]
fn a_member_without_hevc_decode_keeps_the_share_on_h264_and_is_named() {
    use ruda_media::{CodecChoice, ShareSettings};
    use ruda_proto::Codec;
    // Ana has the hardware; Bia's device does not.
    let net = MemNetwork::new(1);
    let ana = RoomDriver::with_media(
        net.endpoint(ANA),
        entropy(0),
        MediaEngine::new(WithCaps(FakeBackend, Caps(3))),
    );
    let bia = RoomDriver::with_media(
        net.endpoint(BIA),
        entropy(100),
        MediaEngine::new(WithCaps(FakeBackend, Caps::empty())),
    );
    let mut w = World { net, ana, bia };
    w.ana
        .handle(w.now(), Intent::CreateRoom { name: "Ana".into() });
    let invite = Invite::parse(&w.ana.snapshot().invite().unwrap()).unwrap();
    w.bia.handle(
        w.now(),
        Intent::Join {
            invite,
            name: "Bia".into(),
        },
    );
    w.run(100);
    w.ana.handle(w.now(), Intent::Admit(BIA));
    w.run(100);
    let hevc = view(&w.ana).hevc;
    assert!(!hevc.available);
    assert_eq!(hevc.blockers, ["Bia"]);

    let mut settings = ShareSettings::default();
    settings.codec = CodecChoice::Hevc;
    w.ana.handle(w.now(), Intent::StartShare(settings));
    w.run(100);
    assert_eq!(view(&w.bia).shares[0].codec, Codec::H264);
}

/// A fake machine whose caps are what a test says.
struct WithCaps(FakeBackend, ruda_proto::Caps);

impl Backend for WithCaps {
    type Capture = <FakeBackend as Backend>::Capture;
    type Encoder = <FakeBackend as Backend>::Encoder;
    type Decoder = <FakeBackend as Backend>::Decoder;

    fn capture(&mut self, p: ruda_proto::Preset) -> Result<Self::Capture, ruda_media::Error> {
        self.0.capture(p)
    }

    fn encoder(
        &mut self,
        p: ruda_proto::Preset,
        size: (u32, u32),
    ) -> Result<Self::Encoder, ruda_media::Error> {
        self.0.encoder(p, size)
    }

    fn decoder(&mut self) -> Result<Self::Decoder, ruda_media::Error> {
        self.0.decoder()
    }

    fn encoder_for(
        &mut self,
        settings: &ruda_media::ShareSettings,
        size: (u32, u32),
        codec: ruda_proto::Codec,
    ) -> Result<Self::Encoder, ruda_media::Error> {
        self.0.encoder_for(settings, size, codec)
    }

    fn decoder_for(
        &mut self,
        codec: ruda_proto::Codec,
    ) -> Result<Self::Decoder, ruda_media::Error> {
        self.0.decoder_for(codec)
    }

    fn caps(&self) -> ruda_proto::Caps {
        self.1
    }
}

#[test]
fn a_lost_audio_loopback_raises_the_toast_and_the_share_goes_on() {
    use ruda_media::{FakeFaults, ScriptedBackend, ShareSettings};
    let faults = FakeFaults::new();
    let mut w = room(|| ScriptedBackend::new(faults.clone()));
    let mut settings = ShareSettings::default();
    settings.audio = true;
    w.ana.handle(w.now(), Intent::StartShare(settings));
    w.run(100);
    assert!(view(&w.ana).sharing);
    assert!(!view(&w.ana).audio_stopped);

    faults.fail_audio();
    w.run(100);
    let ana = view(&w.ana);
    assert!(ana.audio_stopped, "no toast");
    // Video carries on: the Share is live, and Members still see it.
    assert!(ana.sharing);
    assert_eq!(view(&w.bia).shares.len(), 1);
    assert!(
        !view(&w.bia)
            .audio_shares
            .contains(&view(&w.bia).shares[0].share_id)
    );

    w.ana.handle(w.now(), Intent::DismissAudioStopped);
    assert!(!view(&w.ana).audio_stopped);
}

#[test]
fn a_new_share_clears_the_toast() {
    use ruda_media::{FakeFaults, ScriptedBackend, ShareSettings};
    let faults = FakeFaults::new();
    let mut w = room(|| ScriptedBackend::new(faults.clone()));
    faults.fail_audio();
    let mut settings = ShareSettings::default();
    settings.audio = true;
    w.ana.handle(w.now(), Intent::StartShare(settings));
    w.run(100);
    assert!(view(&w.ana).audio_stopped, "audio could not start");
    w.ana.handle(w.now(), Intent::StopSharing);
    w.run(50);
    assert!(!view(&w.ana).audio_stopped);
}
