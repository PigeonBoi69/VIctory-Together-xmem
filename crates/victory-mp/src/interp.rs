//! Showing a remote player smoothly from snapshots that arrive 20 times a
//! second, late, out of order, or not at all.
//!
//! The player is drawn [`DELAY_MS`] in the past, so that two snapshots
//! usually surround the moment drawn and it is a straight line between
//! them (heading by the short way round). When the newest snapshot is older
//! than that, the player is carried on at the speed of its last two
//! snapshots for at most [`EXTRAPOLATE_MS`], then held where it is. A jump
//! of more than [`TELEPORT_M`] between two snapshots (fast travel, a
//! respawn) is a jump, not a slide.
//!
//! Snapshots carry the sender's clock; the two clocks are not the same, so
//! the offset between them is the smallest `arrival - sent` seen lately (the
//! least delayed packet), which keeps jitter from shaking the picture.

use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};

use crate::proto::Snapshot;

/// How far in the past a player is drawn.
pub const DELAY_MS: u64 = 100;
/// How long a player is carried on past its newest snapshot.
pub const EXTRAPOLATE_MS: u64 = 250;
/// A jump between snapshots at least this long (metres) is not smoothed.
pub const TELEPORT_M: f32 = 50.0;
const KEEP: usize = 32;
/// How many arrivals the clock offset is taken from.
const OFFSET_WINDOW: usize = 64;

/// The angle `a` moved `t` of the short way to `b` (radians).
pub fn lerp_angle(a: f32, b: f32, t: f32) -> f32 {
    let d = (b - a + PI).rem_euclid(TAU) - PI;
    (a + d * t).rem_euclid(TAU)
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}

/// Where a player is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub pos: [f32; 3],
    pub heading: f32,
    pub speed: f32,
    pub flags: u8,
    pub vehicle: u64,
    pub pitch: f32,
    pub roll: f32,
    pub wanted: u8,
    pub motion: u8,
    /// The newest snapshot's game clock and weather (not smoothed).
    pub clock_s: u32,
    pub weather: [u8; 2],
    /// Carried on past the newest snapshot (the packets are late or lost).
    pub extrapolated: bool,
}

#[derive(Default, Debug)]
pub struct Interpolator {
    /// Snapshots with the sender's clock unwrapped to 64 bits, oldest first.
    buf: VecDeque<(i64, Snapshot)>,
    offsets: VecDeque<i64>,
}

impl Interpolator {
    pub fn new() -> Interpolator {
        Interpolator::default()
    }

    /// A snapshot that arrived at `local_ms` (this side's clock). One no newer
    /// than the newest (a duplicate, or late and out of order) is dropped.
    /// Returns whether it was kept.
    pub fn push(&mut self, s: Snapshot, local_ms: u64) -> bool {
        // The sender's 32-bit clock continued from the newest snapshot, by
        // the signed distance, so a wrap of the clock is no jump.
        let t = match self.buf.back() {
            Some(&(last, ref l)) => last + i64::from(s.t_ms.wrapping_sub(l.t_ms) as i32),
            None => i64::from(s.t_ms),
        };
        if self.buf.back().is_some_and(|&(last, _)| t <= last) {
            return false;
        }
        self.offsets.push_back(local_ms as i64 - t);
        if self.offsets.len() > OFFSET_WINDOW {
            self.offsets.pop_front();
        }
        self.buf.push_back((t, s));
        if self.buf.len() > KEEP {
            self.buf.pop_front();
        }
        true
    }

    /// Whether anything has arrived.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// The newest snapshot.
    pub fn latest(&self) -> Option<&Snapshot> {
        self.buf.back().map(|(_, s)| s)
    }

