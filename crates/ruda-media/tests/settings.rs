use ruda_media::{MAX_BITRATE, MIN_BITRATE, ResolutionCap, ShareSettings, clamp_bitrate};
use ruda_proto::Preset;

#[test]
fn presets_are_their_own_settings() {
    for preset in [Preset::Smooth, Preset::Balanced, Preset::Light] {
        let s = ShareSettings::from_preset(preset);
        assert_eq!(s.preset(), preset);
        assert_eq!(s.back_to(), None);
    }
    assert_eq!(ShareSettings::default().preset(), Preset::Balanced);
}

#[test]
fn any_advanced_change_is_custom_and_remembers_its_preset() {
    let mut s = ShareSettings::from_preset(Preset::Smooth);
    s.fps = 30;
    assert_eq!(s.preset(), Preset::Custom);
    assert_eq!(s.back_to(), Some(Preset::Smooth));
    s.fps = 60;
    assert_eq!(s.preset(), Preset::Smooth);

    for change in [
        |s: &mut ShareSettings| s.cap = ResolutionCap::Native,
        |s: &mut ShareSettings| s.bitrate = Some(6_000_000),
        |s: &mut ShareSettings| s.cursor = false,
    ] {
        let mut s = ShareSettings::from_preset(Preset::Light);
        change(&mut s);
        assert_eq!(s.preset(), Preset::Custom);
        assert_eq!(s.back_to(), Some(Preset::Light));
    }
}

#[test]
fn auto_bitrate_is_the_base_preset_target() {
    let mut s = ShareSettings::from_preset(Preset::Smooth);
    s.cap = ResolutionCap::P720;
    assert_eq!(s.target_bitrate(), 8_000_000);
    s.bitrate = Some(2_000_000);
    assert_eq!(s.target_bitrate(), 2_000_000);
}

#[test]
fn bitrate_stays_within_half_to_twenty_mbps() {
    assert_eq!(clamp_bitrate(1), MIN_BITRATE);
    assert_eq!(clamp_bitrate(99_000_000), MAX_BITRATE);
    let mut s = ShareSettings::default();
    s.bitrate = Some(100_000_000);
    assert_eq!(s.target_bitrate(), 20_000_000);
}

#[test]
fn custom_floor_is_35_percent_of_target() {
    let mut s = ShareSettings::default();
    assert_eq!(s.floor_bitrate(), 1_500_000);
    s.bitrate = Some(10_000_000);
    assert_eq!(s.floor_bitrate(), 3_500_000);
}

#[test]
fn caps_fit_the_long_edge_keep_aspect_and_never_upscale() {
    let mut s = ShareSettings::default();
    s.cap = ResolutionCap::P1080;
    let c = s.encode_config((3840, 2160));
    assert_eq!((c.width, c.height), (1920, 1080));
    let c = s.encode_config((2160, 3840));
    assert_eq!((c.width, c.height), (1080, 1920));
    s.cap = ResolutionCap::Native;
    let c = s.encode_config((3840, 2160));
    assert_eq!((c.width, c.height), (3840, 2160));
    s.cap = ResolutionCap::P720;
    let c = s.encode_config((1024, 600));
    assert_eq!((c.width, c.height), (1024, 600));
}

#[test]
fn fps_and_bitrate_reach_the_encoder() {
    let mut s = ShareSettings::from_preset(Preset::Light);
    s.fps = 15;
    s.bitrate = Some(700_000);
    let c = s.encode_config((1920, 1080));
    assert_eq!((c.fps, c.bitrate_bps), (15, 700_000));
}
