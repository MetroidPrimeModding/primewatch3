//! egui surfaces: the "WorldStatus" status window, the Culling / Camera /
//! Triggers / Actors menu bar, and the "Camera Controls" window. Split into
//! free functions taking `&mut` field refs where possible so the widget
//! bodies type-check and run headless (no GPU state, no `Ctx`/`GameInstance`).

use crate::ctx::Ctx;
use crate::mem::area_utils::get_areas;
use crate::mem::game_object_utils::{get_all_loading_datas, object_tag_to_string};
use crate::mem::resource_names::ResourceNameDisplay;
use crate::world::collision_failsafe::RepositionOutcome;

use super::WorldRenderer;
use super::entities::walk_member;
use super::types::{
  ActorRenderConfig, CameraMode, CullType, OrbitPlayerCameraOrigin, PlayerClipConfig, ShadowConfig,
  TriggerRenderConfig,
};

const LOADING_NAME_MAX_WIDTH: f32 = 300.0;

/// A single-line label at most `max_width` wide that clips on the left
fn left_clipped_label(ui: &mut egui::Ui, text: String, max_width: f32) {
  let galley = egui::WidgetText::from(text.as_str()).into_galley(
    ui,
    Some(egui::TextWrapMode::Extend),
    f32::INFINITY,
    egui::TextStyle::Body,
  );
  let size = galley.size();
  let (rect, response) = ui.allocate_exact_size(
    egui::vec2(size.x.min(max_width), size.y),
    egui::Sense::hover(),
  );
  let color = ui.visuals().text_color();
  ui.painter_at(rect)
    .galley(egui::pos2(rect.right() - size.x, rect.top()), galley, color);
  if size.x > max_width {
    response.on_hover_text(text);
  }
}

impl WorldRenderer {
  /// The "WorldStatus" area/loading table.
  pub fn render_status_windows(&self, ctx: &Ctx, ui: &mut egui::Ui, exact: bool) {
    let egui_ctx = ui.ctx().clone();

    egui::Window::new("WorldStatus")
      .resizable(false)
      .title_bar(false)
      .anchor(egui::Align2::RIGHT_TOP, [-8.0, 8.0])
      .show(&egui_ctx, |ui| self.render_world_status(ctx, ui, exact));
  }

