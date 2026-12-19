//! Camera timeline: poses keyed to recording frames, camera mode switches and view setting
//! changes. Saved beside the recording it belongs to (see [`sidecar_path`]).
//!
//! Each mode switch starts a span. Poses are only interpolated between keys of the same span whose
//! kind matches the span's mode. A switch may blend: the view eases from the outgoing camera to
//! the incoming one over the frames leading up to it.

use std::f32::consts::{PI, TAU};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use glam::Vec3;
use serde::{Deserialize, Serialize};

use super::timeline_settings::Change;
use super::types::CameraMode;

/// Half a second of recording.
pub const DEFAULT_BLEND: u64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Pose {
  /// Orbiting the player.
  Follow { yaw: f32, pitch: f32, distance: f32 },
  /// Free in the world.
  Fly {
    position: Vec3,
    yaw: f32,
    pitch: f32,
  },
}

impl Pose {
  pub fn suits(&self, mode: CameraMode) -> bool {
    matches!(
      (self, mode),
      (Pose::Follow { .. }, CameraMode::FollowPlayer) | (Pose::Fly { .. }, CameraMode::Detached)
    )
  }

  /// The values as a flat list, each flagged if it is an angle. Unused slots stay zero.
  fn channels(&self) -> [(f32, bool); 5] {
    match *self {
      Pose::Follow {
        yaw,
        pitch,
        distance,
      } => [
        (yaw, true),
        (pitch, true),
        (distance, false),
        (0.0, false),
        (0.0, false),
      ],
      Pose::Fly {
        position: p,
        yaw,
        pitch,
      } => [
        (yaw, true),
        (pitch, true),
        (p.x, false),
        (p.y, false),
        (p.z, false),
      ],
    }
  }

  fn with_channels(&self, c: [f32; 5]) -> Pose {
    match self {
      Pose::Follow { .. } => Pose::Follow {
        yaw: c[0],
        pitch: c[1],
        distance: c[2],
      },
      Pose::Fly { .. } => Pose::Fly {
        yaw: c[0],
        pitch: c[1],
        position: Vec3::new(c[2], c[3], c[4]),
      },
    }
  }

  /// Whether two poses would look the same.
  pub fn close_to(&self, other: &Pose) -> bool {
    std::mem::discriminant(self) == std::mem::discriminant(other)
      && self
        .channels()
        .iter()
        .zip(other.channels())
        .all(|(&(a, angle), (b, _))| {
          let d = if angle { wrap_angle(a - b) } else { a - b };
          d.abs() < 1e-3
        })
  }
}

