use glam::{Mat4, Vec3, Vec4};

use crate::ctx::Ctx;
use crate::gl::shapes;
use crate::mem::game_version::Game;
use crate::mem::math_utils::read_transform_member;
use crate::structs::prime_structs::GameInstance;
use crate::world::collision_mesh::{CMaterialList, collision_box_verts, collision_sphere_verts};
use crate::world::platform_collision::{
  load_obb_group_meshes, load_runtime_obb_group_meshes, obb_group_container_addr,
};

use super::super::{ObbHullInstance, WorldRenderer};
use super::{is_degenerate_bbox, is_solid, read_vec3_at, walk_member};

/// A handful of `CPhysicsActor` subclasses override `GetCollisionPrimitive` to
/// return a member primitive rather than the base `x1c0` `CAABBPrimitive`. Each
/// entry is `(class name, member name, shape)`; the AI collision pass walks this
/// most-derived class first.
const PRIME1_OVERRIDDEN_PRIMITIVES: &[(&str, &str, PrimShape)] = &[
  ("CWarWasp", "collisionSphere", PrimShape::Sphere),
  ("CBabygoth", "collisionAABox", PrimShape::AABox),
  ("CIceSheegoth", "collisionAABox", PrimShape::AABox),
  ("CPuddleSpore", "collisionAABox", PrimShape::AABox),
  ("CMetroid", "collisionSphere", PrimShape::Sphere),
  // `CElitePirate` also covers `COmegaPirate` (inherits `x738_collisionAabb`).
  ("CElitePirate", "collisionAABox", PrimShape::AABox),
  // `CDrone` also has an `x834_28` fall-back-to-base flag, but the decomp never
  // sets it, so the sphere is always effective.
  ("CDrone", "collisionSphere", PrimShape::Sphere),
  // `dcln`-backed OBB tree group (same walk as `CScriptPlatform::treeGroup`).
  ("CPuddleToadGamma", "collisionTreePrim", PrimShape::Obb),
  // Base class — keep last; `CParasite` / `CSeedling` inherit it unchanged.
  ("CWallWalker", "collisionSphere", PrimShape::Sphere),
];

const ECHOES_OVERRIDDEN_PRIMITIVES: &[(&str, &str, PrimShape)] = &[
  ("CWallCrawler", "collisionSphere", PrimShape::Sphere),
  ("CMetroid", "collisionSphere", PrimShape::Sphere),
  ("CElitePirate", "collisionAABox", PrimShape::AABox),
  ("CGunTurretBase", "collisionAABox", PrimShape::AABox),
  ("CSporbTop", "collisionSphere", PrimShape::Sphere),
  ("CSporbProjectile", "collisionSphere", PrimShape::Sphere),
  ("CSporbNeedle", "collisionSphere", PrimShape::Sphere),
  ("CBoostBallGuardian", "collisionSphere", PrimShape::Sphere),
  // Only during the dive attack, see `is_overridden_now`.
  ("CDarkSamus", "collisionAABox", PrimShape::AABox),
  (
    "CScriptDestructibleBarrier",
    "collision",
    PrimShape::RuntimeObb,
  ),
];

/// Whether the class's override is in effect, rather than falling back to the base box.
fn is_overridden_now(ctx: &Ctx, entity: &GameInstance, shape: PrimShape) -> bool {
  if ctx.version.game() != Game::Echoes {
    return true;
  }
  if shape == PrimShape::RuntimeObb {
    return walk_member(ctx, entity, &["collision", "value"]).is_some_and(|m| m.address != 0);
  }
  if entity.extends_class(ctx, "CDarkSamus") {
    return is_dark_samus_diving(ctx, entity).unwrap_or(false);
  }
  true
}

