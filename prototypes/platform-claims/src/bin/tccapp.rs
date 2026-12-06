//! PROTOTYPE — claim: macOS TCC grants (Screen Recording, audio tap) survive a real Velopack
//! auto-update signed with the self-signed cert. See `./tcc-release.sh`.
//!   (no args)  report: Screen Recording preflight + 2 s global audio tap (afplay plays a tone)
//!   request    ask for Screen Recording and trigger the audio-tap prompt
//!   update     report, then update from ./releases via Velopack and restart into the new version
//! Log: ~/Library/Logs/RudaTccProbe.log
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};
use std::{io::Write, ptr::NonNull, sync::{Arc, Mutex}};
use velopack::{UpdateCheck, UpdateManager, VelopackApp, sources::FileSource};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" { fn CGPreflightScreenCaptureAccess() -> bool; fn CGRequestScreenCaptureAccess() -> bool; }

fn log(s: &str) {
    let p = format!("{}/Library/Logs/RudaTccProbe.log", std::env::var("HOME").unwrap());
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap();
    writeln!(f, "{s}").unwrap();
    println!("{s}");
}

/// Global tap (excluding nothing) for `secs`; returns (samples, peak). Denied = samples flow, all zero.
fn audio_tap(secs: u64) -> (u64, f32) {
    unsafe {
        let empty: Retained<NSArray<NSNumber>> = NSArray::new();
        let desc = CATapDescription::initStereoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &empty);
        let uuid = NSUUID::new();
        desc.setUUID(&uuid);
        desc.setPrivate(true);
        let mut tap = 0u32;
        let st = AudioHardwareCreateProcessTap(Some(&desc), &mut tap);
        if st != 0 { log(&format!("  CreateProcessTap failed {st}")); return (0, 0.0); }
        let sub = NSDictionary::from_retained_objects(&[&*NSString::from_str("uid")], &[Retained::into_super(Retained::into_super(uuid.UUIDString()))]);
        let k = |c: &std::ffi::CStr| NSString::from_str(c.to_str().unwrap());
        let keys = [k(kAudioAggregateDeviceNameKey), k(kAudioAggregateDeviceUIDKey), k(kAudioAggregateDeviceIsPrivateKey), k(kAudioAggregateDeviceTapAutoStartKey), k(kAudioAggregateDeviceTapListKey)];
        let vals: [Retained<AnyObject>; 5] = [
            Retained::into_super(Retained::into_super(NSString::from_str("TccProbe"))),
            Retained::into_super(Retained::into_super(NSUUID::new().UUIDString())),
            Retained::into_super(Retained::into_super(Retained::into_super(NSNumber::new_bool(true)))),
            Retained::into_super(Retained::into_super(Retained::into_super(NSNumber::new_bool(true)))),
            Retained::into_super(Retained::into_super(NSArray::from_retained_slice(&[sub]))),
        ];
        let krefs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let dict = NSDictionary::from_retained_objects(&krefs, &vals);
        let mut agg = 0u32;
        AudioHardwareCreateAggregateDevice(&*(Retained::as_ptr(&dict) as *const CFDictionary), NonNull::from(&mut agg));
        let acc = Arc::new(Mutex::new((0u64, 0f32)));
        let acc2 = acc.clone();
        let block = block2::RcBlock::new(move |_: NonNull<AudioTimeStamp>, input: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, _: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>| {
            let list = input.as_ref();
            let bufs = std::slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize);
            let mut g = acc2.lock().unwrap();
            for b in bufs {
                if b.mData.is_null() { continue; }
                for &x in std::slice::from_raw_parts(b.mData as *const f32, b.mDataByteSize as usize / 4) { g.0 += 1; g.1 = g.1.max(x.abs()); }
            }
        });
        let mut proc_id: AudioDeviceIOProcID = None;
        AudioDeviceCreateIOProcIDWithBlock(NonNull::from(&mut proc_id), agg, None, &*block as *const _ as *mut _);
        AudioDeviceStart(agg, proc_id);
        let mut tone = std::process::Command::new("afplay").args(["-t", &secs.to_string(), "/System/Library/Sounds/Submarine.aiff"]).spawn().ok();
        std::thread::sleep(std::time::Duration::from_secs(secs));
        if let Some(t) = tone.as_mut() { let _ = t.wait(); }
        AudioDeviceStop(agg, proc_id);
        AudioDeviceDestroyIOProcID(agg, proc_id);
        AudioHardwareDestroyAggregateDevice(agg);
        AudioHardwareDestroyProcessTap(tap);
        *acc.lock().unwrap()
    }
}

fn report(um: &Option<UpdateManager>) {
    let bundle = std::env::current_exe().unwrap().ancestors().nth(3).unwrap().to_path_buf();
    let dr = std::process::Command::new("codesign").args(["-d", "-r-"]).arg(&bundle).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    let cd = std::process::Command::new("codesign").args(["-dvvv"]).arg(&bundle).output().map(|o| String::from_utf8_lossy(&o.stderr).lines().filter(|l| l.starts_with("CDHash=") || l.starts_with("Authority=")).collect::<Vec<_>>().join(" ")).unwrap_or_default();
    let ver = um.as_ref().map(|u| u.get_current_version_as_string()).unwrap_or("(not installed)".into());
    let screen = unsafe { CGPreflightScreenCaptureAccess() };
    let (n, peak) = audio_tap(2);
    log(&format!("=== {:?} pid={} build={} velopack_version={ver}\n  bundle={}\n  {dr}\n  {cd}\n  ScreenRecording preflight={screen}\n  AudioTap samples={n} peak={peak:.4} => {}",
        std::time::SystemTime::now(), std::process::id(), option_env!("PROBE_BUILD").unwrap_or("?"), bundle.display(), if n > 0 && peak > 0.0 { "GRANTED (non-silent)" } else { "DENIED/silent" }));
}

fn main() {
    VelopackApp::build().run();
    let releases = concat!(env!("CARGO_MANIFEST_DIR"), "/releases");
    let um = UpdateManager::new(FileSource::new(releases), None, None).map_err(|e| log(&format!("  UpdateManager: {e}"))).ok();
    match std::env::args().nth(1).as_deref() {
        Some("request") => {
            let r = unsafe { CGRequestScreenCaptureAccess() };
            log(&format!("  CGRequestScreenCaptureAccess -> {r}"));
            report(&um);
        }
        Some("update") => {
            report(&um);
            let um = um.expect("not a Velopack install");
            match um.check_for_updates().unwrap() {
                UpdateCheck::UpdateAvailable(u) => {
                    log(&format!("  update available: {}", u.TargetFullRelease.Version));
                    um.download_updates(&u, None).unwrap();
                    log("  downloaded; applying and restarting");
                    um.apply_updates_and_restart(&u.TargetFullRelease).unwrap();
                }
                other => log(&format!("  no update: {:?}", std::mem::discriminant(&other))),
            }
        }
        _ => report(&um),
    }
}
