//! The Share dialog's view-model: tabs, the Quality Preset and advanced
//! settings, and the upload estimate. No GPUI here.

use crate::state::{HevcView, Intent, SourceView};
use ruda_capture::audio_apps::{App, AppKey, AppPicker, AppRow};
use ruda_media::{
    CodecChoice, MAX_BITRATE, MIN_BITRATE, ResolutionCap, ShareSettings, Source, SourceKind,
    audio_bitrate, clamp_bitrate,
};
use ruda_proto::Preset;
use std::collections::BTreeSet;
use std::time::Duration;

/// One step of the bitrate control, in bits per second.
pub const BITRATE_STEP: u32 = 500_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    Source,
    #[default]
    Quality,
    /// A placeholder for now.
    Audio,
    Advanced,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Source, Tab::Quality, Tab::Audio, Tab::Advanced];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareDialog {
    tab: Tab,
    settings: ShareSettings,
    /// The Share is live: the dialog says Apply, not Start sharing.
    sharing: bool,
    /// Members who may watch: the upload estimate multiplies by them.
    viewers: usize,
    hevc: HevcView,
    /// What the live Share captures now, while sharing.
    current: Option<SourceView>,
    /// The Source picked in this dialog, if any.
    picked: Option<Source>,
    /// Per-app audio: share only the checked apps' sound.
    per_app: bool,
    apps: AppPicker,
    /// The apps the dialog opened with: Apply resends them only if changed.
    opened_apps: Option<BTreeSet<AppKey>>,
}

impl ShareDialog {
    pub fn new(settings: ShareSettings, sharing: bool, viewers: usize) -> Self {
        ShareDialog {
            tab: Tab::default(),
            settings,
            sharing,
            viewers,
            current: None,
            picked: None,
            hevc: HevcView::default(),
            per_app: false,
            apps: AppPicker::default(),
            opened_apps: None,
        }
    }

    /// Opens on the live Share's per-app choice: `Some` is per-app mode
    /// with those apps checked.
    pub fn with_audio_apps(mut self, apps: Option<BTreeSet<AppKey>>) -> Self {
        self.per_app = apps.is_some();
        self.apps =
            AppPicker::with_checked(apps.iter().flatten().map(|k| (k.clone(), app_name_of(k))));
        self.opened_apps = apps;
        self
    }

    /// Per-app audio: only checked apps are shared, system sounds never.
    pub fn per_app(&self) -> bool {
        self.per_app
    }

    pub fn set_per_app(&mut self, on: bool) {
        self.per_app = on;
    }

    /// The apps running now, for the per-app list.
    pub fn refresh_apps(&mut self, apps: Vec<App>) {
        self.apps.refresh(apps);
    }

    pub fn toggle_app(&mut self, key: &AppKey) {
        self.apps.toggle(key);
    }

    /// The per-app list: running apps, then checked apps that quit.
    pub fn app_rows(&self) -> Vec<AppRow> {
        self.apps.rows()
    }

    /// What the Share's audio is limited to: `None` for all audio.
    pub fn audio_apps(&self) -> Option<BTreeSet<AppKey>> {
        self.per_app.then(|| self.apps.checked())
    }

    /// Whether HEVC can be picked, from the Room as it is now.
    pub fn with_hevc(mut self, hevc: HevcView) -> Self {
        self.hevc = hevc;
        // A live Share on HEVC keeps its choice shown even if a Member
        // has since made it unavailable: Apply then falls back to H.264.
        self
    }

    pub fn hevc(&self) -> &HevcView {
        &self.hevc
    }

    /// Whether the HEVC choice can be picked.
    pub fn hevc_enabled(&self) -> bool {
        self.hevc.available
    }

    /// Picks the Codec. HEVC is refused while it is unavailable.
    pub fn set_codec(&mut self, codec: CodecChoice) {
        if codec != CodecChoice::Hevc || self.hevc.available {
            self.settings.codec = codec;
        }
    }

    /// Says what the live Share captures now.
    pub fn set_current(&mut self, current: Option<SourceView>) {
        self.current = current;
    }

    /// Picks the Source to capture: the Share starts on it, or while
    /// sharing, Apply changes to it.
    pub fn pick_source(&mut self, source: Source) {
        self.picked = Some(source);
    }

    pub fn picked(&self) -> Option<&Source> {
        self.picked.as_ref()
    }

