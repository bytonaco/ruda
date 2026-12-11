use super::{App, AppKey};
use std::collections::{BTreeMap, BTreeSet};

/// One row of the per-app list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppRow {
    pub key: AppKey,
    pub name: String,
    /// Shows the "playing" label.
    pub playing: bool,
    pub checked: bool,
    /// False for a checked app that has quit: it is captured again when it
    /// relaunches.
    pub running: bool,
}

/// The per-app list: the apps running now, and which are checked. A
/// checked app stays checked while quiet and after it quits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppPicker {
    apps: Vec<App>,
    /// Checked apps, with the name they were last seen under.
    checked: BTreeMap<AppKey, String>,
}

impl AppPicker {
    /// Starts with `checked` ticked, e.g. the live Share's apps.
    pub fn with_checked(checked: impl IntoIterator<Item = (AppKey, String)>) -> Self {
        AppPicker {
            apps: Vec::new(),
            checked: checked.into_iter().collect(),
        }
    }

    /// Takes the apps running now, from [`group_apps`].
    pub fn refresh(&mut self, apps: Vec<App>) {
        for app in &apps {
            if let Some(name) = self.checked.get_mut(&app.key) {
                name.clone_from(&app.name);
            }
        }
        self.apps = apps;
    }

    /// Checks or unchecks an app.
    pub fn toggle(&mut self, key: &AppKey) {
        if self.checked.remove(key).is_none() {
            let name = self
                .apps
                .iter()
                .find(|a| &a.key == key)
                .map_or_else(|| key.0.clone(), |a| a.name.clone());
            self.checked.insert(key.clone(), name);
        }
    }

    /// The running apps, then checked apps that are not running.
    pub fn rows(&self) -> Vec<AppRow> {
        let running = self.apps.iter().map(|a| AppRow {
            key: a.key.clone(),
            name: a.name.clone(),
            playing: a.playing,
            checked: self.checked.contains_key(&a.key),
            running: true,
        });
        let gone = self
            .checked
            .iter()
            .filter(|(k, _)| !self.apps.iter().any(|a| &a.key == *k))
            .map(|(key, name)| AppRow {
                key: key.clone(),
                name: name.clone(),
                playing: false,
                checked: true,
                running: false,
            });
        running.chain(gone).collect()
    }

    pub fn checked(&self) -> BTreeSet<AppKey> {
        self.checked.keys().cloned().collect()
    }

    /// The checked apps with their names.
    pub fn checked_named(&self) -> Vec<(AppKey, String)> {
        self.checked
            .iter()
            .map(|(k, n)| (k.clone(), n.clone()))
            .collect()
    }
}
