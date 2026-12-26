//! Echoes swarms: one entity with many bodies, each drawn as a small box.

use glam::{Vec3, Vec4};

use crate::ctx::Ctx;
use crate::gl::shapes;
use crate::mem::math_utils::read_transform_member;
use crate::structs::prime_structs::GameInstance;

use super::super::WorldRenderer;
use super::read_vec3_at;

const FISH_HALF_SIZE: f32 = 0.15;
const WEED_HALF_WIDTH: f32 = 0.2;
const WEED_HEIGHT: f32 = 1.5;

struct Body {
  min: Vec3,
  max: Vec3,
  /// A snake weed that has sunk out of the way, so doesn't hurt.
  lowered: bool,
}

/// The live bodies of a swarm, in world space.
fn swarm_bodies(ctx: &Ctx, entity: &GameInstance) -> Vec<Body> {
  let Some(boids) = entity.get_member(ctx, "boids") else {
    return Vec::new();
  };
  let count = boids.get_member(ctx, "count").and_then(|m| m.read_u32(ctx));
  let (Some(count), Some(first)) = (count, boids.get_member(ctx, "first")) else {
    return Vec::new();
  };
  let radius = entity
    .get_member(ctx, "boidRadius")
    .and_then(|m| m.read_f32(ctx));

  // The limit is against a bad read.
  (0..count.min(1024))
    .filter_map(|i| {
      let boid = first.element(ctx, i);
      let active = boid.get_member(ctx, "active");
      if active.and_then(|m| m.read_bool(ctx)) == Some(false) {
        return None;
      }
      if let Some(state) = boid.get_member(ctx, "state") {
        let depth = boid.get_member(ctx, "depth")?.read_f32(ctx)?;
        let base = read_vec3_at(ctx, &boid, &["position"])? - Vec3::Z * depth;
        let half = Vec3::new(WEED_HALF_WIDTH, WEED_HALF_WIDTH, 0.0);
        return Some(Body {
          min: base - half,
          max: base + half + Vec3::Z * WEED_HEIGHT,
          // `Lowered` or `Lowering`.
          lowered: state.read_u32(ctx)? >= 2,
        });
      }
      let (center, half) = match read_transform_member(ctx, &boid, "transform") {
        Some(transform) => (transform.w_axis.truncate(), radius?),
        None => (
          read_vec3_at(ctx, &boid, &["position"])?,
          FISH_HALF_SIZE * boid.get_member(ctx, "scale")?.read_f32(ctx)?,
        ),
      };
      Some(Body {
        min: center - Vec3::splat(half),
        max: center + Vec3::splat(half),
        lowered: false,
      })
    })
    .collect()
}

/// The Ing snatching swarm has no separate bodies, only a box that hurts while it has one.
fn swarm_touch_box(ctx: &Ctx, entity: &GameInstance) -> Option<Body> {
  if !entity.extends_class(ctx, "CIngSnatchingSwarm") {
    return None;
  }
  let bounds = entity.get_member(ctx, "touchBounds")?;
  if !bounds.get_member(ctx, "valid")?.read_bool(ctx)? {
    return None;
  }
  let bounds = bounds.get_member(ctx, "value")?;
  Some(Body {
    min: read_vec3_at(ctx, &bounds, &["min"])?,
    max: read_vec3_at(ctx, &bounds, &["max"])?,
    lowered: false,
  })
}

impl WorldRenderer {
  pub fn draw_swarm(&mut self, ctx: &Ctx, entity: &GameInstance, is_highlighted: bool) {
    let mut bodies = swarm_bodies(ctx, entity);
    bodies.extend(swarm_touch_box(ctx, entity));
    self
      .translucent_render_buff
      .set_transform(glam::Mat4::IDENTITY);
    for body in bodies {
      let color = if is_highlighted {
        Vec4::new(1.0, 0.0, 0.0, 0.6)
      } else if body.lowered {
        Vec4::new(0.45, 0.25, 0.45, 0.4)
      } else {
        Vec4::new(1.0, 0.35, 0.9, 0.6)
      };
      self
        .translucent_render_buff
        .add_tris(&shapes::generate_cube(body.min, body.max, color));
    }
  }
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeMap;

  use super::*;
  use crate::mem::game_object_utils::get_all_objects;
  use crate::mem::game_version::GameVersion;
  use crate::test_support::{load_defs_for, load_mem1_echoes_room, sorted_list_bounds};

  /// The game keeps each swarm's bounds in its sorted lists, so its bodies must be inside
  /// them. A snake weed patch's are its weeds, padded by the damage radius.
  #[test]
  fn echoes_swarm_bodies_are_inside_the_games_bounds() {
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    let mut checked = BTreeMap::new();
    let mut dumps = 0;
    for room in [
      "torvus_lagoon",
      "hive_tunnel",
      "reliquary_access",
      "sanc_entrance",
      "collapsed_trooper_security_station",
    ] {
      let Some(mem) = load_mem1_echoes_room(room) else {
        continue;
      };
      dumps += 1;
      let ctx = Ctx::new(&structs, &mem, version);
      let listed = sorted_list_bounds(&ctx);

      for entity in get_all_objects(&ctx).values() {
        let bodies = swarm_bodies(&ctx, entity);
        if bodies.is_empty() {
          continue;
        }
        let name = &entity.type_name;
        let (min, max) = listed[&entity.address];
        let lo = bodies
          .iter()
          .fold(Vec3::MAX, |v, b| v.min((b.min + b.max) / 2.0));
        let hi = bodies
          .iter()
          .fold(Vec3::MIN, |v, b| v.max((b.min + b.max) / 2.0));
        if let Some(radius) = entity.get_member(&ctx, "weaponDamageRadius") {
          let radius = Vec3::splat(radius.read_f32(&ctx).expect("radius"));
          let positions: Vec<Vec3> = bodies
            .iter()
            .map(|b| ((b.min + b.max) / 2.0).with_z(b.min.z))
            .collect();
          let lo = positions.iter().fold(Vec3::MAX, |v, &p| v.min(p));
          let hi = positions.iter().fold(Vec3::MIN, |v, &p| v.max(p));
          assert!(
            (lo - radius).abs_diff_eq(min, 0.01) && (hi + radius).abs_diff_eq(max, 0.01),
            "{name}: {lo}..{hi}, the game has {min}..{max}"
          );
        } else {
          assert!(
            lo.cmpge(min - 0.5).all() && hi.cmple(max + 0.5).all(),
            "{name}: {lo}..{hi}, the game has {min}..{max}"
          );
        }
        *checked.entry(name.to_string()).or_insert(0) += 1;
      }
    }
    println!("{checked:?}");
    if dumps == 5 {
      assert_eq!(checked.len(), 6, "{checked:?}");
    }
  }
}
