//! The Profile name, kept only on this device.

use crate::i18n::Language;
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

/// The language choice file beside the name file.
fn language_path(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("language")
}

/// The saved language choice; `None` before one was made.
pub fn load_language(profile_path: &Path) -> Option<Language> {
    Language::from_setting(&std::fs::read_to_string(language_path(profile_path)).ok()?)
}

pub fn save_language(profile_path: &Path, language: Language) -> std::io::Result<()> {
    if let Some(dir) = profile_path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(language_path(profile_path), language.setting())
}

/// The avatar file beside the name file.
fn avatar_path(profile_path: &Path) -> PathBuf {
    profile_path.with_file_name("avatar.jpg")
}

/// The saved avatar, if it is still a valid one.
pub fn load_avatar(profile_path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(avatar_path(profile_path)).ok()?;
    crate::avatar::check_decodes(&bytes).then_some(bytes)
}

/// Saves the avatar, or removes the file for `None`.
pub fn save_avatar(profile_path: &Path, jpeg: Option<&[u8]>) -> std::io::Result<()> {
    let path = avatar_path(profile_path);
    match jpeg {
        Some(jpeg) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, jpeg)
        }
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}
