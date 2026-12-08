//! macOS per-app audio: the process table with responsible PIDs and bundle
//! IDs, which processes have a window or play sound, and one Core Audio
//! tap of exactly the checked apps' audio processes.

use super::audio::{ProcessTap, property};
use crate::Error;
use crate::audio::AudioCapture;
use crate::audio_apps::{App, AppAudio, Grouping, Process, group_apps};
use objc2::rc::autoreleasepool;
use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
    AudioObjectPropertyAddress, kAudioHardwarePropertyProcessObjectList,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
    kAudioProcessPropertyIsRunningOutput, kAudioProcessPropertyPID,
};
use objc2_core_graphics::{
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGWindowLayer, kCGWindowOwnerPID,
};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSNumber, NSString};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_int, c_void};
use std::ptr::NonNull;

unsafe extern "C" {
    fn proc_listallpids(buffer: *mut c_void, size: c_int) -> c_int;
    fn proc_pidpath(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
    /// libsystem's answer to "which app is this helper part of".
    fn responsibility_get_pid_responsible_for_pid(pid: c_int) -> c_int;
}

/// Every pid.
fn all_pids() -> Vec<i32> {
    // SAFETY: a null buffer asks for the count; then a buffer of that size.
    unsafe {
        let n = proc_listallpids(std::ptr::null_mut(), 0).max(0) as usize;
        let mut pids = vec![0i32; n + 64];
        let got = proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * size_of::<i32>()) as c_int,
        )
        .max(0) as usize;
        pids.truncate(got.min(pids.len()));
        pids.retain(|&p| p > 0);
        pids
    }
}

fn pid_path(pid: i32) -> Option<String> {
    let mut buf = [0u8; 4096];
    // SAFETY: the buffer is as large as stated.
    let len = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (len > 0).then(|| String::from_utf8_lossy(&buf[..len as usize]).into_owned())
}

/// The innermost `.app` bundle a path is in.
fn app_dir(path: &str) -> Option<&str> {
    path.rfind(".app/").map(|i| &path[..i + 4])
}

/// The bundle ID and name of the app at `dir`.
fn bundle_info(dir: &str) -> (Option<String>, String) {
    let name = dir
        .rsplit('/')
        .next()
        .and_then(|n| n.strip_suffix(".app"))
        .unwrap_or(dir)
        .to_string();
    let id = autoreleasepool(|_| {
        NSBundle::bundleWithPath(&NSString::from_str(dir))
            .and_then(|b| b.bundleIdentifier())
            .map(|id| id.to_string())
    });
    (id, name)
}

