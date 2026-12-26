//! Plain data / config types shared across the renderer submodules: camera
//! mode enums, the `GameCamera` / `WorldInput` snapshots, the per-feature
//! render-config toggle structs, and the screen-space text overlay.

use super::trail::MovementState;
use glam::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::mem::resource_names::ResourceNameDisplay;
use crate::world::collision_mesh::CMaterialList;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum CullType {
  Back,
  Front,
  None,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum CameraMode {
  // Saved files may still name the removed predictive camera.
  #[serde(alias = "Predictive")]
  FollowPlayer,
  Detached,
  GameCam,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum VelocityDisplay {
  Off,
  #[default]
  Line,
  /// Player-relative forward/right horizontal components at the feet, with the
  /// rectangle they span, instead of the line.
  Components,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum TrailColorMode {
  #[default]
  Speed,
  MovementState,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum OrbitPlayerCameraOrigin {
  Top,
  Center,
  Bottom,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GameCamera {
  pub perspective: glam::Mat4,
  pub transform: glam::Mat4,
  // shown by the camera status window
  pub fov: f32,

  pub znear: f32,

  pub zfar: f32,

  pub aspect: f32,
}

/// The camera-motion inputs
#[derive(Clone, Copy, Debug, Default)]
pub struct WorldInput {
  pub cam_pitch: f32,
  pub cam_yaw: f32,
  pub cam_zoom: f32,
  /// Pointer position over the world view, in world-target physical pixels
  /// (top-left origin, Y-down). `None` when the pointer isn't over the view.
  /// Drives the hovered-collision-triangle pick.
  pub hover_pos: Option<Vec2>,
}

#[derive(Clone, Copy, Debug)]
#[allow(dead_code)]
pub struct HoveredTri {
  pub mrea: u32,
  /// Index into that mesh's master triangle list.
  pub tri_index: usize,
  pub verts: [Vec3; 3],
  pub point: Vec3,
  pub normal: Vec3,
  pub material: CMaterialList,
  /// Ray distance to the hit (world units from the camera).
  pub t: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PlayerGhost {
  pub enabled: bool,
  pub position: Vec3,
  pub orientation: glam::Quat,
  pub velocity: Vec3,
  pub is_morphed: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TriggerRenderConfig {
  pub detect_player: bool,
  pub detect_ai: bool,
  pub detect_projectiles: bool,
  pub detect_bombs: bool,
  pub detect_power_bombs: bool,
  pub kill_on_enter: bool,
  pub detect_morphed_player: bool,
  pub use_collision_impulses: bool,
  pub detect_camera: bool,
  pub use_boolean_intersection: bool,
  pub detect_unmorphed_player: bool,
  pub block_environmental_effects: bool,
  pub water: bool,
  pub docks: bool,
}

impl Default for TriggerRenderConfig {
  fn default() -> Self {
    Self {
      detect_player: true,
      detect_ai: false,
      detect_projectiles: false,
      detect_bombs: false,
      detect_power_bombs: false,
      kill_on_enter: false,
      detect_morphed_player: false,
      use_collision_impulses: false,
      detect_camera: false,
      use_boolean_intersection: false,
      detect_unmorphed_player: true,
      block_environmental_effects: false,
      water: true,
      docks: true,
    }
  }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ActorRenderConfig {
  pub render_projectiles: bool,
  pub render_ai: bool,
  pub render_pickups: bool,
  pub render_swarms: bool,
  pub render_collision_actors: bool,
  pub render_physics_actors: bool,
  /// `CPhysicsActor` collision, drawn like the area mesh: the `CCollidableAABox`
  /// primitive for a plain actor, or a subclass's richer hull where there is one
  /// (`CScriptPlatform`'s `COBBTree`).
  pub render_physics_collision: bool,
  pub render_actors: bool,
  pub render_all_actors: bool,
}

impl Default for ActorRenderConfig {
  fn default() -> Self {
    Self {
      render_projectiles: true,
      render_ai: true,
      render_pickups: true,
      render_swarms: false,
      render_collision_actors: true,
      render_physics_actors: false,
      render_physics_collision: true,
      render_actors: false,
      render_all_actors: false,
    }
  }
}

/// The `fs_mesh` "hide geometry between the camera and the player" cutout — a
/// bayer dissolve inside a cone with its apex at the camera and its axis on the
/// player, ending in a rounded hemisphere cap rather than a flat disc. Tuned
/// from the Culling menu, marshalled into `WorldUniforms::clip_params`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerClipConfig {
  pub enabled: bool,
  /// Cone radius at the hemisphere cap, in world units.
  pub cone_radius: f32,
  /// World-unit slack in front of the player before the hemisphere cap starts.
  pub player_margin: f32,
  /// World-unit width of the soft edge on the cone/hemisphere radius cutoff.
  pub player_fade: f32,
  /// Lower bound on how faint dissolved geometry gets (`0.0` = can vanish
  /// entirely, `0.3` = never less than ~30% of pixels kept).
  pub min_visibility: f32,
}

impl Default for PlayerClipConfig {
  fn default() -> Self {
    Self {
      enabled: true,
      cone_radius: 2.0,
      player_margin: 2.5,
      player_fade: 1.0,
      min_visibility: 0.45,
    }
  }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ShadowConfig {
  pub enabled: bool,
  /// How much light the shadow blocks: `0.0` = no darkening, `1.0` = shadowed
  /// fragments are black.
  pub strength: f32,
  /// Light-space NDC depth bias, to avoid self-shadowing acne on the caster's
  /// own silhouette edge.
  pub bias: f32,
  /// Half-width/height (world units) of the light's orthographic frustum,
  /// centered on the player. Must comfortably cover the player's footprint.
  pub half_extent: f32,
  /// When `true`, the shadow is cast along `azimuth`/`elevation` instead of
  /// the scene light's own angle. Useful on its own terms: a shadow directly
  /// beneath the player (`elevation = FRAC_PI_2`) is a handy on-screen
  /// position readout for TAS work, independent of how the scene is lit.
  pub independent_angle: bool,
  /// Shadow azimuth (radians, rotation around Z), used only when
  /// `independent_angle`. Irrelevant at `elevation == FRAC_PI_2`.
  pub azimuth: f32,
  /// Shadow elevation (radians from the horizon), used only when
  /// `independent_angle`. `FRAC_PI_2` (the default) casts the shadow
  /// straight down the world Z axis.
  pub elevation: f32,
}

impl Default for ShadowConfig {
  fn default() -> Self {
    Self {
      enabled: true,
      strength: 0.35,
      bias: 0.0015,
      half_extent: 2.5,
      independent_angle: true,
      azimuth: 0.0,
      elevation: std::f32::consts::FRAC_PI_2,
    }
  }
}

/// The user-tunable part of [`super::WorldRenderer`], persisted across runs
/// (see [`crate::ui_state`]). `Default` is the fresh-install state.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WorldSettings {
  pub culling: CullType,
  pub player_clip: PlayerClipConfig,
  /// Scene light azimuth (radians, rotation around Z). See
  /// [`super::shadow::dir_from_azimuth_elevation`].
  pub light_azimuth: f32,
  /// Scene light elevation (radians from the horizon; `FRAC_PI_2` = straight up).
  pub light_elevation: f32,
  pub shadow: ShadowConfig,
  pub camera_mode: CameraMode,
  pub orbit_player_camera_origin: OrbitPlayerCameraOrigin,
  /// Detached-camera move-speed multiplier.
  pub manual_camera_speed: f32,
  pub show_exact_camera_controls: bool,
  pub show_timeline: bool,
  pub cam_line_length: f32,
  pub triggers: TriggerRenderConfig,
  pub actors: ActorRenderConfig,
  /// Off by default: the per-frame ray cast scans every loaded area's triangles.
  pub tri_picker_enabled: bool,
  /// Off by default: it sweeps up to 416 overlap queries against the world per frame.
  pub reposition_failsafe_enabled: bool,
  pub position_trail_enabled: bool,
  /// Movement-state change markers on the trail.
  pub position_trail_icons: bool,
  pub position_trail_color: TrailColorMode,
  pub shot_path_enabled: bool,
  pub velocity_display: VelocityDisplay,
  /// How the loading monitor shows resource paths.
  pub resource_name_display: ResourceNameDisplay,
}

impl Default for WorldSettings {
  fn default() -> Self {
    Self {
      culling: CullType::Back,
      player_clip: PlayerClipConfig::default(),
      // Matches the pre-refactor fixed `light_dir` of `(0.1, 0.2, 0.9)`.
      light_azimuth: 1.1071487,
      light_elevation: 1.3272751,
      shadow: ShadowConfig::default(),
      camera_mode: CameraMode::FollowPlayer,
      orbit_player_camera_origin: OrbitPlayerCameraOrigin::Center,
      manual_camera_speed: 1.0,
      show_exact_camera_controls: false,
      show_timeline: true,
      cam_line_length: 10.0,
      triggers: TriggerRenderConfig::default(),
      actors: ActorRenderConfig::default(),
      tri_picker_enabled: false,
      reposition_failsafe_enabled: false,
      position_trail_enabled: true,
      position_trail_icons: true,
      position_trail_color: TrailColorMode::default(),
      shot_path_enabled: false,
      velocity_display: VelocityDisplay::default(),
      resource_name_display: ResourceNameDisplay::default(),
    }
  }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextOverlay {
  pub screen_pos: Vec2,
  pub text: String,
}

/// A screen-space icon, positioned like [`TextOverlay`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconOverlay {
  pub screen_pos: Vec2,
  pub icon: MovementState,
}

pub const OVERLAY_LINE_HEIGHT: f32 = 14.0;
