//! Camera hints for [`super::types::CameraMode::Predictive`]: a time-keyed list
//! of directions ("from 12.3s sit 90 degrees to the side, 25 units out") that a
//! TAS author writes while playing back a recording. They are kept in a file
//! beside it (see [`sidecar_path`]) and apply only while it is open.
//!
//! Hints are keyed by in-game time (`CGameState::mPlayTime`), not wall-clock, so
//! they hold under pause, frame advance and rewinds. Resolution is stateless: the
//! effective settings at time `t` are the fold of every hint with `time <= t`,
//! each setting it names overriding earlier ones. Scrubbing backwards therefore
//! just works.

use std::ffi::OsString;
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
  recording: Option<PathBuf>,
  /// Where edits are saved. `None` without a recording, or when its hint file couldn't be read,
  /// so that it isn't overwritten.
  path: Option<PathBuf>,
  dirty: bool,
  /// Stops [`autosave`](Self::autosave) retrying every frame; the next edit clears it.
  save_failed: bool,
  next_uid: u64,
}

/// `run.mstrm` keeps its hints in `run_hints.ron`.
fn sidecar_path(recording: &Path) -> PathBuf {
  let mut name = recording
    .file_stem()
    .map_or_else(OsString::new, OsString::from);
  name.push("_hints.ron");
  recording.with_file_name(name)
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
    self.mark_dirty();
  }

  /// Re-sort after a time edit and mark the file as having unsaved changes.
  pub fn touch(&mut self) {
    self.hints.sort_by(|a, b| a.time.total_cmp(&b.time));
    self.mark_dirty();
  }

  fn mark_dirty(&mut self) {
    self.dirty = true;
    self.save_failed = false;
  }

  pub fn recording(&self) -> Option<&Path> {
    self.recording.as_deref()
  }

  pub fn path(&self) -> Option<&Path> {
    self.path.as_deref()
  }

  pub fn save_failed(&self) -> bool {
    self.save_failed
  }

  /// Replaces the hints with those of `recording`. Unsaved edits are dropped, so
  /// [`flush`](Self::flush) first.
  pub fn open(&mut self, recording: Option<&Path>) -> Result<(), String> {
    self.hints.clear();
    self.recording = recording.map(Path::to_path_buf);
    self.path = None;
    self.dirty = false;
    self.save_failed = false;
    let Some(path) = recording.map(sidecar_path) else {
      return Ok(());
    };
    let fail = |e: String| format!("Failed to load {}: {e}", path.display());
    if path.try_exists().map_err(|e| fail(e.to_string()))? {
      self.load(&path).map_err(fail)?;
    }
    self.path = Some(path);
    Ok(())
  }

  /// Saves unsaved edits, unless that already failed since the last one.
  pub fn autosave(&mut self) -> Result<(), String> {
    if self.save_failed {
      Ok(())
    } else {
      self.flush()
    }
  }

  /// Saves unsaved edits.
  pub fn flush(&mut self) -> Result<(), String> {
    let Some(path) = self.path.as_ref().filter(|_| self.dirty) else {
      return Ok(());
    };
    let result = self
      .save(path)
      .map_err(|e| format!("Failed to save {}: {e}", path.display()));
    self.dirty = result.is_err();
    self.save_failed = result.is_err();
    result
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

  fn load(&mut self, path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let file: HintFile = ron::from_str(&text).map_err(|e| e.to_string())?;
    self.hints = file.hints;
    for i in 0..self.hints.len() {
      self.hints[i].uid = self.alloc_uid();
    }
    self.hints.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(())
  }

  fn save(&self, path: &Path) -> Result<(), String> {
    let file = HintFile {
      hints: self.hints.clone(),
    };
    let text = ron::ser::to_string_pretty(&file, ron::ser::PrettyConfig::default())
      .map_err(|e| e.to_string())?;
    // Renamed into place so that dying mid-write can't truncate the old file.
    let partial = path.with_extension("ron.tmp");
    std::fs::write(&partial, text).map_err(|e| e.to_string())?;
    std::fs::rename(&partial, path).map_err(|e| e.to_string())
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

  fn temp_recording(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("pw-hints-{name}-{}.mstrm", std::process::id()))
  }

  #[test]
  fn hints_are_kept_beside_their_recording() {
    let recording = temp_recording("keep");
    let sidecar = sidecar_path(&recording);
    assert!(sidecar.to_str().unwrap().ends_with("_hints.ron"));
    assert_eq!(sidecar.parent(), recording.parent());

    let mut h = CameraHints::default();
    h.open(Some(&recording)).unwrap();
    h.flush().unwrap();
    assert!(!sidecar.exists(), "nothing edited, nothing written");

    let mut a = CameraHint::new(1.5);
    a.angle = Some(AngleHint::Nearest(90.0));
    a.note = "wall bounce".into();
    a.cut = true;
    h.add(a.clone());
    h.autosave().unwrap();
    assert!(!h.dirty);

    h.open(None).unwrap();
    assert!(h.hints().is_empty() && h.path().is_none());
    h.open(Some(&recording)).unwrap();
    let got = &h.hints()[0];
    assert_eq!(
      (got.time, &got.angle, &got.note, got.cut),
      (1.5, &a.angle, &a.note, true)
    );
    assert_ne!(got.uid, 0);
    std::fs::remove_file(sidecar).unwrap();
  }

  #[test]
  fn an_unreadable_hint_file_is_not_overwritten() {
    let recording = temp_recording("bad");
    let sidecar = sidecar_path(&recording);
    std::fs::write(&sidecar, "not ron").unwrap();

    let mut h = CameraHints::default();
    assert!(h.open(Some(&recording)).is_err());
    h.add(CameraHint::new(1.0));
    h.autosave().unwrap();
    h.flush().unwrap();
    assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), "not ron");
    std::fs::remove_file(sidecar).unwrap();
  }

  #[test]
  fn sparse_hand_written_files_load() {
    let ron = "(hints: [(time: 2.0, hold: Some(true))])";
    let file: HintFile = ron::from_str(ron).unwrap();
    assert_eq!(file.hints[0].blend, DEFAULT_BLEND_S);
    assert_eq!(file.hints[0].hold, Some(true));
  }
}
