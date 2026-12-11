use super::*;
use crate::Error;
use crate::audio::{AudioCapture, PcmChunk};
use std::collections::BTreeSet;
use std::time::Duration;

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
