//! What a Sharer chooses in the Share dialog: a Quality Preset, or the
//! advanced settings that turn it into Custom.

use crate::{preset_bitrate, preset_floor};
use ruda_codec::{EncodeConfig, Kind};
use ruda_proto::{Codec, Preset};

/// Lowest and highest bitrate a Sharer can set, in bits per second.
pub const MIN_BITRATE: u32 = 500_000;
pub const MAX_BITRATE: u32 = 20_000_000;

/// An encoder platform, for settings that differ by what was measured on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Macos,
    Windows,
}

impl Platform {
    /// The platform this build runs on; Windows anywhere else (no hardware
    /// encoder there, so nothing reads it).
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::Macos
        } else {
            Platform::Windows
        }
    }
}

/// Maximum QP of the preset's encoder, so a page of text is readable on the
/// first frame after a scene change instead of sharpening later. A knob per
/// platform: it ships only where `ruda-bench --scenario text-pages` showed
/// it helps without frame drops or latency over budget (docs/testing.md,
/// "Maximum QP"). Light never has one.
pub const fn text_max_qp(preset: Preset, platform: Platform) -> Option<u8> {
    max_qp_of(preset, platform, MACOS_MAX_QP, WINDOWS_MAX_QP)
}

/// [`text_max_qp`] for the given per-platform knobs.
pub const fn max_qp_of(
    preset: Preset,
    platform: Platform,
    macos: Option<u8>,
    windows: Option<u8>,
) -> Option<u8> {
    match (preset, platform) {
        (Preset::Light, _) => None,
        (_, Platform::Macos) => macos,
        (_, Platform::Windows) => windows,
    }
}

/// Smooth and Balanced on VideoToolbox: off. `ruda-bench --scenario
/// text-pages` showed no gain (docs/testing.md, "Maximum QP"), and the
/// larger first frame misses the send deadline in `ruda-sim`.
const MACOS_MAX_QP: Option<u8> = None;
/// Smooth and Balanced on Media Foundation: off, not measured (no Windows
/// GPU in the run that added the knob).
const WINDOWS_MAX_QP: Option<u8> = None;

/// The frame rates the dialog offers.
pub const FPS_CHOICES: [u32; 3] = [15, 30, 60];

/// The largest Source a Share sends, measured on the Source's long edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResolutionCap {
    /// The Source's own size.
    Native,
    #[default]
    P1440,
    P1080,
    P720,
}

impl ResolutionCap {
    pub const ALL: [ResolutionCap; 4] = [
        ResolutionCap::Native,
        ResolutionCap::P1440,
        ResolutionCap::P1080,
        ResolutionCap::P720,
    ];

    /// The (long, short) box, `None` for Native.
    fn bounds(self) -> Option<(u64, u64)> {
        match self {
            ResolutionCap::Native => None,
            ResolutionCap::P1440 => Some((2560, 1440)),
            ResolutionCap::P1080 => Some((1920, 1080)),
            ResolutionCap::P720 => Some((1280, 720)),
        }
    }
}

/// The Codec setting of the Share dialog's Advanced tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodecChoice {
    /// The Room's best choice: H.264.
    #[default]
    Auto,
    H264,
    /// Offered only while every Member decodes it in hardware.
    Hevc,
}

impl CodecChoice {
    pub const ALL: [CodecChoice; 3] = [CodecChoice::Auto, CodecChoice::H264, CodecChoice::Hevc];

    /// The codec this choice asks for.
    pub fn requested(self) -> Codec {
        match self {
            CodecChoice::Auto | CodecChoice::H264 => Codec::H264,
            CodecChoice::Hevc => Codec::Hevc,
        }
    }
}

