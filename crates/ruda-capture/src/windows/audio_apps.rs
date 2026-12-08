//! Windows per-app audio: the process table (Toolhelp), which processes
//! have a window or an active audio session, and one include-tree process
//! loopback client per checked app's tree root, mixed in-app.

use super::audio::ProcessLoopback;
use super::com_init;
use crate::Error;
use crate::audio::AudioCapture;
use crate::audio_apps::{App, AppAudio, Grouping, Process, group_apps};
use std::collections::HashSet;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, Interface, PWSTR};

fn backend(what: &str, e: windows::core::Error) -> Error {
    Error::Backend(format!("{what}: {e}"))
}

/// The full path of `pid`'s executable, if Windows lets us read it.
fn exe_path(pid: u32) -> Option<String> {
    // SAFETY: plain calls; the handle is closed before returning.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        ok.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Every process, with its parent and exe path.
fn snapshot() -> Result<Vec<Process>, Error> {
    // SAFETY: a snapshot handle walked with a correctly sized entry, then
    // closed.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
            .map_err(|e| backend("listing processes", e))?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut out = Vec::new();
        let mut more = Process32FirstW(snap, &mut entry).is_ok();
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let pid = entry.th32ProcessID;
            let path = exe_path(pid).unwrap_or_else(|| exe.clone());
            let name = exe
                .strip_suffix(".exe")
                .or_else(|| exe.strip_suffix(".EXE"))
                .unwrap_or(&exe)
                .to_string();
            out.push(Process {
                pid,
                parent: Some(entry.th32ParentProcessID).filter(|&p| p != 0 && p != pid),
                path,
                name,
                ..Process::default()
            });
            more = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
        Ok(out)
    }
}

/// Processes owning a top-level window a user would call the app's.
fn window_pids() -> HashSet<u32> {
    unsafe extern "system" fn each(hwnd: HWND, out: LPARAM) -> BOOL {
        // SAFETY: `out` is the set `window_pids` passed in.
        let out = unsafe { &mut *(out.0 as *mut HashSet<u32>) };
        // SAFETY: plain calls on a handle `EnumWindows` gave.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool()
                || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
                || GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid())
                || GetWindowTextLengthW(hwnd) == 0
            {
                return true.into();
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            out.insert(pid);
        }
        true.into()
    }
    let mut found = HashSet::new();
    // SAFETY: the callback only inserts into `found`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize)) };
    found
}

/// Processes with an active audio session on the default output.
fn playing_pids() -> HashSet<u32> {
    let mut out = HashSet::new();
    if com_init().is_err() {
        return out;
    }
    // SAFETY: COM calls on interfaces we hold, in the process MTA.
    let _ = (|| -> windows::core::Result<()> {
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
            let sessions = manager.GetSessionEnumerator()?;
            for i in 0..sessions.GetCount()? {
                let control = sessions.GetSession(i)?;
                if control.GetState()? != AudioSessionStateActive {
                    continue;
                }
                let control: IAudioSessionControl2 = control.cast()?;
                if let Ok(pid) = control.GetProcessId() {
                    out.insert(pid);
                }
            }
        }
        Ok(())
    })();
    out
}

/// Every process, with window and playing flags.
pub fn processes() -> Result<Vec<Process>, Error> {
    let mut table = snapshot()?;
    let windows = window_pids();
    let playing = playing_pids();
    for p in &mut table {
        p.has_window = windows.contains(&p.pid);
        p.playing = playing.contains(&p.pid);
    }
    Ok(table)
}

/// The apps a Sharer can pick now: those with a window or playing sound.
pub fn list_apps() -> Result<Vec<App>, Error> {
    Ok(group_apps(
        &processes()?,
        Grouping::ProcessTree,
        std::process::id(),
    ))
}

/// Per-app audio on Windows: one include-tree loopback per tree root.
#[derive(Default)]
pub struct WindowsApps;

impl AppAudio for WindowsApps {
    type Target = u32;

    fn grouping(&self) -> Grouping {
        Grouping::ProcessTree
    }

    fn processes(&mut self) -> Result<Vec<Process>, Error> {
        // Grouping needs only the tree: skip the window and session scans.
        snapshot()
    }

    fn targets(&mut self, apps: &[App]) -> Vec<u32> {
        apps.iter().flat_map(|a| a.roots.iter().copied()).collect()
    }

    fn open(&mut self, root: &u32) -> Result<Box<dyn AudioCapture>, Error> {
        Ok(Box::new(ProcessLoopback::include_tree(*root)?))
    }
}
