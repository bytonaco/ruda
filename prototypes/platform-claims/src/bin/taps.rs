//! PROTOTYPE — claim: Core Audio process taps capture browser/Electron helper processes
//! when grouped by app. Build the bundle with `./taps-bundle.sh` (needs NSAudioCaptureUsageDescription),
//! then: open -W --stdout results/taps.txt TapProbe.app --args <cmd>
//!   list                      every Core Audio process object (pid, bundle ID, responsible pid, output?)
//!   tap <how> <bundle-id>     5 s tap, per-second RMS. how:
//!       main   = only process objects whose bundle ID == <bundle-id>
//!       group  = bundle ID == <bundle-id> or starts with "<bundle-id>." (helper naming)
//!       resp   = process objects whose responsible pid == the main app's pid
//!       bundle = macOS 26 `bundleIDs` on CATapDescription (empty process list)
//!       bundle+ = `bundleIDs` = the app's ID plus every helper bundle ID under its prefix
use objc2::{AnyThread, msg_send, rc::Retained, runtime::AnyObject, sel};
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};
use std::{ffi::c_void, ptr::NonNull, sync::{Arc, Mutex}};

fn addr(sel: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress { mSelector: sel, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain }
}
fn get_bytes(obj: u32, sel: u32) -> Option<Vec<u8>> {
    let a = addr(sel);
    let mut size = 0u32;
    unsafe {
        if AudioObjectGetPropertyDataSize(obj, NonNull::from(&a), 0, std::ptr::null(), NonNull::from(&mut size)) != 0 { return None; }
        let mut buf = vec![0u8; size as usize];
        if AudioObjectGetPropertyData(obj, NonNull::from(&a), 0, std::ptr::null(), NonNull::from(&mut size), NonNull::new(buf.as_mut_ptr() as *mut c_void).unwrap()) != 0 { return None; }
        buf.truncate(size as usize);
        Some(buf)
    }
}
fn get_u32(obj: u32, sel: u32) -> Option<u32> { get_bytes(obj, sel).map(|b| u32::from_ne_bytes(b[..4].try_into().unwrap())) }
fn get_i32(obj: u32, sel: u32) -> Option<i32> { get_u32(obj, sel).map(|v| v as i32) }
fn get_string(obj: u32, sel: u32) -> String {
    get_bytes(obj, sel).map(|b| {
        let p = usize::from_ne_bytes(b[..8].try_into().unwrap()) as *const NSString;
        if p.is_null() { String::new() } else { unsafe { (*p).to_string() } }
    }).unwrap_or_default()
}

unsafe extern "C" { fn responsibility_get_pid_responsible_for_pid(pid: i32) -> i32; }
fn exe_name(pid: i32) -> String {
    let mut buf = [0u8; 4096];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) };
    if n <= 0 { return "?".into(); }
    let s = String::from_utf8_lossy(&buf[..n as usize]).to_string();
    s.rsplit('/').next().unwrap_or("?").to_string()
}

