//! The recent-position trail: the player's last few seconds of movement,
//! keyed by in-game time (`CGameState::mPlayTime`) rather than wall-clock so
//! pauses, frame advance and emulation speed don't distort it.
//!
//! Coloured by speed relative to the window: red is the slowest segment,
//! yellow is the time-weighted average, green is the fastest.

use std::collections::VecDeque;

use glam::Vec3;

use super::types::TrailColorMode;

/// Seconds of in-game time kept.
pub const TRAIL_SECONDS: f64 = 30.0;

/// A sample pair faster than this (world units per second) is a teleport
/// (cutscene warp, load), not movement: it's left out of the trail and the
/// colour scale, which it would otherwise swamp. Even boosted/falling movement
/// stays well under this.
const TELEPORT_SPEED: f32 = 200.0;

/// While scrubbing, how far (in-game seconds) past either end of the trail a sample can be and
/// still extend it.
const SCRUB_REACH: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
  igt: f64,
  pos: Vec3,
  state: MovementState,
}

/// `EPlayerMovementState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MovementState {
  OnGround,
  Leaping,
  Falling,
  OffLedge,
  Bouncing,
}

impl MovementState {
  pub fn rgb(self) -> [u8; 3] {
    match self {
      Self::OnGround => [120, 220, 120],
      Self::Leaping => [120, 200, 255],
      Self::Falling => [255, 170, 80],
      Self::OffLedge => [255, 120, 120],
      Self::Bouncing => [230, 130, 255],
    }
  }

  fn color(self) -> [f32; 4] {
    let [r, g, b] = self.rgb().map(|c| c as f32 / 255.0);
    [r, g, b, 1.0]
  }

  /// `None` for a value outside the enum (e.g. a mid-load garbage read).
  pub fn from_raw(raw: u32) -> Option<Self> {
    Some(match raw {
      0 => Self::OnGround,
      1 => Self::Leaping,
      2 => Self::Falling,
      3 => Self::OffLedge,
      4 => Self::Bouncing,
      _ => return None,
    })
  }
}

#[derive(Debug, Default)]
pub struct PositionTrail {
  samples: VecDeque<Sample>,
}

impl PositionTrail {
  pub fn clear(&mut self) {
    self.samples.clear();
  }

  /// IGT that doesn't advance (paused, same frame re-read) adds nothing. IGT
  /// moving backwards means a load or savestate: the old trail no longer
  /// describes a path to here, so it's dropped.
  pub fn record(&mut self, igt: f64, pos: Vec3, state: MovementState) {
    if let Some(last) = self.samples.back() {
      if igt < last.igt {
        self.samples.clear();
      } else if igt == last.igt {
        return;
      }
    }
    self.samples.push_back(Sample { igt, pos, state });
    while self
      .samples
      .front()
      .is_some_and(|s| igt - s.igt > TRAIL_SECONDS)
    {
      self.samples.pop_front();
    }
  }

  /// [`Self::record`] for a recording being scrubbed, where going back in time keeps the samples
  /// ahead. Only a time beyond [`SCRUB_REACH`] of the trail starts it over.
  pub fn record_scrubbing(&mut self, igt: f64, pos: Vec3, state: MovementState) {
    let out_of_reach =
      |first: &Sample, last: &Sample| igt < first.igt - SCRUB_REACH || igt > last.igt + SCRUB_REACH;
    if let (Some(first), Some(last)) = (self.samples.front(), self.samples.back())
      && out_of_reach(first, last)
    {
      self.samples.clear();
    }
    let Err(at) = self.samples.binary_search_by(|s| s.igt.total_cmp(&igt)) else {
      return;
    };
    self.samples.insert(at, Sample { igt, pos, state });
    while let (Some(first), Some(last)) = (self.samples.front(), self.samples.back())
      && last.igt - first.igt > TRAIL_SECONDS
    {
      // Age out the end away from the current time.
      if at == 0 {
        self.samples.pop_back();
      } else {
        self.samples.pop_front();
      }
    }
  }

  /// Where the movement state changed, with the state entered. The first
  /// sample is not a transition: it's just where the window starts.
  pub fn transitions(&self) -> Vec<(Vec3, MovementState)> {
    self
      .samples
      .iter()
      .zip(self.samples.iter().skip(1))
      .filter(|(a, b)| a.state != b.state)
      .map(|(_, b)| (b.pos, b.state))
      .collect()
  }

  /// Line segments as `(start, end, rgba)`, oldest first.
  pub fn segments(&self, mode: TrailColorMode) -> Vec<(Vec3, Vec3, [f32; 4])> {
    match mode {
      TrailColorMode::Speed => self.speed_segments(),
      TrailColorMode::MovementState => self.state_segments(),
    }
  }

