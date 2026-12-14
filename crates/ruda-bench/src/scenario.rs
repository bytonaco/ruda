//! The `text-pages` scenario: generated pages of text, so the encoder is
//! measured at a scene change without a real screen.
//!
//! Page A is shown still, then page B replaces it and is shown still. The
//! report gives the first frame after the change and the picture once it
//! settled, from the sizes of the encoded frames and the luma PSNR of what
//! the decoder gave back. Nothing here reads the clock or the screen, so it
//! needs no Screen Recording permission and cannot touch the latency bench.

/// PSNR of identical pictures, instead of infinity.
pub const MAX_PSNR_DB: f64 = 100.0;

/// A settled picture is within this many dB of the final one.
pub const SETTLE_TOLERANCE_DB: f64 = 0.5;

/// Luma PSNR in dB of `decoded` against `source`. `None` when the pictures
/// differ in size or are empty.
pub fn psnr(source: &[u8], decoded: &[u8]) -> Option<f64> {
    if source.len() != decoded.len() || source.is_empty() {
        return None;
    }
    let sq: u64 = source
        .iter()
        .zip(decoded)
        .map(|(&a, &b)| {
            let d = u64::from(a.abs_diff(b));
            d * d
        })
        .sum();
    if sq == 0 {
        return Some(MAX_PSNR_DB);
    }
    let mse = sq as f64 / source.len() as f64;
    Some((10.0 * (255.0 * 255.0 / mse).log10()).min(MAX_PSNR_DB))
}

/// A page of pseudo text: `width` x `height` luma, black glyphs on white,
/// the same for the same `seed`. Lines of words of 5x7-dot glyphs drawn at
/// 2x with random dots, which gives the fine, high-contrast detail of small
/// text. It does not need to be readable.
pub fn text_page(width: u32, height: u32, seed: u64) -> Vec<u8> {
    const SCALE: u32 = 2;
    const GLYPH: (u32, u32) = (5, 7);
    let (cell_w, cell_h) = ((GLYPH.0 + 1) * SCALE, (GLYPH.1 + 4) * SCALE);
    let mut page = vec![255u8; (width * height) as usize];
    let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let margin = 4 * cell_w;
    let mut y = cell_h;
    while y + cell_h <= height {
        let mut x = margin;
        while x + cell_w <= width.saturating_sub(margin) {
            // A word is 2 to 9 glyphs, then a gap.
            let word = 2 + next() % 8;
            for _ in 0..word {
                if x + cell_w > width.saturating_sub(margin) {
                    break;
                }
                let bits = next();
                for gy in 0..GLYPH.1 {
                    for gx in 0..GLYPH.0 {
                        if bits >> (gy * GLYPH.0 + gx) & 1 == 1 {
                            for dy in 0..SCALE {
                                for dx in 0..SCALE {
                                    let px = x + gx * SCALE + dx;
                                    let py = y + gy * SCALE + dy;
                                    page[(py * width + px) as usize] = 0;
                                }
                            }
                        }
                    }
                }
                x += cell_w;
            }
            x += cell_w;
        }
        y += cell_h;
    }
    page
}

/// What happened to one pushed picture.
#[derive(Clone, Debug, PartialEq)]
pub enum Pushed {
    /// The encoder skipped it.
    Dropped,
    /// It was encoded to `bytes`; `decoded` is what the decoder gave back,
    /// `None` where the platform cannot read pictures back.
    Frame {
        bytes: usize,
        decoded: Option<Vec<u8>>,
    },
}

/// The encode and decode of one platform, seen as pictures in and out.
pub trait Pipeline {
    /// Encodes `luma` (one page) and decodes the result. `keyframe` asks
    /// for an IDR.
    fn push(&mut self, luma: &[u8], keyframe: bool) -> Result<Pushed, String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    A,
    B,
}

/// How long each page stays on screen, in frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub still_a: usize,
    pub still_b: usize,
}

/// One pushed picture and what came of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub page: Page,
    /// Frames of this page before this one.
    pub index: usize,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Dropped,
    Sent { bytes: usize, psnr: Option<f64> },
}

