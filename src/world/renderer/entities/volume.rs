//! Echoes actors whose shape is something other than their `renderBounds`.

use glam::{Mat4, Vec3};

use crate::ctx::Ctx;
use crate::mem::math_utils::read_transform_member;
use crate::structs::prime_structs::GameInstance;

use super::super::WorldRenderer;
use super::trigger::{TriggerShape, trigger_color};
use super::{read_vec3_at, walk_member};

/// The actor's shape, and the transform that places it in the world. `None` if it has
/// none right now.
fn volume_shape(ctx: &Ctx, entity: &GameInstance) -> Option<(TriggerShape, Mat4)> {
  let transform = read_transform_member(ctx, entity, "transform")?;
  let pos = transform.w_axis.truncate();

  if let Some(extents) = read_vec3_at(ctx, entity, &["extents"]) {
    return Some((TriggerShape::Box(-extents, extents), transform));
  }
  if let Some(radius) = entity.get_member(ctx, "radius") {
    // A zero radius would make the transform singular, and the normals NaN.
    let radius = radius.read_f32(ctx)?.max(1e-3);
    let xf = Mat4::from_translation(pos) * Mat4::from_scale(Vec3::splat(radius));
    return Some((TriggerShape::UnitSphere, xf));
  }
  // `CScriptGrapplePoint::GetTouchBounds` has no member behind it.
  if entity.extends_class(ctx, "CScriptGrapplePoint") {
    let half = Vec3::splat(0.5);
    return Some((TriggerShape::Box(-half, half), Mat4::from_translation(pos)));
  }
  if let Some(mut bounds) = entity.get_member(ctx, "touchBounds") {
    if let Some(valid) = bounds.get_member(ctx, "valid") {
      if !valid.read_bool(ctx)? {
        return None;
      }
      bounds = bounds.get_member(ctx, "value")?;
    }
    let min = read_vec3_at(ctx, &bounds, &["min"])?;
    let max = read_vec3_at(ctx, &bounds, &["max"])?;
    return Some((TriggerShape::Box(min, max), Mat4::IDENTITY));
  }
  let bounds = walk_member(ctx, entity, &["bounds"])?;
  let min = read_vec3_at(ctx, &bounds, &["min"])?;
  let max = read_vec3_at(ctx, &bounds, &["max"])?;
  Some((TriggerShape::Box(min, max), Mat4::from_translation(pos)))
}

impl WorldRenderer {
  /// Returns whether the actor had a shape to draw.
  pub fn draw_volume(&mut self, ctx: &Ctx, entity: &GameInstance, is_highlighted: bool) -> bool {
    let Some((shape, transform)) = volume_shape(ctx, entity) else {
      return false;
    };
    let color = trigger_color(false, None, is_highlighted);
    self.draw_shape(shape, transform, color);
    true
  }
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeMap;

  use super::*;
  use crate::mem::game_object_utils::get_all_objects;
  use crate::mem::game_version::GameVersion;
  use crate::test_support::{
    load_defs_for, load_mem1_echoes, load_mem1_echoes_gyro, load_mem1_echoes_hive_gyro,
    load_mem1_echoes_room, sorted_list_bounds,
  };

  fn world_bounds(shape: TriggerShape, transform: Mat4) -> (Vec3, Vec3) {
    let (min, max) = match shape {
      TriggerShape::Box(min, max) => (min, max),
      TriggerShape::UnitSphere | TriggerShape::UnitCylinder => (Vec3::NEG_ONE, Vec3::ONE),
    };
    (0..8)
      .map(|i| {
        let pick = |bit: usize, lo: f32, hi: f32| if i & bit == 0 { lo } else { hi };
        transform.transform_point3(Vec3::new(
          pick(1, min.x, max.x),
          pick(2, min.y, max.y),
          pick(4, min.z, max.z),
        ))
      })
      .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), c| {
        (lo.min(c), hi.max(c))
      })
  }

  /// The game keeps every actor's touch bounds in its sorted lists.
  #[test]
  fn echoes_volumes_match_the_games_sorted_lists() {
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    let mut checked = BTreeMap::new();
    let mut dumps = 0;
    for mem in [
      load_mem1_echoes(),
      load_mem1_echoes_gyro(),
      load_mem1_echoes_hive_gyro(),
      load_mem1_echoes_room("watch_station"),
      load_mem1_echoes_room("sanc_entrance_2"),
    ]
    .into_iter()
    .flatten()
    {
      dumps += 1;
      let ctx = Ctx::new(&structs, &mem, version);
      let listed = sorted_list_bounds(&ctx);

      for entity in get_all_objects(&ctx).values() {
        if super::super::classify(&ctx, entity) != Some(super::super::EntityKind::Volume) {
          continue;
        }
        let Some(&(want_min, want_max)) = listed.get(&entity.address) else {
          continue;
        };
        let (shape, transform) = volume_shape(&ctx, entity)
          .unwrap_or_else(|| panic!("{}: listed, but no shape", entity.type_name));
        let (mut got_min, mut got_max) = world_bounds(shape, transform);
        // The game only lists a repulsor's position, not its radius.
        if shape == TriggerShape::UnitSphere {
          let center = (got_min + got_max) / 2.0;
          (got_min, got_max) = (center, center);
        }
        assert!(
          got_min.abs_diff_eq(want_min, 0.01) && got_max.abs_diff_eq(want_max, 0.01),
          "{}: {got_min}..{got_max}, the game has {want_min}..{want_max}",
          entity.type_name
        );
        *checked.entry(entity.type_name.to_string()).or_insert(0) += 1;
      }
    }
    println!("{checked:?}");
    if dumps == 5 {
      assert!(!checked.is_empty());
    }
  }
}
