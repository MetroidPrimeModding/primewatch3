//! Entity drawing: the dispatch loop and the per-class `draw_*` functions, plus
//! their small pure helpers (colour ladders, bbox fallback chains, transform
//! math) factored out for unit testing.
//!
//! Split one file per entity class, with the dispatch loop and the shared
//! member-walk / screen-projection helpers here in `mod.rs`.

mod actor;
mod ai;
mod bomb;
mod chozo_ghost;
mod collision_actor;
mod dock;
mod door;
mod physics_actor;
mod pickup;
mod platform;
mod player;
mod power_bomb;
mod projectile;
mod swarm;
mod trigger;
mod volume;

use std::collections::{BTreeMap, HashSet};

use glam::{Mat4, Vec2, Vec3};

use crate::ctx::Ctx;
use crate::mem::game_object_utils::TUniqueID;
use crate::mem::game_version::Game;
use crate::mem::math_utils::{read_as_vec3, read_transform_member};
use crate::structs::prime_structs::GameInstance;
use crate::world::collision_mesh::CMaterialList;

use super::WorldRenderer;

/// Walk a member chain (`entity["a"]["b"]…`), returning `None` on the first
/// missing link — the "`None` -> skip the draw" convention for the per-class
/// draw functions.
pub fn walk_member(ctx: &Ctx, inst: &GameInstance, path: &[&str]) -> Option<GameInstance> {
  let mut cur = inst.clone();
  for name in path {
    cur = cur.get_member(ctx, name)?;
  }
  Some(cur)
}

/// [`walk_member`] + [`read_as_vec3`] — a `CVector3f` at the end of a member
/// chain.
fn read_vec3_at(ctx: &Ctx, inst: &GameInstance, path: &[&str]) -> Option<Vec3> {
  read_as_vec3(ctx, &walk_member(ctx, inst, path)?)
}

/// Whether the actor's material list has `Solid`.
fn is_solid(ctx: &Ctx, entity: &GameInstance) -> bool {
  entity
    .get_member(ctx, "material")
    .and_then(|m| m.read_u64(ctx))
    .is_some_and(|mask| CMaterialList(mask).contains(CMaterialList::solid(ctx.version.game())))
}

/// A box whose diagonal is shorter than `0.1` counts as degenerate.
pub fn is_degenerate_bbox(min: Vec3, max: Vec3) -> bool {
  (min - max).length().abs() < 0.1
}

/// Which drawing an entity gets. Each kind is one arm of [`WorldRenderer::render_entities`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EntityKind {
  Water,
  Trigger,
  Dock,
  Projectile,
  Bomb,
  PowerBomb,
  Player,
  ChozoGhost,
  Pickup,
  CollisionActor,
  Ai,
  Platform,
  /// Echoes only: Prime 1's never have a collision hull, so they're `PhysicsActor`s.
  ScriptActor,
  Door,
  PhysicsActor,
  /// Echoes only: an actor whose shape isn't its `renderBounds`.
  Volume,
  /// Echoes only.
  Swarm,
  Actor,
}

/// The first class an entity is or extends decides its kind, so a class must come before
/// the ones it inherits from.
const PRIME1_KINDS: &[(&str, EntityKind)] = &[
  ("CScriptWater", EntityKind::Water),
  ("CScriptTrigger", EntityKind::Trigger),
  ("CScriptDock", EntityKind::Dock),
  ("CGameProjectile", EntityKind::Projectile),
  ("CBomb", EntityKind::Bomb),
  ("CPowerBomb", EntityKind::PowerBomb),
  ("CPlayer", EntityKind::Player),
  ("CChozoGhost", EntityKind::ChozoGhost),
  ("CScriptPickup", EntityKind::Pickup),
  ("CCollisionActor", EntityKind::CollisionActor),
  ("CAi", EntityKind::Ai),
  ("CScriptPlatform", EntityKind::Platform),
  ("CScriptDoor", EntityKind::Door),
  ("CPhysicsActor", EntityKind::PhysicsActor),
  ("CActor", EntityKind::Actor),
];

