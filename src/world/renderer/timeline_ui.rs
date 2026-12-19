//! The camera timeline drawn above the seek bar during playback.

use std::path::{Path, PathBuf};

use egui::{Align2, Color32, DragValue, FontId, Pos2, Rect, Sense, Stroke, pos2, vec2};

use super::WorldRenderer;
use super::camera::{self, CameraParams, CameraResult};
use super::timeline::{Ease, Pose, Timeline, sidecar_path};
use super::timeline_settings::{CULL_TYPES, Change, Group, Toggle, ViewSettings, cull_name};
use super::types::CameraMode;
use crate::toast::Toasts;

const LABEL_WIDTH: f32 = 56.0;
const RULER_HEIGHT: f32 = 16.0;
const TRACK_HEIGHT: f32 = 22.0;
/// How near the pointer must be to grab a key or switch.
const GRAB: f32 = 7.0;
const MIN_SPAN: f64 = 30.0;
const MODES: [CameraMode; 3] = [
  CameraMode::FollowPlayer,
  CameraMode::Detached,
  CameraMode::GameCam,
];
const PLAYHEAD: Color32 = Color32::from_rgb(0xE0, 0x40, 0x40);
const SETTING_COLOR: Color32 = Color32::from_rgb(0xC8, 0xB0, 0x50);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
  Start,
  Switch(u64),
  Key(u64),
  StartSettings,
  Settings(u64),
}

/// The camera being eased into ahead of a mode switch.
#[derive(Clone, Copy)]
struct Blend {
  from: CameraMode,
  to: CameraMode,
  /// `None` for the game camera, which needs none.
  pose: Option<Pose>,
  t: f32,
}

pub struct TimelineState {
  pub show: bool,
  timeline: Timeline,
  recording: Option<PathBuf>,
  /// Where edits are saved. `None` without a recording, or when its timeline couldn't be read,
  /// so that it isn't overwritten.
  path: Option<PathBuf>,
  saved_revision: u64,
  /// Stops autosave retrying every frame; the next edit clears it.
  failed_revision: Option<u64>,
  drive: bool,
  /// The frame and revision the view was last set from. It is left alone until either changes,
  /// so the camera can be moved freely while paused.
  applied: Option<(u64, u64)>,
  /// The user's values of the settings the timeline has replaced.
  own: Vec<Change>,
  blend: Option<Blend>,
  selection: Option<Selection>,
  dragging: Option<Selection>,
  /// First frame and number of frames on screen; `None` fits the recording.
  view: Option<(f64, f64)>,
  last_frame: u64,
}

impl TimelineState {
  pub fn new(show: bool) -> Self {
    Self {
      show,
      ..Default::default()
    }
  }
}

impl Default for TimelineState {
  fn default() -> Self {
    Self {
      show: true,
      timeline: Timeline::default(),
      recording: None,
      path: None,
      saved_revision: 0,
      failed_revision: None,
      drive: true,
      applied: None,
      own: Vec::new(),
      blend: None,
      selection: None,
      dragging: None,
      view: None,
      last_frame: 0,
    }
  }
}

fn mode_name(mode: CameraMode) -> &'static str {
  match mode {
    CameraMode::FollowPlayer => "Follow Player",
    CameraMode::Detached => "Detached",
    CameraMode::GameCam => "Game Cam",
  }
}

fn mode_color(mode: CameraMode) -> Color32 {
  match mode {
    CameraMode::FollowPlayer => Color32::from_rgb(0x2E, 0x5E, 0x8C),
    CameraMode::Detached => Color32::from_rgb(0x3C, 0x7A, 0x4A),
    CameraMode::GameCam => Color32::from_rgb(0x8C, 0x66, 0x2E),
  }
}

impl WorldRenderer {
  /// Keeps the timeline matched to the recording being played back, if any, saving the previous
  /// one's first.
  pub fn sync_timeline(&mut self, recording: Option<&Path>, toasts: &mut Toasts) {
    if self.timeline.recording.as_deref() == recording {
      return;
    }
    if let Err(e) = self.timeline.flush() {
      toasts.error(e);
    }
    self.release_timeline();
    let state = &mut self.timeline;
    *state = TimelineState {
      show: state.show,
      drive: state.drive,
      recording: recording.map(Path::to_path_buf),
      ..Default::default()
    };
    let Some(path) = recording.map(sidecar_path) else {
      return;
    };
    match Timeline::load(&path) {
      Ok(timeline) => {
        state.timeline = timeline;
        state.path = Some(path);
      }
      Err(e) => toasts.error(format!("Failed to load {}: {e}", path.display())),
    }
  }