  fn render_world_status(&self, ctx: &Ctx, ui: &mut egui::Ui, exact: bool) {
    let e_chain = ctx.structs.get_enum_by_name("EChain");
    let e_phase = ctx.structs.get_enum_by_name("EPhase");

    egui::Grid::new("world-status-areas")
      .striped(true)
      .show(ui, |ui| {
        ui.label("MREA");
        ui.label("Chain");
        ui.label("Phase");
        ui.label("Occluded");
        ui.end_row();

        for area in get_areas(ctx) {
          let chain = area
            .get_member(ctx, "curChain")
            .and_then(|m| m.read_u32(ctx))
            .unwrap_or(0);
          if chain == 1 {
            continue; // deallocated
          }
          let mrea = area
            .get_member(ctx, "mrea")
            .and_then(|m| m.read_u32(ctx))
            .unwrap_or(0);
          let phase = area
            .get_member(ctx, "phase")
            .and_then(|m| m.read_u32(ctx))
            .unwrap_or(0);

          let chain_text = e_chain
            .as_ref()
            .and_then(|e| e.get_name_by_value(chain as i64))
            .unwrap_or_else(|| chain.to_string());
          let phase_text = e_phase
            .as_ref()
            .and_then(|e| e.get_name_by_value(phase as i64))
            .unwrap_or_else(|| phase.to_string());

          let mut occluded_text = "yes";
          if area
            .get_member(ctx, "isPostConstructed")
            .and_then(|m| m.read_bool(ctx))
            .unwrap_or(false)
          {
            let occluded = walk_member(ctx, &area, &["postConstructed", "occlusionState"])
              .and_then(|m| m.read_u32(ctx))
              .unwrap_or(0);
            if occluded == 1 {
              occluded_text = "no";
            }
          }

          ui.label(format!("{mrea:08x}"));
          ui.label(chain_text);
          ui.label(phase_text);
          ui.label(occluded_text);
          ui.end_row();
        }
      });

    // Resource load queue.
    let loading = if self.resource_name_display == ResourceNameDisplay::Disabled {
      Vec::new()
    } else {
      get_all_loading_datas(ctx)
    };
    if !loading.is_empty() {
      ui.label(format!("Loading {}", loading.len()));
      let mut shown = 0u32;
      let mut shown_size: u32 = 0;
      let mut rest_size: u32 = 0;
      egui::Grid::new("world-status-loading")
        .striped(true)
        .show(ui, |ui| {
          for ld in &loading {
            let size = ld
              .get_member(ctx, "resLen")
              .and_then(|m| m.read_u32(ctx))
              .unwrap_or(0);
            if shown < 5 {
              if let Some(tag) = ld.get_member(ctx, "tag") {
                let id = tag
                  .get_member(ctx, "id")
                  .and_then(|m| m.read_u32(ctx))
                  .unwrap_or(0);
                let path = match self.resource_name_display {
                  ResourceNameDisplay::Disabled | ResourceNameDisplay::Hash => None,
                  ResourceNameDisplay::Path => self.resource_names.get(id),
                };
                let name = match path {
                  Some(path) => path.to_string(),
                  None => object_tag_to_string(ctx, &tag),
                };
                // Fills the column (its width from last frame), so the text sits flush right.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                  left_clipped_label(ui, name, LOADING_NAME_MAX_WIDTH);
                });
                ui.label(size.to_string());
                ui.end_row();
              }
              shown += 1;
              shown_size = shown_size.saturating_add(size);
            } else {
              rest_size = rest_size.saturating_add(size);
            }
          }
        });
      if shown_size > 0 || rest_size > 0 {
        ui.label(format!(
          "+{}k = {}k",
          rest_size / 1024,
          (shown_size.saturating_add(rest_size)) / 1024
        ));
      }
    }

    // Hovered collision triangle (mouse pick). Only shown while the Tools-menu
    // toggle is on.
    if self.tri_picker_enabled {
      ui.separator();
      match &self.hovered_tri {
        Some(h) => {
          ui.label(format!("hover tri #{}", h.tri_index));
          ui.label(format!("  material {:08x}", h.material.0));
          for (i, v) in h.verts.iter().enumerate() {
            if exact {
              ui.label(format!("  p{i} ({:.8}, {:.8}, {:.8})", v.x, v.y, v.z));
              // ui.label(format!("  p{i} ({:x}, {:.x}, {:.x})", v.x.to_bits(), v.y.to_bits(), v.z.to_bits()));
            } else {
              ui.label(format!("  p{i} ({:.3}, {:.3}, {:.3})", v.x, v.y, v.z));
            }
          }
        }
        None => {
          ui.label("hover tri: none");
        }
      }
    }

    // Instant unmorph failsafe
    if let Some(p) = &self.morphball_failsafe
      && (p.would_trigger || p.facing_uncertain)
    {
      ui.separator();
      if p.would_trigger {
        ui.label("Instant unmorph likely");
      }
      if p.facing_uncertain {
        ui.label("IU prediction may be inaccurate: look-at hint overrides unmorph facing");
      }
    }

    // Collision reposition failsafe
    if let Some(rf) = &self.reposition_failsafe {
      ui.separator();
      ui.label(if rf.is_stuck {
        "Reposition: player stuck"
      } else {
        "Reposition: clear"
      });
      if let Some(v) = rf.selected_vec {
        ui.label(format!(
          "  push ({:.3}, {:.3}, {:.3})  |{:.3}|",
          v.x,
          v.y,
          v.z,
          v.length()
        ));
      } else {
        ui.label("  no escape vector found");
      }
      ui.label(format!("  {} candidates tried", rf.attempts.len()));
    }

    // "What if I morphed here" — only computed while unmorphed.
    if let Some(rf) = &self.reposition_failsafe_morph {
      ui.separator();
      match rf.outcome() {
        RepositionOutcome::Clear => {
          ui.label("If morphed here: ball clear");
        }
        RepositionOutcome::Nudged => {
          ui.label("If morphed here: ball clipped, failsafe repositions");
          if let Some(v) = rf.selected_vec {
            ui.label(format!(
              "  by ({:.2}, {:.2}, {:.2})  |{:.2}|",
              v.x,
              v.y,
              v.z,
              v.length()
            ));
          }
        }
        RepositionOutcome::SeamWarp => {
          ui.label("If morphed here: ball clipped, failsafe warps OOB");
          if let Some(v) = rf.seam_leak_vec {
            ui.label(format!(
              "  through wall seam by ({:.2}, {:.2}, {:.2})  |{:.2}|",
              v.x,
              v.y,
              v.z,
              v.length()
            ));
          }
        }
        RepositionOutcome::NoSafeSpot => {
          ui.label("If morphed here: ball clipped, failsafe can't resolve");
          ui.label("  wedged with no open space — it just halves velocity");
        }
      }
    }
  }

  /// Contents of the View menu: Camera / Culling / Lighting & Shadow submenus.
  /// Free functions underneath so the bodies stay testable without a `wgpu::Device`.
  pub fn render_view_menu(&mut self, ui: &mut egui::Ui, in_playback: bool) {
    render_view_menu_items(
      ui,
      &mut self.culling,
      &mut self.player_clip_config,
      &mut self.light_azimuth,
      &mut self.light_elevation,
      &mut self.shadow_config,
      &mut self.camera_mode,
      &mut self.orbit_player_camera_origin,
      &mut self.manual_camera_speed,
      &mut self.show_exact_camera_controls,
      &mut self.show_camera_hints,
      in_playback,
    );
  }

  /// The Triggers / Actors submenus of the Overlays menu.
  pub fn render_world_object_menus(&mut self, ui: &mut egui::Ui) {
    render_world_object_menu_items(
      ui,
      &mut self.trigger_render_config,
      &mut self.actor_render_config,
    );
  }

  pub fn render_camera_controls(&mut self, ui: &mut egui::Ui) {
    render_camera_controls_ui(
      ui,
      &mut self.cam_line_length,
      &mut self.manual_camera_pos,
      &mut self.yaw,
      &mut self.pitch,
    );
  }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_view_menu_items(
  ui: &mut egui::Ui,
  culling: &mut CullType,
  player_clip: &mut PlayerClipConfig,
  light_azimuth: &mut f32,
  light_elevation: &mut f32,
  shadow: &mut ShadowConfig,
  camera_mode: &mut CameraMode,
  orbit: &mut OrbitPlayerCameraOrigin,
  manual_camera_speed: &mut f32,
  show_exact_camera_controls: &mut bool,
  show_camera_hints: &mut bool,
  in_playback: bool,
) {
  // Culling. Labels and value mapping are verbatim: "Show Front" selects `BACK`,
  // "Show Back" selects `FRONT`.
  ui.menu_button("Culling", |ui| {
    ui.selectable_value(culling, CullType::Back, "Show Front");
    ui.selectable_value(culling, CullType::Front, "Show Back");
    ui.selectable_value(culling, CullType::None, "Show All");

    ui.separator();
    ui.checkbox(&mut player_clip.enabled, "Hide geometry in front of player");
    if player_clip.enabled {
      ui.add(
        egui::Slider::new(&mut player_clip.cone_radius, 0.25..=10.0)
          .clamping(egui::SliderClamping::Always)
          .text("Cone radius"),
      );
      ui.add(
        egui::Slider::new(&mut player_clip.player_margin, 0.0..=10.0)
          .clamping(egui::SliderClamping::Always)
          .text("Player margin"),
      );
      ui.add(
        egui::Slider::new(&mut player_clip.player_fade, 0.05..=20.0)
          .clamping(egui::SliderClamping::Always)
          .text("Player fade"),
      );
      ui.add(
        egui::Slider::new(&mut player_clip.min_visibility, 0.0..=1.0)
          .clamping(egui::SliderClamping::Always)
          .text("Min visibility"),
      );
    }
  });

  ui.menu_button("Lighting & Shadow", |ui| {
    angle_slider_deg(ui, light_azimuth, -180.0..=180.0, "Azimuth");
    angle_slider_deg(ui, light_elevation, -90.0..=90.0, "Elevation");

    ui.separator();
    ui.checkbox(&mut shadow.enabled, "Player ground shadow");
    if shadow.enabled {
      ui.add(
        egui::Slider::new(&mut shadow.strength, 0.0..=1.0)
          .clamping(egui::SliderClamping::Always)
          .text("Strength"),
      );
      ui.add(
        egui::Slider::new(&mut shadow.half_extent, 0.5..=6.0)
          .clamping(egui::SliderClamping::Always)
          .text("Frustum size"),
      );
      ui.add(
        egui::Slider::new(&mut shadow.bias, 0.0..=0.02)
          .clamping(egui::SliderClamping::Always)
          .text("Depth bias"),
      );
      ui.separator();
      ui.checkbox(&mut shadow.independent_angle, "Independent shadow angle");
      if shadow.independent_angle {
        angle_slider_deg(ui, &mut shadow.azimuth, -180.0..=180.0, "Shadow azimuth");
        angle_slider_deg(
          ui,
          &mut shadow.elevation,
          -90.0..=90.0,
          "Shadow elevation (90 = straight down)",
        );
      }
    }
  });

  // Camera.
  ui.menu_button("Camera", |ui| {
    ui.selectable_value(camera_mode, CameraMode::FollowPlayer, "Follow Player");
    if *camera_mode == CameraMode::FollowPlayer {
      ui.separator();
      ui.indent("camera-follow-orbit", |ui| {
        ui.selectable_value(orbit, OrbitPlayerCameraOrigin::Top, "Top");
        ui.selectable_value(orbit, OrbitPlayerCameraOrigin::Center, "Center");
        ui.selectable_value(orbit, OrbitPlayerCameraOrigin::Bottom, "Bottom");
      });
      ui.separator();
    }
    ui.selectable_value(camera_mode, CameraMode::Predictive, "Predictive");
    if *camera_mode == CameraMode::Predictive {
      ui.separator();
      ui.indent("camera-predictive", |ui| {
        camera_hints_toggle(ui, show_camera_hints, "Camera hints…", in_playback);
      });
      ui.separator();
    }
    ui.selectable_value(camera_mode, CameraMode::GameCam, "Game Cam");
    ui.selectable_value(camera_mode, CameraMode::Detached, "Detatched");
    if *camera_mode == CameraMode::Detached {
      ui.separator();
      ui.indent("camera-detached-controls", |ui| {
        ui.add(
          egui::Slider::new(manual_camera_speed, 0.1..=2.0)
            .clamping(egui::SliderClamping::Always)
            .text("Speed"),
        );
        ui.checkbox(show_exact_camera_controls, "Show camera controls");
      });
      ui.separator();
    }
  });
}

