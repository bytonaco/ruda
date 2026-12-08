//! macOS system audio: a Core Audio process tap (macOS 14.2+) of every
//! process except Rudá, read through a private aggregate device. Never
//! ScreenCaptureKit audio.
//!
//! The tap needs the "System Audio Recording" permission (`NSAudioCapture
//! UsageDescription`). Without it the HAL still delivers buffers, but full of
//! silence; [`ProcessTap::start`] cannot tell, so the UI's "no audio? check
//! permissions" hint covers that.

use super::guard;
use crate::Error;
use crate::audio::{AudioCapture, CHANNELS, PcmChunk, Resampler, SAMPLE_RATE};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_audio::{
    AudioDeviceCreateIOProcIDWithBlock, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID,
    AudioDeviceStart, AudioDeviceStop, AudioHardwareCreateAggregateDevice,
    AudioHardwareCreateProcessTap, AudioHardwareDestroyAggregateDevice,
    AudioHardwareDestroyProcessTap, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, CATapDescription, CATapMuteBehavior,
    kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceMainSubDeviceKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceSubDeviceListKey,
    kAudioAggregateDeviceTapAutoStartKey, kAudioAggregateDeviceTapListKey,
    kAudioAggregateDeviceUIDKey, kAudioDevicePropertyDeviceUID,
    kAudioHardwarePropertyDefaultSystemOutputDevice,
    kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioSubDeviceUIDKey,
    kAudioSubTapDriftCompensationKey, kAudioSubTapUIDKey, kAudioTapPropertyFormat,
};
use objc2_core_audio_types::{
    AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp, kAudioFormatFlagIsNonInterleaved,
};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};
use std::collections::VecDeque;
use std::ffi::{CStr, c_void};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long to wait for Rudá's own audio client to show up in the HAL.
const OWN_PROCESS_WAIT: Duration = Duration::from_millis(1000);
/// Captured audio older than this is dropped: latency beats completeness.
const MAX_BACKLOG: Duration = Duration::from_millis(200);

/// What the IO callback hands the poller.
#[derive(Default)]
struct Inbox {
    chunks: VecDeque<(Instant, Vec<f32>)>,
    queued: usize,
    error: Option<String>,
}

type Shared = Arc<Mutex<Inbox>>;

fn lock(shared: &Shared) -> MutexGuard<'_, Inbox> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

fn status(what: &str, code: i32) -> Result<(), Error> {
    if code == 0 {
        Ok(())
    } else {
        Err(Error::Backend(format!("{what} failed ({code})")))
    }
}

fn address(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Reads one `T` property of `object`, with an optional qualifier.
///
/// # Safety
/// `T` must be the plain-data type `selector` returns, valid when zeroed.
pub(super) unsafe fn property<T: Copy, Q>(
    object: AudioObjectID,
    selector: u32,
    qualifier: Option<&Q>,
) -> Result<T, i32> {
    let addr = address(selector);
    let mut out = std::mem::MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>() as u32;
    let (q_size, q_ptr) = qualifier.map_or((0, std::ptr::null()), |q| {
        (
            size_of::<Q>() as u32,
            std::ptr::from_ref(q).cast::<c_void>(),
        )
    });
    // SAFETY: every pointer is to a live local of the stated size.
    let code = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&addr),
            q_size,
            q_ptr,
            NonNull::from(&mut size),
            NonNull::from(&mut out).cast(),
        )
    };
    // SAFETY: zeroed to start with, and the HAL wrote a `T` on success.
    if code == 0 {
        Ok(unsafe { out.assume_init() })
    } else {
        Err(code)
    }
}