/// The conditions in `CDarkSamus::GetCollisionPrimitive`.
fn is_dark_samus_diving(ctx: &Ctx, entity: &GameInstance) -> Option<bool> {
  const DIVE_ATTACK: u32 = 0x20;
  const MAX_DISTANCE: f32 = 16.0;
  let action = entity.get_member(ctx, "currentAction")?.read_u32(ctx)?;
  let rebounding = entity.get_member(ctx, "diveRebounding")?.read_bool(ctx)?;
  let target = read_vec3_at(ctx, entity, &["diveTarget"])?;
  let pos = read_transform_member(ctx, entity, "transform")?
    .w_axis
    .truncate();
  Some(action == DIVE_ATTACK && !rebounding && pos.distance(target) < MAX_DISTANCE)
}

/// Whether the `CCollisionPrimitive` member's material list has `Solid`.
fn is_solid_primitive(ctx: &Ctx, entity: &GameInstance, member: &str) -> bool {
  walk_member(ctx, entity, &[member, "material"])
    .and_then(|m| m.read_u64(ctx))
    .is_some_and(|mask| CMaterialList(mask).contains(CMaterialList::solid(ctx.version.game())))
}

/// A `CMinorIng` hangs its box from a bone of its model, so take the world-space one it
/// saved, chosen by form as `CMinorIng::GetTouchBounds` does. `None` until its first think.
fn minor_ing_bounds(ctx: &Ctx, entity: &GameInstance) -> Option<(Vec3, Vec3)> {
  const PUDDLE: u32 = 1;
  let form = entity.get_member(ctx, "form")?.read_u32(ctx)?;
  let member = if form == PUDDLE {
    "puddleBounds"
  } else {
    "bodyBounds"
  };
  let bounds = entity.get_member(ctx, member)?;
  if !bounds.get_member(ctx, "valid")?.read_bool(ctx)? {
    return None;
  }
  Some((
    read_vec3_at(ctx, &bounds, &["value", "min"])?,
    read_vec3_at(ctx, &bounds, &["value", "max"])?,
  ))
}

fn overridden_collision_primitives(
  game: Game,
) -> &'static [(&'static str, &'static str, PrimShape)] {
  match game {
    Game::Prime1 => PRIME1_OVERRIDDEN_PRIMITIVES,
    Game::Echoes => ECHOES_OVERRIDDEN_PRIMITIVES,
  }
}

#[derive(Clone, Copy, PartialEq)]
enum PrimShape {
  AABox,
  Sphere,
  Obb,
  /// A hull the game builds and replaces while running, placed by `renderXf`.
  RuntimeObb,
}

/// Physics-actor bounding-box fallback chain: `collisionPrimitive`
/// aabb (`pos`-offset) -> `baseBoundingBox` (`pos`-offset) -> `renderBounds`
/// (**no** `pos` offset).
pub fn physics_actor_bbox(
  pos: Vec3,
  collision_primitive: (Vec3, Vec3),
  base_bounding_box: (Vec3, Vec3),
  render_bounds: (Vec3, Vec3),
) -> (Vec3, Vec3) {
  let (mut min, mut max) = (pos + collision_primitive.0, pos + collision_primitive.1);
  if is_degenerate_bbox(min, max) {
    min = pos + base_bounding_box.0;
    max = pos + base_bounding_box.1;
  }
  if is_degenerate_bbox(min, max) {
    min = render_bounds.0;
    max = render_bounds.1;
  }
  (min, max)
}

/// The world box of a box or sphere primitive held in `entity.<member>`.
fn primitive_bounds(
  ctx: &Ctx,
  entity: &GameInstance,
  member: &str,
  shape: PrimShape,
) -> Option<(Vec3, Vec3)> {
  let pos = read_transform_member(ctx, entity, "transform")?
    .w_axis
    .truncate()
    + read_vec3_at(ctx, entity, &["primitiveOffset"]).unwrap_or(Vec3::ZERO);
  match shape {
    PrimShape::AABox => {
      let min = read_vec3_at(ctx, entity, &[member, "aabb", "min"])?;
      let max = read_vec3_at(ctx, entity, &[member, "aabb", "max"])?;
      Some((pos + min, pos + max))
    }
    PrimShape::Sphere => {
      let center = pos + read_vec3_at(ctx, entity, &[member, "sphere", "origin"])?;
      let radius = walk_member(ctx, entity, &[member, "sphere", "radius"])?.read_f32(ctx)?;
      Some((center - Vec3::splat(radius), center + Vec3::splat(radius)))
    }
    PrimShape::Obb | PrimShape::RuntimeObb => None,
  }
}