/// One Share's settings. `base` is the Quality Preset they started from:
/// the one "Back to" returns to, and the source of Auto bitrate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShareSettings {
    base: Preset,
    pub cap: ResolutionCap,
    pub fps: u32,
    /// `None` is Auto: the base preset's target.
    pub bitrate: Option<u32>,
    pub cursor: bool,
    /// Share the system's audio, minus Rudá's own. Off by default; it is
    /// not part of what makes a preset Custom.
    pub audio: bool,
    pub codec: CodecChoice,
}

impl Default for ShareSettings {
    fn default() -> Self {
        Self::from_preset(Preset::Balanced)
    }
}

impl ShareSettings {
    /// A preset's settings; `Custom` stands for Balanced here.
    pub fn from_preset(preset: Preset) -> Self {
        let (cap, fps) = match preset {
            Preset::Smooth => (ResolutionCap::P1080, 60),
            Preset::Balanced | Preset::Custom => (ResolutionCap::P1440, 30),
            Preset::Light => (ResolutionCap::P720, 30),
        };
        ShareSettings {
            base: match preset {
                Preset::Custom => Preset::Balanced,
                other => other,
            },
            cap,
            fps,
            bitrate: None,
            cursor: true,
            audio: false,
            codec: CodecChoice::Auto,
        }
    }

    /// The codec these settings ask for; the Room may fall back to H.264.
    pub fn requested_codec(&self) -> Codec {
        self.codec.requested()
    }

    /// The Quality Preset these settings still are, or `Custom` after any
    /// advanced change.
    pub fn preset(&self) -> Preset {
        let preset = ShareSettings {
            audio: self.audio,
            ..Self::from_preset(self.base)
        };
        if *self == preset {
            self.base
        } else {
            Preset::Custom
        }
    }

    /// The preset "Back to" returns to; `None` while no advanced setting
    /// differs from it.
    pub fn back_to(&self) -> Option<Preset> {
        (self.preset() == Preset::Custom).then_some(self.base)
    }

    pub fn base(&self) -> Preset {
        self.base
    }

    /// The target bitrate in bits per second.
    pub fn target_bitrate(&self) -> u32 {
        self.bitrate
            .map_or_else(|| preset_bitrate(self.base), clamp_bitrate)
    }

    /// Below this a Viewer gets the base layer only: the preset's floor,
    /// or about 35% of the target once customised.
    pub fn floor_bitrate(&self) -> u32 {
        match self.preset() {
            Preset::Custom => self.target_bitrate() / 100 * 35,
            preset => preset_floor(preset),
        }
    }

    /// Encoder settings for a Source of `source` pixels: the cap fits the
    /// Source's long edge, keeps its aspect, never upscales; sides even.
    pub fn encode_config(&self, source: (u32, u32)) -> EncodeConfig {
        let (w, h) = (u64::from(source.0.max(2)), u64::from(source.1.max(2)));
        let (num, den) = match self.cap.bounds() {
            None => (1, 1),
            Some((long, short)) => {
                let (box_w, box_h) = if w >= h { (long, short) } else { (short, long) };
                // Scale by the tighter side, never above 1.
                let (num, den) = if box_w * h <= box_h * w {
                    (box_w, w)
                } else {
                    (box_h, h)
                };
                if num >= den { (1, 1) } else { (num, den) }
            }
        };
        let even = |side: u64| ((side * num / den) as u32 & !1).max(2);
        EncodeConfig {
            width: even(w),
            height: even(h),
            fps: self.fps,
            bitrate_bps: self.target_bitrate(),
            kind: Kind::H264,
            max_qp: text_max_qp(self.base, Platform::current()),
        }
    }
}

/// `bps` held to the 0.5-20 Mbps range.
pub fn clamp_bitrate(bps: u32) -> u32 {
    bps.clamp(MIN_BITRATE, MAX_BITRATE)
}

/// Opus bitrate the preset sends with audio on, in bits per second.
pub fn audio_bitrate(preset: Preset) -> u32 {
    match preset {
        Preset::Light => 64_000,
        _ => 128_000,
    }
}
