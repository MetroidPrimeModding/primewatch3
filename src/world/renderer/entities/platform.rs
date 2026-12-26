use glam::Vec3;

use crate::ctx::Ctx;
use crate::mem::math_utils::read_transform_member;
use crate::structs::prime_structs::GameInstance;

use super::super::WorldRenderer;
use super::read_vec3_at;

impl WorldRenderer {
  /// `CScriptPlatform` (and Echoes' `CScriptActor`) complex collision: the `COBBTree` hull(s) off
  /// `x314_treeGroup`, cached model-space by [`Self::sync_obb_hull`] and drawn
  /// into the opaque buffer under the platform's live `transform` (so it tracks
  /// moving platforms for free).
  ///
  /// Returns `true` when the platform has a `COBBTree` hull. A platform built
  /// without a `dcln` has no `treeGroup` — returns `false` so the caller falls
  /// back to the generic
  /// [`draw_physics_actor_collision`](WorldRenderer::draw_physics_actor_collision).
  ///
  /// The per-vertex standability colours are baked in model space by
  /// [`CollisionMesh::build_vertices`][bv]; a platform that only rotates will
  /// have a slightly stale floor/wall/ceiling tint, which is acceptable for an
  /// overlay.
  ///
  /// [bv]: crate::world::collision_mesh::CollisionMesh::build_vertices
  pub fn draw_platform_collision(
    &mut self,
    ctx: &Ctx,
    entity: &GameInstance,
    is_highlighted: bool,
  ) -> bool {
    let Some(mut transform) = read_transform_member(ctx, entity, "transform") else {
      return false;
    };
    let offset = read_vec3_at(ctx, entity, &["primitiveOffset"]).unwrap_or(Vec3::ZERO);
    transform.w_axis += offset.extend(0.0);
    self.sync_obb_hull(ctx, entity, "treeGroup", transform, is_highlighted)
  }
}