/// The HAL's process objects: (object, pid, playing).
fn audio_processes() -> Vec<(AudioObjectID, i32, bool)> {
    let addr = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyProcessObjectList,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size = 0u32;
    // SAFETY: pointers to live locals.
    let code = unsafe {
        AudioObjectGetPropertyDataSize(
            kAudioObjectSystemObject as u32,
            NonNull::from(&addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if code != 0 || size == 0 {
        return Vec::new();
    }
    let mut ids = vec![0 as AudioObjectID; size as usize / size_of::<AudioObjectID>()];
    // SAFETY: the buffer holds `size` bytes.
    let code = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as u32,
            NonNull::from(&addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::new(ids.as_mut_ptr().cast()).expect("non-null"),
        )
    };
    if code != 0 {
        return Vec::new();
    }
    ids.truncate(size as usize / size_of::<AudioObjectID>());
    ids.into_iter()
        .filter_map(|id| {
            // SAFETY: the selectors yield a `pid_t` and a `UInt32`.
            let pid: i32 =
                unsafe { property::<i32, ()>(id, kAudioProcessPropertyPID, None) }.ok()?;
            let running: u32 =
                unsafe { property::<u32, ()>(id, kAudioProcessPropertyIsRunningOutput, None) }
                    .unwrap_or(0);
            Some((id, pid, running != 0))
        })
        .collect()
}

/// Processes owning an on-screen window in the normal layer.
fn window_pids() -> HashSet<i32> {
    let mut out = HashSet::new();
    let Some(list) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    ) else {
        return out;
    };
    // SAFETY: CFArray of CFDictionary is toll-free bridged to NSArray of
    // NSDictionary; the list outlives the borrow.
    let list: &NSArray<NSDictionary<NSString, NSNumber>> = unsafe { &*(&raw const *list).cast() };
    // SAFETY: the keys are CFStrings, bridged to NSString.
    let (owner, layer): (&NSString, &NSString) = unsafe {
        (
            &*(&raw const *kCGWindowOwnerPID).cast(),
            &*(&raw const *kCGWindowLayer).cast(),
        )
    };
    autoreleasepool(|_| {
        for window in list.iter() {
            let layer = window.objectForKey(layer).map_or(-1, |n| n.intValue());
            if layer == 0
                && let Some(pid) = window.objectForKey(owner)
            {
                out.insert(pid.intValue());
            }
        }
    });
    out
}

/// Every process, with responsible pid and bundle ID; with window and
/// playing flags when `flags`.
fn table(flags: bool) -> Vec<Process> {
    let (windows, playing) = if flags {
        let playing: HashSet<i32> = audio_processes()
            .into_iter()
            .filter(|(_, _, on)| *on)
            .map(|(_, pid, _)| pid)
            .collect();
        (window_pids(), playing)
    } else {
        (HashSet::new(), HashSet::new())
    };
    let mut bundles: HashMap<String, (Option<String>, String)> = HashMap::new();
    all_pids()
        .into_iter()
        .filter_map(|pid| {
            let path = pid_path(pid)?;
            // SAFETY: a plain call; unknown pids answer -1.
            let responsible = unsafe { responsibility_get_pid_responsible_for_pid(pid) };
            let (bundle_id, name) = match app_dir(&path) {
                Some(dir) => bundles
                    .entry(dir.to_string())
                    .or_insert_with(|| bundle_info(dir))
                    .clone(),
                None => (None, path.rsplit('/').next().unwrap_or("").to_string()),
            };
            Some(Process {
                pid: pid as u32,
                parent: None,
                responsible: (responsible > 0).then_some(responsible as u32),
                path,
                bundle_id,
                name,
                has_window: windows.contains(&pid),
                playing: playing.contains(&pid),
            })
        })
        .collect()
}

/// The apps a Sharer can pick now: those with a window or playing sound.
pub fn list_apps() -> Vec<App> {
    group_apps(&table(true), Grouping::Responsible, std::process::id())
}

/// Per-app audio on macOS: one tap of every audio process of the checked
/// apps. A helper that starts playing changes the set and the tap is made
/// again.
#[derive(Default)]
pub struct MacApps;

impl AppAudio for MacApps {
    type Target = Vec<AudioObjectID>;

    fn grouping(&self) -> Grouping {
        Grouping::Responsible
    }

    fn processes(&mut self) -> Result<Vec<Process>, Error> {
        Ok(table(false))
    }

    fn targets(&mut self, apps: &[App]) -> Vec<Vec<AudioObjectID>> {
        let pids: HashSet<u32> = apps.iter().flat_map(|a| a.pids.iter().copied()).collect();
        let mut objects: Vec<AudioObjectID> = audio_processes()
            .into_iter()
            .filter(|(_, pid, _)| pids.contains(&(*pid as u32)))
            .map(|(id, _, _)| id)
            .collect();
        objects.sort_unstable();
        if objects.is_empty() {
            Vec::new()
        } else {
            vec![objects]
        }
    }

    fn open(&mut self, objects: &Vec<AudioObjectID>) -> Result<Box<dyn AudioCapture>, Error> {
        Ok(Box::new(ProcessTap::include(objects)?))
    }
}
