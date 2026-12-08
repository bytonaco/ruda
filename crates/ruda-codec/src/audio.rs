//! Opus for Share audio: 48 kHz stereo, 10 ms frames, in-band FEC.
//!
//! libopus comes as `unsafe-libopus` (libopus transpiled to Rust), so there
//! is no C toolchain in the build. Everything unsafe in this crate's audio
//! path sits in this file, behind two safe types.

use crate::Error;
use unsafe_libopus::varargs::{VarArg, VarArgs};
use unsafe_libopus::{
    OPUS_APPLICATION_AUDIO, OPUS_OK, OPUS_SET_BITRATE_REQUEST, OPUS_SET_COMPLEXITY_REQUEST,
    OPUS_SET_INBAND_FEC_REQUEST, OPUS_SET_PACKET_LOSS_PERC_REQUEST, OPUS_SET_SIGNAL_REQUEST,
    OPUS_SIGNAL_MUSIC, OpusDecoder, OpusEncoder, opus_decode_float, opus_decoder_create,
    opus_decoder_destroy, opus_encode_float, opus_encoder_create, opus_encoder_ctl_impl,
    opus_encoder_destroy,
};

/// Samples per second, per channel.
pub const SAMPLE_RATE: u32 = 48_000;
/// Interleaved channels.
pub const CHANNELS: usize = 2;
/// Samples per channel in one 10 ms frame.
pub const FRAME_SAMPLES: usize = 480;
/// Interleaved `f32` values in one frame.
pub const FRAME_LEN: usize = FRAME_SAMPLES * CHANNELS;
/// One frame lasts this long, in microseconds.
pub const FRAME_US: u64 = 10_000;
/// Largest packet the encoder produces; the datagram cap leaves room.
const MAX_PACKET: usize = 1174;
/// Packet loss the encoder protects against, in percent. FEC costs bits in
/// proportion, so this stays low.
const EXPECTED_LOSS_PERCENT: i32 = 10;

fn backend(what: &str, code: i32) -> Error {
    Error::Backend(format!("opus {what} failed ({code})"))
}

/// Encodes 10 ms stereo frames, one Opus packet per frame.
pub struct OpusEncoderStream {
    raw: *mut OpusEncoder,
}

// SAFETY: the encoder state is owned by this value alone and libopus keeps
// no thread-local state; it may move to another thread.
unsafe impl Send for OpusEncoderStream {}

impl OpusEncoderStream {
    /// An encoder at `bitrate_bps`, with in-band FEC on.
    pub fn new(bitrate_bps: u32) -> Result<Self, Error> {
        let mut err = 0;
        // SAFETY: `err` is a valid out pointer; the parameters are valid.
        let raw = unsafe {
            opus_encoder_create(
                SAMPLE_RATE as i32,
                CHANNELS as i32,
                OPUS_APPLICATION_AUDIO,
                &mut err,
            )
        };
        if err != OPUS_OK || raw.is_null() {
            return Err(backend("create", err));
        }
        let mut encoder = OpusEncoderStream { raw };
        encoder.ctl(OPUS_SET_INBAND_FEC_REQUEST, 1)?;
        encoder.ctl(OPUS_SET_PACKET_LOSS_PERC_REQUEST, EXPECTED_LOSS_PERCENT)?;
        encoder.ctl(OPUS_SET_SIGNAL_REQUEST, OPUS_SIGNAL_MUSIC)?;
        // Low complexity keeps the thread cool; 10 ms frames are CELT mostly.
        encoder.ctl(OPUS_SET_COMPLEXITY_REQUEST, 5)?;
        encoder.set_bitrate(bitrate_bps)?;
        Ok(encoder)
    }

    fn ctl(&mut self, request: i32, value: i32) -> Result<(), Error> {
        // SAFETY: `raw` is a live encoder; the request takes one `i32`.
        let code = unsafe {
            opus_encoder_ctl_impl(self.raw, request, VarArgs::new(vec![VarArg::I32(value)]))
        };
        if code == OPUS_OK {
            Ok(())
        } else {
            Err(backend("ctl", code))
        }
    }

    /// Changes the bitrate from the next frame on.
    pub fn set_bitrate(&mut self, bps: u32) -> Result<(), Error> {
        self.ctl(OPUS_SET_BITRATE_REQUEST, bps.min(i32::MAX as u32) as i32)
    }

    /// Encodes one frame of [`FRAME_LEN`] interleaved samples.
    pub fn encode(&mut self, pcm: &[f32]) -> Result<Vec<u8>, Error> {
        if pcm.len() != FRAME_LEN {
            return Err(Error::Backend("opus frame must be 10 ms".into()));
        }
        let mut out = vec![0u8; MAX_PACKET];
        // SAFETY: `pcm` holds `FRAME_SAMPLES` samples per channel and `out`
        // has room for `MAX_PACKET` bytes, as passed.
        let n = unsafe {
            opus_encode_float(
                self.raw,
                pcm.as_ptr(),
                FRAME_SAMPLES as i32,
                out.as_mut_ptr(),
                MAX_PACKET as i32,
            )
        };
        if n < 0 {
            return Err(backend("encode", n));
        }
        out.truncate(n as usize);
        Ok(out)
    }
}

