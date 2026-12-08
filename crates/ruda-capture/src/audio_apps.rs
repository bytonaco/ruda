//! Per-app audio: which apps a Sharer can pick, and a capture of only the
//! picked apps' sound. Pure: the platform hands in its process table and
//! opens the taps, see [`AppAudio`].
//!
//! Helpers fold into their app. macOS groups processes by responsible PID
//! and bundle ID (Chrome Helper's responsible process is Chrome). Windows
//! groups by process-tree root and exe path, never exe name: a helper
//! folds into its parent while both run from the same folder, and a shared
//! runtime (WebView2) folds into the app that hosts it.

use crate::Error;
use crate::audio::{AudioCapture, PcmChunk};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// One running process, as a platform enumerator sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    /// The parent process (Windows groups by tree).
    pub parent: Option<u32>,
    /// The process macOS holds responsible for this one.
    pub responsible: Option<u32>,
    /// The executable's full path.
    pub path: String,
    /// The app bundle's ID (macOS).
    pub bundle_id: Option<String>,
    /// What the user calls the app.
    pub name: String,
    pub has_window: bool,
    /// Sends sound to an output now.
    pub playing: bool,
}

/// How a platform folds helper processes into their app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grouping {
    /// macOS: by responsible PID, keyed by bundle ID.
    Responsible,
    /// Windows: by process-tree root, keyed by exe path.
    ProcessTree,
}

/// What identifies an app across launches: its bundle ID on macOS, its
/// exe path (lowercase) on Windows.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AppKey(pub String);

/// One app with its helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub key: AppKey,
    pub name: String,
    /// The app's processes, helpers included, sorted.
    pub pids: Vec<u32>,
    /// The roots of its process trees (one per running instance), sorted.
    pub roots: Vec<u32>,
    pub has_window: bool,
    pub playing: bool,
}

/// Shared runtimes whose processes belong to the app that starts them.
const SHARED_RUNTIMES: &[&str] = &["msedgewebview2.exe"];

/// Processes whose sound is the system's own, never an app's: they are
/// never listed. (On Windows system sounds play from session 0, pid 0.)
const SYSTEM_SOUNDS: &[&str] = &["systemsoundserverd", "coreaudiod", "audiodg.exe"];

/// The last component of a path, either separator.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The folder a path is in, either separator, lowercase.
fn folder(path: &str) -> String {
    match path.rfind(['/', '\\']) {
        Some(i) => path[..i].to_lowercase(),
        None => String::new(),
    }
}

fn is_shared_runtime(path: &str) -> bool {
    let name = file_name(path).to_lowercase();
    SHARED_RUNTIMES.contains(&name.as_str())
}

fn is_system_sound(p: &Process) -> bool {
    p.pid == 0 || SYSTEM_SOUNDS.contains(&file_name(&p.path).to_lowercase().as_str())
}

/// Groups `processes` into the apps a Sharer can pick: those with a window
/// or playing sound, sorted by name. Rudá (`own_pid`, its children and the
/// processes it is responsible for) and the system's sound processes are
/// never listed.
pub fn group_apps(processes: &[Process], grouping: Grouping, own_pid: u32) -> Vec<App> {
    let mut apps = group_all(processes, grouping, own_pid);
    apps.retain(|a| a.has_window || a.playing);
    apps
}

