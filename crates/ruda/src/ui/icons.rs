//! Icons: 24 px stroke drawings in `assets/icons`, compiled in and drawn as
//! masks painted in a colour the caller gives.

use gpui::{AssetSource, Hsla, SharedString, Styled, Svg, px, svg};
use std::borrow::Cow;

/// Every icon the app draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Plus,
    LogIn,
    LogOut,
    MonitorUp,
    Square,
    Power,
    Copy,
    Check,
    Sliders,
    Eye,
    EyeOff,
    Maximize,
    Minimize,
    External,
    UserMinus,
    UserPlus,
    X,
    Alert,
    Refresh,
    Swap,
    ArrowLeft,
    ChevronDown,
    ChevronRight,
    Pencil,
    Trash,
    Pin,
    Volume,
    VolumeOff,
}

impl Icon {
    /// Every icon, for tests.
    pub const ALL: &'static [Icon] = &[
        Icon::Plus,
        Icon::LogIn,
        Icon::LogOut,
        Icon::MonitorUp,
        Icon::Square,
        Icon::Power,
        Icon::Copy,
        Icon::Check,
        Icon::Sliders,
        Icon::Eye,
        Icon::EyeOff,
        Icon::Maximize,
        Icon::Minimize,
        Icon::External,
        Icon::UserMinus,
        Icon::UserPlus,
        Icon::X,
        Icon::Alert,
        Icon::Refresh,
        Icon::Swap,
        Icon::ArrowLeft,
        Icon::ChevronDown,
        Icon::ChevronRight,
        Icon::Pencil,
        Icon::Trash,
        Icon::Pin,
    ];

    fn name(self) -> &'static str {
        match self {
            Icon::Plus => "plus",
            Icon::LogIn => "log-in",
            Icon::LogOut => "log-out",
            Icon::MonitorUp => "monitor-up",
            Icon::Square => "square",
            Icon::Power => "power",
            Icon::Copy => "copy",
            Icon::Check => "check",
            Icon::Sliders => "sliders",
            Icon::Eye => "eye",
            Icon::EyeOff => "eye-off",
            Icon::Maximize => "maximize",
            Icon::Minimize => "minimize",
            Icon::External => "external",
            Icon::UserMinus => "user-minus",
            Icon::UserPlus => "user-plus",
            Icon::X => "x",
            Icon::Alert => "alert",
            Icon::Refresh => "refresh",
            Icon::Swap => "swap",
            Icon::ArrowLeft => "arrow-left",
            Icon::ChevronDown => "chevron-down",
            Icon::ChevronRight => "chevron-right",
            Icon::Pencil => "pencil",
            Icon::Trash => "trash",
            Icon::Pin => "pin",
            Icon::Volume => "volume",
            Icon::VolumeOff => "volume-off",
        }
    }

    /// The asset path.
    pub fn path(self) -> SharedString {
        format!("icons/{}.svg", self.name()).into()
    }
}

/// The icon at `size` px in `color`. An svg does not take the colour of the
/// text around it, so every icon names its own.
pub fn icon(icon: Icon, size: f32, color: impl Into<Hsla>) -> Svg {
    svg()
        .path(icon.path())
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// The app's compiled-in assets.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let bytes: &'static [u8] = match path {
            "icons/plus.svg" => include_bytes!("../../assets/icons/plus.svg"),
            "icons/log-in.svg" => include_bytes!("../../assets/icons/log-in.svg"),
            "icons/log-out.svg" => include_bytes!("../../assets/icons/log-out.svg"),
            "icons/monitor-up.svg" => include_bytes!("../../assets/icons/monitor-up.svg"),
            "icons/square.svg" => include_bytes!("../../assets/icons/square.svg"),
            "icons/power.svg" => include_bytes!("../../assets/icons/power.svg"),
            "icons/copy.svg" => include_bytes!("../../assets/icons/copy.svg"),
            "icons/check.svg" => include_bytes!("../../assets/icons/check.svg"),
            "icons/sliders.svg" => include_bytes!("../../assets/icons/sliders.svg"),
            "icons/eye.svg" => include_bytes!("../../assets/icons/eye.svg"),
            "icons/eye-off.svg" => include_bytes!("../../assets/icons/eye-off.svg"),
            "icons/maximize.svg" => include_bytes!("../../assets/icons/maximize.svg"),
            "icons/minimize.svg" => include_bytes!("../../assets/icons/minimize.svg"),
            "icons/external.svg" => include_bytes!("../../assets/icons/external.svg"),
            "icons/user-minus.svg" => include_bytes!("../../assets/icons/user-minus.svg"),
            "icons/user-plus.svg" => include_bytes!("../../assets/icons/user-plus.svg"),
            "icons/x.svg" => include_bytes!("../../assets/icons/x.svg"),
            "icons/alert.svg" => include_bytes!("../../assets/icons/alert.svg"),
            "icons/refresh.svg" => include_bytes!("../../assets/icons/refresh.svg"),
            "icons/swap.svg" => include_bytes!("../../assets/icons/swap.svg"),
            "icons/arrow-left.svg" => include_bytes!("../../assets/icons/arrow-left.svg"),
            "icons/chevron-down.svg" => include_bytes!("../../assets/icons/chevron-down.svg"),
            "icons/chevron-right.svg" => include_bytes!("../../assets/icons/chevron-right.svg"),
            "icons/pencil.svg" => include_bytes!("../../assets/icons/pencil.svg"),
            "icons/trash.svg" => include_bytes!("../../assets/icons/trash.svg"),
            "icons/pin.svg" => include_bytes!("../../assets/icons/pin.svg"),
            "icons/volume.svg" => include_bytes!("../../assets/icons/volume.svg"),
            "icons/volume-off.svg" => include_bytes!("../../assets/icons/volume-off.svg"),
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(bytes)))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .iter()
            .map(|i| i.path())
            .filter(|p| p.starts_with(path))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_has_a_parsable_asset() {
        for icon in Icon::ALL {
            let bytes = Assets
                .load(&icon.path())
                .unwrap()
                .unwrap_or_else(|| panic!("missing asset {}", icon.path()));
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains("<svg"), "{} is not an svg", icon.path());
        }
    }
}
