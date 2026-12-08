//! What a Windows Sharer can pick: the Displays and windows, and a small
//! live picture of each for Rudá's own picker grid (the system has no
//! picker we can use here).

use crate::{Error, Source, SourceKind};
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW,
    HALFTONE, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject,
    SetStretchBltMode, StretchBlt,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::BOOL;

/// `PW_RENDERFULLCONTENT`: windows drawn by DirectComposition too.
const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);
/// `MONITORINFOF_PRIMARY`.
const PRIMARY: u32 = 1;

/// A small BGRA picture of a Source, top-down, alpha opaque.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

fn size_of_rect(r: &RECT) -> (u32, u32) {
    (
        (r.right - r.left).max(0) as u32,
        (r.bottom - r.top).max(0) as u32,
    )
}

fn displays() -> Vec<Source> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
        // SAFETY: `out` is the vector `displays` passed in.
        let out = unsafe { &mut *(out.0 as *mut Vec<(HMONITOR, RECT, bool)>) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info` is sized for the call.
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            out.push((monitor, info.rcMonitor, info.dwFlags & PRIMARY != 0));
        }
        true.into()
    }
    let mut found: Vec<(HMONITOR, RECT, bool)> = Vec::new();
    // SAFETY: the callback only pushes to `found`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(each),
            LPARAM(&mut found as *mut _ as isize),
        )
    };
    // The primary Display is Display 1.
    found.sort_by_key(|(_, _, primary)| !*primary);
    found
        .into_iter()
        .enumerate()
        .map(|(i, (monitor, rect, _))| Source {
            kind: SourceKind::Display,
            id: monitor.0 as isize as u64,
            name: format!("Display {}", i + 1),
            app: None,
            size: size_of_rect(&rect),
        })
        .collect()
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the buffer is a `u32`, the size `DWMWA_CLOAKED` writes.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
    }
    .is_ok()
        && cloaked != 0
}

fn windows_on_screen() -> Vec<Source> {
    unsafe extern "system" fn each(hwnd: HWND, out: LPARAM) -> BOOL {
        // SAFETY: `out` is the vector `windows_on_screen` passed in.
        let out = unsafe { &mut *(out.0 as *mut Vec<Source>) };
        let mut pid = 0;
        // SAFETY: plain calls on a handle `EnumWindows` gave.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == std::process::id()
                || !IsWindowVisible(hwnd).as_bool()
                || IsIconic(hwnd).as_bool()
                || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
                || GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid())
                || is_cloaked(hwnd)
            {
                return true.into();
            }
            let mut title = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut title).max(0) as usize;
            let mut rect = RECT::default();
            if len == 0 || GetWindowRect(hwnd, &mut rect).is_err() {
                return true.into();
            }
            let size = size_of_rect(&rect);
            if size.0 < 64 || size.1 < 64 {
                return true.into();
            }
            out.push(Source {
                kind: SourceKind::Window,
                id: hwnd.0 as isize as u64,
                name: String::from_utf16_lossy(&title[..len]),
                app: None,
                size,
            });
        }
        true.into()
    }
    let mut found: Vec<Source> = Vec::new();
    // SAFETY: the callback only pushes to `found`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize)) };
    found
}

/// Every Display (the primary one first) and then every window worth
/// sharing, top of the stack first.
pub fn list_sources() -> Result<Vec<Source>, Error> {
    let mut out = displays();
    out.extend(windows_on_screen());
    Ok(out)
}

/// A picture of `source` at most `max_width` wide, or `None` when it
/// cannot be drawn now (gone, minimised). Window pictures come from
/// `PrintWindow`, so they show the window even when covered.
pub fn thumbnail(source: &Source, max_width: u32) -> Option<Thumbnail> {
    let hwnd = HWND(source.id as isize as *mut c_void);
    let monitor = HMONITOR(source.id as isize as *mut c_void);
    let mut rect = RECT::default();
    match source.kind {
        SourceKind::Window => {
            // SAFETY: a stale handle is an error, not UB.
            unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
        }
        SourceKind::Display => {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: `info` is sized for the call.
            if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
                return None;
            }
            rect = info.rcMonitor;
        }
    }
    let (sw, sh) = size_of_rect(&rect);
    if sw == 0 || sh == 0 {
        return None;
    }
    let tw = max_width.clamp(1, sw);
    let th = ((u64::from(sh) * u64::from(tw)) / u64::from(sw)).max(1) as u32;
    // SAFETY: GDI objects are created, used and freed in this block.
    unsafe {
        let screen = GetDC(None);
        let target = Gdi::new(screen, tw, th)?;
        SetStretchBltMode(target.dc, HALFTONE);
        let drawn = match source.kind {
            SourceKind::Display => StretchBlt(
                target.dc,
                0,
                0,
                tw as i32,
                th as i32,
                Some(screen),
                rect.left,
                rect.top,
                sw as i32,
                sh as i32,
                SRCCOPY,
            )
            .as_bool(),
            SourceKind::Window => match Gdi::new(screen, sw, sh) {
                Some(full) => {
                    PrintWindow(hwnd, full.dc, PW_RENDERFULLCONTENT).as_bool()
                        && StretchBlt(
                            target.dc,
                            0,
                            0,
                            tw as i32,
                            th as i32,
                            Some(full.dc),
                            0,
                            0,
                            sw as i32,
                            sh as i32,
                            SRCCOPY,
                        )
                        .as_bool()
                }
                None => false,
            },
        };
        let pixels = drawn.then(|| target.read(tw, th)).flatten();
        drop(target);
        ReleaseDC(None, screen);
        pixels.map(|bgra| Thumbnail {
            width: tw,
            height: th,
            bgra,
        })
    }
}

/// A memory DC with a bitmap of its own, freed on drop.
struct Gdi {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
}

impl Gdi {
    /// # Safety
    /// `screen` is a valid DC.
    unsafe fn new(screen: HDC, width: u32, height: u32) -> Option<Gdi> {
        // SAFETY: valid per the caller; failures return null handles.
        unsafe {
            let dc = CreateCompatibleDC(Some(screen));
            let bitmap = CreateCompatibleBitmap(screen, width as i32, height as i32);
            if dc.is_invalid() || bitmap.is_invalid() {
                if !bitmap.is_invalid() {
                    let _ = DeleteObject(bitmap.into());
                }
                if !dc.is_invalid() {
                    let _ = DeleteDC(dc);
                }
                return None;
            }
            let old = SelectObject(dc, bitmap.into());
            Some(Gdi { dc, bitmap, old })
        }
    }

    /// The bitmap as top-down BGRA with opaque alpha.
    fn read(&self, width: u32, height: u32) -> Option<Vec<u8>> {
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; width as usize * height as usize * 4];
        // SAFETY: the bitmap is deselected first, as `GetDIBits` needs, and
        // the buffer holds `height` rows of `width` 32-bit pixels.
        let rows = unsafe {
            SelectObject(self.dc, self.old);
            let rows = GetDIBits(
                self.dc,
                self.bitmap,
                0,
                height,
                Some(bgra.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            SelectObject(self.dc, self.bitmap.into());
            rows
        };
        if rows == 0 {
            return None;
        }
        for px in bgra.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Some(bgra)
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        // SAFETY: both were created in `new` and are freed once.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}
