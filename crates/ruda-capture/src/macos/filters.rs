//! ScreenCaptureKit filters for a [`Source`]: the ones the system picker
//! chose, and the ones built from a Display or window id.

use super::{ScreenCapture, own_apps, shareable_content, shareable_content_of};
use crate::{Error, Source, SourceKind, SourceStatus};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_foundation::NSArray;
use objc2_screen_capture_kit::{SCContentFilter, SCWindow};
use std::sync::Mutex;

/// A filter the system picker chose, kept so its Source can be captured
/// through it: the picker's grant needs no Screen Recording access of our
/// own.
struct Picked(Retained<SCContentFilter>);

// SAFETY: a content filter is immutable once built.
unsafe impl Send for Picked {}

static PICKED: Mutex<Vec<((SourceKind, u64), Picked)>> = Mutex::new(Vec::new());

/// Most picker results kept.
const PICKED_KEPT: usize = 8;

pub(super) fn remember(source: &Source, filter: Retained<SCContentFilter>) {
    let mut picked = PICKED.lock().unwrap_or_else(|e| e.into_inner());
    let key = (source.kind, source.id);
    picked.retain(|(k, _)| *k != key);
    picked.push((key, Picked(filter)));
    if picked.len() > PICKED_KEPT {
        picked.remove(0);
    }
}

fn picked(source: &Source) -> Option<Retained<SCContentFilter>> {
    let key = (source.kind, source.id);
    let picked = PICKED.lock().unwrap_or_else(|e| e.into_inner());
    picked
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, p)| p.0.clone())
}

/// The ScreenCaptureKit filter that captures `source`, the main Display
/// for `None`. Rudá's own windows are left out of Displays.
pub(super) fn filter_for(source: Option<&Source>) -> Result<Retained<SCContentFilter>, Error> {
    if let Some(filter) = source.and_then(picked) {
        return Ok(filter);
    }
    let content = shareable_content()?;
    // SAFETY: plain property reads and initialisers on objects we hold.
    unsafe {
        let display = |id: u32| {
            let own = own_apps(&content);
            let displays = content.displays();
            let display = displays
                .iter()
                .find(|d| d.displayID() == id)
                .ok_or_else(|| Error::Backend("that Display is gone".into()))?;
            Ok(
                SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                    SCContentFilter::alloc(),
                    &display,
                    &NSArray::from_retained_slice(&own),
                    &NSArray::<SCWindow>::new(),
                ),
            )
        };
        match source {
            Some(Source {
                kind: SourceKind::Window,
                id,
                ..
            }) => {
                let windows = content.windows();
                let window = windows
                    .iter()
                    .find(|w| u64::from(w.windowID()) == *id)
                    .ok_or_else(|| Error::Backend("that window is gone".into()))?;
                Ok(SCContentFilter::initWithDesktopIndependentWindow(
                    SCContentFilter::alloc(),
                    &window,
                ))
            }
            Some(Source {
                kind: SourceKind::Display,
                id,
                ..
            }) => display(*id as u32),
            None => {
                let main = objc2_core_graphics::CGMainDisplayID();
                let displays = content.displays();
                let id = displays
                    .iter()
                    .find(|d| d.displayID() == main)
                    .or_else(|| displays.firstObject())
                    .map(|d| d.displayID())
                    .ok_or_else(|| Error::Backend("no display to capture".into()))?;
                display(id)
            }
        }
    }
}

/// Whether `source` (the main Display for `None`) can be captured now, and
/// its size: a window that is not on screen but still exists is minimised
/// (or on another Space); one that does not exist, or a Display that is
/// gone, is closed.
pub(super) fn probe_source(source: Option<&Source>) -> Result<(SourceStatus, (u32, u32)), Error> {
    let content = shareable_content_of(true)?;
    // SAFETY: plain property reads.
    unsafe {
        match source {
            Some(Source {
                kind: SourceKind::Window,
                id,
                ..
            }) => {
                let find = |content: &objc2_screen_capture_kit::SCShareableContent| {
                    content
                        .windows()
                        .iter()
                        .find(|w| u64::from(w.windowID()) == *id)
                        .map(|w| {
                            let frame = w.frame();
                            (frame.size.width as u32, frame.size.height as u32)
                        })
                };
                if let Some(size) = find(&content) {
                    return Ok((SourceStatus::Live, size));
                }
                let all = shareable_content_of(false)?;
                Ok(match find(&all) {
                    Some(size) => (SourceStatus::Minimised, size),
                    None => (SourceStatus::Closed, (0, 0)),
                })
            }
            other => {
                let wanted =
                    other.map_or_else(|| objc2_core_graphics::CGMainDisplayID(), |s| s.id as u32);
                Ok(
                    match content.displays().iter().find(|d| d.displayID() == wanted) {
                        Some(d) => (
                            SourceStatus::Live,
                            (d.width().max(0) as u32, d.height().max(0) as u32),
                        ),
                        None => (SourceStatus::Closed, (0, 0)),
                    },
                )
            }
        }
    }
}

impl ScreenCapture {
    /// Native size of `source` in pixels (the main Display for `None`).
    pub fn source_size(source: Option<&Source>) -> Result<(u32, u32), Error> {
        let Some(source) = source else {
            return Self::main_display_size();
        };
        if source.size.0 > 0 && source.size.1 > 0 {
            return Ok(source.size);
        }
        Self::list_sources()?
            .into_iter()
            .find(|s| s.kind == source.kind && s.id == source.id)
            .map(|s| s.size)
            .ok_or_else(|| Error::Backend("that Source is gone".into()))
    }

    /// Every Display and window that can be captured now, Displays first.
    /// Needs Screen Recording access.
    pub fn list_sources() -> Result<Vec<Source>, Error> {
        let content = shareable_content()?;
        let own = std::process::id() as i32;
        // SAFETY: plain property reads.
        unsafe {
            let mut out: Vec<Source> = content
                .displays()
                .iter()
                .enumerate()
                .map(|(i, d)| Source {
                    kind: SourceKind::Display,
                    id: u64::from(d.displayID()),
                    name: format!("Display {}", i + 1),
                    app: None,
                    size: (d.width().max(0) as u32, d.height().max(0) as u32),
                })
                .collect();
            for w in content.windows().iter() {
                let app = w.owningApplication();
                let title = w.title().map(|t| t.to_string()).unwrap_or_default();
                if w.windowLayer() != 0
                    || title.is_empty()
                    || app.as_ref().is_some_and(|a| a.processID() == own)
                {
                    continue;
                }
                let frame = w.frame();
                out.push(Source {
                    kind: SourceKind::Window,
                    id: u64::from(w.windowID()),
                    name: title,
                    app: app.map(|a| a.applicationName().to_string()),
                    size: (frame.size.width as u32, frame.size.height as u32),
                });
            }
            Ok(out)
        }
    }
}
