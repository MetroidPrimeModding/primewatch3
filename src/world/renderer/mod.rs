//! `WorldRenderer` — the live 3D world view.
//!
//! Renders to an offscreen target (`render` hands back a colour `TextureView`
//! for egui to composite), driven by the game's memory — the three camera modes,
//! the `mesh_by_mrea` collision-mesh cache + GPU upload, and the area-AABB /
//! camera-frustum line overlays.
//!
//! Deviations from the C++ are called out at each site; the load-bearing ones:
//! - Camera reads keep the last good value on a `None` (mid-load) rather than
//!   zeroing — a zeroed transform would snap the camera to the origin every load.
//! - `fov` is passed to `perspective` unconverted, exactly as the C++ passes it
//!   to `glm::perspective` (see [`camera::compute_camera`]).
//! - `glm::decompose` -> `cam_eye = cam_view.inverse().w_axis` (only `cam_eye`
//!   is consumed).
//!
//! Split across submodules: [`types`] (plain data/config), [`camera`] (pure
//! camera math), [`entities`] (`renderEntities` + the per-class `draw*`
//! functions), [`gpu`] (offscreen targets, the collision-mesh cache, the render
//! pass), and [`ui`] (the egui status windows / menu bar / camera controls).

mod camera;
mod entities;
mod gpu;
mod shadow;
mod shot_path;
pub mod trail;
mod ui;

use std::collections::{BTreeMap, HashMap, HashSet};

use glam::{Mat4, Vec2, Vec3, Vec4};

use crate::ctx::Ctx;
use crate::gl::mesh::DynamicMesh;
use crate::gl::shader::WorldPipelines;
use crate::gl::{WORLD_COLOR_FORMAT, WORLD_DEPTH_FORMAT, shapes};
use crate::mem::game_object_utils::{TUniqueID, get_object_by_entity_id};
use crate::mem::globals::{get_game_state, get_state_manager};
use crate::mem::math_utils::{read_as_quat, read_as_transform, read_as_vec3};
use crate::mem::resource_names::{ResourceNameDisplay, ResourceNames};
use crate::structs::prime_structs::GameInstance;
use crate::world::ball_camera_failsafe::{FailsafePrediction, predict_failsafe_from_live};
use crate::world::bvh::Aabb;
use crate::world::collision_failsafe::{
  RepositionOutcome, RepositionPrediction, RepositionPrim, RepositionPrimSource,
  predict_reposition_from_live,
};
use crate::world::collision_mesh::CollisionMesh;
use crate::world::ray_trace::{self, Ray, raycast_mesh};

pub use camera::quat_from_euler;
pub use types::{
  ActorRenderConfig, CameraMode, CullType, GameCamera, HoveredTri, IconOverlay,
  OrbitPlayerCameraOrigin, PlayerClipConfig, PlayerGhost, ShadowConfig, TextOverlay,
  TrailColorMode, TriggerRenderConfig, VelocityDisplay, WorldInput, WorldSettings,
};
pub(crate) use ui::camera_hints_toggle;

mod camera_hints;
mod hints_ui;
mod predictive;
mod types;

fn read_vec3_member(ctx: &Ctx, parent: &GameInstance, name: &str) -> Option<Vec3> {
  read_as_vec3(ctx, &parent.get_member(ctx, name)?)
}

/// Positions within this distance (world units) are treated as "the same"
/// when checking whether the live `player` pose and the `lastNonCollidingState`
/// pose have diverged — independent reads carry their own float error.
/// How far (world units) the shot-path line extends when it hits nothing.
const SHOT_PATH_LENGTH: f32 = 60.0;

const PLAYER_DIVERGENCE_EPSILON: f32 = 0.05;

/// Consecutive frames the live and safe positions must differ before the live
/// ghost is drawn alongside the safe one. A single-frame difference is far
/// more likely to be a memory read caught mid-frame than a real divergence
/// (e.g. the player embedded in geometry).
const PLAYER_DIVERGENCE_FRAMES: u32 = 3;

/// A live entity's reference to a shared [`WorldRenderer::obb_mesh_cache`]
/// entry — the `CCollidableOBBTreeGroupContainer` address doubles as the
/// lookup key into that cache. `transform` is refreshed from the owner's live
/// `CActor::transform` every frame.
///
/// The container address alone is **not** a safe instance identity: it's the
/// address of immutable static `dcln` data, and multiple owner entities can
/// resolve to the very same container (e.g. two placements of the same
/// `CPuddleToadGamma`/`CScriptPlatform` resource). Instances are keyed by
/// `(owner address, member name)` instead so each owner keeps its own pose
/// while still sharing the underlying mesh.
struct ObbHullInstance {
  container: u32,
  transform: Mat4,
}

