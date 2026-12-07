//! The Profile name, kept only on this device.

use std::path::{Path, PathBuf};

/// The OS user's full name, else their login name.
pub fn os_name() -> String {
    whoami::realname()
        .ok()
        .filter(|n| !n.trim().is_empty())
        .or_else(|| whoami::username().ok())
        .unwrap_or_default()
}

/// Where the Profile lives: the per-user app data folder.
pub fn default_path() -> Option<PathBuf> {
    let base = if cfg!(target_os = "windows") {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?
    };
    Some(base.join("Ruda").join("profile-name"))
}

pub fn load(path: &Path) -> Option<String> {
    let name = std::fs::read_to_string(path).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

pub fn save(path: &Path, name: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, name)
}