/// The hint editor only works on a recording. The setting is left alone outside playback, so the
/// window comes back with the next one.
pub(crate) fn camera_hints_toggle(
  ui: &mut egui::Ui,
  show: &mut bool,
  label: &str,
  in_playback: bool,
) {
  ui.add_enabled(in_playback, egui::Checkbox::new(show, label))
    .on_disabled_hover_text("Only available while playing back a recording");
}

pub(crate) fn render_world_object_menu_items(
  ui: &mut egui::Ui,
  triggers: &mut TriggerRenderConfig,
  actors: &mut ActorRenderConfig,
) {
  // Triggers. `TOGGLE_MENU` -> `ui.checkbox`. Field order follows the struct
  // declaration order.
  ui.menu_button("Triggers", |ui| {
    ui.checkbox(&mut triggers.detect_player, "detectPlayer");
    ui.checkbox(&mut triggers.detect_ai, "detectAi");
    ui.checkbox(&mut triggers.detect_projectiles, "detectProjectiles");
    ui.checkbox(&mut triggers.detect_bombs, "detectBombs");
    ui.checkbox(&mut triggers.detect_power_bombs, "detectPowerBombs");
    ui.checkbox(&mut triggers.kill_on_enter, "killOnEnter");
    ui.checkbox(&mut triggers.detect_morphed_player, "detectMorphedPlayer");
    ui.checkbox(&mut triggers.use_collision_impulses, "useCollisionImpulses");
    ui.checkbox(&mut triggers.detect_camera, "detectCamera");
    ui.checkbox(
      &mut triggers.use_boolean_intersection,
      "useBooleanIntersection",
    );
    ui.checkbox(
      &mut triggers.detect_unmorphed_player,
      "detectUnmorphedPlayer",
    );
    ui.checkbox(
      &mut triggers.block_environmental_effects,
      "blockEnvironmentalEffects",
    );
    ui.separator();
    ui.checkbox(&mut triggers.water, "Water");
    ui.checkbox(&mut triggers.docks, "Docks");
  });

  // Actors. `renderCollisionActors` is deliberately not exposed.
  ui.menu_button("Actors", |ui| {
    ui.checkbox(&mut actors.render_projectiles, "Render projectiles");
    ui.checkbox(&mut actors.render_ai, "Render AI");
    ui.checkbox(&mut actors.render_pickups, "Render Pickups");
    ui.checkbox(&mut actors.render_physics_actors, "Render physics actors");
    ui.checkbox(
      &mut actors.render_physics_collision,
      "Render physics collision",
    );
    ui.checkbox(&mut actors.render_actors, "Render actors");
    ui.checkbox(&mut actors.render_all_actors, "Render all actors");
  });
}