  pub fn autosave_timeline(&mut self, toasts: &mut Toasts) {
    let state = &mut self.timeline;
    if state.failed_revision != Some(state.timeline.revision)
      && let Err(e) = state.flush()
    {
      toasts.error(e);
    }
  }

  pub fn flush_timeline(&mut self) {
    if let Err(e) = self.timeline.flush() {
      eprintln!("{e}");
    }
  }

  fn view_settings(&self) -> ViewSettings {
    ViewSettings {
      culling: self.culling,
      hide_in_front: self.player_clip_config.enabled,
      triggers: self.trigger_render_config,
      actors: self.actor_render_config,
    }
  }

  /// [`view_settings`](Self::view_settings) as they would be without the timeline.
  pub(super) fn own_view_settings(&self) -> ViewSettings {
    let mut view = self.view_settings();
    for change in &self.timeline.own {
      change.apply(&mut view);
    }
    view
  }

  fn set_view_settings(&mut self, view: ViewSettings) {
    self.culling = view.culling;
    self.player_clip_config.enabled = view.hide_in_front;
    self.trigger_render_config = view.triggers;
    self.actor_render_config = view.actors;
  }

  /// Hands the settings the timeline replaced back to the user.
  fn release_timeline(&mut self) {
    let view = self.own_view_settings();
    self.set_view_settings(view);
    self.timeline.own.clear();
    self.timeline.blend = None;
    self.timeline.applied = None;
  }

  /// Sets the camera and view settings from the timeline. Call once a frame during playback.
  pub fn apply_timeline(&mut self, frame: u64) {
    // Hiding the editor leaves the timeline in charge, so it can be watched without it.
    if !self.timeline.drive {
      self.release_timeline();
      return;
    }
    let at = (frame, self.timeline.timeline.revision);
    if self.timeline.applied == Some(at) {
      return;
    }
    self.release_timeline();
    self.timeline.applied = Some(at);

    let mut view = self.view_settings();
    let state = &mut self.timeline;
    for change in state.timeline.settings_at(frame) {
      if !state.own.iter().any(|c| c.same_setting(change)) {
        state.own.push(change.read(&view));
      }
      change.apply(&mut view);
    }
    self.set_view_settings(view);

    let timeline = &self.timeline.timeline;
    let Some(mode) = timeline.mode_at(frame) else {
      return;
    };
    let pose = timeline.pose_at(frame);
    let blend = timeline.blend_at(frame).and_then(|(switch, t)| {
      let pose = timeline.pose_at(switch.frame);
      // Without a destination there is nothing to ease toward.
      (pose.is_some() || switch.mode == CameraMode::GameCam).then_some(Blend {
        from: mode,
        to: switch.mode,
        pose,
        t,
      })
    });
    self.timeline.blend = blend;
    self.camera_mode = mode;
    // With no pose, the usual mode switch keeps the eye where it is.
    match pose {
      Some(Pose::Follow {
        yaw,
        pitch,
        distance,
      }) => (self.yaw, self.pitch, self.distance) = (yaw, pitch, distance),
      Some(Pose::Fly {
        position,
        yaw,
        pitch,
      }) => (self.manual_camera_pos, self.yaw, self.pitch) = (position, yaw, pitch),
      None => return,
    }
    self.prev_camera_mode = mode;
  }

  /// `view`, eased toward the next mode's camera if the timeline is blending.
  pub(super) fn blend_camera(&self, params: &CameraParams, view: CameraResult) -> CameraResult {
    let Some(blend) = self.timeline.blend.filter(|b| b.from == self.camera_mode) else {
      return view;
    };
    let mut next = *params;
    next.camera_mode = blend.to;
    match blend.pose {
      Some(Pose::Follow {
        yaw,
        pitch,
        distance,
      }) => (next.yaw, next.pitch, next.distance) = (yaw, pitch, distance),
      Some(Pose::Fly {
        position,
        yaw,
        pitch,
      }) => (next.manual_camera_pos, next.yaw, next.pitch) = (position, yaw, pitch),
      None => {}
    }
    camera::blend(view, camera::compute_camera(&next), blend.t)
  }

