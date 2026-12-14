use ruda_codec::{EncodeConfig, Kind};
use ruda_media::encode_config;
use ruda_proto::Preset;

fn config(preset: Preset, source: (u32, u32)) -> EncodeConfig {
    encode_config(preset, source)
}

#[test]
fn balanced_is_1440p_30fps_5mbps() {
    assert_eq!(
        config(Preset::Balanced, (3840, 2160)),
        EncodeConfig {
            width: 2560,
            height: 1440,
            fps: 30,
            bitrate_bps: 5_000_000,
            kind: Kind::H264,
        }
    );
}

#[test]
fn smooth_and_light_follow_the_preset_table() {
    let smooth = config(Preset::Smooth, (3840, 2160));
    assert_eq!(
        (smooth.width, smooth.height, smooth.fps, smooth.bitrate_bps),
        (1920, 1080, 60, 8_000_000)
    );
    let light = config(Preset::Light, (3840, 2160));
    assert_eq!(
        (light.width, light.height, light.fps, light.bitrate_bps),
        (1280, 720, 30, 1_500_000)
    );
}

#[test]
fn aspect_is_kept_with_even_sides() {
    // A 16:10 MacBook panel fits the 2560x1440 box by height.
    let c = config(Preset::Balanced, (3024, 1964));
    assert_eq!((c.width, c.height), (2216, 1440));
}

#[test]
fn portrait_sources_cap_the_long_edge() {
    let c = config(Preset::Balanced, (2160, 3840));
    assert_eq!((c.width, c.height), (1440, 2560));
}

#[test]
fn small_sources_are_never_upscaled() {
    let c = config(Preset::Balanced, (1280, 801));
    assert_eq!((c.width, c.height), (1280, 800));
}