const ECHOES_KINDS: &[(&str, EntityKind)] = &[
  ("CScriptWater", EntityKind::Water),
  ("CScriptTrigger", EntityKind::Trigger),
  ("CScriptDock", EntityKind::Dock),
  ("CGameProjectile", EntityKind::Projectile),
  ("CBomb", EntityKind::Bomb),
  ("CPowerBomb", EntityKind::PowerBomb),
  ("CPlayer", EntityKind::Player),
  ("CScriptPickup", EntityKind::Pickup),
  ("CCollisionActor", EntityKind::CollisionActor),
  ("CAi", EntityKind::Ai),
  ("CScriptPlatform", EntityKind::Platform),
  ("CScriptActor", EntityKind::ScriptActor),
  ("CScriptDoor", EntityKind::Door),
  ("CPhysicsActor", EntityKind::PhysicsActor),
  ("CScriptDamageableTrigger", EntityKind::Volume),
  ("CScriptSafeZoneCrystal", EntityKind::Volume),
  ("CScriptSpecialFunction", EntityKind::Volume),
  ("CScriptSpiderBallWaypoint", EntityKind::Volume),
  ("CScriptSpiderBallAttractionSurface", EntityKind::Volume),
  ("CScriptGrapplePoint", EntityKind::Volume),
  ("CScriptRepulsor", EntityKind::Volume),
  ("CScriptPlayerTurret", EntityKind::Volume),
  ("CSwarmBasics", EntityKind::Swarm),
  ("CBacteriaSwarm", EntityKind::Swarm),
  ("CSnakeWeedSwarm", EntityKind::Swarm),
  ("CFishCloud", EntityKind::Swarm),
  ("CIngSnatchingSwarm", EntityKind::Swarm),
  ("CActor", EntityKind::Actor),
];

fn entity_kinds(game: Game) -> &'static [(&'static str, EntityKind)] {
  match game {
    Game::Prime1 => PRIME1_KINDS,
    Game::Echoes => ECHOES_KINDS,
  }
}

/// `None` for entities that aren't drawn at all.
pub fn classify(ctx: &Ctx, entity: &GameInstance) -> Option<EntityKind> {
  entity_kinds(ctx.version.game())
    .iter()
    .find(|(class, _)| entity.extends_class(ctx, class))
    .map(|&(_, kind)| kind)
}