impl WorldRenderer {
  /// The actor's collision primitive (`x1c0_collisionPrimitive`, a
  /// `CCollidableAABox`) drawn as opaque, standability-tinted, wireframed
  /// geometry — the same look as the area collision mesh — so physics actors
  /// read as solid collision rather than a translucent debug box.
  ///
  /// World box = the local primitive AABB shifted by `translation +
  /// primitiveOffset`; `primitiveOffset` (`CPhysicsActor::GetPrimitiveTransform`)
  /// is `Zero` for most actors. Draws nothing when the primitive is degenerate
  /// (the actor has no real collision hull).
  ///
  /// Subclasses with a richer representation (e.g. `CScriptPlatform`'s
  /// `COBBTree`) draw that instead and skip this.
  pub fn draw_physics_actor_collision(
    &mut self,
    ctx: &Ctx,
    entity: &GameInstance,
    is_highlighted: bool,
  ) {
    if !is_solid(ctx, entity) {
      return;
    }

    let Some(transform) = read_transform_member(ctx, entity, "transform") else {
      return;
    };
    let pos = transform.w_axis.truncate();
    let offset = read_vec3_at(ctx, entity, &["primitiveOffset"]).unwrap_or(Vec3::ZERO);

    let Some(cp_min) = read_vec3_at(ctx, entity, &["collisionPrimitive", "aabb", "min"]) else {
      return;
    };
    let Some(cp_max) = read_vec3_at(ctx, entity, &["collisionPrimitive", "aabb", "max"]) else {
      return;
    };
    self.draw_collision_aabox(pos + offset + cp_min, pos + offset + cp_max, is_highlighted);
  }

  /// The overridden `GetCollisionPrimitive` primitive for the
  /// [`overridden_collision_primitives`] classes (`CWarWasp`, `CBabygoth`,
  /// `CPuddleToadGamma`, …), drawn in the same solid, standability-tinted style
  /// as [`Self::draw_physics_actor_collision`].
  ///
  /// Returns whether an override applies, drawn or not. If it doesn't, the
  /// actor's collision is the base box.
  ///
  /// Placement follows each class's `GetPrimitiveTransform`: the box / sphere
  /// classes inherit `CPhysicsActor`'s (translation + `primitiveOffset`, no
  /// rotation), but `CPuddleToadGamma` overrides it to the full actor transform
  /// (like `CScriptPlatform`), so its OBB hull rotates with the actor.
  pub fn draw_overridden_collision(
    &mut self,
    ctx: &Ctx,
    entity: &GameInstance,
    is_highlighted: bool,
  ) -> bool {
    if entity.extends_class(ctx, "CMinorIng") {
      if is_solid_primitive(ctx, entity, "collisionPrimitive")
        && let Some((min, max)) = minor_ing_bounds(ctx, entity)
      {
        self.draw_collision_aabox(min, max, is_highlighted);
      }
      return true;
    }
    let Some(&(_, member, shape)) = overridden_collision_primitives(ctx.version.game())
      .iter()
      .find(|(class, ..)| entity.extends_class(ctx, class))
    else {
      return false;
    };
    if !is_overridden_now(ctx, entity, shape) {
      return false;
    }
    self.draw_override(ctx, entity, member, shape, is_highlighted);
    true
  }

