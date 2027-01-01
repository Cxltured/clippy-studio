use std::collections::VecDeque;
use std::sync::Arc;

/// Times are in 100 ns units.
pub const SECOND: i64 = 10_000_000;
pub const SAMPLE_RATE: i64 = 48_000;

#[derive(Clone, Debug)]
pub struct Packet {
    pub pts: i64,
    pub dur: i64,
    pub key: bool,
    pub data: Arc<[u8]>,
}

/// The last few seconds of encoded video. Always starts on a keyframe.
pub struct PacketRing {
    keep: i64,
    packets: VecDeque<Packet>,
}

impl PacketRing {
    pub fn new(secs: u32) -> Self {
        Self { keep: secs as i64 * SECOND, packets: VecDeque::new() }
    }

    fn end(&self) -> i64 {
        self.packets.back().map_or(0, |p| p.pts + p.dur)
    }

    pub fn push(&mut self, p: Packet) {
        if self.packets.is_empty() && !p.key {
            return;
        }
        self.packets.push_back(p);
        // Drop the oldest keyframe group once the next one covers the whole window.
        let start = self.end() - self.keep;
        while let Some(next) = self.packets.iter().skip(1).position(|p| p.key).map(|i| i + 1) {
            if self.packets[next].pts > start {
                break;
            }
            self.packets.drain(..next);
        }
    }

    /// The last `secs` seconds, extended back to the nearest keyframe; everything if there is less.
    pub fn last(&self, secs: u32) -> Vec<Packet> {
        let start = self.end() - secs as i64 * SECOND;
        let from = self.packets.iter().rposition(|p| p.key && p.pts <= start).unwrap_or(0);
        self.packets.range(from..).cloned().collect()
    }
}

/// The last few seconds of 48 kHz stereo sound, all sources mixed by position.
pub struct AudioTimeline {
    buf: Vec<i16>,
    cap: i64,
    head: i64,
}

impl AudioTimeline {
    pub fn new(secs: u32) -> Self {
        let cap = secs as i64 * SAMPLE_RATE;
        Self { buf: vec![0; cap as usize * 2], cap, head: 0 }
    }

    fn at(&self, pos: i64) -> usize {
        (pos.rem_euclid(self.cap) * 2) as usize
    }

    /// Mix interleaved stereo in at an absolute frame position.
    pub fn add(&mut self, pos: i64, samples: &[i16]) {
        let end = pos + (samples.len() / 2) as i64;
        if end > self.head {
            for p in self.head.max(end - self.cap)..end {
                let i = self.at(p);
                self.buf[i] = 0;
                self.buf[i + 1] = 0;
            }
            self.head = end;
        }
        let oldest = (self.head - self.cap).max(0);
        for (n, s) in samples.chunks_exact(2).enumerate() {
            let p = pos + n as i64;
            if p >= oldest {
                let i = self.at(p);
                self.buf[i] = self.buf[i].saturating_add(s[0]);
                self.buf[i + 1] = self.buf[i + 1].saturating_add(s[1]);
            }
        }
    }

    /// Anything not recorded, or no longer held, reads as silence.
    pub fn read(&self, pos: i64, frames: usize) -> Vec<i16> {
        let mut out = vec![0; frames * 2];
        let oldest = (self.head - self.cap).max(0);
        for (n, o) in out.chunks_exact_mut(2).enumerate() {
            let p = pos + n as i64;
            if p >= oldest && p < self.head {
                let i = self.at(p);
                o.copy_from_slice(&self.buf[i..i + 2]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 packets a second, a keyframe every second.
    fn filled(keep: u32, secs: i64) -> PacketRing {
        let mut r = PacketRing::new(keep);
        for i in 0..secs * 10 {
            r.push(Packet { pts: i * SECOND / 10, dur: SECOND / 10, key: i % 10 == 0, data: Arc::from([0u8; 4]) });
        }
        r
    }

    #[test]
    fn last_starts_on_keyframe_and_covers_the_time() {
        let v = filled(30, 100).last(5);
        assert!(v[0].key);
        assert_eq!(v[0].pts, 95 * SECOND);
        assert_eq!(v.len(), 50);
    }

    #[test]
    fn last_zero_is_just_the_open_keyframe_group() {
        let mut r = filled(30, 5);
        r.push(Packet { pts: 50 * SECOND / 10, dur: SECOND / 10, key: true, data: Arc::from([0u8; 4]) });
        r.push(Packet { pts: 51 * SECOND / 10, dur: SECOND / 10, key: false, data: Arc::from([0u8; 4]) });
        assert_eq!(r.last(0).iter().map(|p| p.key).collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn short_buffer_returns_everything() {
        assert_eq!(filled(30, 3).last(30).len(), 30);
    }

    #[test]
    fn eviction_keeps_enough_but_not_more() {
        let r = filled(30, 100);
        assert!(r.packets[0].key);
        assert_eq!(r.packets.len(), 300);
    }

    #[test]
    fn empty_and_leading_non_key() {
        let mut r = PacketRing::new(5);
        assert!(r.last(5).is_empty());
        r.push(Packet { pts: 0, dur: 1, key: false, data: Arc::from([0u8; 1]) });
        assert!(r.last(5).is_empty());
    }

    #[test]
    fn sources_mix_and_saturate() {
        let mut t = AudioTimeline::new(1);
        t.add(10, &[100, 200, 30000, -30000]);
        t.add(10, &[5, 5, 30000, -30000]);
        assert_eq!(t.read(10, 2), [105, 205, i16::MAX, i16::MIN]);
    }

    #[test]
    fn gaps_are_silent_even_after_wrapping() {
        let mut t = AudioTimeline::new(1);
        t.add(0, &vec![7; 48_000 * 2]);
        t.add(48_010, &[1, 1]);
        assert_eq!(t.read(48_000, 11)[..20], [0; 20]);
        assert_eq!(t.read(48_010, 1), [1, 1]);
        assert_eq!(t.read(0, 1), [0, 0], "older than the buffer");
        assert_eq!(t.read(47_999, 1), [7, 7]);
    }

    #[test]
    fn late_source_lands_in_the_past() {
        let mut t = AudioTimeline::new(1);
        t.add(0, &vec![1; 2000]);
        t.add(100, &[5, 5]);
        assert_eq!(t.read(99, 3), [1, 1, 6, 6, 1, 1]);
    }

    #[test]
    fn huge_jump_and_negative_positions_are_safe() {
        let mut t = AudioTimeline::new(1);
        t.add(-5, &[9; 20]);
        assert_eq!(t.read(0, 1), [9, 9]);
        t.add(10_000_000, &[3, 3]);
        assert_eq!(t.read(10_000_000, 1), [3, 3]);
        assert_eq!(t.read(9_999_999, 1), [0, 0]);
    }
}