    /// Where the player is drawn at `local_ms`.
    pub fn sample(&self, local_ms: u64) -> Option<Sample> {
        let offset = self.offsets.iter().copied().min()?;
        let target = local_ms as i64 - offset - DELAY_MS as i64;
        let (first_t, first) = self.buf.front()?;
        let (last_t, last) = self.buf.back()?;
        let at = |s: &Snapshot, pos, heading, extrapolated| Sample {
            pos,
            heading,
            speed: s.speed,
            flags: s.flags,
            vehicle: s.vehicle,
            pitch: s.pitch,
            roll: s.roll,
            wanted: s.wanted,
            motion: s.motion,
            clock_s: last.clock_s,
            weather: last.weather,
            extrapolated,
        };
        if target <= *first_t {
            return Some(at(first, first.pos, first.heading, false));
        }
        if target >= *last_t {
            // Newest reached: carry on at the last two snapshots' velocity.
            let mut pos = last.pos;
            let mut carried = false;
            if target > *last_t
                && self.buf.len() >= 2
                && let Some(&(prev_t, ref prev)) = self.buf.get(self.buf.len() - 2)
                && last_t > &prev_t
                && dist(prev.pos, last.pos) < TELEPORT_M
            {
                let ahead = (target - last_t).min(EXTRAPOLATE_MS as i64) as f32 / 1000.0;
                let dt = (last_t - prev_t) as f32 / 1000.0;
                pos = [0, 1, 2].map(|i| last.pos[i] + (last.pos[i] - prev.pos[i]) / dt * ahead);
                carried = true;
            }
            return Some(at(last, pos, last.heading, carried));
        }
        let i = self.buf.iter().rposition(|(t, _)| *t <= target)?;
        let (a_t, a) = &self.buf[i];
        let (b_t, b) = &self.buf[i + 1];
        if dist(a.pos, b.pos) >= TELEPORT_M {
            return Some(at(b, b.pos, b.heading, false));
        }
        let t = (target - a_t) as f32 / (b_t - a_t) as f32;
        Some(at(
            a,
            lerp3(a.pos, b.pos, t),
            lerp_angle(a.heading, b.heading, t),
            false,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(t_ms: u32, x: f32, heading: f32) -> Snapshot {
        Snapshot {
            heading,
            speed: 5.0,
            ..Snapshot::at(t_ms, [x, 0.0, 0.0])
        }
    }

    /// A player moving 10 m/s along x, snapshots every 50 ms, arriving with
    /// the same delay as they were sent.
    fn running(n: u32) -> Interpolator {
        let mut i = Interpolator::new();
        for k in 0..n {
            let t = 1000 + k * 50;
            assert!(i.push(snap(t, t as f32 * 0.01, 0.0), u64::from(t) + 30));
        }
        i
    }

    #[test]
    fn it_draws_a_line_between_snapshots() {
        let i = running(10);
        // Local time 1330 is sender time 1300 less the delay: 1200: x = 12.
        let s = i.sample(1330).unwrap();
        assert!((s.pos[0] - 12.0).abs() < 1e-3, "{:?}", s);
        assert!(!s.extrapolated);
        // Between two snapshots: 1225 is half of 1200..1250.
        let s = i.sample(1355).unwrap();
        assert!((s.pos[0] - 12.25).abs() < 1e-3, "{:?}", s);
    }

    #[test]
    fn before_the_first_it_holds_the_first() {
        let i = running(3);
        assert_eq!(i.sample(0).unwrap().pos[0], 10.0);
        assert!(Interpolator::new().sample(5).is_none());
    }

    #[test]
    fn heading_goes_the_short_way() {
        let (a, b) = (350f32.to_radians(), 10f32.to_radians());
        let mid = lerp_angle(a, b, 0.5);
        assert!(mid.min(TAU - mid) < 1e-4, "{mid}");
        assert!((lerp_angle(0.5, 1.5, 0.25) - 0.75).abs() < 1e-5);
        let mut i = Interpolator::new();
        i.push(snap(0, 0.0, a), 0);
        i.push(snap(100, 0.0, b), 100);
        let h = i.sample(50 + DELAY_MS).unwrap().heading;
        assert!(h.min(TAU - h) < 1e-3, "{h}");
    }

    #[test]
    fn a_late_player_is_carried_on_then_held() {
        let i = running(5); // newest snapshot: 1200, x = 12
        // 100 ms past the newest (drawn time 1300): 1 m on.
        let s = i.sample(1200 + 30 + DELAY_MS + 100).unwrap();
        assert!(s.extrapolated);
        assert!((s.pos[0] - 13.0).abs() < 1e-2, "{:?}", s);
        // Long past: carried at most 250 ms (2.5 m), then held.
        for late in [400, 5000] {
            let s = i.sample(1200 + 30 + DELAY_MS + late).unwrap();
            assert!((s.pos[0] - 14.5).abs() < 1e-2, "{late}: {:?}", s);
        }
    }

    #[test]
    fn a_jump_is_not_a_slide() {
        let mut i = Interpolator::new();
        i.push(snap(0, 0.0, 0.0), 0);
        i.push(snap(50, 500.0, 0.0), 50);
        i.push(snap(100, 500.5, 0.0), 100);
        // Between the two far apart snapshots: already at the new place.
        assert_eq!(i.sample(25 + DELAY_MS).unwrap().pos[0], 500.0);
        // And no velocity of 10 km/s is carried on from the jump.
        let j = {
            let mut j = Interpolator::new();
            j.push(snap(0, 0.0, 0.0), 0);
            j.push(snap(50, 500.0, 0.0), 50);
            j
        };
        let s = j.sample(50 + DELAY_MS + 200).unwrap();
        assert_eq!((s.pos[0], s.extrapolated), (500.0, false));
    }

    #[test]
    fn duplicates_and_old_snapshots_are_dropped() {
        let mut i = Interpolator::new();
        assert!(i.push(snap(100, 1.0, 0.0), 100));
        assert!(i.push(snap(150, 2.0, 0.0), 150));
        assert!(!i.push(snap(150, 9.0, 0.0), 160), "duplicate");
        assert!(!i.push(snap(120, 9.0, 0.0), 170), "late");
        assert_eq!(i.latest().unwrap().pos[0], 2.0);
    }

    #[test]
    fn the_senders_clock_may_wrap() {
        let mut i = Interpolator::new();
        let start = u32::MAX - 100;
        for k in 0..6u32 {
            let t = start.wrapping_add(k * 50);
            assert!(i.push(snap(t, k as f32, 0.0), u64::from(k) * 50), "{k}");
        }
        // Drawn time 125 after the first snapshot: x = 2.5.
        let s = i.sample(125 + DELAY_MS).unwrap();
        assert!((s.pos[0] - 2.5).abs() < 1e-3, "{:?}", s);
    }

    #[test]
    fn jitter_does_not_move_the_player() {
        // The same motion, each snapshot arriving 0-40 ms late.
        let mut i = Interpolator::new();
        let mut x = 0x9e37_79b9u32;
        for k in 0..40u32 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let late = if k == 3 { 0 } else { u64::from(x >> 24) % 41 };
            i.push(snap(k * 50, k as f32 * 0.5, 0.0), u64::from(k) * 50 + late);
        }
        // The least delayed arrival sets the clock (offset 0): drawn at the
        // true time, whatever the late ones did.
        let s = i.sample(1000 + DELAY_MS).unwrap();
        assert!((s.pos[0] - 10.0).abs() < 1e-3, "{:?}", s);
    }
}