/// Like [`group_apps`], quiet windowless apps included: a checked app is
/// tapped whether or not it would be listed.
pub fn group_all(processes: &[Process], grouping: Grouping, own_pid: u32) -> Vec<App> {
    use std::collections::HashMap;
    let table: HashMap<u32, &Process> = processes.iter().map(|p| (p.pid, p)).collect();
    // The pids from `p` up its tree, cut short of a loop (pids are reused).
    let ancestry = |p: &Process| -> Vec<u32> {
        let mut seen = vec![p.pid];
        let mut cur = p.parent;
        while let Some(pid) = cur
            && !seen.contains(&pid)
        {
            seen.push(pid);
            cur = table.get(&pid).and_then(|q| q.parent);
        }
        seen
    };
    // The process an app is anchored at: its key and name come from it.
    let anchor = |p: &'_ Process| -> u32 {
        match grouping {
            Grouping::Responsible => p
                .responsible
                .filter(|r| table.contains_key(r))
                .unwrap_or(p.pid),
            Grouping::ProcessTree => {
                let mut cur = p;
                let mut steps = 0;
                while let Some(parent) = cur.parent.and_then(|q| table.get(&q))
                    && parent.pid != cur.pid
                    && steps < table.len()
                    && (folder(&parent.path) == folder(&cur.path) || is_shared_runtime(&cur.path))
                {
                    cur = parent;
                    steps += 1;
                }
                cur.pid
            }
        }
    };
    let key_of = |a: &Process| -> AppKey {
        match (grouping, &a.bundle_id) {
            (Grouping::Responsible, Some(id)) => AppKey(id.clone()),
            (Grouping::Responsible, None) => AppKey(a.path.clone()),
            (Grouping::ProcessTree, _) => AppKey(a.path.to_lowercase()),
        }
    };

    struct Acc {
        name: String,
        pids: BTreeSet<u32>,
        roots: BTreeSet<u32>,
        has_window: bool,
        playing: bool,
    }
    let mut apps: BTreeMap<AppKey, Acc> = BTreeMap::new();
    for p in processes {
        let ours = p.responsible == Some(own_pid) || ancestry(p).contains(&own_pid);
        if ours || is_system_sound(p) {
            continue;
        }
        let root = anchor(p);
        let a = table.get(&root).copied().unwrap_or(p);
        if is_system_sound(a) {
            continue;
        }
        let acc = apps.entry(key_of(a)).or_insert_with(|| Acc {
            name: a.name.clone(),
            pids: BTreeSet::new(),
            roots: BTreeSet::new(),
            has_window: false,
            playing: false,
        });
        acc.pids.insert(p.pid);
        acc.roots.insert(root);
        acc.has_window |= p.has_window;
        acc.playing |= p.playing;
    }
    let mut out: Vec<App> = apps
        .into_iter()
        .map(|(key, a)| App {
            key,
            name: a.name,
            pids: a.pids.into_iter().collect(),
            roots: a.roots.into_iter().collect(),
            has_window: a.has_window,
            playing: a.playing,
        })
        .collect();
    out.sort_by_cached_key(|a| (a.name.to_lowercase(), a.key.clone()));
    out
}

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
    checked: std::collections::BTreeMap<AppKey, String>,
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

    pub fn checked(&self) -> std::collections::BTreeSet<AppKey> {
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

/// Mixes what each app's tap delivered in one poll into one stream. One
/// stream passes through as it came; several are summed from the earliest
/// stamp, padded with silence, and clamped to -1..1.
pub fn mix(streams: Vec<Vec<PcmChunk>>) -> Vec<PcmChunk> {
    let mut streams: Vec<Vec<PcmChunk>> = streams.into_iter().filter(|s| !s.is_empty()).collect();
    if streams.len() <= 1 {
        return streams.pop().unwrap_or_default();
    }
    let start = streams
        .iter()
        .map(|s| s[0].capture_ts_us)
        .min()
        .unwrap_or_default();
    let mut out: Vec<f32> = Vec::new();
    for stream in streams {
        let samples = stream.into_iter().flat_map(|c| c.samples);
        for (i, s) in samples.enumerate() {
            if i < out.len() {
                out[i] += s;
            } else {
                out.push(s);
            }
        }
    }
    for s in &mut out {
        *s = s.clamp(-1.0, 1.0);
    }
    vec![PcmChunk {
        capture_ts_us: start,
        samples: out,
    }]
}

/// How often a per-app capture re-reads the process table: how late a
/// relaunched app, or a helper that starts, joins the mix.
pub const RESCAN: Duration = Duration::from_secs(1);

/// What a platform gives a per-app capture.
pub trait AppAudio: Send {
    /// What one tap captures: a process-tree root on Windows, a set of
    /// audio processes on macOS.
    type Target: Clone + Ord + Send;
    fn grouping(&self) -> Grouping;
    /// Every process now. Window and playing flags may be left false.
    fn processes(&mut self) -> Result<Vec<Process>, Error>;
    /// The taps that cover `apps`, the checked ones running now.
    fn targets(&mut self, apps: &[App]) -> Vec<Self::Target>;
    fn open(&mut self, target: &Self::Target) -> Result<Box<dyn AudioCapture>, Error>;
}

/// A capture of only the checked apps' sound, mixed. System sounds are
/// left out. A checked app that quits drops from the mix silently and is
/// tapped again when it relaunches; a tap that fails to open is retried
/// at the next rescan.
pub struct PerAppCapture<P: AppAudio> {
    platform: P,
    checked: BTreeSet<AppKey>,
    own_pid: u32,
    taps: BTreeMap<P::Target, Box<dyn AudioCapture>>,
    scanned: Option<Duration>,
}

impl<P: AppAudio> PerAppCapture<P> {
    /// Captures the apps in `checked`, never `own_pid`'s.
    pub fn new(platform: P, checked: BTreeSet<AppKey>, own_pid: u32) -> Self {
        PerAppCapture {
            platform,
            checked,
            own_pid,
            taps: BTreeMap::new(),
            scanned: None,
        }
    }

    fn rescan(&mut self) {
        // A table that cannot be read keeps the taps as they are.
        let Ok(processes) = self.platform.processes() else {
            return;
        };
        let apps: Vec<App> = group_all(&processes, self.platform.grouping(), self.own_pid)
            .into_iter()
            .filter(|a| self.checked.contains(&a.key))
            .collect();
        let want: BTreeSet<P::Target> = self.platform.targets(&apps).into_iter().collect();
        self.taps.retain(|t, _| want.contains(t));
        for target in want {
            if !self.taps.contains_key(&target)
                && let Ok(tap) = self.platform.open(&target)
            {
                self.taps.insert(target, tap);
            }
        }
    }
}

impl<P: AppAudio> AudioCapture for PerAppCapture<P> {
    fn poll(&mut self, now: Duration) -> Result<Vec<PcmChunk>, Error> {
        if self
            .scanned
            .is_none_or(|at| now.saturating_sub(at) >= RESCAN)
        {
            self.scanned = Some(now);
            self.rescan();
        }
        let mut streams = Vec::with_capacity(self.taps.len());
        // A tap that fails belongs to an app that quit: it leaves quietly.
        self.taps.retain(|_, tap| match tap.poll(now) {
            Ok(chunks) => {
                streams.push(chunks);
                true
            }
            Err(_) => false,
        });
        Ok(mix(streams))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(pid: u32, parent: u32, path: &str) -> Process {
        Process {
            pid,
            parent: Some(parent),
            path: path.into(),
            name: path.rsplit('\\').next().unwrap_or_default().into(),
            ..Process::default()
        }
    }

    const CHROME: &str = r"C:\Program Files\Google\Chrome\Application\chrome.exe";

    #[test]
    fn windows_folds_helpers_into_their_tree_root_by_exe_path() {
        let explorer = win(10, 4, r"C:\Windows\explorer.exe");
        let chrome = Process {
            has_window: true,
            ..win(100, 10, CHROME)
        };
        let renderer = win(101, 100, CHROME);
        let audio = Process {
            playing: true,
            ..win(102, 100, CHROME)
        };
        let apps = group_apps(
            &[explorer, chrome, renderer, audio],
            Grouping::ProcessTree,
            1,
        );
        assert_eq!(apps.len(), 1, "{apps:?}");
        let app = &apps[0];
        assert_eq!(app.key, AppKey(CHROME.to_lowercase()));
        assert_eq!(app.name, "chrome.exe");
        assert_eq!(app.pids, [100, 101, 102]);
        assert_eq!(app.roots, [100]);
        assert!(app.has_window && app.playing);
    }

    #[test]
    fn windows_keys_apps_by_exe_path_not_exe_name() {
        let a = Process {
            has_window: true,
            ..win(100, 10, r"C:\Apps\One\app.exe")
        };
        let b = Process {
            has_window: true,
            ..win(200, 10, r"C:\Apps\Two\app.exe")
        };
        let apps = group_apps(&[a, b], Grouping::ProcessTree, 1);
        assert_eq!(apps.len(), 2);
    }

    #[test]
    fn windows_two_instances_of_one_exe_are_one_app_with_two_roots() {
        let first = Process {
            has_window: true,
            ..win(100, 10, CHROME)
        };
        // Another profile, started on its own: a second tree.
        let second = win(200, 11, &CHROME.to_uppercase());
        let apps = group_apps(&[first, second], Grouping::ProcessTree, 1);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].roots, [100, 200]);
    }

    #[test]
    fn windows_folds_electron_and_webview2_helpers_into_the_host_app() {
        let update = win(50, 10, r"C:\Users\u\AppData\Local\Discord\Update.exe");
        let discord = Process {
            has_window: true,
            ..win(
                100,
                50,
                r"C:\Users\u\AppData\Local\Discord\app-1.0.9\Discord.exe",
            )
        };
        let voice = Process {
            playing: true,
            ..win(
                101,
                100,
                r"C:\Users\u\AppData\Local\Discord\app-1.0.9\Discord.exe",
            )
        };
        let teams = Process {
            has_window: true,
            ..win(300, 10, r"C:\Program Files\Teams\ms-teams.exe")
        };
        let webview = win(
            301,
            300,
            r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application\131.0\msedgewebview2.exe",
        );
        let webview_audio = Process {
            playing: true,
            ..win(
                302,
                301,
                r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application\131.0\msedgewebview2.exe",
            )
        };
        let apps = group_apps(
            &[update, discord, voice, teams, webview, webview_audio],
            Grouping::ProcessTree,
            1,
        );
        let names: Vec<_> = apps
            .iter()
            .map(|a| (a.name.as_str(), a.pids.clone(), a.playing))
            .collect();
        assert_eq!(
            names,
            [
                ("Discord.exe", vec![100, 101], true),
                ("ms-teams.exe", vec![300, 301, 302], true),
            ]
        );
    }

    #[test]
    fn ruda_and_system_sounds_are_never_listed() {
        let ruda = Process {
            has_window: true,
            playing: true,
            ..win(1, 10, r"C:\Users\u\AppData\Local\Ruda\current\ruda.exe")
        };
        let child = Process {
            playing: true,
            ..win(2, 1, r"C:\Windows\System32\conhost.exe")
        };
        let system = Process {
            playing: true,
            ..win(0, 0, "")
        };
        let mac_sounds = Process {
            pid: 70,
            path: "/usr/libexec/systemsoundserverd".into(),
            playing: true,
            ..Process::default()
        };
        let apps = group_apps(&[ruda, child, system, mac_sounds], Grouping::ProcessTree, 1);
        assert!(apps.is_empty(), "{apps:?}");
    }

    #[test]
    fn quiet_windowless_processes_are_not_listed() {
        let daemon = win(100, 10, r"C:\Tools\daemon.exe");
        assert!(group_apps(&[daemon], Grouping::ProcessTree, 1).is_empty());
    }

    fn mac(pid: u32, responsible: u32, bundle: &str, name: &str) -> Process {
        Process {
            pid,
            parent: Some(1),
            responsible: Some(responsible),
            path: format!("/Applications/{name}.app/Contents/MacOS/{name}"),
            bundle_id: Some(bundle.into()),
            name: name.into(),
            ..Process::default()
        }
    }

    #[test]
    fn macos_folds_helpers_by_responsible_pid_and_bundle_id() {
        let chrome = Process {
            has_window: true,
            ..mac(500, 500, "com.google.Chrome", "Google Chrome")
        };
        let helper = Process {
            playing: true,
            ..mac(501, 500, "com.google.Chrome.helper", "Google Chrome Helper")
        };
        let ruda_helper = Process {
            playing: true,
            ..mac(601, 9, "app.ruda.helper", "Ruda Helper")
        };
        let apps = group_apps(&[chrome, helper, ruda_helper], Grouping::Responsible, 9);
        assert_eq!(apps.len(), 1, "{apps:?}");
        assert_eq!(apps[0].key, AppKey("com.google.Chrome".into()));
        assert_eq!(apps[0].name, "Google Chrome");
        assert_eq!(apps[0].pids, [500, 501]);
        assert!(apps[0].playing);
    }

    fn app(key: &str, playing: bool) -> App {
        App {
            key: AppKey(key.into()),
            name: key.into(),
            pids: vec![1],
            roots: vec![1],
            has_window: true,
            playing,
        }
    }

    #[test]
    fn the_picker_lists_apps_live_and_keeps_checked_ones_checked() {
        let mut picker = AppPicker::default();
        picker.refresh(vec![app("Discord", true), app("Spotify", false)]);
        picker.toggle(&AppKey("Discord".into()));
        let rows = picker.rows();
        assert_eq!(
            rows.iter()
                .map(|r| (r.name.as_str(), r.playing, r.checked, r.running))
                .collect::<Vec<_>>(),
            [
                ("Discord", true, true, true),
                ("Spotify", false, false, true)
            ]
        );
        // Discord goes quiet: still checked.
        picker.refresh(vec![app("Discord", false), app("Spotify", true)]);
        assert!(picker.rows()[0].checked && !picker.rows()[0].playing);
        // Discord quits: still listed and checked, so it is captured again
        // when it relaunches.
        picker.refresh(vec![app("Spotify", true)]);
        let rows = picker.rows();
        assert_eq!(rows.len(), 2);
        let discord = rows.iter().find(|r| r.name == "Discord").unwrap();
        assert!(discord.checked && !discord.running);
        assert_eq!(picker.checked(), [AppKey("Discord".into())].into());
        picker.toggle(&AppKey("Discord".into()));
        assert!(picker.checked().is_empty());
        assert_eq!(picker.rows().len(), 1);
    }

    fn chunk(ts: u64, samples: &[f32]) -> PcmChunk {
        PcmChunk {
            capture_ts_us: ts,
            samples: samples.to_vec(),
        }
    }

    #[test]
    fn mixing_sums_apps_and_clamps() {
        let one = vec![chunk(1_000, &[0.25, 0.25]), chunk(1_010, &[0.5, 0.5])];
        let two = vec![chunk(900, &[0.75, -0.25])];
        assert_eq!(
            mix(vec![one.clone(), two, Vec::new()]),
            [chunk(900, &[1.0, 0.0, 0.5, 0.5])]
        );
        // One app passes through as it came.
        assert_eq!(mix(vec![Vec::new(), one.clone()]), one);
        assert!(mix(vec![]).is_empty());
    }

    /// A platform whose process table and taps the test drives.
    #[derive(Clone, Default)]
    struct FakeOs(std::sync::Arc<std::sync::Mutex<Os>>);

    #[derive(Default)]
    struct Os {
        processes: Vec<Process>,
        /// Roots with a tap open now.
        open: BTreeSet<u32>,
        /// Roots whose tap fails on the next poll.
        failing: BTreeSet<u32>,
        opens: usize,
    }

    struct FakeTap(u32, FakeOs);

    impl AudioCapture for FakeTap {
        fn poll(&mut self, now: Duration) -> Result<Vec<PcmChunk>, Error> {
            if self.1.0.lock().unwrap().failing.remove(&self.0) {
                return Err(Error::Backend("gone".into()));
            }
            Ok(vec![chunk(now.as_micros() as u64, &[0.125, 0.125])])
        }
    }

    impl Drop for FakeTap {
        fn drop(&mut self) {
            self.1.0.lock().unwrap().open.remove(&self.0);
        }
    }

    impl AppAudio for FakeOs {
        type Target = u32;
        fn grouping(&self) -> Grouping {
            Grouping::ProcessTree
        }
        fn processes(&mut self) -> Result<Vec<Process>, Error> {
            Ok(self.0.lock().unwrap().processes.clone())
        }
        fn targets(&mut self, apps: &[App]) -> Vec<u32> {
            apps.iter().flat_map(|a| a.roots.clone()).collect()
        }
        fn open(&mut self, root: &u32) -> Result<Box<dyn AudioCapture>, Error> {
            let mut os = self.0.lock().unwrap();
            os.open.insert(*root);
            os.opens += 1;
            Ok(Box::new(FakeTap(*root, self.clone())))
        }
    }

    const DISCORD: &str = r"C:\Discord\app\Discord.exe";
    const SPOTIFY: &str = r"C:\Spotify\Spotify.exe";

    #[test]
    fn per_app_capture_taps_checked_apps_and_retaps_on_relaunch() {
        let os = FakeOs::default();
        // Discord is quiet and windowless: still tapped while checked.
        os.0.lock().unwrap().processes = vec![
            win(100, 10, DISCORD),
            win(101, 100, DISCORD),
            win(200, 10, SPOTIFY),
        ];
        let checked = [AppKey(DISCORD.to_lowercase())].into();
        let mut capture = PerAppCapture::new(os.clone(), checked, 1);
        let s = Duration::from_secs;
        let got = capture.poll(s(0)).unwrap();
        assert_eq!(got, [chunk(0, &[0.125, 0.125])]);
        assert_eq!(os.0.lock().unwrap().open, [100].into());

        // Discord quits: its sound drops out without an error.
        os.0.lock().unwrap().processes = vec![win(200, 10, SPOTIFY)];
        os.0.lock().unwrap().failing.insert(100);
        assert_eq!(capture.poll(s(1)).unwrap(), []);
        assert!(os.0.lock().unwrap().open.is_empty());

        // It relaunches under a new pid, and a second instance starts: both
        // trees are tapped and mixed.
        os.0.lock().unwrap().processes = vec![
            win(300, 10, DISCORD),
            win(400, 11, DISCORD),
            win(200, 10, SPOTIFY),
        ];
        let got = capture.poll(s(2)).unwrap();
        assert_eq!(got, [chunk(2_000_000, &[0.25, 0.25])]);
        assert_eq!(os.0.lock().unwrap().open, [300, 400].into());

        // Between rescans nothing is reopened.
        let opens = os.0.lock().unwrap().opens;
        capture.poll(s(2) + Duration::from_millis(100)).unwrap();
        assert_eq!(os.0.lock().unwrap().opens, opens);
    }
}
