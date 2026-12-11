//! Opus for Share audio: 48 kHz stereo, 10 ms frames, in-band FEC.
//!
//! libopus comes through the `opus` crate, which builds it from bundled
//! source with cmake and links it statically. This file wraps it in two
//! types that fix the 48 kHz stereo 10 ms shape.

use crate::Error;
use opus::{Application, Bitrate, Channels, Decoder, Encoder, Signal};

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

fn backend(what: &str, e: opus::Error) -> Error {
    Error::Backend(format!("opus {what} failed ({e})"))
}

/// Encodes 10 ms stereo frames, one Opus packet per frame.
pub struct OpusEncoderStream {
    encoder: Encoder,
}

impl OpusEncoderStream {
    /// An encoder at `bitrate_bps`, with in-band FEC on.
    pub fn new(bitrate_bps: u32) -> Result<Self, Error> {
        let mut encoder = Encoder::new(SAMPLE_RATE, Channels::Stereo, Application::Audio)
            .map_err(|e| backend("create", e))?;
        encoder
            .set_inband_fec(true)
            .map_err(|e| backend("ctl", e))?;
        encoder
            .set_packet_loss_perc(EXPECTED_LOSS_PERCENT)
            .map_err(|e| backend("ctl", e))?;
        encoder
            .set_signal(Signal::Music)
            .map_err(|e| backend("ctl", e))?;
        // Low complexity keeps the thread cool; 10 ms frames are CELT mostly.
        encoder.set_complexity(5).map_err(|e| backend("ctl", e))?;
        let mut stream = OpusEncoderStream { encoder };
        stream.set_bitrate(bitrate_bps)?;
        Ok(stream)
    }

    /// Changes the bitrate from the next frame on.
    pub fn set_bitrate(&mut self, bps: u32) -> Result<(), Error> {
        self.encoder
            .set_bitrate(Bitrate::Bits(bps.min(i32::MAX as u32) as i32))
            .map_err(|e| backend("ctl", e))
    }

    /// Encodes one frame of [`FRAME_LEN`] interleaved samples.
    pub fn encode(&mut self, pcm: &[f32]) -> Result<Vec<u8>, Error> {
        if pcm.len() != FRAME_LEN {
            return Err(Error::Backend("opus frame must be 10 ms".into()));
        }
        self.encoder
            .encode_vec_float(pcm, MAX_PACKET)
            .map_err(|e| backend("encode", e))
    }
}

/// Decodes one Sharer's packets, with loss concealment and FEC.
pub struct OpusDecoderStream {
    decoder: Decoder,
}

impl OpusDecoderStream {
    pub fn new() -> Result<Self, Error> {
        let decoder = Decoder::new(SAMPLE_RATE, Channels::Stereo)
            .map_err(|e| backend("decoder create", e))?;
        Ok(OpusDecoderStream { decoder })
    }

    fn run(&mut self, data: &[u8], fec: bool, out: &mut [f32]) -> Result<(), Error> {
        if out.len() != FRAME_LEN {
            return Err(Error::Backend("opus frame must be 10 ms".into()));
        }
        // An empty `data` is loss concealment.
        let n = self
            .decoder
            .decode_float(data, out, fec)
            .map_err(|e| backend("decode", e))?;
        if n == FRAME_SAMPLES {
            Ok(())
        } else {
            Err(Error::Backend(format!(
                "opus decode failed (got {n} samples)"
            )))
        }
    }

    /// Decodes one packet into `out`, [`FRAME_LEN`] interleaved samples.
    pub fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<(), Error> {
        self.run(packet, false, out)
    }

    /// Recovers the frame *before* `next` from the FEC data in `next`.
    pub fn decode_fec(&mut self, next: &[u8], out: &mut [f32]) -> Result<(), Error> {
        self.run(next, true, out)
    }

    /// Conceals one lost frame.
    pub fn conceal(&mut self, out: &mut [f32]) -> Result<(), Error> {
        self.run(&[], false, out)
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
