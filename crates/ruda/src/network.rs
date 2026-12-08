//! Connection settings kept on this device: the user's own Relays, which
//! replace n0's with no fallback, and the portmapper toggle. They take
//! effect when Rudá starts, since the endpoint binds once.

use ruda_transport::iroh::{Relays, Settings};
use std::path::{Path, PathBuf};

pub use ruda_transport::iroh::RelayUrl;

/// A Relay entry that is not an `http(s)` URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidRelay(pub String);

/// Reads Relay URLs separated by whitespace or commas. Blank means n0's
/// defaults.
pub fn parse_relays(text: &str) -> Result<Vec<RelayUrl>, InvalidRelay> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let ok = part.starts_with("http://") || part.starts_with("https://");
            part.parse::<RelayUrl>()
                .ok()
                .filter(|_| ok)
                .ok_or_else(|| InvalidRelay(part.to_string()))
        })
        .collect()
}

/// The user's choices under Settings → Advanced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    /// Own `iroh-relay` servers; empty means n0's.
    pub relays: Vec<RelayUrl>,
    pub portmapper: bool,
}

impl Default for Connection {
    fn default() -> Self {
        Connection {
            relays: Vec::new(),
            portmapper: true,
        }
    }
}

impl Connection {
    /// What the transport binds with.
    pub fn to_settings(&self) -> Settings {
        Settings {
            relays: if self.relays.is_empty() {
                Relays::N0
            } else {
                Relays::Custom(self.relays.clone())
            },
            portmapper: self.portmapper,
        }
    }

    /// The Relays as the settings field shows them.
    pub fn relays_text(&self) -> String {
        self.relays
            .iter()
            .map(RelayUrl::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn path(profile_path: &Path) -> PathBuf {
        profile_path.with_file_name("connection")
    }

    /// The saved choices; anything damaged means the defaults.
    pub fn load(profile_path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(Self::path(profile_path)) else {
            return Connection::default();
        };
        let mut c = Connection::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("relay", url)) => match parse_relays(url) {
                    Ok(mut one) if one.len() == 1 => c.relays.append(&mut one),
                    _ => return Connection::default(),
                },
                Some(("portmapper", "on")) => c.portmapper = true,
                Some(("portmapper", "off")) => c.portmapper = false,
                _ => return Connection::default(),
            }
        }
        c
    }

    pub fn save(&self, profile_path: &Path) -> std::io::Result<()> {
        let path = Self::path(profile_path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut text = String::new();
        for url in &self.relays {
            text.push_str(&format!("relay={url}\n"));
        }
        text.push_str(if self.portmapper {
            "portmapper=on\n"
        } else {
            "portmapper=off\n"
        });
        std::fs::write(path, text)
    }
}
