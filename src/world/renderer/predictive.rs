//! Smoothed state behind [`CameraMode::Predictive`](super::types::CameraMode):
//! a velocity-led look target and a camera bearing that follow the player,
//! steered by [`CameraHints`](super::camera_hints::CameraHints).

use glam::{Vec2, Vec3};

use super::camera_hints::{AngleHint, CameraHints, ResolvedHints};

use std::f32::consts::{PI, TAU};

/// Cap on the lead distance so very fast motion (boosts, OOB speed) can't push
/// the player off screen.
const MAX_LEAD: f32 = 30.0;
/// Smoothing time constants (seconds to cover ~63% of a step), before the
/// hint `smoothing` multiplier.
const TARGET_TAU: f32 = 0.3;
const AZIMUTH_TAU: f32 = 0.8;
/// Below this horizontal speed the heading is held rather than chasing noise.
const MIN_HEADING_SPEED: f32 = 1.0;
/// A desired target further than this from the smoothed one is a teleport
/// (cutscene, door, warp): snap instead of swooping across the map.
const SNAP_DISTANCE: f32 = 80.0;
/// `Nearest` only switches sides when the other candidate is this much closer,
/// so a heading hovering near the tie point can't flip the camera back and forth.
const NEAREST_HYSTERESIS: f32 = 10.0 * PI / 180.0;

/// Where the predictive camera is, ready for [`super::camera::compute_camera`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PredictivePose {
  pub target: Vec3,
  /// Compass bearing (radians, +X = 0, +Y = pi/2) from the target to the eye.
  pub azimuth: f32,
  /// Radians above horizontal.
  pub elevation: f32,
  pub distance: f32,
}

impl PredictivePose {
  pub fn eye_offset(&self) -> Vec3 {
    let (sa, ca) = self.azimuth.sin_cos();
    let (se, ce) = self.elevation.sin_cos();
    Vec3::new(ca * ce, sa * ce, se) * self.distance
  }
}

pub(crate) struct PredictiveFrame<'a> {
  pub dt: f32,
  pub position: Vec3,
  pub velocity: Vec3,
  /// Zoom used while no hint sets a distance.
  pub user_distance: f32,
  /// In-game seconds; `None` ignores hints.
  pub igt: Option<f64>,
  pub hints: &'a CameraHints,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PredictiveCamera {
  pub pose: PredictivePose,
  /// Last horizontal direction of travel; held while nearly stationary.
  heading: f32,
  /// Which side `Nearest` last picked: `+1` is the `+deg` candidate.
  side: f32,
  initialized: bool,
  last_igt: Option<f64>,
  last_active: Option<u64>,
}

impl PredictiveCamera {
  /// Forget smoothed state so the next `update` snaps to the player.
  pub fn reset(&mut self) {
    self.initialized = false;
    self.last_igt = None;
    self.last_active = None;
  }

  pub fn update(&mut self, f: PredictiveFrame) {
    let r = f
      .igt
      .map_or_else(ResolvedHints::default, |t| f.hints.resolve(t));

    // In-game time going backwards is a load, savestate or rewind: the
    // smoothed state no longer describes a path to here.
    let rewound = matches!((f.igt, self.last_igt), (Some(t), Some(last)) if t < last);
    self.last_igt = f.igt;
    let newly_active_cut = r.active != self.last_active && r.active_cut;
    self.last_active = r.active;

    let horiz = Vec2::new(f.velocity.x, f.velocity.y);
    if horiz.length() > MIN_HEADING_SPEED {
      self.heading = horiz.y.atan2(horiz.x);
    }

    let desired = f.position + (f.velocity * r.lead).clamp_length_max(MAX_LEAD);
    let elevation = r.elevation_deg.to_radians();
    let distance = r.distance.unwrap_or(f.user_distance);

    if !self.initialized || rewound {
      // Seed so `Nearest` starts on its `+deg` candidate.
      self.side = 1.0;
      self.pose.azimuth = match r.angle {
        AngleHint::World(d) => d.to_radians(),
        AngleHint::Relative(d) | AngleHint::Nearest(d) => self.heading + PI + d.to_radians(),
      };
    }
    let goal_azimuth = self.pick_azimuth(&r);

    let held = r.hold && self.initialized && !rewound && !newly_active_cut;
    let teleported = self.pose.target.distance(desired) > SNAP_DISTANCE;
    if !self.initialized || rewound || newly_active_cut || (teleported && !held) {
      self.pose = PredictivePose {
        target: desired,
        azimuth: goal_azimuth,
        elevation,
        distance,
      };
      self.initialized = true;
      return;
    }

    let blend = smoothing_factor(f.dt, r.blend_tau);
    self.pose.elevation += (elevation - self.pose.elevation) * blend;
    self.pose.distance += (distance - self.pose.distance) * blend;
    if !held {
      self.pose.target +=
        (desired - self.pose.target) * smoothing_factor(f.dt, TARGET_TAU * r.smoothing);
      self.pose.azimuth += wrap_angle(goal_azimuth - self.pose.azimuth)
        * smoothing_factor(f.dt, AZIMUTH_TAU * r.smoothing);
    }
  }

