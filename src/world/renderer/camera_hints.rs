//! Camera hints for [`super::types::CameraMode::Predictive`]: a time-keyed list
//! of directions ("from 12.3s sit 90 degrees to the side, 25 units out") that a
//! TAS author can save alongside a run.
//!
//! Hints are keyed by in-game time (`CGameState::mPlayTime`), not wall-clock, so
//! they hold under pause, frame advance and rewinds. Resolution is stateless: the
//! effective settings at time `t` are the fold of every hint with `time <= t`,
//! each setting it names overriding earlier ones. Scrubbing backwards therefore
//! just works.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DEFAULT_ELEVATION_DEG: f32 = 30.0;
pub const DEFAULT_LEAD_S: f32 = 0.4;
pub const DEFAULT_ANGLE: AngleHint = AngleHint::Relative(90.0);
pub const DEFAULT_BLEND_S: f32 = 1.0;
/// Transition time used for zoom/elevation changes when no hint is active.
const IDLE_BLEND_TAU_S: f32 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum AngleHint {
  /// Degrees around the player from directly behind the motion, positive to
  /// the player's right: `0` chase cam, `90` right side, `-90` left side,
  /// `180` head-on.
  Relative(f32),
  /// Whichever of `+deg` / `-deg` (as in [`Relative`](Self::Relative)) is
  /// nearer to where the camera already is. Keeps the camera on one side of the
  /// world through back-and-forths instead of swinging round with the motion.
  Nearest(f32),
  /// Fixed compass bearing of the camera from the player, ignoring motion:
  /// `0` is +X, `90` is +Y.
  World(f32),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraHint {
  /// In-game seconds.
  pub time: f64,
  #[serde(default, skip_serializing_if = "String::is_empty")]
  pub note: String,
  /// Degrees above horizontal.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub elevation: Option<f32>,
  /// Overrides the zoom control while set.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub distance: Option<f32>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub angle: Option<AngleHint>,
  /// `true` freezes where the camera is aimed (target and bearing); `false`
  /// resumes. Elevation and distance changes still apply while frozen.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub hold: Option<bool>,
  /// Seconds of current velocity the camera aims ahead.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub lead: Option<f32>,
  /// Multiplier on how lazily the camera follows: above 1 is steadier.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub smoothing: Option<f32>,
  /// Jump straight to the new framing when this hint becomes active.
  #[serde(default, skip_serializing_if = "std::ops::Not::not")]
  pub cut: bool,
  /// Seconds for elevation/distance to reach this hint's values.
  #[serde(default = "default_blend")]
  pub blend: f32,
  /// Stable identity for UI state and cut detection; indices shift as hints
  /// are added, removed and re-sorted.
  #[serde(skip)]
  pub uid: u64,
}

fn default_blend() -> f32 {
  DEFAULT_BLEND_S
}

impl CameraHint {
  pub fn new(time: f64) -> Self {
    Self {
      time,
      note: String::new(),
      elevation: None,
      distance: None,
      angle: None,
      hold: None,
      lead: None,
      smoothing: None,
      cut: false,
      blend: DEFAULT_BLEND_S,
      uid: 0,
    }
  }
}

/// The effective settings at one instant.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedHints {
  pub elevation_deg: f32,
  pub distance: Option<f32>,
  pub angle: AngleHint,
  pub hold: bool,
  pub lead: f32,
  pub smoothing: f32,
  /// Smoothing time constant for elevation/distance (0 = instant).
  pub blend_tau: f32,
  /// `uid` of the most recent hint at or before the query time.
  pub active: Option<u64>,
  /// The active hint asked for a cut.
  pub active_cut: bool,
}

impl Default for ResolvedHints {
  fn default() -> Self {
    Self {
      elevation_deg: DEFAULT_ELEVATION_DEG,
      distance: None,
      angle: DEFAULT_ANGLE,
      hold: false,
      lead: DEFAULT_LEAD_S,
      smoothing: 1.0,
      blend_tau: IDLE_BLEND_TAU_S,
      active: None,
      active_cut: false,
    }
  }
}

#[derive(Serialize, Deserialize, Default)]
struct HintFile {
  hints: Vec<CameraHint>,
}

#[derive(Default)]
pub struct CameraHints {
  hints: Vec<CameraHint>,
  pub path: Option<PathBuf>,
  pub dirty: bool,
  next_uid: u64,
}

impl CameraHints {
  pub fn hints(&self) -> &[CameraHint] {
    &self.hints
  }

  /// Edit hints in place; call [`touch`](Self::touch) afterwards if anything
  /// changed.
  pub fn hints_mut(&mut self) -> &mut [CameraHint] {
    &mut self.hints
  }

  pub fn add(&mut self, mut hint: CameraHint) -> u64 {
    hint.uid = self.alloc_uid();
    let uid = hint.uid;
    self.hints.push(hint);
    self.touch();
    uid
  }

  pub fn remove(&mut self, uid: u64) {
    self.hints.retain(|h| h.uid != uid);
    self.dirty = true;
  }