/// How the camera travels from a key to the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ease {
  /// A curve through the neighbouring keys.
  #[default]
  Smooth,
  Linear,
  /// Stay put, then cut.
  Hold,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
  pub frame: u64,
  pub pose: Pose,
  pub ease: Ease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeSwitch {
  pub frame: u64,
  pub mode: CameraMode,
  /// Frames before `frame` over which the view eases into `mode`; 0 cuts.
  pub blend: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingKey {
  pub frame: u64,
  pub changes: Vec<Change>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Timeline {
  /// Mode before the first switch; `None` while the timeline is empty.
  pub start_mode: Option<CameraMode>,
  /// Sorted by frame, one per frame.
  switches: Vec<ModeSwitch>,
  /// Sorted by frame, one per frame.
  keys: Vec<Key>,
  /// Values before the first change, one for each setting that is ever changed.
  start_settings: Vec<Change>,
  /// Sorted by frame, one per frame.
  setting_keys: Vec<SettingKey>,
  /// Bumped on every edit.
  #[serde(skip)]
  pub revision: u64,
}

/// `run.mstrm` keeps its timeline in `run_timeline.ron`.
pub fn sidecar_path(recording: &Path) -> PathBuf {
  let mut name = recording
    .file_stem()
    .map_or_else(OsString::new, OsString::from);
  name.push("_timeline.ron");
  recording.with_file_name(name)
}

impl Timeline {
  /// A missing file is an empty timeline.
  pub fn load(path: &Path) -> Result<Self, String> {
    if !path.try_exists().map_err(|e| e.to_string())? {
      return Ok(Self::default());
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut this: Self = ron::from_str(&text).map_err(|e| e.to_string())?;
    // The file may have been edited by hand.
    this.switches.sort_by_key(|s| s.frame);
    this.keys.sort_by_key(|k| k.frame);
    this.setting_keys.sort_by_key(|k| k.frame);
    Ok(this)
  }

  pub fn save(&self, path: &Path) -> Result<(), String> {
    let text = ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())
      .map_err(|e| e.to_string())?;
    // Renamed into place, so a failed write can't destroy the previous file.
    let tmp = path.with_extension("ron.tmp");
    std::fs::write(&tmp, text)
      .and_then(|()| std::fs::rename(&tmp, path))
      .map_err(|e| e.to_string())
  }

  pub fn keys(&self) -> &[Key] {
    &self.keys
  }

  pub fn switches(&self) -> &[ModeSwitch] {
    &self.switches
  }

  pub fn key(&self, frame: u64) -> Option<Key> {
    self.keys.iter().find(|k| k.frame == frame).copied()
  }

  pub fn switch(&self, frame: u64) -> Option<ModeSwitch> {
    self.switches.iter().find(|s| s.frame == frame).copied()
  }

  pub fn mode_at(&self, frame: u64) -> Option<CameraMode> {
    let switched = self.switches.iter().rev().find(|s| s.frame <= frame);
    switched.map(|s| s.mode).or(self.start_mode)
  }

  /// The switch being blended into on `frame`, and how far along the blend is, in `(0, 1)`.
  pub fn blend_at(&self, frame: u64) -> Option<(ModeSwitch, f32)> {
    let next = self.switches.partition_point(|s| s.frame <= frame);
    let switch = *self.switches.get(next)?;
    let previous = next.checked_sub(1).map_or(0, |i| self.switches[i].frame);
    let start = switch.frame.saturating_sub(switch.blend).max(previous);
    if frame <= start {
      return None;
    }
    let t = (frame - start) as f32 / (switch.frame - start) as f32;
    Some((switch, t * t * (3.0 - 2.0 * t)))
  }

  /// First and one-past-last frame of the span holding `frame`.
  fn span(&self, frame: u64) -> (u64, u64) {
    let next = self.switches.partition_point(|s| s.frame <= frame);
    let start = next.checked_sub(1).map_or(0, |i| self.switches[i].frame);
    let end = self.switches.get(next).map_or(u64::MAX, |s| s.frame);
    (start, end)
  }

  /// Whether a key takes effect, which it doesn't if its span is in another mode.
  pub fn is_live(&self, key: &Key) -> bool {
    self.mode_at(key.frame).is_some_and(|m| key.pose.suits(m))
  }

  pub fn pose_at(&self, frame: u64) -> Option<Pose> {
    let (start, end) = self.span(frame);
    let run: Vec<&Key> = self
      .keys
      .iter()
      .filter(|k| k.frame >= start && k.frame < end && self.is_live(k))
      .collect();
    let next = run.partition_point(|k| k.frame <= frame);
    let Some(i) = next.checked_sub(1) else {
      return run.first().map(|k| k.pose);
    };
    let a = run[i];
    let Some(b) = run.get(next) else {
      return Some(a.pose);
    };
    if a.ease == Ease::Hold {
      return Some(a.pose);
    }

    let h = (b.frame - a.frame) as f32;
    let t = (frame - a.frame) as f32 / h;
    // A cut ends the curve, so what came before it doesn't bend what comes after.
    let before = i
      .checked_sub(1)
      .map(|j| run[j])
      .filter(|k| k.ease != Ease::Hold);
    let after = run.get(next + 1).copied().filter(|_| b.ease != Ease::Hold);
    let (pa, pb) = (a.pose.channels(), b.pose.channels());
    let mut out = [0.0; 5];
    for (c, out) in out.iter_mut().enumerate() {
      let (p1, angle) = pa[c];
      let near = |v: f32, to: f32| if angle { to + wrap_angle(v - to) } else { v };
      let p2 = near(pb[c].0, p1);
      *out = if a.ease == Ease::Linear {
        p1 + (p2 - p1) * t
      } else {
        // Slope per frame; zero at either end of the run.
        let m1 = before.map_or(0.0, |k| {
          (p2 - near(k.pose.channels()[c].0, p1)) / (b.frame - k.frame) as f32
        });
        let m2 = after.map_or(0.0, |k| {
          (near(k.pose.channels()[c].0, p2) - p1) / (k.frame - a.frame) as f32
        });
        let (t2, t3) = (t * t, t * t * t);
        p1 * (2.0 * t3 - 3.0 * t2 + 1.0)
          + m1 * h * (t3 - 2.0 * t2 + t)
          + p2 * (-2.0 * t3 + 3.0 * t2)
          + m2 * h * (t3 - t2)
      };
    }
    Some(a.pose.with_channels(out))
  }

  /// Adds a key, replacing any on the same frame.
  pub fn set_key(&mut self, key: Key) {
    match self.keys.binary_search_by_key(&key.frame, |k| k.frame) {
      Ok(i) => self.keys[i] = key,
      Err(i) => self.keys.insert(i, key),
    }
    self.revision += 1;
  }

  pub fn set_switch(&mut self, switch: ModeSwitch) {
    match self
      .switches
      .binary_search_by_key(&switch.frame, |s| s.frame)
    {
      Ok(i) => self.switches[i] = switch,
      Err(i) => self.switches.insert(i, switch),
    }
    self.revision += 1;
  }

  /// Changes mode from `frame` on, keeping the blend of a switch already there.
  pub fn switch_mode(&mut self, frame: u64, mode: CameraMode) {
    let blend = self.switch(frame).map_or(DEFAULT_BLEND, |s| s.blend);
    self.set_switch(ModeSwitch { frame, mode, blend });
  }

  /// "The camera should be here, in this mode, on this frame."
  pub fn capture(&mut self, frame: u64, mode: CameraMode, pose: Pose) {
    if self.start_mode.is_none() {
      self.start_mode = Some(mode);
    } else if self.mode_at(frame) != Some(mode) {
      self.switch_mode(frame, mode);
    }
    let ease = self.key(frame).map_or_else(Ease::default, |k| k.ease);
    self.set_key(Key { frame, pose, ease });
  }

  /// Returns false, changing nothing, if `to` already holds a key.
  pub fn move_key(&mut self, from: u64, to: u64) -> bool {
    let Some(mut key) = self.key(from).filter(|_| self.key(to).is_none()) else {
      return false;
    };
    self.keys.retain(|k| k.frame != from);
    key.frame = to;
    self.set_key(key);
    true
  }

  /// Returns false, changing nothing, if `to` already holds a switch.
  pub fn move_switch(&mut self, from: u64, to: u64) -> bool {
    let Some(mut switch) = self.switch(from).filter(|_| self.switch(to).is_none()) else {
      return false;
    };
    self.switches.retain(|s| s.frame != from);
    switch.frame = to;
    self.set_switch(switch);
    true
  }

  pub fn remove_key(&mut self, frame: u64) {
    self.keys.retain(|k| k.frame != frame);
    self.forget_start_if_empty();
  }

  pub fn remove_switch(&mut self, frame: u64) {
    self.switches.retain(|s| s.frame != frame);
    self.forget_start_if_empty();
  }

  pub fn start_settings(&self) -> &[Change] {
    &self.start_settings
  }

  pub fn setting_keys(&self) -> &[SettingKey] {
    &self.setting_keys
  }

  pub fn setting_key(&self, frame: u64) -> Option<&SettingKey> {
    self.setting_keys.iter().find(|k| k.frame == frame)
  }

  /// The changes in effect on `frame`, in the order to apply them.
  pub fn settings_at(&self, frame: u64) -> impl Iterator<Item = Change> + '_ {
    let keys = self
      .setting_keys
      .iter()
      .take_while(move |k| k.frame <= frame);
    let changes = keys.flat_map(|k| k.changes.iter().copied());
    self.start_settings.iter().copied().chain(changes)
  }

  /// Makes `change` from `frame` on. `current` is the setting's value now, which becomes the
  /// starting value if the timeline didn't have one.
  pub fn set_change(&mut self, frame: u64, change: Change, current: Change) {
    if !self.start_settings.iter().any(|c| c.same_setting(change)) {
      // Starting out the same would make the change do nothing.
      let start = if current == change {
        change.next_value()
      } else {
        current
      };
      self.start_settings.push(start);
    }
    let i = match self.setting_keys.binary_search_by_key(&frame, |k| k.frame) {
      Ok(i) => i,
      Err(i) => {
        let changes = Vec::new();
        self.setting_keys.insert(i, SettingKey { frame, changes });
        i
      }
    };
    let changes = &mut self.setting_keys[i].changes;
    match changes.iter_mut().find(|c| c.same_setting(change)) {
      Some(c) => *c = change,
      None => changes.push(change),
    }
    self.revision += 1;
  }

  pub fn set_start_setting(&mut self, change: Change) {
    for c in &mut self.start_settings {
      if c.same_setting(change) {
        *c = change;
        self.revision += 1;
      }
    }
  }

  pub fn remove_change(&mut self, frame: u64, change: Change) {
    for key in &mut self.setting_keys {
      if key.frame == frame {
        key.changes.retain(|c| !c.same_setting(change));
      }
    }
    self.prune_settings();
  }

  pub fn remove_settings(&mut self, frame: u64) {
    self.setting_keys.retain(|k| k.frame != frame);
    self.prune_settings();
  }

  /// Returns false, changing nothing, if `to` already holds changes.
  pub fn move_settings(&mut self, from: u64, to: u64) -> bool {
    if self.setting_key(to).is_some() {
      return false;
    }
    let Some(key) = self.setting_keys.iter_mut().find(|k| k.frame == from) else {
      return false;
    };
    key.frame = to;
    self.setting_keys.sort_by_key(|k| k.frame);
    self.revision += 1;
    true
  }

  fn prune_settings(&mut self) {
    self.setting_keys.retain(|k| !k.changes.is_empty());
    let keys = &self.setting_keys;
    self.start_settings.retain(|start| {
      keys
        .iter()
        .flat_map(|k| &k.changes)
        .any(|c| c.same_setting(*start))
    });
    self.revision += 1;
  }

  fn forget_start_if_empty(&mut self) {
    if self.keys.is_empty() && self.switches.is_empty() {
      self.start_mode = None;
    }
    self.revision += 1;
  }
}

/// Shortest signed arc, in `[-pi, pi)`.
fn wrap_angle(a: f32) -> f32 {
  (a + PI).rem_euclid(TAU) - PI
}

#[cfg(test)]
mod tests {
  use super::super::timeline_settings::Toggle;
  use super::super::types::CullType;
  use super::*;

  fn follow(yaw: f32, distance: f32) -> Pose {
    Pose::Follow {
      yaw,
      pitch: 0.0,
      distance,
    }
  }

  fn fly(x: f32) -> Pose {
    Pose::Fly {
      position: Vec3::new(x, 0.0, 0.0),
      yaw: 0.0,
      pitch: 0.0,
    }
  }

  fn distance(p: Option<Pose>) -> f32 {
    match p {
      Some(Pose::Follow { distance, .. }) => distance,
      other => panic!("{other:?}"),
    }
  }

  #[test]
  fn poses_pass_through_their_keys_and_hold_outside_them() {
    let mut t = Timeline::default();
    assert_eq!(t.pose_at(0), None);
    t.capture(100, CameraMode::FollowPlayer, follow(0.0, 10.0));
    t.capture(200, CameraMode::FollowPlayer, follow(0.0, 20.0));
    assert_eq!(distance(t.pose_at(0)), 10.0);
    assert_eq!(distance(t.pose_at(100)), 10.0);
    assert_eq!(distance(t.pose_at(150)), 15.0);
    assert_eq!(distance(t.pose_at(200)), 20.0);
    assert_eq!(distance(t.pose_at(900)), 20.0);
  }

  #[test]
  fn angles_take_the_short_way_round() {
    let mut t = Timeline::default();
    t.capture(0, CameraMode::FollowPlayer, follow(3.0, 10.0));
    t.capture(10, CameraMode::FollowPlayer, follow(-3.0, 10.0));
    let Some(Pose::Follow { yaw, .. }) = t.pose_at(5) else {
      panic!();
    };
    assert!(wrap_angle(yaw - PI).abs() < 1e-4, "{yaw}");
  }

  #[test]
  fn a_mode_switch_separates_the_keys_either_side() {
    let mut t = Timeline::default();
    t.capture(0, CameraMode::FollowPlayer, follow(0.0, 10.0));
    t.capture(100, CameraMode::Detached, fly(5.0));
    assert_eq!(t.mode_at(99), Some(CameraMode::FollowPlayer));
    assert_eq!(t.mode_at(100), Some(CameraMode::Detached));
    assert_eq!(distance(t.pose_at(99)), 10.0);
    assert_eq!(t.pose_at(100), Some(fly(5.0)));

    t.remove_switch(100);
    assert_eq!(t.pose_at(100).map(|p| distance(Some(p))), Some(10.0));
    assert!(!t.is_live(&t.key(100).unwrap()));
  }

  #[test]
  fn a_blend_leads_up_to_its_switch_and_stops_at_the_one_before() {
    let mut t = Timeline::default();
    t.capture(0, CameraMode::FollowPlayer, follow(0.0, 10.0));
    t.capture(100, CameraMode::Detached, fly(5.0));
    let at = |t: &Timeline, f| t.blend_at(f).map(|(_, weight)| weight);
    assert_eq!(at(&t, 100 - DEFAULT_BLEND), None);
    assert_eq!(at(&t, 85), Some(0.5));
    assert_eq!(at(&t, 100), None);

    t.switch_mode(90, CameraMode::GameCam);
    assert_eq!(at(&t, 95), Some(0.5));
  }

  #[test]
  fn settings_accumulate_and_forget_unused_starting_values() {
    let water = |on| Change::Toggle(Toggle::Water, on);
    let cull = |c| Change::Culling(c);
    let mut t = Timeline::default();
    t.set_change(100, water(false), water(true));
    t.set_change(200, cull(CullType::None), cull(CullType::Back));
    let at = |t: &Timeline, f| t.settings_at(f).collect::<Vec<_>>();
    assert_eq!(at(&t, 0), [water(true), cull(CullType::Back)]);
    assert_eq!(at(&t, 100).last(), Some(&water(false)));
    assert_eq!(at(&t, 200).last(), Some(&cull(CullType::None)));

    t.remove_settings(100);
    assert_eq!(t.start_settings(), [cull(CullType::Back)]);
  }

  #[test]
  fn a_first_change_to_the_current_value_still_does_something() {
    let water = |on| Change::Toggle(Toggle::Water, on);
    let mut t = Timeline::default();
    t.set_change(100, water(false), water(false));
    assert_eq!(t.start_settings(), [water(true)]);
  }

  #[test]
  fn a_timeline_survives_being_saved() {
    let dir = std::env::temp_dir().join(format!("pw-timeline-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = sidecar_path(&dir.join("run.mstrm"));
    assert_eq!(path, dir.join("run_timeline.ron"));
    assert!(Timeline::load(&path).unwrap().keys().is_empty());

    let mut t = Timeline::default();
    t.capture(0, CameraMode::FollowPlayer, follow(1.0, 10.0));
    t.capture(100, CameraMode::Detached, fly(5.0));
    t.set_change(
      50,
      Change::Toggle(Toggle::Water, false),
      Change::Toggle(Toggle::Water, true),
    );
    t.save(&path).unwrap();
    let loaded = Timeline::load(&path).unwrap();
    assert_eq!(loaded.start_mode, t.start_mode);
    assert_eq!(loaded.keys(), t.keys());
    assert_eq!(loaded.switches(), t.switches());
    assert_eq!(loaded.setting_keys(), t.setting_keys());
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn files_naming_the_predictive_camera_still_load() {
    let mode: CameraMode = ron::from_str("Predictive").unwrap();
    assert_eq!(mode, CameraMode::FollowPlayer);
  }

  #[test]
  fn a_hold_cuts_at_the_next_key() {
    let mut t = Timeline::default();
    t.capture(0, CameraMode::Detached, fly(0.0));
    t.capture(10, CameraMode::Detached, fly(10.0));
    let mut first = t.key(0).unwrap();
    first.ease = Ease::Hold;
    t.set_key(first);
    assert_eq!(t.pose_at(9), Some(fly(0.0)));
    assert_eq!(t.pose_at(10), Some(fly(10.0)));
  }
}
