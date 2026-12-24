//! What the world view draws beyond the game's own geometry and entities: predictions, the
//! position trail, the shot path, the camera frustum and player ghosts.

use glam::{Mat4, Vec4};

use super::{CameraMode, IconOverlay, PLAYER_DIVERGENCE_FRAMES, WorldRenderer, camera, shot_path};
use crate::gl::shapes;
use crate::world::collision_failsafe::{RepositionOutcome, RepositionPrim};
use crate::world::ray_trace::{self, Ray, raycast_mesh};

/// How far (world units) the shot-path line extends when it hits nothing.
const SHOT_PATH_LENGTH: f32 = 60.0;

impl WorldRenderer {
  /// Labels the hovered triangle's corners and places the trail's icons.
  pub(super) fn queue_screen_overlays(&mut self) {
    if let Some(verts) = self.hovered_tri.as_ref().map(|h| h.verts) {
      for (i, v) in verts.iter().enumerate() {
        if let Some(s) = self.screenspace_pos(*v) {
          self.add_text_overlay(s, format!("p{i}"));
        }
      }
    }
    if self.settings.position_trail_enabled && self.settings.position_trail_icons {
      for (pos, icon) in self.position_trail.transitions() {
        if let Some(screen_pos) = self.screenspace_pos(pos) {
          self.icon_overlays.push(IconOverlay { screen_pos, icon });
        }
      }
    }
  }

  /// The line overlays, drawn before the entities.
  pub(super) fn draw_line_overlays(&mut self) {
    self.draw_camera_frustum();
    self.draw_morphball_failsafe();
    self.draw_reposition_attempts();
    self.draw_position_trail();
    self.draw_shot_path();
  }

  /// The player and everywhere else it was, or might end up.
  pub(super) fn draw_player_ghosts(&mut self) {
    // The "safe" pose (`lastNonCollidingState`) is the primary player ghost;
    // the raw `transform` reads is only drawn alongside it once it's been
    // meaningfully different for a few frames
    let safe = self.last_non_colliding;
    self.draw_player(&safe, Vec4::ONE);
    if self.player_diverged_frames >= PLAYER_DIVERGENCE_FRAMES {
      let live = self.player;
      // orange: the live transform has diverged from the safe one
      self.draw_player(&live, Vec4::new(1.0, 0.5, 0.0, 0.6));
    }
    let ghosts = self.player_ghosts;
    for ghost in ghosts {
      if ghost.enabled {
        // teal
        self.draw_player(&ghost, Vec4::new(0.0, 1.0, 1.0, 0.5));
      }
    }
    self.draw_reposition_ghost();
    self.draw_morph_reposition();
  }

  /// In GameCam mode the view *is* the game camera, so the frustum lines sit exactly on
  /// the screen edge and flicker in and out. Skip them in that mode.
  fn draw_camera_frustum(&mut self) {
    if self.settings.camera_mode != CameraMode::GameCam {
      self.render_buff.set_transform(Mat4::IDENTITY);
      self
        .render_buff
        .add_lines(&shapes::generate_camera_line_segments(
          self.game_cam.perspective,
          camera::game_cam_view(self.game_cam.transform).inverse(),
          self.settings.cam_line_length,
        ));
    }
  }

  /// Morph-ball failsafe pull-back spline: red when unmorphing here would trip
  /// the failsafe (cinematic skipped), green when clear.
  fn draw_morphball_failsafe(&mut self) {
    if let Some(fs) = &self.morphball_failsafe {
      let color = if fs.would_trigger {
        [1.0, 0.25, 0.1, 1.0]
      } else {
        [0.2, 1.0, 0.35, 1.0]
      };
      let line = fs.spline_polyline(30);
      self.render_buff.set_transform(Mat4::IDENTITY);
      self.render_buff.set_color(color);
      for seg in line.windows(2) {
        self.render_buff.add_line(seg[0], seg[1]);
      }
      self.render_buff.set_color([1.0, 1.0, 1.0, 1.0]);
    }
  }