  fn draw_override(
    &mut self,
    ctx: &Ctx,
    entity: &GameInstance,
    member: &'static str,
    shape: PrimShape,
    is_highlighted: bool,
  ) {
    if shape == PrimShape::RuntimeObb {
      if is_solid(ctx, entity) {
        self.draw_runtime_hull(ctx, entity, member, is_highlighted);
      }
      return;
    }

    // Same `kMT_Solid` gate as `draw_physics_actor_collision` — a patterned
    // enemy drops the flag when dead / frozen and then isn't solid collision.
    // The OBB group carries its material one pointer deeper; skip the gate for
    // it, as `draw_platform_collision` does for the identical `treeGroup`.
    if shape != PrimShape::Obb && !is_solid_primitive(ctx, entity, member) {
      return;
    }

    match shape {
      PrimShape::AABox => {
        if let Some((min, max)) = primitive_bounds(ctx, entity, member, shape) {
          self.draw_collision_aabox(min, max, is_highlighted);
        }
      }
      PrimShape::Sphere => {
        if let Some((min, max)) = primitive_bounds(ctx, entity, member, shape) {
          self.draw_collision_sphere((min + max) / 2.0, (max.x - min.x) / 2.0, is_highlighted);
        }
      }
      PrimShape::Obb => {
        // `CPuddleToadGamma::GetPrimitiveTransform` is the full actor transform
        // plus `primitiveOffset` — the model-space hull rotates with the actor.
        let Some(mut xf) = read_transform_member(ctx, entity, "transform") else {
          return;
        };
        xf.w_axis += read_vec3_at(ctx, entity, &["primitiveOffset"])
          .unwrap_or(Vec3::ZERO)
          .extend(0.0);
        self.sync_obb_hull(ctx, entity, member, xf, is_highlighted);
      }
      PrimShape::RuntimeObb => unreachable!("handled above"),
    }
  }

  /// Read and drawn anew each frame: the game rebuilds these hulls, possibly at the same
  /// address, so [`Self::sync_obb_hull`]'s cache would go stale.
  fn draw_runtime_hull(
    &mut self,
    ctx: &Ctx,
    entity: &GameInstance,
    member: &str,
    is_highlighted: bool,
  ) {
    let Some(transform) = read_transform_member(ctx, entity, "renderXf") else {
      return;
    };
    let Some(meshes) = load_runtime_obb_group_meshes(ctx, entity, member) else {
      return;
    };
    self.render_buff.set_transform(transform);
    for mesh in meshes {
      self.render_buff.add_tris(&mesh.verts);
      if is_highlighted {
        self.render_buff.add_lines(&shapes::generate_cube_lines(
          mesh.min,
          mesh.max,
          Vec4::new(1.0, 0.0, 0.0, 1.0),
        ));
      }
    }
    self.render_buff.set_transform(Mat4::IDENTITY);
  }

  /// Ensure the OBB hull geometry behind `owner.<member>` is cached
  /// (`obb_mesh_cache`, keyed by container address — built once, the container
  /// is immutable static data and may be shared by other owners), record/refresh
  /// this owner's pose in `obb_instances` (keyed by `(owner address, member)` —
  /// see [`ObbHullInstance`] for why the container address alone can't identify
  /// an instance), and mark the instance live for this frame's eviction pass.
  ///
  /// The hull tris are drawn from the world-space GPU cache in
  /// [`WorldRenderer::render`]; the red bounds box for a highlighted entity is
  /// added to the immediate buffer here (it tracks the live transform). Returns
  /// whether a hull is present — the caller falls back to a simple primitive
  /// when it isn't.
  pub fn sync_obb_hull(
    &mut self,
    ctx: &Ctx,
    owner: &GameInstance,
    member: &'static str,
    transform: Mat4,
    is_highlighted: bool,
  ) -> bool {
    let Some(container) = obb_group_container_addr(ctx, owner, member) else {
      return false;
    };
    let instance_key = (owner.address, member);
    self.obb_hulls_seen.insert(instance_key);

    let meshes = match self.obb_mesh_cache.entry(container) {
      std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
      std::collections::hash_map::Entry::Vacant(e) => {
        let meshes = load_obb_group_meshes(ctx, owner, member).unwrap_or_default();
        if meshes.is_empty() {
          return false;
        }
        e.insert(meshes)
      }
    };

    if is_highlighted {
      let bounds: Vec<(Vec3, Vec3)> = meshes.iter().map(|m| (m.min, m.max)).collect();
      self.render_buff.set_transform(transform);
      for (min, max) in bounds {
        self.render_buff.add_lines(&shapes::generate_cube_lines(
          min,
          max,
          Vec4::new(1.0, 0.0, 0.0, 1.0),
        ));
      }
    }

    self.obb_instances.insert(
      instance_key,
      ObbHullInstance {
        container,
        transform,
      },
    );
    true
  }