  fn current_pose(&self) -> Option<Pose> {
    match self.camera_mode {
      CameraMode::FollowPlayer => Some(Pose::Follow {
        yaw: self.yaw,
        pitch: self.pitch,
        distance: self.distance,
      }),
      CameraMode::Detached => Some(Pose::Fly {
        position: self.manual_camera_pos,
        yaw: self.yaw,
        pitch: self.pitch,
      }),
      CameraMode::GameCam => None,
    }
  }

  /// Draws the timeline for a recording whose newest frame is `last`, positioned on `frame`.
  /// Returns the frame to seek to.
  pub fn render_timeline(&mut self, ui: &mut egui::Ui, frame: u64, last: u64) -> Option<u64> {
    // No recording: it is still being written.
    if !self.timeline.show || self.timeline.recording.is_none() {
      return None;
    }
    let now = Now {
      frame,
      mode: self.camera_mode,
      pose: self.current_pose(),
      view: self.view_settings(),
    };
    let state = &mut self.timeline;
    let mut seek = None;
    state.toolbar(ui, &now, &mut seek);
    state.tracks(ui, frame, last, &mut seek);
    state.inspector(ui, &now, last, &mut seek);
    ui.separator();
    seek
  }
}

/// What is on screen.
struct Now {
  frame: u64,
  mode: CameraMode,
  pose: Option<Pose>,
  view: ViewSettings,
}

impl TimelineState {
  fn flush(&mut self) -> Result<(), String> {
    let revision = self.timeline.revision;
    let Some(path) = self
      .path
      .as_ref()
      .filter(|_| revision != self.saved_revision)
    else {
      return Ok(());
    };
    match self.timeline.save(path) {
      Ok(()) => {
        self.saved_revision = revision;
        self.failed_revision = None;
        Ok(())
      }
      Err(e) => {
        self.failed_revision = Some(revision);
        Err(format!("Failed to save {}: {e}", path.display()))
      }
    }
  }

  fn toolbar(&mut self, ui: &mut egui::Ui, now: &Now, seek: &mut Option<u64>) {
    let Now {
      frame, mode, pose, ..
    } = *now;
    let typing = ui.ctx().egui_wants_keyboard_input();
    let pressed = |ui: &egui::Ui, key| !typing && ui.input(|i| i.key_pressed(key));
    let mut capture = pressed(ui, egui::Key::K);
    let mut previous = pressed(ui, egui::Key::OpenBracket);
    let mut next = pressed(ui, egui::Key::CloseBracket);
    let delete = pressed(ui, egui::Key::Delete);

    ui.horizontal(|ui| {
      ui.strong("Timeline");
      capture |= ui
        .add_enabled(pose.is_some(), egui::Button::new("◆ Key camera"))
        .on_hover_text("K: the camera should be here on this frame")
        .on_disabled_hover_text("Only Follow Player and Detached cameras can be keyed")
        .clicked();
      ui.menu_button("Switch mode here", |ui| {
        for new in MODES {
          if ui.button(mode_name(new)).clicked() {
            self.timeline.start_mode.get_or_insert(mode);
            self.timeline.switch_mode(frame, new);
            self.selection = Some(Selection::Switch(frame));
          }
        }
      });
      ui.menu_button("Set here", |ui| self.settings_menu(ui, frame, &now.view));
      previous |= ui.button("⏮").on_hover_text("Previous key ([)").clicked();
      next |= ui.button("⏭").on_hover_text("Next key (])").clicked();
      if ui
        .checkbox(&mut self.drive, "Apply timeline")
        .on_hover_text("Off leaves the camera and settings to you")
        .changed()
      {
        self.applied = None;
      }
      if ui
        .button("Fit")
        .on_hover_text("Show the whole recording")
        .clicked()
      {
        self.view = None;
      }
      self.status(ui, pose, frame);
    });

    if capture && let Some(pose) = pose {
      self.timeline.capture(frame, mode, pose);
      self.selection = Some(Selection::Key(frame));
    }
    let keys = self.timeline.keys();
    if previous && let Some(k) = keys.iter().rev().find(|k| k.frame < frame) {
      *seek = Some(k.frame);
      self.selection = Some(Selection::Key(k.frame));
    }
    if next && let Some(k) = keys.iter().find(|k| k.frame > frame) {
      *seek = Some(k.frame);
      self.selection = Some(Selection::Key(k.frame));
    }
    if delete {
      self.delete_selected();
    }
  }

