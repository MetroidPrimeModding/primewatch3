use glam::{Mat4, Vec2, Vec3};

use crate::ctx::Ctx;
use crate::defs::item_types::{EItemType, item_type_to_name};
use crate::mem::game_version::Game;
use crate::mem::math_utils::read_transform_member;
use crate::structs::prime_structs::GameInstance;

use super::super::WorldRenderer;
use super::super::types::OVERLAY_LINE_HEIGHT;
use super::read_vec3_at;

/// Echoes' pickups aren't physics actors, and have a touch box instead. In world space.
fn pickup_touch_box(ctx: &Ctx, entity: &GameInstance) -> Option<(Mat4, Vec3, Vec3)> {
  let min = read_vec3_at(ctx, entity, &["touchBounds", "min"])?;
  let max = read_vec3_at(ctx, entity, &["touchBounds", "max"])?;
  let transform = read_transform_member(ctx, entity, "transform")?;
  let pos = transform.w_axis.truncate();
  Some((transform, pos + min, pos + max))
}

fn pickup_item_name(ctx: &Ctx, entity: &GameInstance) -> Option<String> {
  let item = entity.get_member(ctx, "itemType")?;
  let value = item.read_u32(ctx)?;
  match ctx.version.game() {
    Game::Prime1 => Some(item_type_to_name(EItemType::from_raw(value)).to_string()),
    Game::Echoes => Some(
      ctx
        .structs
        .get_enum_by_name(&item.type_name)
        .and_then(|items| items.get_name_by_value(value as i32 as i64))
        .unwrap_or_else(|| "Unknown".to_string()),
    ),
  }
}

impl WorldRenderer {
  /// The pickup's box plus two label lines —
  /// `"<item> <amount>/<capacity>"` above and `"<curTime>/<lifeTime>"` below the
  /// projected point.
  pub fn draw_pickup(&mut self, ctx: &Ctx, entity: &GameInstance, is_highlighted: bool) {
    let screen = match pickup_touch_box(ctx, entity) {
      Some((transform, min, max)) => {
        self.draw_actor_box(transform, min, max, is_highlighted);
        self.screenspace_pos((min + max) / 2.0)
      }
      None => {
        self.draw_physics_actor(ctx, entity, is_highlighted);
        self.screenspace_pos_for_physics_actor(ctx, entity)
      }
    };
    let Some(screen) = screen else {
      return;
    };
    let Some(item) = pickup_item_name(ctx, entity) else {
      return;
    };
    let amount = entity
      .get_member(ctx, "amount")
      .and_then(|m| m.read_u32(ctx))
      .unwrap_or(0) as i32;
    let capacity = entity
      .get_member(ctx, "capacity")
      .and_then(|m| m.read_u32(ctx))
      .unwrap_or(0) as i32;
    let life_time = entity
      .get_member(ctx, "lifeTime")
      .and_then(|m| m.read_f32(ctx))
      .unwrap_or(0.0);
    let cur_time = entity
      .get_member(ctx, "curTime")
      .and_then(|m| m.read_f32(ctx))
      .unwrap_or(0.0);

    let line1 = format!("{item} {amount}/{capacity}");
    let line2 = format!("{cur_time:.1}/{life_time:.1}");
    self.add_text_overlay(Vec2::new(screen.x, screen.y - OVERLAY_LINE_HEIGHT), line1);
    self.add_text_overlay(screen, line2);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mem::game_object_utils::get_all_objects;
  use crate::mem::game_version::GameVersion;
  use crate::test_support::{load_defs_for, load_mem1_echoes_hive_gyro};

  #[test]
  fn item_type_overlay_text_matches_cpp_format() {
    // Sanity on the string the pickup overlay builds.
    let line1 = format!(
      "{} {}/{}",
      item_type_to_name(EItemType::from_raw(4)),
      5,
      250
    );
    assert_eq!(line1, "Missiles 5/250");
    let line2 = format!("{:.1}/{:.1}", 1.25_f32, 30.0_f32);
    assert_eq!(line2, "1.2/30.0");
  }

  #[test]
  fn reads_an_echoes_pickup() {
    let Some(mem) = load_mem1_echoes_hive_gyro() else {
      return;
    };
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    let ctx = Ctx::new(&structs, &mem, version);
    let objects = get_all_objects(&ctx);
    let pickup = objects
      .values()
      .find(|e| e.extends_class(&ctx, "CScriptPickup"))
      .unwrap();
    assert_eq!(pickup_item_name(&ctx, pickup).as_deref(), Some("HiveKey2"));
    let (_, min, max) = pickup_touch_box(&ctx, pickup).unwrap();
    assert!(min.cmplt(max).all());
  }
}
