//! Windows system audio: WASAPI process loopback (Windows 10 build 20348 and
//! later, Windows 11) of every process except Rudá and its children
//! (`PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE` on our own PID).
//!
//! Process loopback has no mix format to ask for, so the stream is opened in
//! the format the pipeline wants: 48 kHz stereo, `f32` (or 16-bit if the
//! engine refuses float). Windows converts. No Windows setting or permission
//! prompt gates it. When nothing plays the stream delivers no packets;
//! `AudioSend` treats the gap as a restart of its clock.

use super::{com_init, guard};
use crate::Error;
use crate::audio::{AudioCapture, CHANNELS, PcmChunk, SAMPLE_RATE, SampleFormat};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, PROCESS_LOOPBACK_MODE,
    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{BLOB, IAgileObject, IAgileObject_Impl};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Variant::VT_BLOB;
use windows::core::{HRESULT, IUnknown, Interface, Ref, implement};

/// How long to wait for Windows to hand over the loopback client.
const ACTIVATION_WAIT: Duration = Duration::from_secs(3);
/// Captured audio older than this is dropped: latency beats completeness.
const MAX_BACKLOG_FRAMES: usize = SAMPLE_RATE as usize / 5;
/// WASAPI's own buffer: 100 ms, in 100 ns units.
const BUFFER_HNS: i64 = 1_000_000;

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

fn backend(what: &str, e: windows::core::Error) -> Error {
    Error::Backend(format!("{what}: {e}"))
}

/// Tells the thread that asked for the client that Windows has it.
#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Completion(Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Completion_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        // The waiter may have given up; nothing to do then.
        let _ = self.0.send(());
        Ok(())
    }
}

impl IAgileObject_Impl for Completion_Impl {}

/// The loopback `IAudioClient` for `pid`'s tree, or for every process but
/// that tree.
fn activate(pid: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<IAudioClient, Error> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: mode,
            },
        },
    };
    // Never dropped: `PropVariantClear` would free the blob, which is `params`
    // on this stack, and corrupt the heap.
    let variant = std::mem::ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: std::ptr::from_mut(&mut params).cast(),
                    },
                },
            }),
        },
    });
    let (tx, rx) = channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Completion(tx).into();
    // SAFETY: `variant` and the params it points at outlive the call, and
    // Windows copies them before it returns.
    let operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&raw const *variant),
            &handler,
        )
    }
    .map_err(|e| backend("activating process loopback", e));
    let operation = operation?;
    rx.recv_timeout(ACTIVATION_WAIT)
        .map_err(|_| Error::Backend("process loopback activation timed out".into()))?;
    let mut result = HRESULT(0);
    let mut client: Option<IUnknown> = None;
    // SAFETY: both out pointers are to live locals.
    unsafe { operation.GetActivateResult(&mut result, &mut client) }
        .map_err(|e| backend("reading the loopback activation", e))?;
    result.ok().map_err(|e| {
        backend(
            "process loopback is not available (needs Windows 10 build 20348)",
            e,
        )
    })?;
    client
        .ok_or_else(|| Error::Backend("process loopback gave no client".into()))?
        .cast()
        .map_err(|e| backend("process loopback client", e))
}

fn wave_format(format: SampleFormat) -> WAVEFORMATEX {
    let bits = (format.bytes() * 8) as u16;
    let block = CHANNELS as u16 * bits / 8;
    WAVEFORMATEX {
        wFormatTag: match format {
            SampleFormat::F32 => WAVE_FORMAT_IEEE_FLOAT,
            SampleFormat::I16 => WAVE_FORMAT_PCM,
        },
        nChannels: CHANNELS as u16,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * u32::from(block),
        nBlockAlign: block,
        wBitsPerSample: bits,
        cbSize: 0,
    }
}

/// 100 ns units of the performance counter, as WASAPI stamps packets.
fn qpc_now_hns() -> u64 {
    let (mut count, mut freq) = (0i64, 0i64);
    // SAFETY: plain calls with live out pointers; these never fail on
    // Windows XP and later.
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    (count as u128 * 10_000_000 / freq.max(1) as u128) as u64
}

/// A running loopback of all system audio but Rudá's, or of one app's
/// process tree.
pub struct ProcessLoopback {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: SampleFormat,
    started: bool,
}

// SAFETY: the client and capture interfaces come from an MTA activation
// with an agile handler, and only the owner of `ProcessLoopback` calls them.
unsafe impl Send for ProcessLoopback {}

