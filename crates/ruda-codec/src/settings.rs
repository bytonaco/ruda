//! Encoder settings a driver accepted or refused, kept for the log and
//! the diagnostics report. Holds setting names and the encoder's name,
//! never anything from a Share.

use std::sync::Mutex;

/// The GOP length asked for: IDRs come only on request. 0 would mean "the
/// encoder selects the GOP size", so a driver may insert its own.
pub const GOP_LENGTH: u32 = i32::MAX as u32;

/// One opened encoder and the settings its driver refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncoderSettings {
    pub name: String,
    pub refused: Vec<&'static str>,
}

impl EncoderSettings {
    /// One line for the log and the diagnostics report.
    pub fn line(&self) -> String {
        let refused = if self.refused.is_empty() {
            "nothing".to_string()
        } else {
            self.refused.join(", ")
        };
        format!("Video encoder {} refused: {refused}", self.name)
    }
}

/// Collects what a driver refuses while an encoder is set up.
pub struct Recorder {
    settings: EncoderSettings,
}

impl Recorder {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            settings: EncoderSettings {
                name: name.into(),
                refused: Vec::new(),
            },
        }
    }

    /// Notes `what` if the driver refused it (`ok` false). Returns `ok`.
    pub fn set(&mut self, what: &'static str, ok: bool) -> bool {
        if !ok {
            self.settings.refused.push(what);
        }
        ok
    }

    /// Sets the explicit GOP length through `apply`; on a refusal tries 0
    /// (the driver picks), as before. Noted as refused if neither took.
    pub fn gop(&mut self, mut apply: impl FnMut(u32) -> bool) {
        if apply(GOP_LENGTH) {
            return;
        }
        // Falling back is not an error of the Share: the large value was
        // what the driver refused, so it is named either way.
        apply(0);
        self.settings.refused.push("GOP length");
    }

    pub fn finish(self) -> EncoderSettings {
        self.settings
    }
}

static OPENED: Mutex<Vec<EncoderSettings>> = Mutex::new(Vec::new());

/// Remembers an opened encoder's settings. `true` the first time this
/// encoder is seen: the caller logs then, so the log has it once.
pub fn record_opened(settings: EncoderSettings) -> bool {
    let mut opened = OPENED.lock().unwrap_or_else(|e| e.into_inner());
    if opened.iter().any(|s| s.name == settings.name) {
        return false;
    }
    opened.push(settings);
    true
}

/// [`record_opened`], and one log line the first time.
pub fn announce(settings: EncoderSettings) {
    let line = settings.line();
    if record_opened(settings) {
        tracing::info!("{line}");
    }
}

/// Every encoder opened so far in this process.
pub fn opened() -> Vec<EncoderSettings> {
    OPENED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