/// The GPU counterpart of [`ObbHullInstance`]: the whole group baked to world
/// space under `baked_transform`, in one buffer. Re-uploaded only when the
/// owner moves, so a static platform uploads once. Keyed the same way as
/// `obb_instances` — one buffer per owner instance, since instances sharing a
/// container can still sit at different poses.
struct ObbGpuHull {
  mesh: DynamicMesh,
  baked_transform: Mat4,
}

pub struct WorldRenderer {
  // --- camera params ---
  pub aspect: f32,
  pub fov: f32,
  pub z_near: f32,
  pub z_far: f32,
  pub yaw: f32,
  pub pitch: f32,
  pub distance: f32,
  pub up: Vec3,
  pub manual_camera_pos: Vec3,
  /// Scene light azimuth (radians, rotation around Z). See
  /// [`shadow::dir_from_azimuth_elevation`].
  pub light_azimuth: f32,
  /// Scene light elevation (radians from the horizon; `FRAC_PI_2` = straight
  /// up). See [`shadow::dir_from_azimuth_elevation`].
  pub light_elevation: f32,
  pub cam_line_length: f32,
  pub culling: CullType,
  pub camera_mode: CameraMode,
  /// `camera_mode` as of the end of the last [`WorldRenderer::update`] call.
  /// Compared against `camera_mode` at the top of the next `update` to detect
  /// a menu-driven mode switch and preserve the camera's eye position across
  /// it -- see [`camera::preserve_eye_on_mode_switch`].
  prev_camera_mode: CameraMode,
  predictive_cam: predictive::PredictiveCamera,
  pub camera_hints: camera_hints::CameraHints,
  pub show_camera_hints: bool,
  /// Last good `CGameState::mPlayTime` read; keys camera hints.
  pub igt: Option<f64>,
  last_update_time: Option<std::time::Instant>,
  pub orbit_player_camera_origin: OrbitPlayerCameraOrigin,
  pub trigger_render_config: TriggerRenderConfig,
  pub actor_render_config: ActorRenderConfig,
  pub player_clip_config: PlayerClipConfig,
  pub shadow_config: ShadowConfig,
  /// The detached-camera move-speed multiplier, driven by the "Speed" slider in
  /// the Camera menu.
  pub manual_camera_speed: f32,
  /// This is really app-shell state; it is parked on `WorldRenderer`
  /// for now so the menu bar and the Camera Controls window can share it
  /// without new app plumbing.
  pub show_exact_camera_controls: bool,

  // --- cached per-frame camera state ---
  pub cam_projection: Mat4,
  pub cam_view: Mat4,
  pub cam_eye: Vec3,
  /// Pixel-space viewport `[x, y, width, height]` for [`camera::project`].
  /// Aet in [`WorldRenderer::resize`] and again each [`WorldRenderer::update`].
  pub cam_viewport: [f32; 4],
  pub game_cam: GameCamera,

  /// Screen-space labels accumulated this frame (HP / item / fuse counts).
  /// Cleared at the top of every [`WorldRenderer::update`].
  pub text_overlays: Vec<TextOverlay>,
  /// Movement-transition markers along the position trail, rebuilt each frame.
  pub icon_overlays: Vec<IconOverlay>,
  player_movement_state: Option<trail::MovementState>,

  /// The collision triangle the mouse is over this frame, from the un-projected
  /// pointer ray (`WorldInput::hover_pos`). Recomputed at the end of every
  /// [`WorldRenderer::update`]; drawn as a highlight overlay by [`gpu`].
  pub hovered_tri: Option<HoveredTri>,
  /// Whether the mouse-hover collision-triangle pick runs. Off by default — the
  /// brute-force per-frame ray cast scans every loaded area's master triangle
  /// list. Toggled from the Tools menu.
  pub tri_picker_enabled: bool,
  /// How the loading monitor shows resource paths. Set from the Tools menu.
  pub resource_name_display: ResourceNameDisplay,

  /// The morph-ball unmorph failsafe prediction, recomputed each
  /// [`WorldRenderer::update`] (`None` until a collision mesh + `CBallCamera`
  /// exist). Drawn as a spline overlay by [`WorldRenderer::update`] and shown as
  /// text by the WorldStatus window.
  pub morphball_failsafe: Option<FailsafePrediction>,