  /// Each segment takes the state the player was in at its start.
  fn state_segments(&self) -> Vec<(Vec3, Vec3, [f32; 4])> {
    self
      .samples
      .iter()
      .zip(self.samples.iter().skip(1))
      .filter(|(a, b)| {
        let dt = (b.igt - a.igt) as f32;
        a.pos != b.pos && a.pos.distance(b.pos) / dt <= TELEPORT_SPEED
      })
      .map(|(a, b)| (a.pos, b.pos, a.state.color()))
      .collect()
  }

  fn speed_segments(&self) -> Vec<(Vec3, Vec3, [f32; 4])> {
    let spans: Vec<(Vec3, Vec3, f32, f32)> = self
      .samples
      .iter()
      .zip(self.samples.iter().skip(1))
      .filter_map(|(a, b)| {
        let dt = (b.igt - a.igt) as f32;
        let speed = a.pos.distance(b.pos) / dt;
        (dt > 0.0 && speed <= TELEPORT_SPEED).then_some((a.pos, b.pos, speed, dt))
      })
      .collect();
    let (Some(min), Some(max)) = (
      spans.iter().map(|s| s.2).reduce(f32::min),
      spans.iter().map(|s| s.2).reduce(f32::max),
    ) else {
      return Vec::new();
    };
    let total_time: f32 = spans.iter().map(|s| s.3).sum();
    let total_dist: f32 = spans.iter().map(|s| s.0.distance(s.1)).sum();
    // Time-weighted, so a long pause counts for what it was.
    let mean = total_dist / total_time;
    spans
      .into_iter()
      .filter(|(a, b, ..)| a != b)
      .map(|(a, b, speed, _)| (a, b, speed_color(speed, min, mean, max)))
      .collect()
  }
}

