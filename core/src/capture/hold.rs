//! Keeps pictures back for a while, so a source that runs late can catch up with the rest. Nothing waits while the delay is 0.
use std::collections::VecDeque;

pub struct Line<T> {
    waiting: VecDeque<(i64, T)>,
    /// Shown already, so they can be drawn into again.
    spare: Vec<T>,
}

impl<T> Default for Line<T> {
    fn default() -> Self {
        Self { waiting: VecDeque::new(), spare: vec![] }
    }
}

impl<T> Line<T> {
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub fn push(&mut self, time: i64, t: T) {
        self.waiting.push_back((time, t));
    }

    /// The newest one that has waited for `hold`. Older ones it overtakes are done with.
    pub fn due(&mut self, now: i64, hold: i64) -> Option<T> {
        let mut got = None;
        while self.waiting.front().is_some_and(|w| w.0 + hold <= now) {
            let next = self.waiting.pop_front().map(|w| w.1);
            self.spare.extend(std::mem::replace(&mut got, next));
        }
        // A shorter delay than before needs fewer.
        self.spare.truncate(3);
        got
    }

    pub fn spare(&mut self) -> Option<T> {
        self.spare.pop()
    }

    /// The one that has waited longest, for when there's no memory left for another.
    pub fn oldest(&mut self) -> Option<T> {
        self.waiting.pop_front().map(|w| w.1)
    }

    pub fn give_back(&mut self, t: T) {
        self.spare.push(t);
    }

    pub fn clear(&mut self) {
        self.waiting.clear();
        self.spare.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_comes_out_late_by_the_same_amount() {
        let (mut l, mut made) = (Line::default(), 0);
        for t in 0..1000i64 {
            let mut p = l.spare().unwrap_or_else(|| {
                made += 1;
                0
            });
            p = p * 0 + t;
            l.push(t, p);
            let got = l.due(t, 30);
            assert_eq!(got, (t >= 30).then_some(t - 30));
            got.into_iter().for_each(|g| l.give_back(g));
        }
        assert!(made <= 32, "made {made}");
    }

    #[test]
    fn a_still_picture_arrives_without_another_one_pushing_it() {
        let mut l = Line::default();
        l.push(0, 'a');
        assert_eq!(l.due(5, 10), None);
        assert_eq!(l.due(10, 10), Some('a'));
        assert_eq!(l.due(11, 10), None);
    }

    #[test]
    fn a_shorter_delay_catches_up_at_once_and_lets_go() {
        let mut l = Line::default();
        (0..50).for_each(|t| l.push(t, t));
        assert_eq!(l.due(50, 0), Some(49));
        assert!(l.is_empty() && l.spare.len() <= 3);
    }
}