  /// Whether the collision-reposition failsafe prediction runs. Off by default —
  /// it sweeps up to 416 AABox/sphere-vs-world overlap queries per frame.
  /// Toggled from the Tools menu.
  pub reposition_failsafe_enabled: bool,
  /// `CGameCollision::FindNonIntersectingVector` predicted against the live
  /// static world — the candidate offsets it tries and the one it would pick.
  /// `Some` only while `reposition_failsafe_enabled` and a collision mesh exists.
  pub reposition_failsafe: Option<RepositionPrediction>,
  /// Same sweep, forced against the morph-ball sphere — "if you morphed right
  /// here, would the ball be clipped and get repositioned?". `Some` only while
  /// `reposition_failsafe_enabled`, a collision mesh exists, and the player is
  /// currently unmorphed (morphed → identical to `reposition_failsafe`).
  pub reposition_failsafe_morph: Option<RepositionPrediction>,

  // --- cached per-frame player state ---
  /// The live player, read from `g_stateManager["player"]` each frame. Its
  /// `position` / `orientation` / `velocity` / `is_morphed` feed `draw_player`
  /// and the camera; a `None` on any sub-read keeps the last good value.
  pub player: PlayerGhost,
  /// Saved player ghosts  (using hotkeys)
  pub player_ghosts: [PlayerGhost; 5],
  pub last_known_non_colliding_pos: Vec3,
  /// Full pose (position/orientation/velocity/morph) derived from
  /// `player.lastNonCollidingState` — drawn every frame as the primary player
  /// ghost, since it's expected to be more stable than the raw `transform`
  /// read. `self.player` is still tracked every frame alongside it; see
  /// `player_diverged_frames`.
  pub last_non_colliding: PlayerGhost,
  /// Consecutive frames `player.position` and `last_non_colliding.position`
  /// have differed by more than [`PLAYER_DIVERGENCE_EPSILON`]. Once this
  /// reaches [`PLAYER_DIVERGENCE_FRAMES`] the live `player` ghost is drawn
  /// alongside the safe one.
  player_diverged_frames: u32,
  pub player_look_vec: Vec3,
  /// Whether the recent-position trail is recorded and drawn. Toggled from the
  /// Tools menu.
  pub position_trail_enabled: bool,
  /// Movement-state change markers on the trail.
  pub position_trail_icons: bool,
  pub position_trail_color: TrailColorMode,
  position_trail: trail::PositionTrail,
  scrubbing: bool,
  /// Whether the predicted beam-shot line is drawn. Toggled from the Tools menu.
  pub shot_path_enabled: bool,
  shot_ray: Option<shot_path::ShotRay>,
  pub velocity_display: VelocityDisplay,

  // --- GPU state ---
  size: (u32, u32),
  color: wgpu::TextureView,
  depth: wgpu::TextureView,
  pipelines: WorldPipelines,
  render_buff: crate::gl::immediate::ImmediateModeBuffer,
  translucent_render_buff: crate::gl::immediate::ImmediateModeBuffer,
  /// Player / ghost model tris — kept separate so they can be drawn with the
  /// `bind_group_noclip` uniforms (the near-player bayer cutout must not eat the
  /// player model itself).
  player_render_buff: crate::gl::immediate::ImmediateModeBuffer,
  player_translucent_render_buff: crate::gl::immediate::ImmediateModeBuffer,
  opaque_tris: DynamicMesh,
  opaque_lines: DynamicMesh,
  translucent_tris: DynamicMesh,
  translucent_lines: DynamicMesh,
  player_tris: DynamicMesh,
  player_translucent_tris: DynamicMesh,
  mesh_by_mrea: HashMap<u32, CollisionMesh>,
  gpu_mesh_by_mrea: HashMap<u32, DynamicMesh>,

