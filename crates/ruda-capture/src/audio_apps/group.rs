use super::{App, AppKey, Grouping, Process};
use std::collections::{BTreeMap, BTreeSet};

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
