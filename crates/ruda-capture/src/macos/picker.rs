//! The system content picker, `SCContentSharingPicker`: one Display or one
//! window. Using it, not our own list, avoids the macOS 15 monthly
//! "bypass the system window picker" prompt.

use super::filters::remember;
use crate::{Error, Source, SourceKind};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, Message, define_class, msg_send};
use objc2_foundation::{NSArray, NSBundle, NSError, NSObjectProtocol, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCContentSharingPicker, SCContentSharingPickerConfiguration,
    SCContentSharingPickerMode, SCContentSharingPickerObserver, SCShareableContentStyle, SCStream,
};
use std::sync::Mutex;

/// What the picker answered: a Source, or `None` when it was cancelled.
pub type Done = Box<dyn FnOnce(Result<Option<Source>, Error>) + Send>;

struct Ivars {
    done: Mutex<Option<Done>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = Ivars]
    struct Observer;

    unsafe impl NSObjectProtocol for Observer {}

    unsafe impl SCContentSharingPickerObserver for Observer {
        #[unsafe(method(contentSharingPicker:didCancelForStream:))]
        fn did_cancel(&self, _picker: &SCContentSharingPicker, _stream: Option<&SCStream>) {
            self.finish(Ok(None));
        }

        #[unsafe(method(contentSharingPicker:didUpdateWithFilter:forStream:))]
        fn did_update(
            &self,
            _picker: &SCContentSharingPicker,
            filter: &SCContentFilter,
            _stream: Option<&SCStream>,
        ) {
            let result = super::guard("picker callback", || source_of(filter))
                .and_then(|source| source.ok_or_else(|| Error::Backend("empty pick".into())));
            if let Ok(source) = &result {
                remember(source, filter.retain());
            }
            self.finish(result.map(Some));
        }

        #[unsafe(method(contentSharingPickerStartDidFailWithError:))]
        fn did_fail(&self, error: &NSError) {
            self.finish(Err(Error::Backend(
                error.localizedDescription().to_string(),
            )));
        }
    }
);

impl Observer {
    fn new(done: Done) -> Retained<Self> {
        let this = Observer::alloc().set_ivars(Ivars {
            done: Mutex::new(Some(done)),
        });
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }

    /// Answers once, then lets the picker go.
    fn finish(&self, result: Result<Option<Source>, Error>) {
        let done = self
            .ivars()
            .done
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(done) = done {
            done(result);
        }
        // SAFETY: plain calls on the shared picker, on the main thread.
        unsafe {
            let picker = SCContentSharingPicker::sharedPicker();
            if let Some(active) = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).take() {
                picker.removeObserver(ProtocolObject::from_ref(&*active.0));
            }
            picker.setActive(false);
        }
    }
}

/// The observer of the picker on screen; the picker does not retain it.
struct Active(Retained<Observer>);

// SAFETY: only touched on the main thread, behind the mutex.
unsafe impl Send for Active {}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

/// The Source a picked filter captures, if it is one Display or one window.
fn source_of(filter: &SCContentFilter) -> Option<Source> {
    // SAFETY: plain property reads.
    unsafe {
        let scale = f64::from(filter.pointPixelScale().max(1.0));
        let rect = filter.contentRect();
        let size = (
            (rect.size.width * scale).round().max(0.0) as u32,
            (rect.size.height * scale).round().max(0.0) as u32,
        );
        match filter.style() {
            SCShareableContentStyle::Window => {
                let window = filter.includedWindows().firstObject()?;
                Some(Source {
                    kind: SourceKind::Window,
                    id: u64::from(window.windowID()),
                    name: window.title().map(|t| t.to_string()).unwrap_or_default(),
                    app: window
                        .owningApplication()
                        .map(|a| a.applicationName().to_string()),
                    size,
                })
            }
            SCShareableContentStyle::Display => {
                let displays = filter.includedDisplays();
                let display = displays.firstObject()?;
                Some(Source {
                    kind: SourceKind::Display,
                    id: u64::from(display.displayID()),
                    name: format!("Display {}", display.displayID()),
                    app: None,
                    size,
                })
            }
            _ => None,
        }
    }
}

/// Opens the system picker. `done` runs on the main thread once the person
/// picks or cancels. Call it from the main thread only.
pub fn pick(
    done: impl FnOnce(Result<Option<Source>, Error>) + Send + 'static,
) -> Result<(), Error> {
    let Some(_main) = MainThreadMarker::new() else {
        return Err(Error::Backend("the picker opens on the main thread".into()));
    };
    if ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return Err(Error::Backend("the picker is already open".into()));
    }
    let observer = Observer::new(Box::new(done));
    // SAFETY: plain ScreenCaptureKit calls on the main thread.
    unsafe {
        let picker = SCContentSharingPicker::sharedPicker();
        let config = SCContentSharingPickerConfiguration::new();
        config.setAllowedPickerModes(
            SCContentSharingPickerMode::SingleWindow | SCContentSharingPickerMode::SingleDisplay,
        );
        if let Some(id) = NSBundle::mainBundle().bundleIdentifier() {
            config.setExcludedBundleIDs(&NSArray::from_retained_slice(&[NSString::from_str(
                &id.to_string(),
            )]));
        }
        picker.setDefaultConfiguration(&config);
        picker.setActive(true);
        picker.addObserver(ProtocolObject::from_ref(&*observer));
        *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Active(observer));
        picker.present();
    }
    Ok(())
}