impl ProcessLoopback {
    /// Whether this Windows can loop back a process tree (build 20348+).
    /// Probed by trying: there is no cheaper reliable test.
    pub fn available() -> bool {
        com_init().is_ok()
            && activate(
                std::process::id(),
                PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
            )
            .is_ok()
    }

    /// Starts capturing every process but this one's tree.
    pub fn start() -> Result<Self, Error> {
        Self::open(
            std::process::id(),
            PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
        )
    }

    /// Starts capturing `root` and every process it started: one checked
    /// app in per-app mode. System sounds are not in it.
    pub fn include_tree(root: u32) -> Result<Self, Error> {
        Self::open(root, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE)
    }

    fn open(pid: u32, mode: PROCESS_LOOPBACK_MODE) -> Result<Self, Error> {
        com_init()?;
        let mut last = None;
        for format in [SampleFormat::F32, SampleFormat::I16] {
            // A client can be initialised once, so each try gets its own.
            let client = activate(pid, mode)?;
            let wave = wave_format(format);
            // SAFETY: `wave` is a valid format that outlives the call.
            let init = unsafe {
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                    BUFFER_HNS,
                    0,
                    &raw const wave,
                    None,
                )
            };
            match init {
                Ok(()) => return Self::run(client, format),
                Err(e) => last = Some(backend("opening the loopback stream", e)),
            }
        }
        Err(last.unwrap_or_else(|| Error::Backend("no loopback format".into())))
    }

    fn run(client: IAudioClient, format: SampleFormat) -> Result<Self, Error> {
        // SAFETY: an initialised client.
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(|e| backend("getting the capture client", e))?;
        // SAFETY: as above.
        unsafe { client.Start() }.map_err(|e| backend("starting audio capture", e))?;
        Ok(ProcessLoopback {
            client,
            capture,
            format,
            started: true,
        })
    }

    /// Reads every waiting packet: (age in 100 ns, samples).
    fn drain(&mut self) -> Result<Vec<(u64, Vec<f32>)>, Error> {
        let mut out = Vec::new();
        loop {
            // SAFETY: a started capture client.
            let waiting = unsafe { self.capture.GetNextPacketSize() }
                .map_err(|e| backend("reading the loopback packet size", e))?;
            if waiting == 0 {
                return Ok(out);
            }
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
            let mut qpc = 0u64;
            // SAFETY: out pointers are to live locals.
            unsafe {
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))
            }
            .map_err(|e| backend("reading the loopback buffer", e))?;
            let samples = if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                vec![0.0; frames as usize * CHANNELS]
            } else {
                // SAFETY: WASAPI hands `frames` whole frames at `data` until
                // `ReleaseBuffer`.
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        data,
                        frames as usize * CHANNELS * self.format.bytes(),
                    )
                };
                self.format.decode(bytes)
            };
            // SAFETY: releases exactly the buffer just read.
            unsafe { self.capture.ReleaseBuffer(frames) }
                .map_err(|e| backend("releasing the loopback buffer", e))?;
            let age = if qpc == 0 {
                0
            } else {
                qpc_now_hns().saturating_sub(qpc)
            };
            out.push((age, samples));
        }
    }
}

impl AudioCapture for ProcessLoopback {
    fn poll(&mut self, now: Duration) -> Result<Vec<PcmChunk>, Error> {
        let mut packets = guard("audio loopback", || self.drain())??;
        // Latency beats completeness: keep the newest 200 ms.
        let mut frames: usize = packets.iter().map(|(_, s)| s.len() / CHANNELS).sum();
        while frames > MAX_BACKLOG_FRAMES && packets.len() > 1 {
            frames -= packets.remove(0).1.len() / CHANNELS;
        }
        Ok(packets
            .into_iter()
            .map(|(age_hns, samples)| {
                let duration_us =
                    (samples.len() / CHANNELS) as u64 * 1_000_000 / u64::from(SAMPLE_RATE);
                // Packets are stamped with their first sample; without a
                // stamp, assume the packet just ended.
                let back_us = if age_hns == 0 {
                    duration_us
                } else {
                    age_hns / 10
                };
                PcmChunk {
                    capture_ts_us: (now.as_micros() as u64).saturating_sub(back_us),
                    samples,
                }
            })
            .collect())
    }
}

impl Drop for ProcessLoopback {
    fn drop(&mut self) {
        if self.started {
            // SAFETY: a started client, stopped once.
            let _ = unsafe { self.client.Stop() };
        }
    }
}