/// Shows `a` for `plan.still_a` frames, then `b` for `plan.still_b`, and
/// records each. `pace` runs before every push with the frame number, so a
/// caller can keep the encoder's real-time rate.
pub fn run(
    pipeline: &mut impl Pipeline,
    a: &[u8],
    b: &[u8],
    plan: Plan,
    mut pace: impl FnMut(usize),
) -> Result<Vec<Record>, String> {
    let shows = [(Page::A, a, plan.still_a), (Page::B, b, plan.still_b)];
    let mut records = Vec::new();
    let mut n = 0;
    for (page, luma, frames) in shows {
        for index in 0..frames {
            pace(n);
            let keyframe = n == 0;
            n += 1;
            let outcome = match pipeline.push(luma, keyframe)? {
                Pushed::Dropped => Outcome::Dropped,
                Pushed::Frame { bytes, decoded } => Outcome::Sent {
                    bytes,
                    psnr: decoded.and_then(|d| psnr(luma, &d)),
                },
            };
            records.push(Record {
                page,
                index,
                outcome,
            });
        }
    }
    Ok(records)
}

/// One encoded picture: how many frames after its page appeared, its size
/// and its quality (`None` where it could not be measured).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shot {
    pub index: usize,
    pub bytes: usize,
    pub psnr_db: Option<f64>,
}

/// The scene change, in numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    /// Page A's last picture.
    pub before: Option<Shot>,
    /// The first picture of page B that the encoder did not drop.
    pub first: Option<Shot>,
    /// Page B's last picture.
    pub settled: Option<Shot>,
    /// Frames of page B until a picture came within
    /// [`SETTLE_TOLERANCE_DB`] of the settled one; `None` without PSNR.
    pub frames_to_settle: Option<usize>,
    /// Frames of page B the encoder dropped.
    pub dropped: usize,
}

fn shots(records: &[Record], page: Page) -> Vec<Shot> {
    records
        .iter()
        .filter(|r| r.page == page)
        .filter_map(|r| match r.outcome {
            Outcome::Sent { bytes, psnr } => Some(Shot {
                index: r.index,
                bytes,
                psnr_db: psnr,
            }),
            Outcome::Dropped => None,
        })
        .collect()
}