impl WorldRenderer {
  /// Draws every active entity according to its [`EntityKind`].
  ///
  /// A kind whose setting is off draws nothing: it must not fall back to being drawn as
  /// one of its base classes.
  pub fn render_entities(
    &mut self,
    ctx: &Ctx,
    objects: &BTreeMap<TUniqueID, GameInstance>,
    highlighted: &HashSet<u16>,
  ) {
    self.render_buff.set_transform(Mat4::IDENTITY);
    let shown_triggers = trigger::trigger_render_flags(&self.settings.triggers);
    self.obb_hulls_seen.clear();

    for entity in objects.values() {
      let active = entity
        .get_member(ctx, "active")
        .and_then(|m| m.read_bool(ctx));
      // A deactivated safe zone still protects while it shrinks.
      let shrinking =
        trigger::safe_zone_activation(ctx, entity).is_some_and(|fraction| fraction > 0.0);
      if active != Some(true) && !shrinking {
        continue;
      }
      let is_highlighted = entity
        .get_member(ctx, "uniqueID")
        .and_then(|m| m.read_u16(ctx))
        .is_some_and(|uid| highlighted.contains(&uid));

      let Some(kind) = classify(ctx, entity) else {
        continue;
      };
      let actors = self.settings.actors;
      match kind {
        EntityKind::Water => {
          if self.settings.triggers.water {
            self.draw_trigger(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Trigger => {
          if (trigger::trigger_flags(ctx, entity) & shown_triggers) != 0 {
            self.draw_trigger(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Dock => {
          if self.settings.triggers.docks {
            self.draw_dock(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Projectile => {
          if actors.render_projectiles {
            self.draw_projectile(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Bomb => {
          if actors.render_projectiles {
            self.draw_bomb(ctx, entity, is_highlighted);
          }
        }
        EntityKind::PowerBomb => {
          if actors.render_projectiles {
            self.draw_power_bomb(ctx, entity, is_highlighted);
          }
        }
        // Drawn by `draw_player_ghosts`.
        EntityKind::Player => {}
        EntityKind::ChozoGhost => {
          if actors.render_ai {
            self.draw_chozo_ghost(ctx, entity, is_highlighted, objects);
          }
        }
        EntityKind::Pickup => {
          if actors.render_pickups {
            self.draw_pickup(ctx, entity, is_highlighted);
          }
        }
        EntityKind::CollisionActor => {
          if actors.render_collision_actors {
            self.draw_collision_actor(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Ai => {
          if actors.render_physics_collision {
            self.draw_overridden_collision(ctx, entity, is_highlighted);
          }
          if actors.render_ai {
            self.draw_ai(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Platform => {
          if actors.render_physics_collision
            && !self.draw_platform_collision(ctx, entity, is_highlighted)
          {
            // No `COBBTree` (simple platform) — show the AABox primitive instead.
            self.draw_physics_actor_collision(ctx, entity, is_highlighted);
          }
          if actors.render_physics_actors {
            self.draw_physics_actor(ctx, entity, is_highlighted);
          }
        }
        EntityKind::ScriptActor => {
          // Unlike platforms, many with a hull aren't solid.
          if actors.render_physics_collision
            && is_solid(ctx, entity)
            && !self.draw_platform_collision(ctx, entity, is_highlighted)
          {
            self.draw_physics_actor_collision(ctx, entity, is_highlighted);
          }
          if actors.render_physics_actors {
            self.draw_physics_actor(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Door => self.draw_door(ctx, entity, is_highlighted),
        EntityKind::PhysicsActor => {
          if actors.render_physics_collision
            && !self.draw_overridden_collision(ctx, entity, is_highlighted)
          {
            self.draw_physics_actor_collision(ctx, entity, is_highlighted);
          }
          if actors.render_physics_actors {
            self.draw_physics_actor(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Volume => {
          if actors.render_actors && !self.draw_volume(ctx, entity, is_highlighted) {
            self.draw_actor(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Swarm => {
          if actors.render_swarms {
            self.draw_swarm(ctx, entity, is_highlighted);
          }
        }
        EntityKind::Actor => {
          if actors.render_actors {
            self.draw_actor(ctx, entity, is_highlighted);
          }
        }
      }
    }

    self
      .obb_instances
      .retain(|key, _| self.obb_hulls_seen.contains(key));
    // A container can outlive the instance that first cached it (evicted above)
    // while another instance still shares it — only drop geometry no live
    // instance references any more.
    let live_containers: HashSet<u32> = self.obb_instances.values().map(|i| i.container).collect();
    self
      .obb_mesh_cache
      .retain(|container, _| live_containers.contains(container));
  }

  /// Screen position of the entity's transform translation.
  fn screenspace_pos_for_actor(&self, ctx: &Ctx, entity: &GameInstance) -> Option<Vec2> {
    let transform = read_transform_member(ctx, entity, "transform")?;
    self.screenspace_pos(transform.w_axis.truncate())
  }

  /// Same as
  /// [`Self::screenspace_pos_for_actor`] but offsets the projected point by the
  /// centre of the actor's bounding box, picked from the `collisionPrimitive` ->
  /// `baseBoundingBox` -> `renderBounds` ladder (the last one is `pos`-relative
  /// asymmetry).
  fn screenspace_pos_for_physics_actor(&self, ctx: &Ctx, entity: &GameInstance) -> Option<Vec2> {
    let transform = read_transform_member(ctx, entity, "transform")?;
    let pos = transform.w_axis.truncate();

    let mut min = read_vec3_at(ctx, entity, &["collisionPrimitive", "aabb", "min"])?;
    let mut max = read_vec3_at(ctx, entity, &["collisionPrimitive", "aabb", "max"])?;
    if is_degenerate_bbox(min, max) {
      min = read_vec3_at(ctx, entity, &["baseBoundingBox", "min"])?;
      max = read_vec3_at(ctx, entity, &["baseBoundingBox", "max"])?;
    }
    if is_degenerate_bbox(min, max) {
      min = read_vec3_at(ctx, entity, &["renderBounds", "min"])? - pos;
      max = read_vec3_at(ctx, entity, &["renderBounds", "max"])? - pos;
    }

    let text_pos = (min + max) / 2.0;
    self.screenspace_pos(pos + text_pos)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mem::game_memory::GameMemory;
  use crate::test_support::load_defs_for;

  /// A class listed after one it inherits from could never be matched.
  #[test]
  fn derived_classes_are_matched_before_their_bases() {
    let mem = GameMemory::new();
    for (game, enemy) in [(Game::Prime1, "CBeetle"), (Game::Echoes, "CKralee")] {
      let version = game.default_version();
      let structs = load_defs_for(version);
      let ctx = Ctx::new(&structs, &mem, version);
      let entity = |class: &str| classify(&ctx, &GameInstance::new(0x8000_0000, class));
      for &(class, kind) in entity_kinds(game) {
        assert!(structs.get_struct_by_name(class).is_some(), "{class}");
        assert_eq!(entity(class), Some(kind), "{class}");
      }
      assert_eq!(entity(enemy), Some(EntityKind::Ai));
      assert_eq!(entity("CEntity"), None);
    }
  }
}