struct Proc { obj: u32, pid: i32, bid: String, resp: i32, out: bool, name: String }
fn processes() -> Vec<Proc> {
    let b = get_bytes(kAudioObjectSystemObject as u32, kAudioHardwarePropertyProcessObjectList).unwrap_or_default();
    b.chunks_exact(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).map(|obj| {
        let pid = get_i32(obj, kAudioProcessPropertyPID).unwrap_or(-1);
        Proc { obj, pid, bid: get_string(obj, kAudioProcessPropertyBundleID), resp: unsafe { responsibility_get_pid_responsible_for_pid(pid) },
               out: get_u32(obj, kAudioProcessPropertyIsRunningOutput).unwrap_or(0) != 0, name: exe_name(pid) }
    }).collect()
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let all = processes();
    println!("=== {:?} args={argv:?}", std::time::SystemTime::now());
    if argv.first().map(String::as_str) != Some("tap") {
        for p in &all {
            println!("obj={:<4} pid={:<6} resp={:<6} out={} bid={:<45} exe={}", p.obj, p.pid, p.resp, p.out as u8, p.bid, p.name);
        }
        return;
    }
    let (how, app) = (argv[1].as_str(), argv[2].as_str());
    // main pid from LaunchServices: a browser's main process may own no Core Audio process object
    let main_pid = unsafe { objc2_app_kit::NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(app)) }
        .firstObject().map(|a| a.processIdentifier());
    println!("  main app pid (NSRunningApplication) = {main_pid:?}");
    let chosen: Vec<&Proc> = all.iter().filter(|p| match how {
        "main" => p.bid == app,
        "group" => p.bid == app || p.bid.starts_with(&format!("{app}.")),
        "resp" => Some(p.resp) == main_pid,
        "bundle+" => false,
        _ => false,
    }).collect();
    for p in &chosen { println!("  include obj={} pid={} out={} bid={} exe={}", p.obj, p.pid, p.out as u8, p.bid, p.name); }
    unsafe {
        let ids: Vec<Retained<NSNumber>> = chosen.iter().map(|p| NSNumber::new_u32(p.obj)).collect();
        let arr = NSArray::from_retained_slice(&ids);
        let desc = CATapDescription::initStereoMixdownOfProcesses(CATapDescription::alloc(), &arr);
        let uuid = NSUUID::new();
        desc.setUUID(&uuid);
        desc.setPrivate(true);
        if how == "bundle" || how == "bundle+" {
            let obj: &AnyObject = &desc;
            let has: bool = msg_send![obj, respondsToSelector: sel!(setBundleIDs:)];
            println!("  CATapDescription responds to setBundleIDs: {has}");
            if !has { return; }
            // bundle+: every distinct bundle ID under the app's prefix, as seen right now
            let mut list: Vec<String> = vec![app.to_string()];
            if how == "bundle+" {
                for p in &all { if p.bid.starts_with(&format!("{app}.")) && !list.contains(&p.bid) { list.push(p.bid.clone()); } }
            }
            println!("  bundleIDs = {list:?}");
            let strs: Vec<Retained<NSString>> = list.iter().map(|b| NSString::from_str(b)).collect();
            let bids = NSArray::from_retained_slice(&strs);
            let _: () = msg_send![obj, setBundleIDs: &*bids];
            let restore: bool = msg_send![obj, respondsToSelector: sel!(setProcessRestoreEnabled:)];
            println!("  responds to setProcessRestoreEnabled: {restore}");
        }
        let mut tap = 0u32;
        let st = AudioHardwareCreateProcessTap(Some(&desc), &mut tap);
        println!("  AudioHardwareCreateProcessTap = {st} tap={tap}");
        if st != 0 { return; }
        let sub = NSDictionary::from_retained_objects(&[&*NSString::from_str("uid")], &[Retained::into_super(Retained::into_super(uuid.UUIDString()))]);
        let k = |c: &std::ffi::CStr| NSString::from_str(c.to_str().unwrap());
        let keys = [k(kAudioAggregateDeviceNameKey), k(kAudioAggregateDeviceUIDKey), k(kAudioAggregateDeviceIsPrivateKey), k(kAudioAggregateDeviceTapAutoStartKey), k(kAudioAggregateDeviceTapListKey)];
        let vals: [Retained<AnyObject>; 5] = [
            Retained::into_super(Retained::into_super(NSString::from_str("TapProbe"))),
            Retained::into_super(Retained::into_super(NSUUID::new().UUIDString())),
            Retained::into_super(Retained::into_super(Retained::into_super(NSNumber::new_bool(true)))),
            Retained::into_super(Retained::into_super(Retained::into_super(NSNumber::new_bool(true)))),
            Retained::into_super(Retained::into_super(NSArray::from_retained_slice(&[sub]))),
        ];
        let krefs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
        let dict = NSDictionary::from_retained_objects(&krefs, &vals);
        let cf = &*(Retained::as_ptr(&dict) as *const CFDictionary);
        let mut agg = 0u32;
        let st = AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut agg));
        println!("  AudioHardwareCreateAggregateDevice = {st} dev={agg}");
        if st != 0 { AudioHardwareDestroyProcessTap(tap); return; }
        let acc = Arc::new(Mutex::new((0f64, 0u64, 0f32)));
        let acc2 = acc.clone();
        let block = block2::RcBlock::new(move |_: NonNull<AudioTimeStamp>, input: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, _: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>| {
            let list = input.as_ref();
            let bufs = std::slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize);
            let mut g = acc2.lock().unwrap();
            for b in bufs {
                if b.mData.is_null() { continue; }
                let s = std::slice::from_raw_parts(b.mData as *const f32, b.mDataByteSize as usize / 4);
                for &x in s { g.0 += (x * x) as f64; g.1 += 1; g.2 = g.2.max(x.abs()); }
            }
        });
        let mut proc_id: AudioDeviceIOProcID = None;
        let st = AudioDeviceCreateIOProcIDWithBlock(NonNull::from(&mut proc_id), agg, None, &*block as *const _ as *mut _);
        let st2 = AudioDeviceStart(agg, proc_id);
        println!("  IOProc = {st}, start = {st2}");
        for sec in 1..=5 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let mut g = acc.lock().unwrap();
            let rms = if g.1 > 0 { (g.0 / g.1 as f64).sqrt() } else { 0.0 };
            let db = if rms > 0.0 { 20.0 * rms.log10() } else { f64::NEG_INFINITY };
            println!("  t={sec}s samples={} rms={db:.1} dBFS peak={:.4}", g.1, g.2);
            *g = (0.0, 0, 0.0);
        }
        AudioDeviceStop(agg, proc_id);
        AudioDeviceDestroyIOProcID(agg, proc_id);
        AudioHardwareDestroyAggregateDevice(agg);
        AudioHardwareDestroyProcessTap(tap);
    }
}
