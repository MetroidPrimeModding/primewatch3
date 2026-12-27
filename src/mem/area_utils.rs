//! Walks `g_stateManager -> world -> areas` (an
//! `rstl::vector<rstl::autoptr<CGameArea>>`) and hands back one `CGameArea`
//! handle per live area, in area-index order.

use crate::ctx::Ctx;
use crate::mem::globals::get_state_manager;
use crate::structs::prime_structs::GameInstance;

/// Defensive upper bound on the area count.
const AREA_CAP: u32 = 1024;

/// `g_stateManager["world"]` (auto-derefs `*CWorld`) -> `["areas"]` (the
/// `rstl::vector<rstl::autoptr<CGameArea>>` value member at `CWorld` +0x18).
/// `areas["count"]` is the element count (`rstl.bs`
/// `rstl::vector<T> { u32 count; u32 capacity; *T first }`). `areas["first"]`
/// auto-derefs `*T` to a handle of type `rstl::autoptr<CGameArea>`; each
/// element is `sizeof(rstl::autoptr<T>)` = 0x8 apart, and `["value"]`
/// auto-derefs `*CGameArea` to the area handle.
///
/// Areas carry no name of their own; the returned `Vec` index is the label.
pub fn get_areas(ctx: &Ctx) -> Vec<GameInstance> {
  let Some(world) = get_state_manager(ctx).and_then(|sm| sm.get_member(ctx, "world")) else {
    return vec![];
  };
  let Some(areas) = world.get_member(ctx, "areas") else {
    return vec![];
  };
  let Some(count) = areas.get_member(ctx, "count").and_then(|e| e.read_u32(ctx)) else {
    return vec![];
  };
  let Some(first) = areas.get_member(ctx, "first") else {
    return vec![];
  };

  let mut result = Vec::new();
  for i in 0..count.min(AREA_CAP) {
    let item = first.element(ctx, i);
    if let Some(area) = item.get_member(ctx, "value") {
      result.push(area);
    }
  }
  result
}

/// Whether `area` is fully loaded, so its `postConstructed` data can be read. Prime 1 has a
/// flag for it; in Echoes it's the last [`EPhase`](../../prime_defs/prime2/CGameArea.bs), and
/// `postConstructed` isn't null for a while before that.
pub fn area_is_loaded(ctx: &Ctx, area: &GameInstance) -> Option<bool> {
  if let Some(flag) = area.get_member(ctx, "isPostConstructed") {
    return flag.read_bool(ctx);
  }
  let loaded = *ctx
    .structs
    .get_enum_by_name("EPhase")?
    .values
    .get_by_left("Loaded")?;
  let phase = area.get_member(ctx, "phase")?.read_u32(ctx)?;
  Some(i64::from(phase) == loaded)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mem::game_memory::GameMemory;
  use crate::mem::game_version::GameVersion;
  use crate::test_support::{load_defs, load_mem1};

  #[test]
  fn autoptr_element_stride_is_8() {
    let structs = load_defs();
    let mem = GameMemory::new();
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let first = GameInstance::new(0x8000_0000, "rstl::autoptr<CGameArea>".to_string());
    assert_eq!(first.element_size(&ctx), 8);
  }

  #[test]
  fn get_areas_reads_the_live_world() {
    let Some(mem) = load_mem1() else { return };
    let structs = load_defs();
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());

    let areas = get_areas(&ctx);
    assert!(!areas.is_empty(), "expected a non-empty area list");

    for area in &areas {
      assert_eq!(area.type_name.as_ref(), "CGameArea");
      assert_eq!(area.address & 0x8000_0000, 0x8000_0000);
      assert!(
        ctx.mem.read_u32(area.address).is_some(),
        "area at 0x{:08x} not readable in the snapshot",
        area.address
      );
    }
  }

  #[test]
  fn get_areas_on_zeroed_memory_does_not_panic() {
    let structs = load_defs();
    let mem = GameMemory::new();
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    assert!(get_areas(&ctx).is_empty());
  }
}