  /// Re-sort after a time edit and mark the file as having unsaved changes.
  pub fn touch(&mut self) {
    self.hints.sort_by(|a, b| a.time.total_cmp(&b.time));
    self.dirty = true;
  }

  /// Drop all hints and detach from any file.
  pub fn clear(&mut self) {
    self.hints.clear();
    self.path = None;
    self.dirty = false;
  }

  fn alloc_uid(&mut self) -> u64 {
    self.next_uid += 1;
    self.next_uid
  }

  pub fn resolve(&self, t: f64) -> ResolvedHints {
    let mut r = ResolvedHints::default();
    let end = self.hints.partition_point(|h| h.time <= t);
    for h in &self.hints[..end] {
      if let Some(v) = h.elevation {
        r.elevation_deg = v.clamp(-89.0, 89.0);
      }
      if let Some(v) = h.distance {
        r.distance = Some(v);
      }
      if let Some(v) = h.angle {
        r.angle = v;
      }
      if let Some(v) = h.hold {
        r.hold = v;
      }
      if let Some(v) = h.lead {
        r.lead = v.max(0.0);
      }
      if let Some(v) = h.smoothing {
        r.smoothing = v.max(0.05);
      }
    }
    if let Some(last) = self.hints[..end].last() {
      r.active = Some(last.uid);
      r.active_cut = last.cut;
      // ~95% of the way after `blend` seconds.
      r.blend_tau = last.blend.max(0.0) / 3.0;
    }
    r
  }

  pub fn load(&mut self, path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let file: HintFile = ron::from_str(&text).map_err(|e| e.to_string())?;
    self.hints = file.hints;
    for i in 0..self.hints.len() {
      self.hints[i].uid = self.alloc_uid();
    }
    self.hints.sort_by(|a, b| a.time.total_cmp(&b.time));
    self.path = Some(path.to_path_buf());
    self.dirty = false;
    Ok(())
  }

  pub fn save(&mut self, path: &Path) -> Result<(), String> {
    let file = HintFile {
      hints: self.hints.clone(),
    };
    let text = ron::ser::to_string_pretty(&file, ron::ser::PrettyConfig::default())
      .map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())?;
    self.path = Some(path.to_path_buf());
    self.dirty = false;
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn with(hints: Vec<CameraHint>) -> CameraHints {
    let mut h = CameraHints::default();
    for hint in hints {
      h.add(hint);
    }
    h
  }

  #[test]
  fn resolve_with_no_hints_is_the_defaults() {
    assert_eq!(
      CameraHints::default().resolve(5.0),
      ResolvedHints::default()
    );
  }

  #[test]
  fn later_hints_override_only_the_fields_they_set() {
    let mut a = CameraHint::new(1.0);
    a.elevation = Some(50.0);
    a.distance = Some(20.0);
    let mut b = CameraHint::new(3.0);
    b.elevation = Some(10.0);
    let h = with(vec![b, a]); // inserted out of order; add() sorts
    assert_eq!(h.resolve(0.5).elevation_deg, DEFAULT_ELEVATION_DEG);
    let mid = h.resolve(2.0);
    assert_eq!((mid.elevation_deg, mid.distance), (50.0, Some(20.0)));
    let late = h.resolve(3.0);
    assert_eq!((late.elevation_deg, late.distance), (10.0, Some(20.0)));
  }

  #[test]
  fn hold_toggles_and_active_tracks_the_latest_hint() {
    let mut pause = CameraHint::new(1.0);
    pause.hold = Some(true);
    let mut resume = CameraHint::new(2.0);
    resume.hold = Some(false);
    resume.cut = true;
    let h = with(vec![pause, resume]);
    assert!(!h.resolve(0.5).hold && h.resolve(0.5).active.is_none());
    assert!(h.resolve(1.5).hold);
    let r = h.resolve(2.5);
    assert!(!r.hold && r.active_cut);
    assert_eq!(r.active, Some(h.hints()[1].uid));
  }

  #[test]
  fn ron_round_trip_keeps_hints_and_drops_uids() {
    let mut a = CameraHint::new(1.5);
    a.angle = Some(AngleHint::Nearest(90.0));
    a.note = "wall bounce".into();
    a.cut = true;
    let mut h = with(vec![a.clone()]);
    let path = std::env::temp_dir().join("primewatch_hints_test.ron");
    h.save(&path).unwrap();
    assert!(!h.dirty);

    let mut loaded = CameraHints::default();
    loaded.load(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(loaded.hints().len(), 1);
    let got = &loaded.hints()[0];
    assert_eq!(
      (got.time, &got.angle, &got.note, got.cut),
      (1.5, &a.angle, &a.note, true)
    );
    assert_ne!(got.uid, 0);
  }

  #[test]
  fn sparse_hand_written_files_load() {
    let ron = "(hints: [(time: 2.0, hold: Some(true))])";
    let file: HintFile = ron::from_str(ron).unwrap();
    assert_eq!(file.hints[0].blend, DEFAULT_BLEND_S);
    assert_eq!(file.hints[0].hold, Some(true));
  }
}