impl Drop for OpusEncoderStream {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `opus_encoder_create` and is freed once.
        unsafe { opus_encoder_destroy(self.raw) };
    }
}

/// Decodes one Sharer's packets, with loss concealment and FEC.
pub struct OpusDecoderStream {
    raw: *mut OpusDecoder,
}

// SAFETY: as for the encoder.
unsafe impl Send for OpusDecoderStream {}

impl OpusDecoderStream {
    pub fn new() -> Result<Self, Error> {
        let mut err = 0;
        // SAFETY: `err` is a valid out pointer; the parameters are valid.
        let raw = unsafe { opus_decoder_create(SAMPLE_RATE as i32, CHANNELS as i32, &mut err) };
        if err != OPUS_OK || raw.is_null() {
            return Err(backend("decoder create", err));
        }
        Ok(OpusDecoderStream { raw })
    }

    fn run(&mut self, data: Option<&[u8]>, fec: bool, out: &mut [f32]) -> Result<(), Error> {
        if out.len() != FRAME_LEN {
            return Err(Error::Backend("opus frame must be 10 ms".into()));
        }
        let (ptr, len) = data.map_or((std::ptr::null(), 0), |d| (d.as_ptr(), d.len() as i32));
        // SAFETY: `data` is `len` bytes or null with length 0 (loss
        // concealment); `out` has room for `FRAME_SAMPLES` per channel.
        let n = unsafe {
            opus_decode_float(
                self.raw,
                ptr,
                len,
                out.as_mut_ptr(),
                FRAME_SAMPLES as i32,
                i32::from(fec),
            )
        };
        if n == FRAME_SAMPLES as i32 {
            Ok(())
        } else {
            Err(backend("decode", n))
        }
    }

    /// Decodes one packet into `out`, [`FRAME_LEN`] interleaved samples.
    pub fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<(), Error> {
        self.run(Some(packet), false, out)
    }

    /// Recovers the frame *before* `next` from the FEC data in `next`.
    pub fn decode_fec(&mut self, next: &[u8], out: &mut [f32]) -> Result<(), Error> {
        self.run(Some(next), true, out)
    }

    /// Conceals one lost frame.
    pub fn conceal(&mut self, out: &mut [f32]) -> Result<(), Error> {
        self.run(None, false, out)
    }
}

impl Drop for OpusDecoderStream {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `opus_decoder_create` and is freed once.
        unsafe { opus_decoder_destroy(self.raw) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frame: usize) -> Vec<f32> {
        (0..FRAME_SAMPLES)
            .flat_map(|i| {
                let t = (frame * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
                let s = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5;
                [s, s]
            })
            .collect()
    }

    fn energy(pcm: &[f32]) -> f32 {
        pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len() as f32
    }

    #[test]
    fn a_tone_survives_the_round_trip() {
        let mut enc = OpusEncoderStream::new(128_000).unwrap();
        let mut dec = OpusDecoderStream::new().unwrap();
        let mut out = vec![0.0; FRAME_LEN];
        for frame in 0..20 {
            let packet = enc.encode(&tone(frame)).unwrap();
            assert!(!packet.is_empty() && packet.len() <= MAX_PACKET);
            dec.decode(&packet, &mut out).unwrap();
        }
        assert!(energy(&out) > 0.05, "tone came back as {}", energy(&out));
    }

    #[test]
    fn packets_fit_the_bitrate() {
        for (bps, max) in [(128_000u32, 400usize), (64_000, 220)] {
            let mut enc = OpusEncoderStream::new(bps).unwrap();
            let bytes: usize = (0..100).map(|f| enc.encode(&tone(f)).unwrap().len()).sum();
            let avg = bytes / 100;
            assert!(avg <= max, "{bps} bps averaged {avg} bytes per packet");
        }
    }

    #[test]
    fn a_lost_frame_is_concealed_and_fec_recovers_it() {
        let mut enc = OpusEncoderStream::new(128_000).unwrap();
        let mut dec = OpusDecoderStream::new().unwrap();
        let packets: Vec<_> = (0..12).map(|f| enc.encode(&tone(f)).unwrap()).collect();
        let mut out = vec![0.0; FRAME_LEN];
        for p in &packets[..8] {
            dec.decode(p, &mut out).unwrap();
        }
        // Frame 8 is lost.
        dec.conceal(&mut out).unwrap();
        dec.decode(&packets[9], &mut out).unwrap();
        // Frame 10 is lost and recovered from 11.
        dec.decode_fec(&packets[11], &mut out).unwrap();
        dec.decode(&packets[11], &mut out).unwrap();
    }

    #[test]
    fn wrong_sized_frames_are_refused() {
        let mut enc = OpusEncoderStream::new(128_000).unwrap();
        assert!(enc.encode(&[0.0; 10]).is_err());
        let mut dec = OpusDecoderStream::new().unwrap();
        assert!(dec.conceal(&mut [0.0; 10]).is_err());
        assert!(dec.decode(&[0xff; 3], &mut vec![0.0; FRAME_LEN]).is_err());
    }
}