  fn status(&mut self, ui: &mut egui::Ui, pose: Option<Pose>, frame: u64) {
    let warn = ui.visuals().warn_fg_color;
    if self.path.is_none() {
      ui.colored_label(
        warn,
        "The timeline file couldn't be read, so changes won't be saved.",
      );
    } else if self.failed_revision.is_some() {
      ui.colored_label(warn, "Not saved.");
    }
    if let Some(blend) = &self.blend {
      ui.weak(format!(
        "Blending to {}: K keys the {} camera",
        mode_name(blend.to),
        mode_name(blend.from),
      ));
    }
    let planned = self.timeline.pose_at(frame);
    if self.drive
      && let (Some(now), Some(planned)) = (pose, planned)
      && !now.close_to(&planned)
    {
      ui.colored_label(warn, "Camera moved, not keyed");
      if ui.button("Revert").clicked() {
        self.applied = None;
      }
    }
  }

  fn settings_menu(&mut self, ui: &mut egui::Ui, frame: u64, current: &ViewSettings) {
    // What the timeline has on this frame, else what is on screen.
    let mut here = *current;
    for change in self.timeline.settings_at(frame) {
      change.apply(&mut here);
    }
    let mut chosen = None;
    for (group, name) in [
      (Group::Culling, "Culling"),
      (Group::Triggers, "Triggers"),
      (Group::Actors, "Actors"),
    ] {
      ui.menu_button(name, |ui| {
        if group == Group::Culling {
          for cull in CULL_TYPES {
            if ui.radio(here.culling == cull, cull_name(cull)).clicked() {
              chosen = Some(Change::Culling(cull));
            }
          }
          ui.separator();
        }
        for toggle in Toggle::ALL.into_iter().filter(|t| t.group() == group) {
          let mut on = toggle.get(&here);
          if ui.checkbox(&mut on, toggle.label()).changed() {
            chosen = Some(Change::Toggle(toggle, on));
          }
        }
      });
    }
    if let Some(change) = chosen {
      self
        .timeline
        .set_change(frame, change, change.read(current));
      self.selection = Some(Selection::Settings(frame));
    }
  }

  fn delete_selected(&mut self) {
    match self.selection {
      Some(Selection::Key(f)) => self.timeline.remove_key(f),
      Some(Selection::Switch(f)) => self.timeline.remove_switch(f),
      Some(Selection::Settings(f)) => self.timeline.remove_settings(f),
      Some(Selection::Start | Selection::StartSettings) | None => return,
    }
    self.selection = None;
  }

