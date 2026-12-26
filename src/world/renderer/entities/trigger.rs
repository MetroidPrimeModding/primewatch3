use glam::{Mat4, Vec3, Vec4};

use crate::ctx::Ctx;
use crate::gl::shapes;
use crate::mem::game_version::Game;
use crate::mem::math_utils::read_transform_member;
use crate::structs::prime_structs::GameInstance;

use super::super::WorldRenderer;
use super::read_vec3_at;

/// `triggerFlags` using Prime 1's bits, which [`trigger_render_flags`] also uses.
pub fn trigger_flags(ctx: &Ctx, entity: &GameInstance) -> u32 {
  let flags = entity
    .get_member(ctx, "triggerFlags")
    .and_then(|m| m.read_u32(ctx))
    .unwrap_or(0);
  match ctx.version.game() {
    Game::Prime1 => flags,
    Game::Echoes => echoes_to_prime1_flags(flags),
  }
}

fn echoes_to_prime1_flags(flags: u32) -> u32 {
  const MORPHED: u32 = 0x2;
  const UNMORPHED: u32 = 0x4;
  let mut res = 0;
  // Echoes' constructor replaces DetectPlayer with these.
  if flags & (MORPHED | UNMORPHED) == MORPHED | UNMORPHED {
    res |= 0x1;
  }
  for (echoes, prime1) in [
    (0x1, 0x1),
    (MORPHED, 0x1000),
    (UNMORPHED, 0x10000),
    (0x8000, 0x2),
    (0x10000, 0x800),
    (0x20000, 0x2000),
    (0x40000, 0x8000),
    (0x80000, 0x4000),
    (0x100000, 0x20000),
    (0x200000, 0x4),
    (0x400000, 0x40),
    (0x800000, 0x80),
    // Boost ball, spider ball and screw attack.
    (0x1000000, 0x1000),
    (0x8000000, 0x1000),
    (0x10000000, 0x1),
  ] {
    if flags & echoes != 0 {
      res |= prime1;
    }
  }
  res
}

