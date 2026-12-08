//! macOS: IOPMAssertions hold sleep off; IOKit's root power domain says
//! when the system sleeps and wakes.

use super::{KeepAwake, Sink, SleepClock, Watcher};
use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};

type CFStringRef = *const c_void;
type IONotificationPortRef = *mut c_void;
type IOPMAssertionID = u32;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_IOPM_ASSERTION_LEVEL_ON: u32 = 255;
const K_IO_RETURN_SUCCESS: i32 = 0;
const K_IO_MESSAGE_CAN_SYSTEM_SLEEP: u32 = 0xE000_0270;
const K_IO_MESSAGE_SYSTEM_WILL_SLEEP: u32 = 0xE000_0280;
const K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON: u32 = 0xE000_0300;

type InterestCallback = extern "C" fn(*mut c_void, u32, u32, *mut c_void);

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        assertion_type: CFStringRef,
        level: u32,
        name: CFStringRef,
        id: *mut IOPMAssertionID,
    ) -> i32;
    fn IOPMAssertionRelease(id: IOPMAssertionID) -> i32;
    fn IORegisterForSystemPower(
        refcon: *mut c_void,
        port: *mut IONotificationPortRef,
        callback: InterestCallback,
        notifier: *mut u32,
    ) -> u32;
    fn IONotificationPortGetRunLoopSource(port: IONotificationPortRef) -> *mut c_void;
    fn IOAllowPowerChange(kernel_port: u32, notification_id: isize) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        s: *const c_char,
        encoding: u32,
    ) -> CFStringRef;
    fn CFRelease(cf: *const c_void);
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopAddSource(run_loop: *mut c_void, source: *mut c_void, mode: CFStringRef);
    static kCFRunLoopCommonModes: CFStringRef;
}

/// One held IOPMAssertion, released on drop.
struct Held(IOPMAssertionID);

impl Held {
    fn take(kind: &CStr) -> Option<Held> {
        let name = c"Rudá is sharing or watching a screen";
        // SAFETY: valid NUL-terminated strings; both CFStrings are released
        // below and the out pointer is a live local.
        unsafe {
            let ty = CFStringCreateWithCString(
                std::ptr::null(),
                kind.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            );
            let name = CFStringCreateWithCString(
                std::ptr::null(),
                name.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            );
            let mut id = 0;
            let ok = !ty.is_null()
                && !name.is_null()
                && IOPMAssertionCreateWithName(ty, K_IOPM_ASSERTION_LEVEL_ON, name, &mut id)
                    == K_IO_RETURN_SUCCESS;
            for s in [ty, name] {
                if !s.is_null() {
                    CFRelease(s);
                }
            }
            if ok {
                Some(Held(id))
            } else {
                tracing::warn!("could not hold off sleep: {kind:?}");
                None
            }
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: an id IOPMAssertionCreateWithName gave out, released once.
        unsafe { IOPMAssertionRelease(self.0) };
    }
}

#[derive(Default)]
pub(super) struct Assertions {
    system: Option<Held>,
    display: Option<Held>,
}

impl Assertions {
    pub(super) fn set(&mut self, want: KeepAwake) {
        fn hold(slot: &mut Option<Held>, on: bool, kind: &CStr) {
            match (on, slot.is_some()) {
                (true, false) => *slot = Held::take(kind),
                (false, true) => *slot = None,
                _ => {}
            }
        }
        hold(&mut self.system, want.system, c"PreventUserIdleSystemSleep");
        hold(
            &mut self.display,
            want.display,
            c"PreventUserIdleDisplaySleep",
        );
    }
}

/// The watcher and the root power domain's port, for the callback.
struct Context {
    watcher: Watcher,
    root_port: u32,
}

extern "C" fn on_power(refcon: *mut c_void, _service: u32, message: u32, argument: *mut c_void) {
    // SAFETY: `refcon` is the leaked `Context` registered below; it lives
    // for the rest of the process and is only read here.
    let context = unsafe { &*(refcon as *const Context) };
    let allow = || {
        // SAFETY: the root port from IORegisterForSystemPower and the
        // notification id the message carries.
        unsafe { IOAllowPowerChange(context.root_port, argument as isize) };
    };
    match message {
        // Idle sleep asks first; Rudá's assertions already said no if
        // it needs to stay up.
        K_IO_MESSAGE_CAN_SYSTEM_SLEEP => allow(),
        K_IO_MESSAGE_SYSTEM_WILL_SLEEP => {
            let _ = catch_unwind(AssertUnwindSafe(|| context.watcher.sleeping()));
            allow();
        }
        K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON => {
            let _ = catch_unwind(AssertUnwindSafe(|| context.watcher.woke()));
        }
        _ => {}
    }
}

pub(super) fn watch_sleep(send: Sink) {
    let context = Box::into_raw(Box::new(Context {
        watcher: Watcher {
            send,
            clock: std::sync::Mutex::new(SleepClock::default()),
        },
        root_port: 0,
    }));
    let mut port: IONotificationPortRef = std::ptr::null_mut();
    let mut notifier = 0;
    // SAFETY: `context` is leaked, so it outlives every callback; the
    // callback only runs on the main run loop once its source is added,
    // after `root_port` is written.
    unsafe {
        let root = IORegisterForSystemPower(context.cast(), &mut port, on_power, &mut notifier);
        if root == 0 || port.is_null() {
            tracing::warn!("could not watch system sleep");
            return;
        }
        (*context).root_port = root;
        let source = IONotificationPortGetRunLoopSource(port);
        CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
    }
}