/// Red at `min`, yellow at `mean`, green at `max`. A side of the scale with no
/// range (e.g. constant speed) maps to yellow.
fn speed_color(speed: f32, min: f32, mean: f32, max: f32) -> [f32; 4] {
  let frac = |lo: f32, hi: f32| {
    if hi - lo <= f32::EPSILON {
      1.0
    } else {
      ((speed - lo) / (hi - lo)).clamp(0.0, 1.0)
    }
  };
  if speed <= mean {
    [1.0, frac(min, mean), 0.0, 1.0]
  } else {
    [1.0 - frac(mean, max), 1.0, 0.0, 1.0]
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn line(trail: &mut PositionTrail, speed: f32, seconds: u32) {
    let start = trail.samples.back().map_or(0.0, |s| s.igt);
    let x0 = trail.samples.back().map_or(0.0, |s| s.pos.x);
    for i in 0..=seconds * 10 {
      let t = i as f32 / 10.0;
      trail.record(
        start + t as f64,
        Vec3::new(x0 + speed * t, 0.0, 0.0),
        MovementState::OnGround,
      );
    }
  }

  fn scrub(trail: &mut PositionTrail, times: impl IntoIterator<Item = u32>) {
    for t in times {
      let pos = Vec3::new(t as f32, 0.0, 0.0);
      trail.record_scrubbing(f64::from(t) / 10.0, pos, MovementState::OnGround);
    }
  }

  fn times(trail: &PositionTrail) -> Vec<u32> {
    trail.samples.iter().map(|s| s.pos.x as u32).collect()
  }

  #[test]
  fn scrubbing_back_keeps_the_samples_ahead() {
    let mut trail = PositionTrail::default();
    scrub(&mut trail, [100, 102, 104, 106]);
    scrub(&mut trail, [102, 100]);
    assert_eq!(times(&trail), [100, 102, 104, 106]);
    // Replaying fills in what was skipped over.
    scrub(&mut trail, [101, 102, 103]);
    assert_eq!(times(&trail), [100, 101, 102, 103, 104, 106]);
  }

  #[test]
  fn scrubbing_past_either_end_slides_the_window() {
    let mut trail = PositionTrail::default();
    scrub(&mut trail, (1000..=1300).step_by(5));
    scrub(&mut trail, [1305]);
    assert_eq!(times(&trail).first(), Some(&1005));
    scrub(&mut trail, [995]);
    assert_eq!(times(&trail).first(), Some(&995));
    assert_eq!(times(&trail).last(), Some(&1295));
  }

  #[test]
  fn scrubbing_out_of_reach_starts_over() {
    let mut trail = PositionTrail::default();
    scrub(&mut trail, [500, 505]);
    scrub(&mut trail, [600]);
    assert_eq!(times(&trail), [600]);
    scrub(&mut trail, [200]);
    assert_eq!(times(&trail), [200]);
  }

  fn color_of(segs: &[(Vec3, Vec3, [f32; 4])], x: f32) -> [f32; 4] {
    segs.iter().find(|s| s.0.x <= x && x < s.1.x).unwrap().2
  }

  #[test]
  fn slowest_is_red_fastest_is_green_average_is_yellow() {
    let mut t = PositionTrail::default();
    // 1 s at speed 1, 1 s at speed 3, 1 s at speed 5: mean 3.
    let mut x = 0.0;
    for (i, v) in [1.0f32, 3.0, 5.0].into_iter().enumerate() {
      t.record(i as f64, Vec3::new(x, 0.0, 0.0), MovementState::OnGround);
      x += v;
    }
    t.record(3.0, Vec3::new(x, 0.0, 0.0), MovementState::OnGround);
    let segs = t.speed_segments();
    assert_eq!(color_of(&segs, 0.5), [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(color_of(&segs, 2.0), [1.0, 1.0, 0.0, 1.0]);
    assert_eq!(color_of(&segs, 6.0), [0.0, 1.0, 0.0, 1.0]);
  }

  #[test]
  fn teleports_are_neither_drawn_nor_counted() {
    let mut t = PositionTrail::default();
    t.record(0.0, Vec3::ZERO, MovementState::OnGround);
    t.record(1.0, Vec3::new(2.0, 0.0, 0.0), MovementState::OnGround);
    t.record(2.0, Vec3::new(1000.0, 0.0, 0.0), MovementState::OnGround);
    t.record(3.0, Vec3::new(1002.0, 0.0, 0.0), MovementState::OnGround);
    let segs = t.speed_segments();
    assert_eq!(segs.len(), 2);
    assert!(segs.iter().all(|s| s.2 == [1.0, 1.0, 0.0, 1.0]));
  }

  #[test]
  fn constant_speed_is_all_yellow() {
    let mut t = PositionTrail::default();
    line(&mut t, 4.0, 3);
    assert!(
      t.speed_segments()
        .iter()
        .all(|s| s.2 == [1.0, 1.0, 0.0, 1.0])
    );
  }

  #[test]
  fn old_samples_are_pruned() {
    let mut t = PositionTrail::default();
    line(&mut t, 1.0, 40);
    let first = t.samples.front().unwrap().igt;
    let last = t.samples.back().unwrap().igt;
    assert!(last - first <= TRAIL_SECONDS);
  }

  #[test]
  fn igt_going_backwards_resets_the_trail() {
    let mut t = PositionTrail::default();
    line(&mut t, 5.0, 3);
    t.record(1.0, Vec3::ZERO, MovementState::OnGround);
    assert_eq!(t.samples.len(), 1);
  }

  #[test]
  fn a_stationary_player_draws_nothing() {
    let mut t = PositionTrail::default();
    for i in 0..10 {
      t.record(i as f64, Vec3::ONE, MovementState::OnGround);
    }
    assert!(t.speed_segments().is_empty());
  }

  #[test]
  fn transitions_report_the_state_entered_where_it_changed() {
    use MovementState::*;
    let mut t = PositionTrail::default();
    for (i, st) in [OnGround, OnGround, Leaping, Leaping, Falling, OnGround]
      .into_iter()
      .enumerate()
    {
      t.record(i as f64, Vec3::new(i as f32, 0.0, 0.0), st);
    }
    let got: Vec<_> = t.transitions().into_iter().map(|(p, s)| (p.x, s)).collect();
    assert_eq!(got, vec![(2.0, Leaping), (4.0, Falling), (5.0, OnGround)]);
  }

  #[test]
  fn state_mode_colours_by_state_at_segment_start() {
    use MovementState::*;
    let mut t = PositionTrail::default();
    for (i, st) in [OnGround, Falling, Falling].into_iter().enumerate() {
      t.record(i as f64, Vec3::new(i as f32, 0.0, 0.0), st);
    }
    let segs = t.segments(TrailColorMode::MovementState);
    assert_eq!(segs.len(), 2);
    assert_eq!(segs[0].2, OnGround.color());
    assert_eq!(segs[1].2, Falling.color());
  }

  #[test]
  fn repeated_igt_is_ignored() {
    let mut t = PositionTrail::default();
    t.record(1.0, Vec3::ZERO, MovementState::OnGround);
    t.record(1.0, Vec3::X, MovementState::OnGround);
    assert_eq!(t.samples.len(), 1);
  }
}