  fn tracks(&mut self, ui: &mut egui::Ui, frame: u64, last: u64, seek: &mut Option<u64>) {
    let size = vec2(ui.available_width(), RULER_HEIGHT + 3.0 * TRACK_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let lane = Rect::from_min_max(pos2(rect.left() + LABEL_WIDTH, rect.top()), rect.max);
    let modes_y = rect.top() + RULER_HEIGHT;
    let keys_y = modes_y + TRACK_HEIGHT;
    let settings_y = keys_y + TRACK_HEIGHT;

    let full = (last as f64).max(MIN_SPAN);
    let (mut start, mut span) = self.view.unwrap_or((0.0, full));
    let per_frame = |span: f64| f64::from(lane.width()) / span;

    if let Some(p) = response.hover_pos() {
      let scroll = ui.input(|i| i.smooth_scroll_delta());
      if scroll != egui::Vec2::ZERO {
        let under = start + f64::from(p.x - lane.left()) / per_frame(span);
        let zoomed = (span * f64::from(-scroll.y * 0.005).exp()).clamp(MIN_SPAN, full);
        start = under - (under - start) * zoomed / span - f64::from(scroll.x) / per_frame(span);
        span = zoomed;
        self.view = Some((start, span));
        ui.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
      }
    }
    if response.dragged_by(egui::PointerButton::Middle) {
      start -= f64::from(response.drag_delta().x) / per_frame(span);
      self.view = Some((start, span));
    }
    // Keep the playhead on screen as it moves, without fighting a manual pan.
    if frame != self.last_frame && ((frame as f64) < start || frame as f64 > start + span) {
      start = frame as f64 - span * 0.1;
      self.view = Some((start, span));
    }
    self.last_frame = frame;
    start = start.clamp(0.0, (full - span).max(0.0));
    if let Some(view) = &mut self.view {
      view.0 = start;
    }

    let x_of = |f: u64| lane.left() + ((f as f64 - start) * per_frame(span)) as f32;
    let frame_at = |x: f32| {
      let f = start + f64::from(x - lane.left()) / per_frame(span);
      (f.round().max(0.0) as u64).min(last)
    };

    let hit = |p: Pos2| -> Option<Selection> {
      let near = |f: u64| (x_of(f) - p.x).abs();
      let nearest = |frames: &mut dyn Iterator<Item = u64>| {
        frames
          .filter(|&f| near(f) <= GRAB)
          .min_by(|&a, &b| near(a).total_cmp(&near(b)))
      };
      if p.y >= settings_y {
        match nearest(&mut self.timeline.setting_keys().iter().map(|k| k.frame)) {
          Some(f) => Some(Selection::Settings(f)),
          None => (!self.timeline.start_settings().is_empty()).then_some(Selection::StartSettings),
        }
      } else if p.y >= keys_y {
        nearest(&mut self.timeline.keys().iter().map(|k| k.frame)).map(Selection::Key)
      } else if p.y >= modes_y {
        let switches = self.timeline.switches();
        if let Some(f) = nearest(&mut switches.iter().map(|s| s.frame)) {
          return Some(Selection::Switch(f));
        }
        match switches.iter().rev().find(|s| x_of(s.frame) <= p.x) {
          Some(s) => Some(Selection::Switch(s.frame)),
          None => self.timeline.start_mode.map(|_| Selection::Start),
        }
      } else {
        None
      }
    };

    let primary = egui::PointerButton::Primary;
    let pressed_at = ui.input(|i| i.pointer.press_origin());
    if response.drag_started_by(primary) {
      self.dragging = pressed_at.and_then(&hit);
      if self.dragging.is_some() {
        self.selection = self.dragging;
      }
    }
    if response.clicked()
      && let Some(p) = response.interact_pointer_pos()
    {
      self.selection = hit(p);
      match self.selection {
        Some(Selection::Key(f) | Selection::Settings(f)) => *seek = Some(f),
        _ => *seek = Some(frame_at(p.x)),
      }
    }
    if response.dragged_by(primary)
      && let Some(p) = response.interact_pointer_pos()
    {
      let to = frame_at(p.x);
      let moved = match self.dragging {
        Some(Selection::Key(from)) => self
          .timeline
          .move_key(from, to)
          .then_some(Selection::Key(to)),
        Some(Selection::Switch(from)) => self
          .timeline
          .move_switch(from, to)
          .then_some(Selection::Switch(to)),
        Some(Selection::Settings(from)) => self
          .timeline
          .move_settings(from, to)
          .then_some(Selection::Settings(to)),
        Some(Selection::Start | Selection::StartSettings) | None => {
          *seek = Some(to);
          None
        }
      };
      if moved.is_some() {
        self.dragging = moved;
        self.selection = moved;
      }
    }
    if response.drag_stopped() {
      self.dragging = None;
    }

    let visuals = ui.visuals().clone();
    let font = FontId::proportional(11.0);
    let painter = ui.painter_at(rect);
    for (y, label) in [
      (modes_y, "Mode"),
      (keys_y, "Camera"),
      (settings_y, "Settings"),
    ] {
      painter.text(
        pos2(rect.left(), y + TRACK_HEIGHT / 2.0),
        Align2::LEFT_CENTER,
        label,
        font.clone(),
        visuals.text_color(),
      );
    }
    let painter = ui.painter_at(lane);
    painter.rect_filled(lane, 0.0, visuals.extreme_bg_color);

    let step = [1, 2, 5]
      .iter()
      .flat_map(|m| (0..9).map(move |e| m * 10u64.pow(e)))
      .filter(|&s| s as f64 * per_frame(span) >= 60.0)
      .min()
      .unwrap_or(1);
    let mut tick = (start as u64).div_ceil(step) * step;
    while (tick as f64) <= start + span {
      let x = x_of(tick);
      painter.line_segment(
        [pos2(x, rect.top()), pos2(x, modes_y)],
        Stroke::new(1.0, visuals.weak_text_color()),
      );
      painter.text(
        pos2(x + 3.0, rect.top()),
        Align2::LEFT_TOP,
        tick,
        font.clone(),
        visuals.weak_text_color(),
      );
      tick += step;
    }

    if let Some(first) = self.timeline.start_mode {
      let switches = self.timeline.switches();
      let segments = std::iter::once((Selection::Start, 0, first)).chain(
        switches
          .iter()
          .map(|s| (Selection::Switch(s.frame), s.frame, s.mode)),
      );
      for (i, (id, from, mode)) in segments.enumerate() {
        let left = x_of(from);
        let right = switches.get(i).map_or(lane.right(), |s| x_of(s.frame));
        let bar = Rect::from_min_max(
          pos2(left, modes_y + 2.0),
          pos2(right, keys_y - 2.0).max(pos2(left, modes_y)),
        );
        painter.rect_filled(bar, 2.0, mode_color(mode));
        // A ramp in the next mode's colour over the frames blending into it.
        if let Some(next) = switches.get(i)
          && next.blend > 0
        {
          let begin = x_of(next.frame.saturating_sub(next.blend).max(from));
          painter.add(egui::Shape::convex_polygon(
            vec![
              pos2(begin, bar.bottom()),
              pos2(right, bar.top()),
              pos2(right, bar.bottom()),
            ],
            mode_color(next.mode),
            Stroke::NONE,
          ));
        }
        if self.selection == Some(id) {
          painter.line_segment(
            [bar.left_bottom(), bar.right_bottom()],
            Stroke::new(2.0, visuals.strong_text_color()),
          );
        }
        painter.line_segment(
          [bar.left_top(), bar.left_bottom()],
          Stroke::new(2.0, visuals.strong_text_color()),
        );
        painter.with_clip_rect(bar.intersect(lane)).text(
          pos2(left.max(lane.left()) + 6.0, bar.center().y),
          Align2::LEFT_CENTER,
          mode_name(mode),
          font.clone(),
          Color32::WHITE,
        );
      }
    } else {
      painter.text(
        pos2(lane.left() + 6.0, keys_y + TRACK_HEIGHT / 2.0),
        Align2::LEFT_CENTER,
        "Move the camera, then press K to key it on this frame. Scroll zooms.",
        font.clone(),
        visuals.weak_text_color(),
      );
    }

    let cy = keys_y + TRACK_HEIGHT / 2.0;
    let keys = self.timeline.keys();
    for (i, key) in keys.iter().enumerate() {
      let color = mode_color(match key.pose {
        Pose::Follow { .. } => CameraMode::FollowPlayer,
        Pose::Fly { .. } => CameraMode::Detached,
      })
      .gamma_multiply(1.8);
      let x = x_of(key.frame);
      // The line to the next key shows how the camera gets there.
      if let Some(next) = keys.get(i + 1)
        && self.timeline.is_live(key)
        && self.timeline.is_live(next)
        && self.timeline.mode_at(key.frame) == self.timeline.mode_at(next.frame)
      {
        let y = match key.ease {
          Ease::Hold => cy + 6.0,
          Ease::Smooth | Ease::Linear => cy,
        };
        painter.line_segment(
          [pos2(x, y), pos2(x_of(next.frame), y)],
          Stroke::new(1.5, color),
        );
      }
      let selected = self.selection == Some(Selection::Key(key.frame));
      let radius = if selected { 7.0 } else { 5.0 };
      let diamond = vec![
        pos2(x, cy - radius),
        pos2(x + radius, cy),
        pos2(x, cy + radius),
        pos2(x - radius, cy),
      ];
      let outline = if selected {
        Stroke::new(2.0, visuals.strong_text_color())
      } else {
        Stroke::new(1.0, color)
      };
      let fill = if self.timeline.is_live(key) {
        color
      } else {
        visuals.extreme_bg_color
      };
      painter.add(egui::Shape::convex_polygon(diamond, fill, outline));
    }

    let cy = settings_y + TRACK_HEIGHT / 2.0;
    for key in self.timeline.setting_keys() {
      let selected = self.selection == Some(Selection::Settings(key.frame));
      let radius = if selected { 6.0 } else { 4.0 };
      let square = Rect::from_center_size(pos2(x_of(key.frame), cy), vec2(radius, radius) * 2.0);
      painter.rect_filled(square, 1.0, SETTING_COLOR);
      let label = match key.changes.as_slice() {
        [only] => only.describe(),
        many => format!("{} changes", many.len()),
      };
      painter.text(
        pos2(square.right() + 4.0, cy),
        Align2::LEFT_CENTER,
        label,
        font.clone(),
        visuals.text_color(),
      );
    }

    let x = x_of(frame);
    painter.line_segment(
      [pos2(x, rect.top()), pos2(x, rect.bottom())],
      Stroke::new(1.5, PLAYHEAD),
    );
  }

  /// Editing for whatever is selected.
  fn inspector(&mut self, ui: &mut egui::Ui, now: &Now, last: u64, seek: &mut Option<u64>) {
    let mut delete = false;
    ui.horizontal_wrapped(|ui| match self.selection {
      Some(Selection::Key(at)) => {
        let Some(mut key) = self.timeline.key(at) else {
          self.selection = None;
          return;
        };
        let before = key;
        ui.label("Key at");
        let mut to = at;
        if ui.add(DragValue::new(&mut to).range(0..=last)).changed()
          && self.timeline.move_key(at, to)
        {
          self.selection = Some(Selection::Key(to));
          return;
        }
        ui.separator();
        for (ease, name, hover) in [
          (Ease::Smooth, "Smooth", "Curve through the keys"),
          (Ease::Linear, "Linear", "Straight to the next key"),
          (Ease::Hold, "Hold", "Stay here, then cut to the next key"),
        ] {
          ui.selectable_value(&mut key.ease, ease, name)
            .on_hover_text(hover);
        }
        ui.separator();
        pose_fields(ui, &mut key.pose);
        ui.separator();
        if ui
          .add_enabled(now.frame != at, egui::Button::new("Go"))
          .clicked()
        {
          *seek = Some(at);
        }
        let same_kind = now
          .pose
          .filter(|p| std::mem::discriminant(p) == std::mem::discriminant(&key.pose));
        if ui
          .add_enabled(same_kind.is_some(), egui::Button::new("Use current view"))
          .on_hover_text("Replace this key's pose with the camera as it is now")
          .clicked()
          && let Some(p) = same_kind
        {
          key.pose = p;
        }
        delete = ui.button("Delete").clicked();
        if key != before {
          self.timeline.set_key(key);
        }
        if !self.timeline.is_live(&key) {
          ui.colored_label(ui.visuals().warn_fg_color, "Unused: wrong mode here");
        }
      }
      Some(Selection::Switch(at)) => {
        let Some(mut switch) = self.timeline.switch(at) else {
          self.selection = None;
          return;
        };
        let before = switch;
        ui.label("Switch at");
        let mut to = at;
        if ui.add(DragValue::new(&mut to).range(0..=last)).changed()
          && self.timeline.move_switch(at, to)
        {
          self.selection = Some(Selection::Switch(to));
          return;
        }
        mode_picker(ui, &mut switch.mode);
        ui.separator();
        ui.label("Blend");
        ui.add(DragValue::new(&mut switch.blend).suffix(" frames"))
          .on_hover_text("Frames before the switch spent easing into it; 0 cuts");
        if ui.button("Go").clicked() {
          *seek = Some(at);
        }
        delete = ui.button("Delete").clicked();
        if switch != before {
          self.timeline.set_switch(switch);
        }
        if switch.blend > 0
          && switch.mode != CameraMode::GameCam
          && self.timeline.pose_at(at).is_none()
        {
          ui.weak("Key the new camera to have something to blend to");
        }
      }
      Some(Selection::Start) => {
        let Some(mut mode) = self.timeline.start_mode else {
          self.selection = None;
          return;
        };
        ui.label("Starting mode");
        if mode_picker(ui, &mut mode) {
          self.timeline.start_mode = Some(mode);
          self.timeline.revision += 1;
        }
      }
      Some(Selection::Settings(at)) => {
        let Some(key) = self.timeline.setting_key(at).cloned() else {
          self.selection = None;
          return;
        };
        ui.label("Settings at");
        let mut to = at;
        if ui.add(DragValue::new(&mut to).range(0..=last)).changed()
          && self.timeline.move_settings(at, to)
        {
          self.selection = Some(Selection::Settings(to));
          return;
        }
        for change in key.changes {
          ui.separator();
          if ui.button(change.describe()).clicked() {
            let next = change.next_value();
            self.timeline.set_change(at, next, next.read(&now.view));
          }
          if ui
            .small_button("×")
            .on_hover_text("Remove this change")
            .clicked()
          {
            self.timeline.remove_change(at, change);
          }
        }
        ui.separator();
        if ui.button("Go").clicked() {
          *seek = Some(at);
        }
        delete = ui.button("Delete").clicked();
      }
      Some(Selection::StartSettings) => {
        ui.label("Settings at the start");
        for change in self.timeline.start_settings().to_vec() {
          if ui.button(change.describe()).clicked() {
            self.timeline.set_start_setting(change.next_value());
          }
        }
      }
      None => {
        ui.weak("Select a key, mode or setting change to edit it.");
      }
    });
    if delete {
      self.delete_selected();
    }
  }
}

fn mode_picker(ui: &mut egui::Ui, mode: &mut CameraMode) -> bool {
  let mut changed = false;
  for option in MODES {
    changed |= ui
      .selectable_value(mode, option, mode_name(option))
      .changed();
  }
  changed
}

fn pose_fields(ui: &mut egui::Ui, pose: &mut Pose) {
  let angle = |ui: &mut egui::Ui, label: &str, radians: &mut f32| {
    let mut degrees = radians.to_degrees();
    ui.label(label);
    if ui
      .add(DragValue::new(&mut degrees).suffix("°").max_decimals(1))
      .changed()
    {
      *radians = degrees.to_radians();
    }
  };
  match pose {
    Pose::Follow {
      yaw,
      pitch,
      distance,
    } => {
      angle(ui, "Yaw", yaw);
      angle(ui, "Pitch", pitch);
      ui.label("Distance");
      ui.add(DragValue::new(distance).speed(0.1).range(1.0..=100.0));
    }
    Pose::Fly {
      position,
      yaw,
      pitch,
    } => {
      for (label, v) in [
        ("X", &mut position.x),
        ("Y", &mut position.y),
        ("Z", &mut position.z),
      ] {
        ui.label(label);
        ui.add(DragValue::new(v).speed(0.1).max_decimals(2));
      }
      angle(ui, "Yaw", yaw);
      angle(ui, "Pitch", pitch);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::super::types::{ActorRenderConfig, CullType, TriggerRenderConfig};
  use super::*;

  #[test]
  fn the_timeline_draws_with_every_kind_of_selection() {
    let mut state = TimelineState::default();
    let follow = Pose::Follow {
      yaw: 0.0,
      pitch: 0.0,
      distance: 10.0,
    };
    state.timeline.capture(0, CameraMode::FollowPlayer, follow);
    state.timeline.capture(50, CameraMode::FollowPlayer, follow);
    state.timeline.switch_mode(80, CameraMode::GameCam);
    let water = |on| Change::Toggle(Toggle::Water, on);
    state.timeline.set_change(20, water(false), water(true));
    let now = Now {
      frame: 10,
      mode: CameraMode::FollowPlayer,
      pose: Some(follow),
      view: ViewSettings {
        culling: CullType::Back,
        hide_in_front: true,
        triggers: TriggerRenderConfig::default(),
        actors: ActorRenderConfig::default(),
      },
    };
    let ctx = egui::Context::default();
    for selection in [
      Selection::Start,
      Selection::Switch(80),
      Selection::Key(50),
      Selection::StartSettings,
      Selection::Settings(20),
      Selection::Key(7),
    ] {
      state.selection = Some(selection);
      let mut output = ctx.run_ui(Default::default(), |ui| {
        let mut seek = None;
        state.toolbar(ui, &now, &mut seek);
        state.tracks(ui, 10, 100, &mut seek);
        state.inspector(ui, &now, 100, &mut seek);
      });
      output.textures_delta.clear();
    }
  }
}