  /// Solid, standability-tinted AABox (the shared tail of
  /// [`Self::draw_physics_actor_collision`] and the box arm of
  /// [`Self::draw_overridden_collision`]). No-ops on a degenerate box.
  fn draw_collision_aabox(&mut self, min: Vec3, max: Vec3, is_highlighted: bool) {
    if is_degenerate_bbox(min, max) {
      return;
    }
    self.render_buff.set_transform(Mat4::IDENTITY);
    self.render_buff.add_tris(&collision_box_verts(min, max));
    if is_highlighted {
      self.render_buff.add_lines(&shapes::generate_cube_lines(
        min,
        max,
        Vec4::new(1.0, 0.0, 0.0, 1.0),
      ));
    }
  }

  /// [`Self::draw_collision_aabox`] for a sphere primitive. The highlight is a
  /// red wireframe cube on the sphere's bounds (there is no sphere-line shape),
  /// matching the OBB highlight in `draw_collision_actor`.
  fn draw_collision_sphere(&mut self, center: Vec3, radius: f32, is_highlighted: bool) {
    if radius < 0.05 {
      return;
    }
    self.render_buff.set_transform(Mat4::IDENTITY);
    self
      .render_buff
      .add_tris(&collision_sphere_verts(center, radius));
    if is_highlighted {
      self.render_buff.add_lines(&shapes::generate_cube_lines(
        center - Vec3::splat(radius),
        center + Vec3::splat(radius),
        Vec4::new(1.0, 0.0, 0.0, 1.0),
      ));
    }
  }