  /// Bearing the camera is steering toward under the active angle hint.
  fn pick_azimuth(&mut self, r: &ResolvedHints) -> f32 {
    let behind = self.heading + PI;
    match r.angle {
      AngleHint::Relative(deg) => behind + deg.to_radians(),
      AngleHint::World(deg) => deg.to_radians(),
      AngleHint::Nearest(deg) => {
        let d = deg.to_radians();
        let (plus, minus) = (behind + d, behind - d);
        let dp = wrap_angle(plus - self.pose.azimuth).abs();
        let dm = wrap_angle(minus - self.pose.azimuth).abs();
        let pick_plus = if self.side >= 0.0 {
          dp <= dm + NEAREST_HYSTERESIS
        } else {
          dp + NEAREST_HYSTERESIS < dm
        };
        self.side = if pick_plus { 1.0 } else { -1.0 };
        if pick_plus { plus } else { minus }
      }
    }
  }
}

/// Shortest signed arc, in `[-pi, pi)`.
fn wrap_angle(a: f32) -> f32 {
  (a + PI).rem_euclid(TAU) - PI
}

/// `tau <= 0` is an instant jump.
fn smoothing_factor(dt: f32, tau: f32) -> f32 {
  if tau <= 0.0 {
    1.0
  } else {
    1.0 - (-dt.max(0.0) / tau).exp()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::world::renderer::camera_hints::CameraHint;

  fn step(c: &mut PredictiveCamera, hints: &CameraHints, dt: f32, igt: f64, pos: Vec3, vel: Vec3) {
    c.update(PredictiveFrame {
      dt,
      position: pos,
      velocity: vel,
      user_distance: 10.0,
      igt: Some(igt),
      hints,
    });
  }

  fn approx(a: Vec3, b: Vec3) {
    assert!((a - b).length() < 1e-3, "{a:?} != {b:?}");
  }

  fn hints_of(list: Vec<CameraHint>) -> CameraHints {
    let mut h = CameraHints::default();
    for hint in list {
      h.add(hint);
    }
    h
  }

  const RIGHT_OF_PLUS_X: f32 = -std::f32::consts::FRAC_PI_2;

  #[test]
  fn leads_the_player_and_starts_on_the_right_side() {
    let h = CameraHints::default();
    let mut c = PredictiveCamera::default();
    step(
      &mut c,
      &h,
      0.016,
      0.0,
      Vec3::ZERO,
      Vec3::new(10.0, 0.0, 0.0),
    );
    approx(c.pose.target, Vec3::new(4.0, 0.0, 0.0));
    assert!(wrap_angle(c.pose.azimuth - RIGHT_OF_PLUS_X).abs() < 1e-4);
    assert!((c.pose.elevation.to_degrees() - 30.0).abs() < 1e-3);
    assert_eq!(c.pose.distance, 10.0);
  }

  #[test]
  fn target_is_smoothed_and_teleports_snap() {
    let h = CameraHints::default();
    let mut c = PredictiveCamera::default();
    step(&mut c, &h, 0.016, 0.0, Vec3::ZERO, Vec3::ZERO);
    step(
      &mut c,
      &h,
      0.016,
      0.1,
      Vec3::new(10.0, 0.0, 0.0),
      Vec3::ZERO,
    );
    assert!(c.pose.target.x > 0.0 && c.pose.target.x < 10.0);
    step(
      &mut c,
      &h,
      0.016,
      0.2,
      Vec3::new(500.0, 0.0, 0.0),
      Vec3::ZERO,
    );
    approx(c.pose.target, Vec3::new(500.0, 0.0, 0.0));
  }

  #[test]
  fn heading_holds_when_slow_and_turns_the_short_way() {
    let h = CameraHints::default();
    let mut c = PredictiveCamera::default();
    step(
      &mut c,
      &h,
      0.016,
      0.0,
      Vec3::ZERO,
      Vec3::new(0.0, 10.0, 0.0),
    );
    let az = c.pose.azimuth;
    step(&mut c, &h, 0.5, 0.5, Vec3::ZERO, Vec3::new(0.1, 0.0, 0.0));
    assert_eq!(c.pose.azimuth, az);

    // Heading just inside +pi, then just past it: no long way round through 0.
    let mut c = PredictiveCamera::default();
    step(
      &mut c,
      &h,
      0.016,
      0.0,
      Vec3::ZERO,
      Vec3::new(-10.0, 0.5, 0.0),
    );
    let before = c.pose.azimuth;
    step(
      &mut c,
      &h,
      0.1,
      0.1,
      Vec3::ZERO,
      Vec3::new(-10.0, -0.5, 0.0),
    );
    assert!(wrap_angle(c.pose.azimuth - before).abs() < 0.2);
  }

  #[test]
  fn hold_freezes_target_and_bearing_until_resumed() {
    let mut pause = CameraHint::new(1.0);
    pause.hold = Some(true);
    let mut resume = CameraHint::new(3.0);
    resume.hold = Some(false);
    let h = hints_of(vec![pause, resume]);
    let mut c = PredictiveCamera::default();
    step(
      &mut c,
      &h,
      0.016,
      0.0,
      Vec3::ZERO,
      Vec3::new(10.0, 0.0, 0.0),
    );
    step(
      &mut c,
      &h,
      0.016,
      1.0,
      Vec3::new(5.0, 0.0, 0.0),
      Vec3::new(10.0, 0.0, 0.0),
    );
    let frozen = c.pose;
    step(
      &mut c,
      &h,
      0.5,
      2.0,
      Vec3::new(20.0, 5.0, 0.0),
      Vec3::new(0.0, 10.0, 0.0),
    );
    approx(c.pose.target, frozen.target);
    assert_eq!(c.pose.azimuth, frozen.azimuth);
    step(
      &mut c,
      &h,
      0.5,
      3.0,
      Vec3::new(20.0, 5.0, 0.0),
      Vec3::new(0.0, 10.0, 0.0),
    );
    assert!((c.pose.target - frozen.target).length() > 1.0);
  }

  #[test]
  fn hints_set_elevation_and_distance_with_a_blend_or_a_cut() {
    let mut a = CameraHint::new(1.0);
    a.elevation = Some(60.0);
    a.distance = Some(40.0);
    a.blend = 2.0;
    let mut b = CameraHint::new(5.0);
    b.elevation = Some(10.0);
    b.cut = true;
    let h = hints_of(vec![a, b]);
    let mut c = PredictiveCamera::default();
    step(&mut c, &h, 0.016, 0.0, Vec3::ZERO, Vec3::ZERO);
    step(&mut c, &h, 0.1, 1.1, Vec3::ZERO, Vec3::ZERO);
    assert!(c.pose.distance > 10.0 && c.pose.distance < 40.0);
    step(&mut c, &h, 5.0, 5.0, Vec3::ZERO, Vec3::ZERO);
    // The cut snaps the whole pose: elevation is exactly b's, distance a's.
    assert!((c.pose.elevation.to_degrees() - 10.0).abs() < 1e-3);
    assert_eq!(c.pose.distance, 40.0);
  }

  #[test]
  fn nearest_stays_on_its_side_of_the_world_through_a_reversal() {
    let mut a = CameraHint::new(0.0);
    a.angle = Some(AngleHint::Nearest(90.0));
    a.smoothing = Some(0.05);
    let h = hints_of(vec![a]);
    let mut c = PredictiveCamera::default();
    let fwd = Vec3::new(10.0, 0.0, 0.0);
    step(&mut c, &h, 0.016, 0.0, Vec3::ZERO, fwd);
    for i in 1..60 {
      step(&mut c, &h, 0.016, i as f64 * 0.016, Vec3::ZERO, fwd);
    }
    let side_before = c.pose.eye_offset().y;
    assert!(side_before < 0.0);
    // Player turns around; a Relative camera would swing to +Y.
    for i in 60..240 {
      step(&mut c, &h, 0.016, i as f64 * 0.016, Vec3::ZERO, -fwd);
    }
    assert!(c.pose.eye_offset().y < 0.0);
  }

  #[test]
  fn world_angle_ignores_motion() {
    let mut a = CameraHint::new(0.0);
    a.angle = Some(AngleHint::World(90.0));
    let h = hints_of(vec![a]);
    let mut c = PredictiveCamera::default();
    step(
      &mut c,
      &h,
      0.016,
      0.0,
      Vec3::ZERO,
      Vec3::new(0.0, -20.0, 0.0),
    );
    assert!(wrap_angle(c.pose.azimuth - std::f32::consts::FRAC_PI_2).abs() < 1e-4);
  }

  #[test]
  fn time_going_backwards_snaps() {
    let h = CameraHints::default();
    let mut c = PredictiveCamera::default();
    step(&mut c, &h, 0.016, 10.0, Vec3::ZERO, Vec3::ZERO);
    step(
      &mut c,
      &h,
      0.016,
      5.0,
      Vec3::new(30.0, 0.0, 0.0),
      Vec3::ZERO,
    );
    approx(c.pose.target, Vec3::new(30.0, 0.0, 0.0));
  }
}
