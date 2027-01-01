//! Works out how late a capture card or camera is, from flashes it filmed. Only numbers here, no pictures.
use crate::settings::MOST_DELAY;

/// One picture: when it arrived in ms, and how bright each block of it was.
pub type Seen = (f64, Vec<u8>);

/// Fewer blocks than this could be anything that happens to blink.
const ENOUGH: usize = 12;

/// How late the flashes arrived, in ms. `flashes` are the moments the screen changed and whether it became white; the last one
/// only marks the end. `None` if they can't be made out.
pub fn find(frames: &[Seen], flashes: &[(f64, bool)]) -> Option<u32> {
    let blocks = frames.iter().map(|f| f.1.len()).min()?;
    let (from, to) = (flashes.first()?.0, flashes.last()?.0);
    // How well enough blocks follow the screen, if it was seen `d` ms late. 1 is exactly.
    let score = |d: f64| {
        let (mut n, mut s) = (0.0, 0.0);
        let mut sums = vec![(0.0f64, 0.0f64, 0.0f64); blocks];
        for (t, px) in frames.iter().filter(|f| (from..to).contains(&(f.0 - d))) {
            let on = flashes.iter().rev().find(|f| f.0 <= t - d).is_some_and(|f| f.1);
            (n, s) = (n + 1.0, s + on as u32 as f64);
            for (sum, x) in sums.iter_mut().zip(px) {
                let x = *x as f64;
                *sum = (sum.0 + x, sum.1 + x * x, if on { sum.2 + x } else { sum.2 });
            }
        }
        if s < 5.0 || n - s < 5.0 {
            return 0.0;
        }
        let mut fit: Vec<f64> = sums
            .iter()
            .filter(|(x, _, xs)| xs / s - (x - xs) / (n - s) > 12.0)
            .map(|(x, xx, xs)| (n * xs - x * s) / ((n * xx - x * x) * (n * s - s * s)).sqrt().max(1e-9))
            .collect();
        fit.sort_by(|a, b| b.total_cmp(a));
        // The worst of them counts, so a few that blink can't carry others that only happen to move along.
        fit.get(ENOUGH - 1).copied().unwrap_or(0.0)
    };
    let rough = (0..=MOST_DELAY / 10).map(|i| i * 10).map(|d| (d, score(d as f64))).max_by(|a, b| a.1.total_cmp(&b.1))?;
    if rough.1 < 0.85 {
        return None;
    }
    // Pictures come every few ms, so several delays fit about equally well. The truth is in the middle of them.
    let near: Vec<(u32, f64)> = (rough.0.saturating_sub(25)..=rough.0 + 25).map(|d| (d, score(d as f64))).collect();
    let best = near.iter().map(|n| n.1).fold(0.0, f64::max);
    let good: Vec<u32> = near.iter().filter(|n| n.1 > best - 0.005).map(|n| n.0).collect();
    Some(good.iter().sum::<u32>() / good.len() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flashes() -> Vec<(f64, bool)> {
        let mut t = 1000.0;
        let gaps = [610.0, 360.0, 815.0, 380.0, 505.0, 840.0, 365.0, 450.0, 790.0, 400.0];
        let mut all = vec![(t, false)];
        for (i, g) in gaps.iter().enumerate() {
            t += g;
            all.push((t, i % 2 == 0));
        }
        all
    }

    /// A card or camera that sees the flashing in part of its picture, over something that moves and with noise.
    fn filmed(late: f64, fps: f64, part: usize, dim: f64) -> Vec<Seen> {
        let (f, mut seed) = (flashes(), 9u32);
        let mut noise = |n: u32| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 16) % n
        };
        (0..(8.0 * fps) as usize)
            .map(|i| {
                let t = 900.0 + i as f64 * 1000.0 / fps;
                let on = f.iter().rev().find(|x| x.0 <= t - late).is_some_and(|x| x.1);
                let px = (0..576).map(|b| if b < part { 30.0 + dim * on as u32 as f64 } else { 90.0 + 60.0 * ((b + i) as f64 / 9.0).sin() } as u32 + noise(14)).map(|v| v as u8).collect();
                (t + noise(3) as f64, px)
            })
            .collect()
    }

    #[test]
    fn finds_any_delay_to_within_a_picture() {
        for (fps, part, dim) in [(60.0, 300, 200.0), (60.0, 40, 90.0), (30.0, 120, 40.0)] {
            for late in [0.0, 17.0, 48.0, 120.0, 333.0, 700.0, 960.0] {
                let got = find(&filmed(late, fps, part, dim), &flashes()).unwrap_or_else(|| panic!("{late} at {fps} not found")) as f64;
                assert!((got - late).abs() <= 1000.0 / fps, "{late} ms at {fps} fps came out as {got}");
            }
        }
    }

    #[test]
    fn says_nothing_rather_than_guess() {
        assert_eq!(find(&filmed(100.0, 60.0, 0, 200.0), &flashes()), None, "it never saw the screen");
        assert_eq!(find(&filmed(100.0, 60.0, 5, 200.0), &flashes()), None, "only a speck blinked");
        assert_eq!(find(&[], &flashes()), None);
        for every in [300.0, 500.0, 800.0, 1000.0, 1300.0, 2000.0] {
            let blinks: Vec<Seen> = (0..480).map(|i| (900.0 + i as f64 * 16.7, vec![if (i as f64 * 16.7 / every) as u32 % 2 == 0 { 200 } else { 20 }; 576])).collect();
            assert_eq!(find(&blinks, &flashes()), None, "a light that blinks every {every} ms");
        }
        assert_eq!(find(&filmed(100.0, 60.0, 300, 200.0), &[]), None);
    }
}
