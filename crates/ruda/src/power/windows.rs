//! Windows: a power request holds sleep off; a suspend/resume
//! notification says when the system sleeps and wakes.

use super::{KeepAwake, Sink, SleepClock, Watcher};
use std::ffi::c_void;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, POWER_REQUEST_TYPE, PowerClearRequest, PowerCreateRequest,
    PowerRegisterSuspendResumeNotification, PowerRequestDisplayRequired,
    PowerRequestSystemRequired, PowerSetRequest,
};
use windows::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
};
use windows::core::PWSTR;

/// `POWER_REQUEST_CONTEXT_VERSION`.
const CONTEXT_VERSION: u32 = 0;

/// One power request, made on first use, whose system and display parts
/// are set and cleared apart.
#[derive(Default)]
pub(super) struct Assertions {
    request: Option<HANDLE>,
    held: KeepAwake,
}

// SAFETY: a power request handle may be used from any thread.
unsafe impl std::marker::Send for Assertions {}

impl Assertions {
    fn request(&mut self) -> Option<HANDLE> {
        if self.request.is_none() {
            let mut reason: Vec<u16> = "Rudá is sharing or watching a screen"
                .encode_utf16()
                .chain([0])
                .collect();
            let context = REASON_CONTEXT {
                Version: CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: PWSTR(reason.as_mut_ptr()),
                },
            };
            // SAFETY: `context` and its string live across the call, which
            // copies them.
            match unsafe { PowerCreateRequest(&context) } {
                Ok(handle) => self.request = Some(handle),
                Err(e) => tracing::warn!("could not hold off sleep: {e}"),
            }
        }
        self.request
    }

    pub(super) fn set(&mut self, want: KeepAwake) {
        let Some(request) = self.request() else {
            return;
        };
        let parts: [(bool, bool, POWER_REQUEST_TYPE); 2] = [
            (want.system, self.held.system, PowerRequestSystemRequired),
            (want.display, self.held.display, PowerRequestDisplayRequired),
        ];
        for (on, was, kind) in parts {
            // SAFETY: a live request from PowerCreateRequest.
            let result = match (on, was) {
                (true, false) => unsafe { PowerSetRequest(request, kind) },
                (false, true) => unsafe { PowerClearRequest(request, kind) },
                _ => Ok(()),
            };
            if let Err(e) = result {
                tracing::warn!("power request {kind:?}: {e}");
            }
        }
        self.held = want;
    }
}

impl Drop for Assertions {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            // SAFETY: closing the request ends everything it holds.
            unsafe {
                let _ = CloseHandle(request);
            }
        }
    }
}

unsafe extern "system" fn on_power(
    context: *const c_void,
    kind: u32,
    _setting: *const c_void,
) -> u32 {
    // SAFETY: `context` is the leaked `Watcher` registered below; it lives
    // for the rest of the process and is only read here.
    let watcher = unsafe { &*(context as *const Watcher) };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match kind {
        PBT_APMSUSPEND => watcher.sleeping(),
        PBT_APMRESUMEAUTOMATIC => watcher.woke(),
        _ => {}
    }));
    ERROR_SUCCESS.0
}

pub(super) fn watch_sleep(send: Sink) {
    let watcher = Box::into_raw(Box::new(Watcher {
        send,
        clock: std::sync::Mutex::new(SleepClock::default()),
    }));
    let params = Box::into_raw(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(on_power),
        Context: watcher.cast(),
    }));
    let mut registration = std::ptr::null_mut();
    // SAFETY: both boxes are leaked, so they outlive the registration,
    // which is kept for the life of the process.
    let result = unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            HANDLE(params.cast()),
            &mut registration,
        )
    };
    if result != ERROR_SUCCESS {
        tracing::warn!("could not watch system sleep: {result:?}");
    }
}