pub fn report(records: &[Record]) -> Report {
    let a = shots(records, Page::A);
    let b = shots(records, Page::B);
    let settled = b.last().copied();
    let frames_to_settle = settled.and_then(|s| {
        let target = s.psnr_db? - SETTLE_TOLERANCE_DB;
        b.iter()
            .find(|shot| shot.psnr_db.is_some_and(|p| p >= target))
            .map(|shot| shot.index)
    });
    Report {
        before: a.last().copied(),
        first: b.first().copied(),
        settled,
        frames_to_settle,
        dropped: records
            .iter()
            .filter(|r| r.page == Page::B && r.outcome == Outcome::Dropped)
            .count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An encoder that blurs: each frame of the same page halves the error
    /// left on it, like a refining encoder; a new page starts coarse.
    struct Refining {
        last: Option<Vec<u8>>,
        error: u8,
        drop_at: Vec<usize>,
        pushed: usize,
        keyframes: Vec<bool>,
        readable: bool,
    }

    impl Refining {
        fn new() -> Self {
            Refining {
                last: None,
                error: 0,
                drop_at: Vec::new(),
                pushed: 0,
                keyframes: Vec::new(),
                readable: true,
            }
        }
    }

    impl Pipeline for Refining {
        fn push(&mut self, luma: &[u8], keyframe: bool) -> Result<Pushed, String> {
            let n = self.pushed;
            self.pushed += 1;
            self.keyframes.push(keyframe);
            if self.drop_at.contains(&n) {
                return Ok(Pushed::Dropped);
            }
            if self.last.as_deref() == Some(luma) {
                self.error /= 2;
            } else {
                self.error = 64;
                self.last = Some(luma.to_vec());
            }
            Ok(Pushed::Frame {
                bytes: 1000 + usize::from(self.error) * 100,
                decoded: self
                    .readable
                    .then(|| luma.iter().map(|&p| p.saturating_add(self.error)).collect()),
            })
        }
    }

    const PLAN: Plan = Plan {
        still_a: 5,
        still_b: 10,
    };

    fn pages() -> (Vec<u8>, Vec<u8>) {
        (text_page(320, 240, 1), text_page(320, 240, 2))
    }

    #[test]
    fn identical_pictures_score_the_cap_and_a_known_error_a_known_figure() {
        let a = vec![100u8; 16];
        assert_eq!(psnr(&a, &a), Some(MAX_PSNR_DB));
        // Every pixel off by 1: MSE 1, 10*log10(255^2) = 48.13 dB.
        let b = vec![101u8; 16];
        assert!((psnr(&a, &b).unwrap() - 48.1308).abs() < 1e-3);
        // Off by 255 everywhere: 0 dB.
        assert_eq!(psnr(&[0; 4], &[255; 4]), Some(0.0));
    }

    #[test]
    fn pictures_of_different_sizes_have_no_psnr() {
        assert_eq!(psnr(&[1, 2], &[1]), None);
        assert_eq!(psnr(&[], &[]), None);
    }

    #[test]
    fn pages_are_repeatable_distinct_and_text_like() {
        let a = text_page(320, 240, 1);
        assert_eq!(a.len(), 320 * 240);
        assert_eq!(a, text_page(320, 240, 1));
        assert_ne!(a, text_page(320, 240, 2));
        let ink = a.iter().filter(|&&p| p == 0).count();
        assert!(a.iter().all(|&p| p == 0 || p == 255));
        // Text covers a fair part of the page and leaves the rest white.
        assert!((a.len() / 20..a.len() / 2).contains(&ink), "ink {ink}");
    }

    #[test]
    fn the_scenario_shows_a_still_then_b_still_and_asks_for_one_idr() {
        let (a, b) = pages();
        let mut p = Refining::new();
        let mut paced = Vec::new();
        let records = run(&mut p, &a, &b, PLAN, |n| paced.push(n)).unwrap();
        assert_eq!(records.len(), 15);
        assert_eq!(paced, (0..15).collect::<Vec<_>>());
        assert_eq!(records.iter().filter(|r| r.page == Page::A).count(), 5);
        assert_eq!(p.keyframes.iter().filter(|&&k| k).count(), 1);
        assert!(p.keyframes[0]);
    }

    #[test]
    fn the_report_has_the_first_frame_after_the_change_and_the_settled_picture() {
        let (a, b) = pages();
        let records = run(&mut Refining::new(), &a, &b, PLAN, |_| {}).unwrap();
        let r = report(&records);
        let (first, settled) = (r.first.unwrap(), r.settled.unwrap());
        assert_eq!(first.index, 0);
        assert_eq!(settled.index, 9);
        // The change starts coarse and big, then refines.
        assert!(first.psnr_db.unwrap() < settled.psnr_db.unwrap() - 10.0);
        assert!(first.bytes > settled.bytes);
        assert!(r.before.unwrap().psnr_db.unwrap() > first.psnr_db.unwrap());
        // Error 64, 32, 16, 8, 4, 2, 1, 0: only the first error-free
        // picture, frame 7, is within 0.5 dB of the settled one.
        assert_eq!(r.frames_to_settle, Some(7));
    }

    #[test]
    fn dropped_frames_are_counted_and_the_first_shot_skips_them() {
        let (a, b) = pages();
        let mut p = Refining::new();
        p.drop_at = vec![5, 6, 12];
        let r = report(&run(&mut p, &a, &b, PLAN, |_| {}).unwrap());
        assert_eq!(r.dropped, 3);
        assert_eq!(r.first.unwrap().index, 2);
    }

    #[test]
    fn quality_is_missing_where_pictures_cannot_be_read_back() {
        let (a, b) = pages();
        let mut p = Refining::new();
        p.readable = false;
        let r = report(&run(&mut p, &a, &b, PLAN, |_| {}).unwrap());
        assert_eq!(r.first.unwrap().psnr_db, None);
        assert_eq!(r.settled.unwrap().psnr_db, None);
        assert_eq!(r.frames_to_settle, None);
        assert!(r.first.unwrap().bytes > 0);
    }

    #[test]
    fn a_failing_pipeline_stops_the_run() {
        struct Broken;
        impl Pipeline for Broken {
            fn push(&mut self, _: &[u8], _: bool) -> Result<Pushed, String> {
                Err("no encoder".into())
            }
        }
        let (a, b) = pages();
        assert_eq!(
            run(&mut Broken, &a, &b, PLAN, |_| {}),
            Err("no encoder".to_string())
        );
    }
}
