use crate::ctx::Ctx;
use crate::structs::prime_structs::GameInstance;
use crate::world::renderer::WorldRenderer;

impl WorldRenderer {
  /// The door's collision hull and physics-actor shape, each gated by its own
  /// actor render setting.
  pub(super) fn draw_door(&mut self, ctx: &Ctx, entity: &GameInstance, is_highlighted: bool) {
    if self.actor_render_config.render_physics_collision {
      self.draw_physics_actor_collision(ctx, entity, is_highlighted);
    }
    if self.actor_render_config.render_physics_actors {
      self.draw_physics_actor(ctx, entity, is_highlighted);
    }
  }
}