/// The HAL's object for this process, once it has an audio client.
fn own_process_object() -> Option<AudioObjectID> {
    let pid = std::process::id() as i32;
    let deadline = Instant::now() + OWN_PROCESS_WAIT;
    loop {
        // SAFETY: the selector yields an `AudioObjectID` for a `pid_t`.
        let object: Result<AudioObjectID, _> = unsafe {
            property(
                kAudioObjectSystemObject as u32,
                kAudioHardwarePropertyTranslatePIDToProcessObject,
                Some(&pid),
            )
        };
        match object {
            Ok(id) if id != 0 => return Some(id),
            _ if Instant::now() >= deadline => return None,
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// The UID of the default system output device, if there is one.
fn default_output_uid() -> Option<Retained<NSString>> {
    // SAFETY: the selector yields an `AudioObjectID`.
    let device: AudioObjectID = unsafe {
        property::<AudioObjectID, ()>(
            kAudioObjectSystemObject as u32,
            kAudioHardwarePropertyDefaultSystemOutputDevice,
            None,
        )
    }
    .ok()
    .filter(|&d| d != 0)?;
    // SAFETY: the selector yields a +1 `CFStringRef`, held here as a
    // pointer-sized value.
    let uid: usize = unsafe { property::<usize, ()>(device, kAudioDevicePropertyDeviceUID, None) }
        .ok()
        .filter(|&p| p != 0)?;
    // SAFETY: a valid, owned CFString; it is toll-free bridged to NSString.
    let uid = unsafe { CFRetained::from_raw(NonNull::new(uid as *mut CFString)?) };
    Some(NSString::from_str(&uid.to_string()))
}

fn key(k: &CStr) -> Retained<NSString> {
    NSString::from_str(k.to_str().unwrap_or_default())
}

fn object<T: objc2::Message>(value: Retained<T>) -> Retained<AnyObject> {
    // SAFETY: every Objective-C object is an `AnyObject`.
    unsafe { Retained::cast_unchecked(value) }
}

fn dictionary(
    entries: Vec<(&CStr, Retained<AnyObject>)>,
) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<_> = entries.iter().map(|(k, _)| key(k)).collect();
    let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let values: Vec<_> = entries.into_iter().map(|(_, v)| v).collect();
    NSDictionary::from_retained_objects(&key_refs, &values)
}

type IoBlock = RcBlock<
    dyn Fn(
        NonNull<AudioTimeStamp>,
        NonNull<AudioBufferList>,
        NonNull<AudioTimeStamp>,
        NonNull<AudioBufferList>,
        NonNull<AudioTimeStamp>,
    ),
>;

/// A running tap of all system audio but Rudá's, or of some processes
/// only.
pub struct ProcessTap {
    tap: AudioObjectID,
    /// 0 until created.
    aggregate: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    started: bool,
    inbox: Shared,
    // Kept alive: the HAL calls the block, on the queue, until the proc is
    // destroyed.
    _block: Option<IoBlock>,
    _queue: Option<DispatchRetained<DispatchQueue>>,
}

// SAFETY: the Core Audio ids are plain integers, and the callback shares
// only the mutex-guarded inbox.
unsafe impl Send for ProcessTap {}

impl ProcessTap {
    /// Whether this macOS has process taps (14.2 and later).
    pub fn available() -> bool {
        // `CATapDescription` is the newest piece; it exists from 14.2.
        objc2::runtime::AnyClass::get(c"CATapDescription").is_some()
    }

    /// Starts tapping every process but this one.
    ///
    /// Rudá's own audio client must already exist for it to be left out:
    /// the caller starts playback first (even silent). Only then has the HAL
    /// an object for this process.
    pub fn start() -> Result<Self, Error> {
        if !Self::available() {
            return Err(Error::Backend("audio capture needs macOS 14.2".into()));
        }
        let excluded: Vec<Retained<NSNumber>> = own_process_object()
            .map(NSNumber::new_u32)
            .into_iter()
            .collect();
        // SAFETY: a plain initialiser on an array we hold.
        let desc = unsafe {
            CATapDescription::initStereoGlobalTapButExcludeProcesses(
                CATapDescription::alloc(),
                &NSArray::from_retained_slice(&excluded),
            )
        };
        Self::with_description(desc)
    }

    /// Starts tapping only `processes`, HAL process objects: the checked
    /// apps in per-app mode. System sounds are not in it.
    pub fn include(processes: &[AudioObjectID]) -> Result<Self, Error> {
        if !Self::available() {
            return Err(Error::Backend("audio capture needs macOS 14.2".into()));
        }
        let included: Vec<Retained<NSNumber>> =
            processes.iter().copied().map(NSNumber::new_u32).collect();
        // SAFETY: a plain initialiser on an array we hold.
        let desc = unsafe {
            CATapDescription::initStereoMixdownOfProcesses(
                CATapDescription::alloc(),
                &NSArray::from_retained_slice(&included),
            )
        };
        Self::with_description(desc)
    }

    fn with_description(desc: Retained<CATapDescription>) -> Result<Self, Error> {
        // SAFETY: plain Core Audio and Objective-C calls on objects we hold.
        let (tap, tap_uid) = unsafe {
            desc.setName(&NSString::from_str("Ruda audio"));
            desc.setPrivate(true);
            desc.setMuteBehavior(CATapMuteBehavior::Unmuted);
            let mut tap: AudioObjectID = 0;
            status(
                "creating the audio tap",
                AudioHardwareCreateProcessTap(Some(&desc), &mut tap),
            )?;
            (tap, desc.UUID().UUIDString())
        };
        // From here `Drop` tears the tap down, whatever fails.
        let mut tapped = ProcessTap {
            tap,
            aggregate: 0,
            proc_id: None,
            started: false,
            inbox: Shared::default(),
            _block: None,
            _queue: None,
        };
        tapped.open(&tap_uid)?;
        Ok(tapped)
    }

    fn open(&mut self, tap_uid: &NSString) -> Result<(), Error> {
        // SAFETY: `kAudioTapPropertyFormat` yields an ASBD.
        let format: AudioStreamBasicDescription =
            unsafe { property::<_, ()>(self.tap, kAudioTapPropertyFormat, None) }
                .map_err(|c| Error::Backend(format!("reading the tap format failed ({c})")))?;
        let rate = format.mSampleRate as u32;
        let channels = format.mChannelsPerFrame.max(1) as usize;
        let planar = format.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0;
        if rate == 0 || format.mBitsPerChannel != 32 {
            return Err(Error::Backend("unexpected audio tap format".into()));
        }

        let mut entries = vec![
            (
                kAudioAggregateDeviceNameKey,
                object(NSString::from_str("Ruda audio")),
            ),
            (
                kAudioAggregateDeviceUIDKey,
                object(NSUUID::new().UUIDString()),
            ),
            (
                kAudioAggregateDeviceIsPrivateKey,
                object(NSNumber::new_bool(true)),
            ),
            (
                kAudioAggregateDeviceTapAutoStartKey,
                object(NSNumber::new_bool(true)),
            ),
            (
                kAudioAggregateDeviceTapListKey,
                object(NSArray::from_retained_slice(&[dictionary(vec![
                    (
                        kAudioSubTapUIDKey,
                        object(NSString::from_str(&tap_uid.to_string())),
                    ),
                    (
                        kAudioSubTapDriftCompensationKey,
                        object(NSNumber::new_bool(true)),
                    ),
                ])])),
            ),
        ];
        if let Some(output) = default_output_uid() {
            entries.push((
                kAudioAggregateDeviceMainSubDeviceKey,
                object(output.clone()),
            ));
            entries.push((
                kAudioAggregateDeviceSubDeviceListKey,
                object(NSArray::from_retained_slice(&[dictionary(vec![(
                    kAudioSubDeviceUIDKey,
                    object(output),
                )])])),
            ));
        }
        let description = dictionary(entries);
        // SAFETY: NSDictionary is toll-free bridged to CFDictionary.
        let description: &CFDictionary =
            unsafe { &*Retained::as_ptr(&description).cast::<CFDictionary>() };
        // SAFETY: a valid description and out pointer.
        status("creating the aggregate device", unsafe {
            AudioHardwareCreateAggregateDevice(description, NonNull::from(&mut self.aggregate))
        })?;

        let resampler = Mutex::new(Resampler::new(rate, SAMPLE_RATE));
        let inbox = self.inbox.clone();
        let block: IoBlock = RcBlock::new(
            move |_now: NonNull<AudioTimeStamp>,
                  input: NonNull<AudioBufferList>,
                  _input_time: NonNull<AudioTimeStamp>,
                  _output: NonNull<AudioBufferList>,
                  _output_time: NonNull<AudioTimeStamp>| {
                let result = guard("audio callback", || {
                    // SAFETY: the HAL passes a valid list for this call.
                    let stereo = unsafe { stereo_f32(input, channels, planar) };
                    if stereo.is_empty() {
                        return;
                    }
                    let mut out = Vec::with_capacity(stereo.len() * 2);
                    resampler
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .process(&stereo, &mut out);
                    push(&inbox, out);
                });
                if let Err(e) = result {
                    lock(&inbox).error = Some(e.to_string());
                }
            },
        );
        let queue = DispatchQueue::new("ruda.audio.tap", None);
        let mut proc_id: AudioDeviceIOProcID = None;
        // SAFETY: the block is kept alive by `self` for as long as the proc.
        let code = unsafe {
            AudioDeviceCreateIOProcIDWithBlock(
                NonNull::from(&mut proc_id),
                self.aggregate,
                Some(&queue),
                RcBlock::as_ptr(&block),
            )
        };
        self._block = Some(block);
        self._queue = Some(queue);
        status("creating the audio IO proc", code)?;
        self.proc_id = proc_id;
        // SAFETY: the device and proc are live.
        status("starting audio capture", unsafe {
            AudioDeviceStart(self.aggregate, proc_id)
        })?;
        self.started = true;
        Ok(())
    }
}

/// Queues `samples`, dropping the oldest when the poller falls behind.
fn push(shared: &Shared, samples: Vec<f32>) {
    let mut inbox = lock(shared);
    inbox.queued += samples.len();
    inbox.chunks.push_back((Instant::now(), samples));
    let cap = (MAX_BACKLOG.as_secs_f64() * f64::from(SAMPLE_RATE)) as usize * CHANNELS;
    while inbox.queued > cap {
        match inbox.chunks.pop_front() {
            Some((_, old)) => inbox.queued -= old.len(),
            None => break,
        }
    }
}

/// The buffers as interleaved stereo `f32`: mono doubled, extra channels
/// dropped, planar buffers interleaved.
///
/// # Safety
/// `list` is a valid `AudioBufferList` for the call.
unsafe fn stereo_f32(list: NonNull<AudioBufferList>, channels: usize, planar: bool) -> Vec<f32> {
    // SAFETY: `mNumberBuffers` buffers follow the header.
    let buffers = unsafe {
        let list = list.as_ref();
        std::slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize)
    };
    let floats = |b: &objc2_core_audio_types::AudioBuffer| -> &[f32] {
        if b.mData.is_null() {
            &[]
        } else {
            // SAFETY: `mData` holds `mDataByteSize` bytes of `f32`.
            unsafe {
                std::slice::from_raw_parts(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4)
            }
        }
    };
    if planar {
        let left = buffers.first().map(floats).unwrap_or(&[]);
        let right = buffers.get(1).map(floats).unwrap_or(left);
        left.iter().zip(right).flat_map(|(&l, &r)| [l, r]).collect()
    } else {
        let Some(buffer) = buffers.first() else {
            return Vec::new();
        };
        let data = floats(buffer);
        match channels {
            1 => data.iter().flat_map(|&s| [s, s]).collect(),
            2 => data.to_vec(),
            n => data
                .chunks_exact(n)
                .flat_map(|frame| [frame[0], frame[1]])
                .collect(),
        }
    }
}

impl AudioCapture for ProcessTap {
    fn poll(&mut self, now: Duration) -> Result<Vec<PcmChunk>, Error> {
        let mut inbox = lock(&self.inbox);
        if let Some(e) = inbox.error.take() {
            return Err(Error::Backend(e));
        }
        inbox.queued = 0;
        Ok(inbox
            .chunks
            .drain(..)
            .map(|(at, samples)| {
                let duration = Duration::from_micros(
                    (samples.len() / CHANNELS) as u64 * 1_000_000 / u64::from(SAMPLE_RATE),
                );
                PcmChunk {
                    // The callback ran when the chunk's last sample was in.
                    capture_ts_us: now
                        .saturating_sub(at.elapsed())
                        .saturating_sub(duration)
                        .as_micros() as u64,
                    samples,
                }
            })
            .collect())
    }
}

impl Drop for ProcessTap {
    fn drop(&mut self) {
        // SAFETY: each id is live and torn down once, in reverse order.
        unsafe {
            if self.aggregate != 0 {
                if self.started {
                    AudioDeviceStop(self.aggregate, self.proc_id);
                }
                if self.proc_id.is_some() {
                    AudioDeviceDestroyIOProcID(self.aggregate, self.proc_id);
                }
                AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            AudioHardwareDestroyProcessTap(self.tap);
        }
    }
}