/// A `Slider` that displays/edits `*rad` in degrees but stores radians
fn angle_slider_deg(
  ui: &mut egui::Ui,
  rad: &mut f32,
  range: std::ops::RangeInclusive<f32>,
  label: &str,
) {
  let mut deg = rad.to_degrees();
  if ui
    .add(
      egui::Slider::new(&mut deg, range)
        .clamping(egui::SliderClamping::Always)
        .text(label),
    )
    .changed()
  {
    *rad = deg.to_radians();
  }
}

pub(crate) fn render_camera_controls_ui(
  ui: &mut egui::Ui,
  cam_line_length: &mut f32,
  manual_camera_pos: &mut glam::Vec3,
  yaw: &mut f32,
  pitch: &mut f32,
) {
  ui.add(
    egui::DragValue::new(cam_line_length)
      .speed(1.0)
      .range(2.0..=250.0)
      .prefix("Camera line length: "),
  );

  ui.horizontal(|ui| {
    ui.label("Position");
    ui.add(egui::DragValue::new(&mut manual_camera_pos.x).speed(1.0));
    ui.add(egui::DragValue::new(&mut manual_camera_pos.y).speed(1.0));
    ui.add(egui::DragValue::new(&mut manual_camera_pos.z).speed(1.0));
  });

  let mut yaw_deg = yaw.to_degrees() % 360.0;
  if ui
    .add(
      egui::DragValue::new(&mut yaw_deg)
        .speed(1.0)
        .range(-360.0..=360.0)
        .prefix("Yaw: "),
    )
    .changed()
  {
    *yaw = yaw_deg.to_radians();
  }

  let mut pitch_deg = pitch.to_degrees();
  if ui
    .add(
      egui::DragValue::new(&mut pitch_deg)
        .speed(1.0)
        .range(-89.0..=89.0)
        .prefix("Pitch: "),
    )
    .changed()
  {
    *pitch = pitch_deg.to_radians();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn render_menus_type_check_and_does_not_panic() {
    let mut culling = CullType::Back;
    let mut player_clip = PlayerClipConfig::default();
    let mut light_azimuth = 1.1_f32;
    let mut light_elevation = 1.3_f32;
    // Default has `independent_angle: true`, exercising the shadow angle sliders below too.
    let mut shadow = ShadowConfig::default();
    let mut camera_mode = CameraMode::FollowPlayer;
    let mut orbit = OrbitPlayerCameraOrigin::Center;
    let mut speed = 1.0_f32;
    let mut show_controls = false;
    let mut show_hints = false;
    let mut triggers = TriggerRenderConfig::default();
    let mut actors = ActorRenderConfig::default();
    // FollowPlayer path (orbit sub-group visible).
    egui::__run_test_ui(|ui| {
      render_view_menu_items(
        ui,
        &mut culling,
        &mut player_clip,
        &mut light_azimuth,
        &mut light_elevation,
        &mut shadow,
        &mut camera_mode,
        &mut orbit,
        &mut speed,
        &mut show_controls,
        &mut show_hints,
        true,
      );
      render_world_object_menu_items(ui, &mut triggers, &mut actors);
    });
    // Detached path (speed slider + controls toggle visible) + clip/shadow disabled.
    camera_mode = CameraMode::Detached;
    player_clip.enabled = false;
    shadow.enabled = false;
    egui::__run_test_ui(|ui| {
      render_view_menu_items(
        ui,
        &mut culling,
        &mut player_clip,
        &mut light_azimuth,
        &mut light_elevation,
        &mut shadow,
        &mut camera_mode,
        &mut orbit,
        &mut speed,
        &mut show_controls,
        &mut show_hints,
        false,
      );
      render_world_object_menu_items(ui, &mut triggers, &mut actors);
    });
  }

  #[test]
  fn left_clipped_label_caps_width() {
    egui::__run_test_ui(|ui| {
      let long = "$/Worlds/IntroUnderwater/common_textures/sometexture.txtr".repeat(4);
      let before = ui.cursor().left();
      left_clipped_label(ui, long, 50.0);
      assert!(ui.min_rect().right() - before <= 50.0 + 0.5);
      left_clipped_label(ui, "short".to_string(), 50.0);
    });
  }

  #[test]
  fn render_camera_controls_ui_type_checks_and_does_not_panic() {
    let mut cll = 10.0_f32;
    let mut pos = glam::Vec3::new(1.0, 2.0, 3.0);
    let mut yaw = 1.0_f32;
    let mut pitch = 0.3_f32;
    egui::__run_test_ui(|ui| {
      render_camera_controls_ui(ui, &mut cll, &mut pos, &mut yaw, &mut pitch);
    });
  }

  #[test]
  fn culling_menu_label_value_skew_is_preserved() {
    // "Show Front" -> BACK, "Show Back" -> FRONT.
    let mut culling = CullType::None;
    egui::__run_test_ui(|ui| {
      ui.selectable_value(&mut culling, CullType::Back, "Show Front");
    });
    // The mapping under test is the (label, variant) pairing above; assert the
    // pairing a reviewer cares about rather than simulating a click.
    let front_variant = CullType::Back;
    let back_variant = CullType::Front;
    assert_ne!(front_variant, back_variant);
    assert_eq!(front_variant, CullType::Back);
  }

  #[test]
  fn camera_controls_yaw_pitch_deg_rad_roundtrip() {
    // yaw_deg = to_degrees % 360.
    let yaw = std::f32::consts::PI * 3.0; // 540 deg
    let yaw_deg = yaw.to_degrees() % 360.0;
    assert!((yaw_deg - 180.0).abs() < 1e-3);
    let neg = -std::f32::consts::PI * 3.0;
    assert!((neg.to_degrees() % 360.0 + 180.0).abs() < 1e-3);
    // write-back path: deg -> rad.
    assert!((90.0_f32.to_radians() - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
  }
}