/// The trigger's shape, and the transform that places it in the world.
fn trigger_shape(ctx: &Ctx, entity: &GameInstance) -> Option<(TriggerShape, Mat4)> {
  let transform = read_transform_member(ctx, entity, "transform")?;
  if let Some(extents) = read_vec3_at(ctx, entity, &["extents"]) {
    return Some((TriggerShape::Box(-extents, extents), transform));
  }
  if let Some(radii) = read_vec3_at(ctx, entity, &["scale"]) {
    let shape = match entity.get_member(ctx, "shape")?.read_u32(ctx)? {
      0 => TriggerShape::UnitSphere,
      _ => TriggerShape::UnitCylinder,
    };
    // A zero radius would make the transform singular, and the normals NaN.
    let radii = radii.max(Vec3::splat(1e-3));
    return Some((shape, transform * Mat4::from_scale(radii)));
  }
  let min = read_vec3_at(ctx, entity, &["bounds", "min"])?;
  let max = read_vec3_at(ctx, entity, &["bounds", "max"])?;
  Some((TriggerShape::Box(min, max), transform))
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum TriggerShape {
  Box(Vec3, Vec3),
  UnitSphere,
  UnitCylinder,
}

/// Trigger render flags from the menu config; `detect_projectiles`
/// fans out to all seven projectile bits.
pub fn trigger_render_flags(c: &super::super::types::TriggerRenderConfig) -> u32 {
  let mut f = 0u32;
  if c.detect_player {
    f |= 0x1;
  }
  if c.detect_ai {
    f |= 0x2;
  }
  if c.detect_projectiles {
    f |= 0x4 | 0x8 | 0x10 | 0x20 | 0x100 | 0x200 | 0x400;
  }
  if c.detect_bombs {
    f |= 0x40;
  }
  if c.detect_power_bombs {
    f |= 0x80;
  }
  if c.kill_on_enter {
    f |= 0x800;
  }
  if c.detect_morphed_player {
    f |= 0x1000;
  }
  if c.use_collision_impulses {
    f |= 0x2000;
  }
  if c.detect_camera {
    f |= 0x4000;
  }
  if c.use_boolean_intersection {
    f |= 0x8000;
  }
  if c.detect_unmorphed_player {
    f |= 0x10000;
  }
  if c.block_environmental_effects {
    f |= 0x20000;
  }
  f
}

/// Trigger colour ladder: default white, water tint, highlight red —
/// highlight always wins.
pub fn trigger_color(is_water: bool, is_highlighted: bool) -> Vec4 {
  let mut color = Vec4::new(1.0, 1.0, 1.0, 0.5);
  if is_water {
    color = Vec4::new(0.5, 0.5, 1.0, 0.5);
  }
  if is_highlighted {
    color = Vec4::new(1.0, 0.0, 0.0, 0.5);
  }
  color
}

impl WorldRenderer {
  pub fn draw_trigger(&mut self, ctx: &Ctx, entity: &GameInstance, is_highlighted: bool) {
    let Some((shape, transform)) = trigger_shape(ctx, entity) else {
      return;
    };
    let color = trigger_color(entity.extends_class(ctx, "CScriptWater"), is_highlighted);
    self.translucent_render_buff.set_transform(transform);
    self.translucent_render_buff.add_tris(&match shape {
      TriggerShape::Box(min, max) => shapes::generate_cube(min, max, color),
      TriggerShape::UnitSphere => shapes::generate_sphere(Vec3::ZERO, 1.0, color),
      TriggerShape::UnitCylinder => shapes::generate_unit_cylinder(color),
    });
  }
}

#[cfg(test)]
mod tests {
  use super::super::super::types::TriggerRenderConfig;
  use super::*;
  use crate::mem::game_object_utils::get_all_objects;
  use crate::mem::game_version::GameVersion;
  use crate::test_support::{load_defs_for, load_mem1_echoes_gyro};

  #[test]
  fn trigger_render_flags_default_config() {
    // Defaults: detect_player + detect_unmorphed_player -> 0x1 | 0x10000.
    let f = trigger_render_flags(&TriggerRenderConfig::default());
    assert_eq!(f, 0x1 | 0x10000);
  }

  #[test]
  fn trigger_render_flags_projectiles_fan_out() {
    let cfg = TriggerRenderConfig {
      detect_player: false,
      detect_unmorphed_player: false,
      detect_projectiles: true,
      ..TriggerRenderConfig::default()
    };
    assert_eq!(
      trigger_render_flags(&cfg),
      0x4 | 0x8 | 0x10 | 0x20 | 0x100 | 0x200 | 0x400
    );
  }

  #[test]
  fn trigger_render_flags_all_bits() {
    let cfg = TriggerRenderConfig {
      detect_player: true,
      detect_ai: true,
      detect_projectiles: true,
      detect_bombs: true,
      detect_power_bombs: true,
      kill_on_enter: true,
      detect_morphed_player: true,
      use_collision_impulses: true,
      detect_camera: true,
      use_boolean_intersection: true,
      detect_unmorphed_player: true,
      block_environmental_effects: true,
      water: true,
      docks: true,
    };
    assert_eq!(trigger_render_flags(&cfg), 0x3FFFF);
  }

  #[test]
  fn echoes_flags_translate_to_prime_1s() {
    // What a DetectPlayer trigger's flags are after its constructor.
    assert_eq!(echoes_to_prime1_flags(0x1000_0006), 0x1 | 0x1000 | 0x10000);
    // Morph ball only: not shown as a trigger for any player.
    assert_eq!(echoes_to_prime1_flags(0x2), 0x1000);
    assert_eq!(echoes_to_prime1_flags(0x8000 | 0x200000), 0x2 | 0x4);
    assert_eq!(echoes_to_prime1_flags(0), 0);
  }

  /// The game works out `mWorldBounds` from the same shape.
  #[test]
  fn echoes_trigger_shapes_fill_the_games_world_bounds() {
    let Some(mem) = load_mem1_echoes_gyro() else {
      return;
    };
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    let ctx = Ctx::new(&structs, &mem, version);
    let mut boxes = 0;
    let mut spheres = 0;
    for entity in get_all_objects(&ctx).values() {
      let Some(want_min) = read_vec3_at(&ctx, entity, &["worldBounds", "min"]) else {
        continue;
      };
      let want_max = read_vec3_at(&ctx, entity, &["worldBounds", "max"]).unwrap();
      let (shape, transform) = trigger_shape(&ctx, entity).unwrap();
      let (min, max) = match shape {
        TriggerShape::Box(min, max) => {
          boxes += 1;
          (min, max)
        }
        TriggerShape::UnitSphere | TriggerShape::UnitCylinder => {
          spheres += 1;
          (Vec3::NEG_ONE, Vec3::ONE)
        }
      };
      let corners = (0..8).map(|i| {
        let pick = |bit: usize, lo: f32, hi: f32| if i & bit == 0 { lo } else { hi };
        transform.transform_point3(Vec3::new(
          pick(1, min.x, max.x),
          pick(2, min.y, max.y),
          pick(4, min.z, max.z),
        ))
      });
      let (got_min, got_max) = corners.fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), c| {
        (lo.min(c), hi.max(c))
      });
      assert!(
        got_min.abs_diff_eq(want_min, 0.01) && got_max.abs_diff_eq(want_max, 0.01),
        "{}: {got_min}..{got_max}, the game has {want_min}..{want_max}",
        entity.type_name
      );
    }
    assert_eq!((boxes, spheres), (23, 2));
  }

  #[test]
  fn trigger_color_precedence() {
    // default white
    assert_eq!(trigger_color(false, false), Vec4::new(1.0, 1.0, 1.0, 0.5));
    // water tint
    assert_eq!(trigger_color(true, false), Vec4::new(0.5, 0.5, 1.0, 0.5));
    // highlight wins over water
    assert_eq!(trigger_color(true, true), Vec4::new(1.0, 0.0, 0.0, 0.5));
    assert_eq!(trigger_color(false, true), Vec4::new(1.0, 0.0, 0.0, 0.5));
  }
}