    /// The Source the tab shows: the pick, else the live Source. `None`
    /// means the main Display, the default.
    pub fn source(&self) -> Option<SourceView> {
        match (&self.picked, &self.current) {
            (Some(p), _) => Some(SourceView {
                kind: match p.kind {
                    SourceKind::Display => ruda_proto::SourceKind::Display,
                    SourceKind::Window => ruda_proto::SourceKind::Window,
                },
                name: p.name.clone(),
            }),
            (None, current) => current.clone(),
        }
    }

    /// Everything Start sharing, or Apply, sends, in order: a picked Source
    /// first, so a live Share changes Source before its settings apply.
    pub fn intents(&self) -> Vec<Intent> {
        let apps = self.audio_apps();
        self.picked
            .iter()
            .cloned()
            .map(Intent::PickSource)
            .chain((apps != self.opened_apps).then_some(Intent::SetAudioApps(apps)))
            .chain([self.confirm()])
            .collect()
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn select_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    pub fn settings(&self) -> &ShareSettings {
        &self.settings
    }

    pub fn sharing(&self) -> bool {
        self.sharing
    }

    /// The preset the Quality tab shows: `Custom` after an advanced change.
    pub fn preset(&self) -> Preset {
        self.settings.preset()
    }

    /// The preset the "Back to" link goes to, while the preset is Custom.
    pub fn back_to(&self) -> Option<Preset> {
        self.settings.back_to()
    }

    /// Picks a preset, dropping every advanced change.
    pub fn pick_preset(&mut self, preset: Preset) {
        if preset != Preset::Custom {
            // A preset brings its own picture settings, never the audio's.
            let audio = self.settings.audio;
            self.settings = ShareSettings::from_preset(preset);
            self.settings.audio = audio;
        }
    }

    pub fn back_to_preset(&mut self) {
        if let Some(preset) = self.back_to() {
            self.pick_preset(preset);
        }
    }

    pub fn set_cap(&mut self, cap: ResolutionCap) {
        self.settings.cap = cap;
    }

    pub fn set_fps(&mut self, fps: u32) {
        self.settings.fps = fps;
    }

    /// `None` is Auto.
    pub fn set_bitrate(&mut self, bitrate: Option<u32>) {
        self.settings.bitrate = bitrate.map(clamp_bitrate);
    }

    /// Moves the bitrate `steps` of 0.5 Mbps, from the target when Auto.
    pub fn step_bitrate(&mut self, steps: i32) {
        let now = i64::from(self.settings.target_bitrate());
        let next = now + i64::from(steps) * i64::from(BITRATE_STEP);
        let next = next.clamp(i64::from(MIN_BITRATE), i64::from(MAX_BITRATE));
        self.settings.bitrate = Some(next as u32);
    }

    pub fn set_cursor(&mut self, cursor: bool) {
        self.settings.cursor = cursor;
    }

    /// Share all system audio except Rudá's.
    pub fn set_audio(&mut self, on: bool) {
        self.settings.audio = on;
    }

    pub fn audio(&self) -> bool {
        self.settings.audio
    }

    /// What this Share costs to upload, in bits per second: the bitrate and
    /// audio, once per Viewer.
    pub fn upload_bps(&self) -> u64 {
        let audio = if self.settings.audio {
            u64::from(audio_bitrate(self.settings.base()))
        } else {
            0
        };
        (u64::from(self.settings.target_bitrate()) + audio) * self.viewers.max(1) as u64
    }

    /// The footer's estimate, e.g. `15 Mbps`.
    pub fn upload_label(&self) -> String {
        mbps(self.upload_bps())
    }

    /// What Start sharing, or Apply, sends.
    pub fn confirm(&self) -> Intent {
        if self.sharing {
            Intent::ApplyShare(self.settings)
        } else {
            Intent::StartShare(self.settings)
        }
    }
}

/// A name for an app known only by its key, until it runs again: the
/// exe's name on Windows, the bundle ID on macOS.
fn app_name_of(key: &AppKey) -> String {
    let last = key.0.rsplit(['/', '\\']).next().unwrap_or(&key.0);
    last.strip_suffix(".exe").unwrap_or(last).to_string()
}

/// `bps` in Mbps with at most one decimal: `1.5 Mbps`, `15 Mbps`.
pub fn mbps(bps: u64) -> String {
    let tenths = (bps + 50_000) / 100_000;
    if tenths.is_multiple_of(10) {
        format!("{} Mbps", tenths / 10)
    } else {
        format!("{}.{} Mbps", tenths / 10, tenths % 10)
    }
}

/// How long a Share has run, `h:mm:ss`.
pub fn share_timer(elapsed: Duration) -> String {
    let s = elapsed.as_secs();
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}
