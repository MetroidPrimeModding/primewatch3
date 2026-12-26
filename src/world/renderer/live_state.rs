//! The per-frame reads of the player and the game's camera. Each keeps its last good value when a
//! read fails, which is routine mid-load.

use super::{PLAYER_DIVERGENCE_EPSILON, WorldRenderer, camera, shot_path, trail};
use crate::ctx::Ctx;
use crate::mem::game_object_utils::get_object_by_entity_id;
use crate::mem::globals::{get_game_state, get_state_manager};
use crate::mem::math_utils::{read_as_quat, read_transform_member, read_vec3_member};
use crate::structs::prime_structs::GameInstance;

impl WorldRenderer {
  pub fn read_live_state(&mut self, ctx: &Ctx) {
    let sm = get_state_manager(ctx);
    let sm = sm.as_ref();
    self.read_player(ctx, sm);
    if let Some(igt) = get_game_state(ctx)
      .and_then(|gs| gs.get_member(ctx, "playtime"))
      .and_then(|m| m.read_f64(ctx))
    {
      self.igt = Some(igt);
    }
    self.record_position_trail();
    self.read_game_camera(ctx, sm);
    self.read_shot_ray(ctx, sm);
  }

  fn read_player(&mut self, ctx: &Ctx, sm: Option<&GameInstance>) {
    if let Some(player) = sm.and_then(|sm| sm.get_member(ctx, "player")) {
      if let Some(tf) = read_transform_member(ctx, &player, "transform") {
        self.player.position = tf.w_axis.truncate();
      }
      if let Some(v) = read_vec3_member(ctx, &player, "velocity") {
        self.player.velocity = v;
      }
      self.player_movement_state = player
        .get_member(ctx, "movementState")
        .and_then(|m| m.read_u32(ctx))
        .and_then(trail::MovementState::from_raw);
      if let Some(lncs) = player.get_member(ctx, "lastNonCollidingState") {
        if let Some(v) = read_vec3_member(ctx, &lncs, "translation") {
          self.last_known_non_colliding_pos = v;
          self.last_non_colliding.position = v;
        }
        if let Some(q) = lncs
          .get_member(ctx, "orientation")
          .and_then(|m| read_as_quat(ctx, &m))
        {
          self.last_non_colliding.orientation = q;
        }
        let mass = player
          .get_member(ctx, "mass")
          .and_then(|m| m.read_f32(ctx))
          .filter(|m| *m > 0.0);
        if let Some(momentum) = read_vec3_member(ctx, &lncs, "momentum")
          && let Some(mass) = mass
        {
          self.last_non_colliding.velocity = momentum / mass;
        }
      }
      if let Some(v) = read_vec3_member(ctx, &player, "lookDir") {
        self.player_look_vec = v;
      }
      if let Some(q) = player
        .get_member(ctx, "orientation")
        .and_then(|m| read_as_quat(ctx, &m))
      {
        self.player.orientation = q;
      }
      if let Some(morph) = player
        .get_member(ctx, "morphState")
        .and_then(|m| m.read_u32(ctx))
      {
        self.player.is_morphed = morph == 1; // EPlayerMorphBallState::Morphed
      }
      self.last_non_colliding.is_morphed = self.player.is_morphed;
    }

    // A one-frame difference is far more likely to be a memory read caught
    // mid-frame than a real divergence, so gate the live ghost's visibility
    // on the difference persisting for a few frames.
    if self
      .player
      .position
      .distance(self.last_non_colliding.position)
      > PLAYER_DIVERGENCE_EPSILON
    {
      self.player_diverged_frames = self.player_diverged_frames.saturating_add(1);
    } else {
      self.player_diverged_frames = 0;
    }
  }

  fn record_position_trail(&mut self) {
    if self.settings.position_trail_enabled {
      if let (Some(igt), Some(state)) = (self.igt, self.player_movement_state) {
        let position = self.player.position;
        if self.scrubbing {
          self.position_trail.record_scrubbing(igt, position, state);
        } else {
          self.position_trail.record(igt, position, state);
        }
      }
    } else {
      self.position_trail.clear();
    }
  }

  fn read_game_camera(&mut self, ctx: &Ctx, sm: Option<&GameInstance>) {
    if let Some(cam_mgr) = sm.and_then(|sm| sm.get_member(ctx, "cameraManager"))
      && let Some(cam_id) = cam_mgr
        .get_member(ctx, "curCameraId")
        .and_then(|m| m.read_u16(ctx))
      && let Some(mut camera) = get_object_by_entity_id(ctx, cam_id)
    {
      camera.type_name = "CGameCamera".into();
      if let Some(m) = read_transform_member(ctx, &camera, "transform") {
        self.game_cam.transform = m;
      }
      if let Some(v) = camera
        .get_member(ctx, "currentFoV")
        .and_then(|m| m.read_f32(ctx))
      {
        self.game_cam.fov = v;
      }
      if let Some(v) = camera
        .get_member(ctx, "znear")
        .and_then(|m| m.read_f32(ctx))
      {
        self.game_cam.znear = v;
      }
      if let Some(v) = camera.get_member(ctx, "zfar").and_then(|m| m.read_f32(ctx)) {
        self.game_cam.zfar = v;
      }
      if let Some(v) = camera
        .get_member(ctx, "aspect")
        .and_then(|m| m.read_f32(ctx))
      {
        self.game_cam.aspect = v;
      }
      // `perspectiveMatrix` (CGameCamera::xec_perspectiveMatrix) is a lazily
      // refreshed cache, so the live field can sit at its constructor default
      // (identity) indefinitely.
      self.game_cam.perspective = camera::perspective(
        self.game_cam.fov.to_radians(),
        self.game_cam.aspect,
        self.game_cam.znear,
        self.game_cam.zfar,
      );
    }
  }

  /// Must follow [`Self::read_game_camera`], which it aims with.
  fn read_shot_ray(&mut self, ctx: &Ctx, sm: Option<&GameInstance>) {
    self.shot_ray = None;
    if self.settings.shot_path_enabled
      && shot_path::supported(ctx.version)
      && !self.player.is_morphed
      && let Some(sm) = sm
    {
      let inputs = (|| {
        let gun = sm
          .get_member(ctx, "player")?
          .get_member(ctx, "gun")
          .filter(|g| g.address != 0)?;
        let xf = |name: &str| read_transform_member(ctx, &gun, name);
        Some(shot_path::ShotInputs {
          gun_world: xf("gunWorldXf")?,
          beam_local: xf("beamLocalXf")?,
          elbow_world: xf("elbowWorldXf")?,
          assist_aim: xf("assistAimXf")?,
          point_blank: gun
            .get_member(ctx, "pointBlankWorldSurface")?
            .read_bool(ctx)?,
          strike_cool_timer: gun.get_member(ctx, "gunStrikeCoolTimer")?.read_f32(ctx)?,
          camera: self.game_cam.transform,
          shake_offset: read_vec3_member(
            ctx,
            &sm.get_member(ctx, "cameraManager")?,
            "shakeOffset",
          )?,
        })
      })();
      self.shot_ray = inputs.as_ref().and_then(shot_path::fire_ray);
    }
  }
}