  /// Collision-reposition failsafe: every candidate offset the game's
  /// `FindNonIntersectingVector` would try, fanning out from the primitive
  /// centre. Green = the one it picks; red = path to it is blocked; yellow =
  /// path clear but the primitive is still stuck there; grey = outside the area.
  fn draw_reposition_attempts(&mut self) {
    if let Some(rf) = &self.reposition_failsafe {
      self.render_buff.set_transform(Mat4::IDENTITY);
      for a in &rf.attempts {
        let color = if a.selected {
          [0.15, 1.0, 0.25, 1.0]
        } else if !a.in_area {
          [0.4, 0.4, 0.4, 0.5]
        } else if !a.ray_clear {
          [1.0, 0.3, 0.2, 0.7]
        } else if !a.prim_clear {
          [1.0, 0.85, 0.2, 0.8]
        } else {
          [0.15, 1.0, 0.25, 1.0]
        };
        self.render_buff.set_color(color);
        self.render_buff.add_line(rf.center, a.end_point);
      }
      self.render_buff.set_color([1.0, 1.0, 1.0, 1.0]);
    }
  }

  fn draw_position_trail(&mut self) {
    if self.settings.position_trail_enabled {
      self.render_buff.set_transform(Mat4::IDENTITY);
      for (a, b, color) in self
        .position_trail
        .segments(self.settings.position_trail_color)
      {
        self.render_buff.set_color(color);
        self.render_buff.add_line(a, b);
      }
      self.render_buff.set_color([1.0, 1.0, 1.0, 1.0]);
    }
  }

  fn draw_shot_path(&mut self) {
    if let Some(shot) = self.shot_ray {
      // The collision meshes stand in for what the projectile would hit; it
      // doesn't model actors or the projectile-passthrough material.
      let ray = Ray {
        origin: shot.origin,
        dir: shot.dir,
      };
      let mut end_t = SHOT_PATH_LENGTH;
      for mesh in self.mesh_by_mrea.values() {
        if let Some(hit) = raycast_mesh(
          mesh,
          ray,
          end_t,
          &ray_trace::pass_everything,
          ray_trace::TriCull::None,
        ) {
          end_t = end_t.min(hit.t);
        }
      }
      let color = match shot.source {
        shot_path::AimSource::Assist => [0.2, 1.0, 0.3, 1.0],
        shot_path::AimSource::GunAnimation => [1.0, 0.25, 0.2, 1.0],
        shot_path::AimSource::PointBlank => [1.0, 0.85, 0.2, 1.0],
      };
      self.render_buff.set_transform(Mat4::IDENTITY);
      self.render_buff.set_color(color);
      self
        .render_buff
        .add_line(shot.origin, shot.origin + shot.dir * end_t);
      self.render_buff.set_color([1.0, 1.0, 1.0, 1.0]);
    }
  }

  /// Where the reposition failsafe would drop the player, once it actually has
  /// something to escape from.
  fn draw_reposition_ghost(&mut self) {
    if let Some(rf) = &self.reposition_failsafe
      && rf.is_stuck
      && let Some(pos) = rf.resulting_pos
    {
      let mut ghost = self.player;
      ghost.position = pos;
      self.draw_player(&ghost, Vec4::new(0.15, 1.0, 0.3, 0.5));
    }
  }

  /// "If you morphed right here": draw the morph-ball collision sphere where
  /// `CGameCollision::CollisionFailsafe` would leave it. Purple = a clean
  /// reposition; orange = the game only gets there by leaking its ray test
  /// through a wall seam, so this warps you out of bounds.
  fn draw_morph_reposition(&mut self) {
    if let Some(rf) = &self.reposition_failsafe_morph
      && let RepositionPrim::Sphere { radius, .. } = rf.prim
      && let Some(dest) = rf.destination_center()
      && matches!(
        rf.outcome(),
        RepositionOutcome::Nudged | RepositionOutcome::SeamWarp
      )
    {
      let (line_color, fill) = match rf.outcome() {
        RepositionOutcome::SeamWarp => ([1.0, 0.55, 0.1, 1.0], Vec4::new(1.0, 0.55, 0.1, 0.35)),
        _ => ([0.7, 0.3, 1.0, 1.0], Vec4::new(0.7, 0.3, 1.0, 0.35)),
      };
      self.translucent_render_buff.set_transform(Mat4::IDENTITY);
      self
        .translucent_render_buff
        .add_tris(&shapes::generate_sphere(dest, radius, fill));
      self.render_buff.set_transform(Mat4::IDENTITY);
      self.render_buff.set_color(line_color);
      self.render_buff.add_line(rf.center, dest);
      self.render_buff.set_color([1.0, 1.0, 1.0, 1.0]);
    }
  }
}
