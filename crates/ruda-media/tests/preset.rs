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
            max_qp: None,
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

mod max_qp {
    use ruda_media::{Platform, max_qp_of, text_max_qp};
    use ruda_proto::Preset;

    #[test]
    fn smooth_and_balanced_take_each_platforms_knob_and_light_never_does() {
        let qp = |p, os| max_qp_of(p, os, Some(40), Some(36));
        assert_eq!(qp(Preset::Smooth, Platform::Macos), Some(40));
        assert_eq!(qp(Preset::Balanced, Platform::Macos), Some(40));
        assert_eq!(qp(Preset::Smooth, Platform::Windows), Some(36));
        assert_eq!(qp(Preset::Balanced, Platform::Windows), Some(36));
        assert_eq!(qp(Preset::Light, Platform::Macos), None);
        assert_eq!(qp(Preset::Light, Platform::Windows), None);
    }

    #[test]
    fn a_platform_with_its_knob_off_has_no_cap() {
        assert_eq!(
            max_qp_of(Preset::Balanced, Platform::Windows, Some(40), None),
            None
        );
    }

    #[test]
    fn shipped_defaults_cap_nothing_that_was_not_measured() {
        // Windows: not measured, no Windows GPU in the run that added it.
        assert_eq!(text_max_qp(Preset::Smooth, Platform::Windows), None);
        assert_eq!(text_max_qp(Preset::Balanced, Platform::Windows), None);
        assert_eq!(text_max_qp(Preset::Light, Platform::Macos), None);
    }
}