  pub fn draw_physics_actor(&mut self, ctx: &Ctx, entity: &GameInstance, is_highlighted: bool) {
    let Some(transform) = read_transform_member(ctx, entity, "transform") else {
      return;
    };
    let pos = transform.w_axis.truncate();

    let Some(cp_min) = read_vec3_at(ctx, entity, &["collisionPrimitive", "aabb", "min"]) else {
      return;
    };
    let Some(cp_max) = read_vec3_at(ctx, entity, &["collisionPrimitive", "aabb", "max"]) else {
      return;
    };
    let Some(bb_min) = read_vec3_at(ctx, entity, &["baseBoundingBox", "min"]) else {
      return;
    };
    let Some(bb_max) = read_vec3_at(ctx, entity, &["baseBoundingBox", "max"]) else {
      return;
    };
    let Some(rb_min) = read_vec3_at(ctx, entity, &["renderBounds", "min"]) else {
      return;
    };
    let Some(rb_max) = read_vec3_at(ctx, entity, &["renderBounds", "max"]) else {
      return;
    };

    let (min, max) = physics_actor_bbox(pos, (cp_min, cp_max), (bb_min, bb_max), (rb_min, rb_max));

    self.draw_actor_box(transform, min, max, is_highlighted);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mem::game_object_utils::get_all_objects;
  use crate::mem::game_version::GameVersion;
  use crate::test_support::{approx, load_defs_for, load_mem1_echoes_room, sorted_list_bounds};

  type Bounds = (Vec3, Vec3);

  /// The dump's overridden actors of `class`: each one's primitive as drawn, and its entry
  /// in the game's sorted lists.
  fn overrides_in(ctx: &Ctx, class: &str) -> Vec<(GameInstance, Bounds, Option<Bounds>)> {
    let listed = sorted_list_bounds(ctx);
    let &(_, member, shape) = ECHOES_OVERRIDDEN_PRIMITIVES
      .iter()
      .find(|(name, ..)| *name == class)
      .unwrap();
    get_all_objects(ctx)
      .values()
      .filter(|entity| entity.extends_class(ctx, class) && is_overridden_now(ctx, entity, shape))
      .map(|entity| {
        let drawn = primitive_bounds(ctx, entity, member, shape).expect("readable primitive");
        (entity.clone(), drawn, listed.get(&entity.address).copied())
      })
      .collect()
  }

  /// `CStateManager::CalculateObjectBounds` lists a physics actor's touch bounds together
  /// with its bounding box. These classes make their touch bounds from the primitive, or
  /// (`CElitePirate`) have one that matches the bounding box.
  #[test]
  fn echoes_overridden_collision_matches_the_games_sorted_lists() {
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    // Whether the touch bounds turn with the actor, unlike collision, and how many axes to
    // compare. A turret's box follows its animation, so the list's copy goes stale on all
    // but X.
    for (room, class, rotated, axes) in [
      ("hive_portal_chamber", "CElitePirate", false, 3),
      (
        "collapsed_trooper_security_station",
        "CGunTurretBase",
        true,
        1,
      ),
      ("torvus_plaza_4", "CSporbTop", true, 3),
      ("torvus_plaza_4", "CSporbProjectile", true, 3),
      ("torvus_plaza_4", "CSporbNeedle", false, 3),
      ("dark_torvus_arena_2", "CBoostBallGuardian", false, 3),
    ] {
      let Some(mem) = load_mem1_echoes_room(room) else {
        continue;
      };
      let ctx = Ctx::new(&structs, &mem, version);
      let mut checked = 0;
      for (entity, (min, max), listed) in overrides_in(&ctx, class) {
        let Some(listed) = listed else {
          continue;
        };
        let transform = read_transform_member(&ctx, &entity, "transform").unwrap();
        let pos = transform.w_axis.truncate();
        let offset = read_vec3_at(&ctx, &entity, &["primitiveOffset"]).unwrap();
        let turn = if rotated {
          transform
        } else {
          Mat4::from_translation(pos + offset)
        };
        let local = (min - pos - offset, max - pos - offset);
        let touch = if (max - min).abs_diff_eq(Vec3::splat(max.x - min.x), 1e-3) {
          // A sphere, whose box stays square however the actor turns.
          let center = turn.transform_point3((local.0 + local.1) / 2.0);
          let half = (local.1 - local.0) / 2.0;
          (center - half, center + half)
        } else {
          (0..8)
            .map(|i| {
              let pick = |bit: usize, lo: f32, hi: f32| if i & bit == 0 { lo } else { hi };
              turn.transform_point3(Vec3::new(
                pick(1, local.0.x, local.1.x),
                pick(2, local.0.y, local.1.y),
                pick(4, local.0.z, local.1.z),
              ))
            })
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), c| {
              (lo.min(c), hi.max(c))
            })
        };
        // The list is only refreshed when the actor is flagged as moved, so it can lag.
        if touch.0.cmpgt(listed.1).any() || touch.1.cmplt(listed.0).any() {
          continue;
        }
        let want_min = touch
          .0
          .min(pos + offset + read_vec3_at(&ctx, &entity, &["baseBoundingBox", "min"]).unwrap());
        let want_max = touch
          .1
          .max(pos + offset + read_vec3_at(&ctx, &entity, &["baseBoundingBox", "max"]).unwrap());
        assert!(
          (0..axes).all(|i| (want_min[i] - listed.0[i]).abs() < 0.01
            && (want_max[i] - listed.1[i]).abs() < 0.01),
          "{class}: {want_min}..{want_max}, the game has {}..{}",
          listed.0,
          listed.1
        );
        checked += 1;
      }
      println!("{class}: {checked}");
      assert!(checked > 0, "{room}: no {class} to compare");
    }
  }

  /// These classes' touch bounds don't come from the primitive, so only its horizontal
  /// centre can be compared.
  #[test]
  fn echoes_overridden_spheres_are_centred_on_the_games_bounds() {
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    for (room, class, radius) in [
      ("collapsed_tunnel", "CWallCrawler", 0.675),
      ("phazon_grounds", "CMetroid", 0.9),
    ] {
      let Some(mem) = load_mem1_echoes_room(room) else {
        continue;
      };
      let ctx = Ctx::new(&structs, &mem, version);
      let found = overrides_in(&ctx, class);
      assert!(!found.is_empty(), "{room}: no {class}");
      for (_, (min, max), listed) in found {
        let listed = listed.expect("listed");
        assert!(((max.x - min.x) / 2.0 - radius).abs() < 1e-3);
        let offset = (min + max) / 2.0 - (listed.0 + listed.1) / 2.0;
        assert!(offset.truncate().length() < 0.01, "{class}: {offset}");
      }
    }
  }

  #[test]
  fn echoes_minor_ing_bounds_match_the_games_sorted_lists() {
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    let Some(mem) = load_mem1_echoes_room("base_access") else {
      return;
    };
    let ctx = Ctx::new(&structs, &mem, version);
    let listed = sorted_list_bounds(&ctx);
    let mut checked = 0;
    for entity in get_all_objects(&ctx).values() {
      if !entity.extends_class(&ctx, "CMinorIng") {
        continue;
      }
      let (Some((min, max)), Some(list)) = (
        minor_ing_bounds(&ctx, entity),
        listed.get(&entity.address).copied(),
      ) else {
        continue;
      };
      let pos = read_transform_member(&ctx, entity, "transform")
        .unwrap()
        .w_axis
        .truncate()
        + read_vec3_at(&ctx, entity, &["primitiveOffset"]).unwrap();
      let want_min =
        min.min(pos + read_vec3_at(&ctx, entity, &["baseBoundingBox", "min"]).unwrap());
      let want_max =
        max.max(pos + read_vec3_at(&ctx, entity, &["baseBoundingBox", "max"]).unwrap());
      // The list trails a moving Ing by a frame, so allow for some drift.
      let size = (want_max - want_min) - (list.1 - list.0);
      let centre = (want_max + want_min - list.1 - list.0) / 2.0;
      assert!(size.abs().max_element() < 0.05, "size off by {size}");
      assert!(centre.abs().max_element() < 0.2, "centre off by {centre}");
      checked += 1;
    }
    assert!(checked > 0, "no CMinorIng to compare");
  }

  #[test]
  fn echoes_dark_samus_only_swaps_boxes_near_the_dive_target() {
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    for (room, diving) in [("aerie_2", true), ("aerie", false)] {
      let Some(mem) = load_mem1_echoes_room(room) else {
        continue;
      };
      let ctx = Ctx::new(&structs, &mem, version);
      let found = overrides_in(&ctx, "CDarkSamus");
      assert_eq!(!found.is_empty(), diving, "{room}");
      assert!(
        found
          .iter()
          .all(|(_, (min, max), _)| !is_degenerate_bbox(*min, *max))
      );
    }
  }

  #[test]
  fn physics_actor_bbox_uses_collision_primitive_when_non_degenerate() {
    let pos = Vec3::new(10.0, 0.0, 0.0);
    let cp = (Vec3::new(-1.0, -1.0, -1.0), Vec3::new(1.0, 1.0, 1.0));
    let bb = (Vec3::splat(-5.0), Vec3::splat(5.0));
    let rb = (Vec3::splat(-9.0), Vec3::splat(9.0));
    let (min, max) = physics_actor_bbox(pos, cp, bb, rb);
    approx(min, pos + cp.0);
    approx(max, pos + cp.1);
  }

  #[test]
  fn physics_actor_bbox_falls_back_to_base_then_render_bounds() {
    let pos = Vec3::new(10.0, 2.0, 3.0);
    let degen = (Vec3::ZERO, Vec3::ZERO);
    // collisionPrimitive degenerate -> baseBoundingBox (pos-offset).
    let bb = (Vec3::splat(-2.0), Vec3::splat(2.0));
    let (min, max) = physics_actor_bbox(pos, degen, bb, degen);
    approx(min, pos + bb.0);
    approx(max, pos + bb.1);

    // both degenerate -> renderBounds, NOT pos-offset.
    let rb = (Vec3::new(-4.0, -4.0, -4.0), Vec3::new(4.0, 4.0, 4.0));
    let (min, max) = physics_actor_bbox(pos, degen, degen, rb);
    approx(min, rb.0);
    approx(max, rb.1);
  }
}