  /// Model-space OBB collision hull geometry, keyed by
  /// `CCollidableOBBTreeGroupContainer` address. Immutable static `dcln` data,
  /// built once and safely shared by every owner instance that resolves to the
  /// same container — see [`ObbHullInstance`] for why the container address
  /// can't also key the per-instance pose. Evicted once no live instance
  /// references it (in [`Self::render_entities`]).
  obb_mesh_cache: HashMap<u32, Vec<CollisionMesh>>,
  /// Per-owner OBB hull poses, keyed by `(owner address, member name)` (see
  /// [`ObbHullInstance`]). Populated lazily during [`Self::render_entities`];
  /// an entry is evicted once its owner isn't touched during a full pass
  /// (tracked in `obb_hulls_seen`).
  obb_instances: HashMap<(u32, &'static str), ObbHullInstance>,
  /// World-space GPU buffers for `obb_instances`, synced in [`Self::render`].
  obb_gpu_hull_cache: HashMap<(u32, &'static str), ObbGpuHull>,
  /// Instance keys touched in the current `render_entities` pass — the live
  /// set for evicting `obb_instances` (and transitively `obb_mesh_cache`).
  obb_hulls_seen: HashSet<(u32, &'static str)>,
  resource_names: ResourceNames,
}

impl WorldRenderer {
  pub fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
    let size = gpu::clamp_size(size);
    let (color, depth) = gpu::create_targets(device, size);
    let pipelines = WorldPipelines::new(device, WORLD_COLOR_FORMAT, WORLD_DEPTH_FORMAT);
    let settings = WorldSettings::default();
    Self {
      aspect: 0.0,
      fov: 45.0f32.to_radians(),
      z_near: 0.1,
      z_far: 10000.0,
      yaw: 0.0,
      pitch: 0.3,
      distance: 10.0,
      up: Vec3::new(0.0, 0.0, 1.0),
      manual_camera_pos: Vec3::ZERO,
      light_azimuth: settings.light_azimuth,
      light_elevation: settings.light_elevation,
      cam_line_length: settings.cam_line_length,
      culling: settings.culling,
      camera_mode: settings.camera_mode,
      prev_camera_mode: settings.camera_mode,
      predictive_cam: predictive::PredictiveCamera::default(),
      camera_hints: camera_hints::CameraHints::default(),
      show_camera_hints: settings.show_camera_hints,
      igt: None,
      last_update_time: None,
      orbit_player_camera_origin: settings.orbit_player_camera_origin,
      trigger_render_config: settings.triggers,
      actor_render_config: settings.actors,
      player_clip_config: settings.player_clip,
      shadow_config: settings.shadow,
      manual_camera_speed: settings.manual_camera_speed,
      show_exact_camera_controls: settings.show_exact_camera_controls,
      cam_projection: Mat4::IDENTITY,
      cam_view: Mat4::IDENTITY,
      cam_eye: Vec3::ZERO,
      cam_viewport: [0.0, 0.0, size.0 as f32, size.1 as f32],
      game_cam: GameCamera::default(),
      text_overlays: Vec::new(),
      icon_overlays: Vec::new(),
      player_movement_state: None,
      hovered_tri: None,
      tri_picker_enabled: settings.tri_picker_enabled,
      resource_name_display: settings.resource_name_display,
      morphball_failsafe: None,
      reposition_failsafe_enabled: settings.reposition_failsafe_enabled,
      reposition_failsafe: None,
      reposition_failsafe_morph: None,
      player: PlayerGhost::default(),
      player_ghosts: [PlayerGhost::default(); 5],
      last_known_non_colliding_pos: Vec3::ZERO,
      last_non_colliding: PlayerGhost::default(),
      player_diverged_frames: 0,
      player_look_vec: Vec3::ZERO,
      position_trail_enabled: settings.position_trail_enabled,
      position_trail_icons: settings.position_trail_icons,
      position_trail_color: settings.position_trail_color,
      position_trail: trail::PositionTrail::default(),
      scrubbing: false,
      shot_path_enabled: settings.shot_path_enabled,
      shot_ray: None,
      velocity_display: settings.velocity_display,
      size,
      color,
      depth,
      pipelines,
      // mirrors `WorldRenderer::init`.
      render_buff: crate::gl::immediate::ImmediateModeBuffer::new(),
      translucent_render_buff: crate::gl::immediate::ImmediateModeBuffer::new(),
      player_render_buff: crate::gl::immediate::ImmediateModeBuffer::new(),
      player_translucent_render_buff: crate::gl::immediate::ImmediateModeBuffer::new(),
      opaque_tris: DynamicMesh::new(device, "world-opaque-tris"),
      opaque_lines: DynamicMesh::new(device, "world-opaque-lines"),
      translucent_tris: DynamicMesh::new(device, "world-translucent-tris"),
      translucent_lines: DynamicMesh::new(device, "world-translucent-lines"),
      player_tris: DynamicMesh::new(device, "world-player-tris"),
      player_translucent_tris: DynamicMesh::new(device, "world-player-translucent-tris"),
      mesh_by_mrea: HashMap::new(),
      gpu_mesh_by_mrea: HashMap::new(),
      obb_mesh_cache: HashMap::new(),
      obb_instances: HashMap::new(),
      obb_gpu_hull_cache: HashMap::new(),
      obb_hulls_seen: HashSet::new(),
      resource_names: ResourceNames::load_or_empty(),
    }
  }

  pub fn settings(&self) -> WorldSettings {
    WorldSettings {
      culling: self.culling,
      player_clip: self.player_clip_config,
      light_azimuth: self.light_azimuth,
      light_elevation: self.light_elevation,
      shadow: self.shadow_config,
      camera_mode: self.camera_mode,
      orbit_player_camera_origin: self.orbit_player_camera_origin,
      manual_camera_speed: self.manual_camera_speed,
      show_exact_camera_controls: self.show_exact_camera_controls,
      show_camera_hints: self.show_camera_hints,
      cam_line_length: self.cam_line_length,
      triggers: self.trigger_render_config,
      actors: self.actor_render_config,
      tri_picker_enabled: self.tri_picker_enabled,
      reposition_failsafe_enabled: self.reposition_failsafe_enabled,
      position_trail_enabled: self.position_trail_enabled,
      position_trail_icons: self.position_trail_icons,
      position_trail_color: self.position_trail_color,
      shot_path_enabled: self.shot_path_enabled,
      velocity_display: self.velocity_display,
      resource_name_display: self.resource_name_display,
    }
  }

  pub fn apply_settings(&mut self, s: &WorldSettings) {
    self.culling = s.culling;
    self.player_clip_config = s.player_clip;
    self.light_azimuth = s.light_azimuth;
    self.light_elevation = s.light_elevation;
    self.shadow_config = s.shadow;
    self.camera_mode = s.camera_mode;
    // Not a menu-driven switch: don't let `update` treat it as one.
    self.prev_camera_mode = s.camera_mode;
    self.orbit_player_camera_origin = s.orbit_player_camera_origin;
    self.manual_camera_speed = s.manual_camera_speed;
    self.show_exact_camera_controls = s.show_exact_camera_controls;
    self.show_camera_hints = s.show_camera_hints;
    self.cam_line_length = s.cam_line_length;
    self.trigger_render_config = s.triggers;
    self.actor_render_config = s.actors;
    self.tri_picker_enabled = s.tri_picker_enabled;
    self.reposition_failsafe_enabled = s.reposition_failsafe_enabled;
    self.position_trail_enabled = s.position_trail_enabled;
    self.position_trail_icons = s.position_trail_icons;
    self.position_trail_color = s.position_trail_color;
    self.shot_path_enabled = s.shot_path_enabled;
    self.velocity_display = s.velocity_display;
    self.resource_name_display = s.resource_name_display;
  }

  /// Recreate the colour + depth targets if `size` changed. Returns `true` when
  /// they were recreated.
  pub fn resize(&mut self, device: &wgpu::Device, size: (u32, u32)) -> bool {
    let size = gpu::clamp_size(size);
    if size == self.size {
      return false;
    }
    let (color, depth) = gpu::create_targets(device, size);
    self.color = color;
    self.depth = depth;
    self.size = size;
    self.cam_viewport = [0.0, 0.0, size.0 as f32, size.1 as f32];
    true
  }

  /// Drop every accumulated screen-space label (start of frame).
  pub fn clear_text_overlays(&mut self) {
    self.text_overlays.clear();
    self.icon_overlays.clear();
  }

  /// Queue a screen-space label at `screen_pos` (pixels, Y-down — already
  /// flipped by the `getScreenspacePosFor*` helpers).
  pub fn add_text_overlay(&mut self, screen_pos: Vec2, text: String) {
    self.text_overlays.push(TextOverlay { screen_pos, text });
  }

  /// The offscreen colour target — handed to egui as a user texture.
  pub fn color_view(&self) -> &wgpu::TextureView {
    &self.color
  }

  /// The Shift+`1..5` branch of `PrimeWatch::processInput`: snapshot the live
  /// player into ghost slot `i` and enable it. Out-of-range `i` is a no-op.
  pub fn record_player_ghost(&mut self, i: usize) {
    let player = self.player;
    if let Some(ghost) = self.player_ghosts.get_mut(i) {
      ghost.enabled = true;
      ghost.position = player.position;
      ghost.orientation = player.orientation;
      ghost.velocity = player.velocity;
      ghost.is_morphed = player.is_morphed;
    }
  }

  /// Whether memory comes from a recording being scrubbed, which changes how the position trail
  /// treats time going backwards. Changing it clears the trail and returns true.
  pub fn set_scrubbing(&mut self, scrubbing: bool) -> bool {
    let changed = self.scrubbing != scrubbing;
    if changed {
      self.scrubbing = scrubbing;
      self.position_trail.clear();
    }
    changed
  }

  pub fn clear_position_trail(&mut self) {
    self.position_trail.clear();
  }

  /// The Ctrl+`1..5` branch of `PrimeWatch::processInput`: disable ghost slot `i`.
  pub fn clear_player_ghost(&mut self, i: usize) {
    if let Some(ghost) = self.player_ghosts.get_mut(i) {
      ghost.enabled = false;
    }
  }

  /// The `CameraMode::DETATCHED` WASD/QE block of `PrimeWatch::processInput`,
  /// extended to a first-person fly-cam: `forward` follows the full look
  /// direction (pitch included, so looking up/down and moving forward climbs
  /// or dives), while `right`/`up` stay yaw-only/world-vertical so strafing
  /// and Q/E don't tilt with the pitch. `forward` / `right` / `up` are the net
  /// key (or wheel/pan) contributions (e.g. `forward = W - S`).
  pub fn move_detached_camera(&mut self, forward: f32, right: f32, up: f32) {
    let fwd = quat_from_euler(Vec3::new(0.0, self.pitch, self.yaw)) * Vec3::new(1.0, 0.0, 0.0);
    let rgt = quat_from_euler(Vec3::new(0.0, 0.0, self.yaw)) * Vec3::new(0.0, 1.0, 0.0);
    let up_axis = Vec3::new(0.0, 0.0, 1.0);
    let speed = self.manual_camera_speed * 0.2;
    self.manual_camera_pos += fwd * (forward * speed);
    self.manual_camera_pos += rgt * (right * speed);
    self.manual_camera_pos += up_axis * (up * speed);
  }

  /// `WorldRenderer::update` + the camera-setup block + the CPU-side ghost-cube
  /// / camera-line accumulation + `drawPlayer` / `renderEntities` — those C++
  /// `render()` calls happen here at the end of `update` since this port keeps
  /// all CPU accumulation in `update`.
  pub fn update(
    &mut self,
    ctx: &Ctx,
    input: &WorldInput,
    viewport_size: (u32, u32),
    objects: &BTreeMap<TUniqueID, GameInstance>,
    highlighted: &HashSet<u16>,
  ) {
    self.clear_text_overlays();
    self.update_areas(ctx);

    if self.camera_mode != self.prev_camera_mode {
      camera::preserve_eye_on_mode_switch(
        self.prev_camera_mode,
        self.camera_mode,
        self.orbit_player_camera_origin,
        self.player.is_morphed,
        self.last_known_non_colliding_pos,
        self.cam_eye,
        &mut self.distance,
        &mut self.pitch,
        &mut self.yaw,
        &mut self.manual_camera_pos,
      );
      self.prev_camera_mode = self.camera_mode;
    }

    self.pitch += input.cam_pitch;
    self.yaw += input.cam_yaw;
    self.distance += input.cam_zoom;
    let lim = std::f32::consts::FRAC_PI_2 - 0.1;
    self.pitch = self.pitch.clamp(-lim, lim);
    self.distance = self.distance.clamp(1.0, 100.0);

    self.aspect = viewport_size.0 as f32 / viewport_size.1.max(1) as f32;

    // --- player reads (keep last good value on a `None`) ---
    let sm = get_state_manager(ctx);
    if let Some(player) = sm.as_ref().and_then(|sm| sm.get_member(ctx, "player")) {
      if let Some(tf) = player
        .get_member(ctx, "transform")
        .and_then(|m| read_as_transform(ctx, &m))
      {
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

    if let Some(igt) = get_game_state(ctx)
      .and_then(|gs| gs.get_member(ctx, "playtime"))
      .and_then(|m| m.read_f64(ctx))
    {
      self.igt = Some(igt);
    }
    if self.position_trail_enabled {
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

    // --- camera manager -> in-game camera (keep last good value on a `None`) ---
    if let Some(cam_mgr) = sm
      .as_ref()
      .and_then(|sm| sm.get_member(ctx, "cameraManager"))
      && let Some(cam_id) = cam_mgr
        .get_member(ctx, "curCameraId")
        .and_then(|m| m.read_u16(ctx))
      && let Some(mut camera) = get_object_by_entity_id(ctx, cam_id)
    {
      camera.type_name = "CGameCamera".into();
      if let Some(m) = camera
        .get_member(ctx, "transform")
        .and_then(|m| read_as_transform(ctx, &m))
      {
        self.game_cam.transform = m;
      }
      if let Some(v) = camera.get_member(ctx, "fov").and_then(|m| m.read_f32(ctx)) {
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

    self.shot_ray = None;
    if self.shot_path_enabled
      && shot_path::supported(ctx.version)
      && !self.player.is_morphed
      && let Some(sm) = sm.as_ref()
    {
      let inputs = (|| {
        let gun = sm
          .get_member(ctx, "player")?
          .get_member(ctx, "gun")
          .filter(|g| g.address != 0)?;
        let xf = |name: &str| read_as_transform(ctx, &gun.get_member(ctx, name)?);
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

    let now = std::time::Instant::now();
    let dt = self
      .last_update_time
      .replace(now)
      .map_or(0.0, |t| (now - t).as_secs_f32().min(0.1));
    if self.camera_mode == CameraMode::Predictive {
      self.predictive_cam.update(predictive::PredictiveFrame {
        dt,
        position: self.player.position,
        velocity: self.player.velocity,
        user_distance: self.distance,
        igt: self.igt,
        hints: &self.camera_hints,
      });
    } else {
      self.predictive_cam.reset();
    }

    // --- camera setup ---
    let res = camera::compute_camera(&camera::CameraParams {
      camera_mode: self.camera_mode,
      predictive: self.predictive_cam.pose,
      orbit: self.orbit_player_camera_origin,
      fov: self.fov,
      aspect: self.aspect,
      z_near: self.z_near,
      z_far: self.z_far,
      pitch: self.pitch,
      yaw: self.yaw,
      distance: self.distance,
      up: self.up,
      player_is_morphed: self.player.is_morphed,
      last_known_non_colliding_pos: self.last_known_non_colliding_pos,
      manual_camera_pos: self.manual_camera_pos,
      game_cam: self.game_cam,
    });
    self.cam_projection = res.projection;
    self.cam_view = res.view;
    self.cam_eye = res.eye;
    self.manual_camera_pos = res.manual_camera_pos;
    self.cam_viewport = [
      0.0,
      0.0,
      viewport_size.0 as f32,
      viewport_size.1.max(1) as f32,
    ];

    // --- hovered collision triangle (mouse pick) ---
    self.hovered_tri = if self.tri_picker_enabled {
      self.pick_hovered_tri(input.hover_pos)
    } else {
      None
    };
    if let Some(verts) = self.hovered_tri.as_ref().map(|h| h.verts) {
      for (i, v) in verts.iter().enumerate() {
        if let Some(s) = camera::project(*v, self.cam_view, self.cam_projection, self.cam_viewport)
        {
          self.add_text_overlay(Vec2::new(s.x, self.cam_viewport[3] - s.y), format!("p{i}"));
        }
      }
    }
    if self.position_trail_enabled && self.position_trail_icons {
      for (pos, icon) in self.position_trail.transitions() {
        if let Some(s) = camera::project(pos, self.cam_view, self.cam_projection, self.cam_viewport)
        {
          let screen_pos = Vec2::new(s.x, self.cam_viewport[3] - s.y);
          self.icon_overlays.push(IconOverlay { screen_pos, icon });
        }
      }
    }
    self.morphball_failsafe = self.predict_morphball_failsafe(ctx);
    self.reposition_failsafe = self
      .reposition_failsafe_enabled
      .then(|| self.predict_reposition_failsafe(ctx, RepositionPrimSource::Live))
      .flatten();
    self.reposition_failsafe_morph = (self.reposition_failsafe_enabled && !self.player.is_morphed)
      .then(|| self.predict_reposition_failsafe(ctx, RepositionPrimSource::MorphBall))
      .flatten();

    // --- CPU geometry into the immediate buffers ---
    self.render_buff.clear();
    self.translucent_render_buff.clear();
    self.player_render_buff.clear();
    self.player_translucent_render_buff.clear();

    // In GameCam mode the view *is* the game camera, so the frustum lines sit exactly on
    // the screen edge and flicker in and out. Skip them in that mode.
    if self.camera_mode != CameraMode::GameCam {
      self.render_buff.set_transform(Mat4::IDENTITY);
      self
        .render_buff
        .add_lines(&shapes::generate_camera_line_segments(
          self.game_cam.perspective,
          camera::game_cam_view(self.game_cam.transform).inverse(),
          self.cam_line_length,
        ));
    }

    // Morph-ball failsafe pull-back spline: red when unmorphing here would trip
    // the failsafe (cinematic skipped), green when clear.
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

    // Collision-reposition failsafe: every candidate offset the game's
    // `FindNonIntersectingVector` would try, fanning out from the primitive
    // centre. Green = the one it picks; red = path to it is blocked; yellow =
    // path clear but the primitive is still stuck there; grey = outside the area.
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

    if self.position_trail_enabled {
      self.render_buff.set_transform(Mat4::IDENTITY);
      for (a, b, color) in self.position_trail.segments(self.position_trail_color) {
        self.render_buff.set_color(color);
        self.render_buff.add_line(a, b);
      }
      self.render_buff.set_color([1.0, 1.0, 1.0, 1.0]);
    }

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

    // --- entities + player ---
    self.render_entities(ctx, objects, highlighted);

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

    // Where the reposition failsafe would drop the player, once it actually has
    // something to escape from.
    if let Some(rf) = &self.reposition_failsafe
      && rf.is_stuck
      && let Some(pos) = rf.resulting_pos
    {
      let mut ghost = self.player;
      ghost.position = pos;
      self.draw_player(&ghost, Vec4::new(0.15, 1.0, 0.3, 0.5));
    }

    // "If you morphed right here": draw the morph-ball collision sphere where
    // `CGameCollision::CollisionFailsafe` would leave it. Purple = a clean
    // reposition; orange = the game only gets there by leaking its ray test
    // through a wall seam, so this warps you out of bounds.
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

  /// Un-project `hover_px` into a world ray with the current camera and
  /// brute-force it against every loaded area's collision mesh
  /// (`ray_trace::raycast_mesh`), returning the nearest triangle hit.
  fn pick_hovered_tri(&self, hover_px: Option<Vec2>) -> Option<HoveredTri> {
    let (origin, dir) = camera::unproject_ray(
      hover_px?,
      self.cam_view,
      self.cam_projection,
      self.cam_viewport,
    )?;
    let ray = Ray { origin, dir };

    // Follow the Culling menu: "Show Front" hides back faces from the pick too,
    // "Show Back" hides front faces, "Show All" is two-sided.
    let cull = match self.culling {
      CullType::Back => ray_trace::TriCull::FrontOnly,
      CullType::Front => ray_trace::TriCull::BackOnly,
      CullType::None => ray_trace::TriCull::None,
    };

    let mut best: Option<HoveredTri> = None;
    let mut best_t = f32::INFINITY;
    for (&mrea, mesh) in &self.mesh_by_mrea {
      // The hover overlay answers "what geometry is here", so it uses the
      // pass-everything filter rather than any actor's `CMaterialFilter`.
      let Some(hit) = raycast_mesh(mesh, ray, best_t, &ray_trace::pass_everything, cull) else {
        continue;
      };
      if hit.t >= best_t {
        continue;
      }
      let verts = mesh
        .master_list_triangle(hit.tri_index)
        .map(|t| t.verts)
        .unwrap_or([hit.point; 3]);
      best_t = hit.t;
      best = Some(HoveredTri {
        mrea,
        tri_index: hit.tri_index,
        verts,
        point: hit.point,
        normal: hit.normal,
        material: hit.material,
        t: hit.t,
      });
    }
    best
  }

  /// Predict `CBallCamera::CheckFailsafeFromMorphBallState` against the live
  /// static collision world — would unmorphing right now skip the cinematic
  /// camera dolly? See [`crate::world::ball_camera_failsafe`].
  ///
  /// Only computed while the player is morphed: the `CBallCamera` object
  /// persists when unmorphed but stops being updated, so its transform /
  /// `lookPos` are stale and the reconstructed spline would be meaningless.
  /// `None` also until a collision mesh exists.
  pub fn predict_morphball_failsafe(&self, ctx: &Ctx) -> Option<FailsafePrediction> {
    if self.mesh_by_mrea.is_empty() || !self.player.is_morphed {
      return None;
    }
    predict_failsafe_from_live(ctx, self.mesh_by_mrea.values())
  }

  /// Predict `CGameCollision::FindNonIntersectingVector` against the live static
  /// collision world — where the reposition failsafe would shove the player if
  /// it fired this frame. See [`crate::world::collision_failsafe`]. `None` until
  /// a collision mesh exists. `prim_source` picks the live primitive or forces
  /// the morph-ball sphere for a "what if I morphed here" preview.
  pub fn predict_reposition_failsafe(
    &self,
    ctx: &Ctx,
    prim_source: RepositionPrimSource,
  ) -> Option<RepositionPrediction> {
    if self.mesh_by_mrea.is_empty() {
      return None;
    }
    let area_aabbs: Vec<Aabb> = self
      .mesh_by_mrea
      .values()
      .map(|m| Aabb {
        min: m.min,
        max: m.max,
      })
      .collect();
    predict_reposition_from_live(ctx, self.mesh_by_mrea.values(), &area_aabbs, prim_source)
  }
}
