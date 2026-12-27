//! Walks the `CObjectList` hanging off `g_stateManager` into a
//! `TUniqueID -> GameInstance` map, refreshed once per frame by the app shell.
//!
//! `get_all_objects` / `get_object_by_entity_id`, the renderer string helpers
//! (`object_tag_to_string` / `four_cc_to_string`), and the resource-load queue
//! walk (`get_all_loading_datas`) all live here.

use std::collections::BTreeMap;

use crate::ctx::Ctx;
use crate::mem::echoes_fsm::echoes_state;
use crate::mem::game_version::Game;
use crate::mem::globals::{get_main, get_state_manager};
use crate::mem::modules::ClassResolver;
use crate::structs::prime_structs::GameInstance;

/// The per-area object id used as the `CObjectList` slot index.
pub type TUniqueID = u16;

/// Sentinel terminating the intrusive slot list.
const LIST_END: u16 = 0xFFFF;

/// Reads `g_stateManager["allObjects"]` (auto-derefs `*CObjectList`), then walks
/// the intrusive linked list of `SObjectListEntry` slots starting at `firstID`,
/// stopping at `0xFFFF` or after `size + 1` iterations (a "bad timing"
/// emergency break). Each slot's `entity` (`*CEntity` auto-deref) is retyped to
/// its concrete class when the decomp names the vtable at `+0x0` (see [`ClassResolver`])
/// *and* that class is a real `.bs` struct.
///
/// Returns a `BTreeMap` (not a `HashMap`): the world renderer's translucent pass has no depth write and
/// blends in iteration order, so a stable, id-sorted order is load-bearing —
/// a per-frame `HashMap` reshuffle makes overlapping triggers flicker.
pub fn get_all_objects(ctx: &Ctx) -> BTreeMap<TUniqueID, GameInstance> {
  let mut objects: BTreeMap<TUniqueID, GameInstance> = BTreeMap::new();

  let Some(global_list) = get_state_manager(ctx).and_then(|sm| sm.get_member(ctx, "allObjects"))
  else {
    return objects;
  };
  let Some(first) = global_list
    .get_member(ctx, "firstID")
    .and_then(|m| m.read_u16(ctx))
  else {
    return objects;
  };
  let Some(size) = global_list
    .get_member(ctx, "size")
    .and_then(|m| m.read_u16(ctx))
  else {
    return objects;
  };
  let size = size.min(1024);
  let Some(list) = global_list.get_member(ctx, "list") else {
    return objects;
  };

  let resolver = ClassResolver::new(ctx);
  let mut count: u32 = 0;
  let mut current_id: u16 = first;
  while current_id != LIST_END {
    // Emergency exit in case of bad timing
    if count > size as u32 {
      break;
    }
    count += 1;

    let current_entry = list.element(ctx, current_id as u32);
    let Some(mut entity) = current_entry.get_member(ctx, "entity") else {
      break;
    };
    let Some(vtable) = entity
      .get_member(ctx, "vtable")
      .and_then(|m| m.read_u32(ctx))
    else {
      break;
    };

    if let Some(name) = resolver.class(vtable)
      && let Some(game_struct) = ctx.structs.get_struct_by_name(name)
    {
      entity.type_name = game_struct.name.clone();
    }

    objects.insert(current_id, entity);

    // Advance via the *indexed* slot's `next` link
    let Some(next) = current_entry
      .get_member(ctx, "next")
      .and_then(|m| m.read_u16(ctx))
    else {
      break;
    };
    current_id = next;
  }

  objects
}

/// Name of the AI state an enemy is in. `None` before the first `Think` (null `mState`) or if
/// the pointer is not a plausible game address.
pub fn patterned_state_name(ctx: &Ctx, entity: &GameInstance) -> Option<String> {
  if ctx.version.game() == Game::Echoes {
    return echoes_state(ctx, entity).map(|s| s.name);
  }
  let state = entity
    .get_member(ctx, "stateMachineState")?
    .get_member(ctx, "state")?;
  if state.address < 0x8000_0000 {
    return None;
  }
  state.get_member(ctx, "name")?.read_string(ctx)
}

/// Addresses of the states an enemy is in, outermost machine first. Only Echoes nests them.
/// Unlike names, they are unique per state.
pub fn patterned_state_path(ctx: &Ctx, entity: &GameInstance) -> Option<Vec<u32>> {
  if ctx.version.game() == Game::Echoes {
    return echoes_state(ctx, entity).map(|s| s.path);
  }
  let state = entity
    .get_member(ctx, "stateMachineState")?
    .get_member(ctx, "state")?;
  (state.address >= 0x8000_0000).then_some(vec![state.address])
}

/// Seconds the enemy has been in its state.
pub fn patterned_state_time(ctx: &Ctx, entity: &GameInstance) -> Option<f32> {
  if ctx.version.game() == Game::Echoes {
    return echoes_state(ctx, entity).map(|s| s.time);
  }
  entity
    .get_member(ctx, "stateMachineState")?
    .get_member(ctx, "time")?
    .read_f32(ctx)
}

pub fn has_state_machine(ctx: &Ctx, entity: &GameInstance) -> bool {
  let member = match ctx.version.game() {
    Game::Prime1 => "stateMachineState",
    Game::Echoes => "stateMachine",
  };
  entity.get_member(ctx, member).is_some()
}

pub fn get_object_by_entity_id(ctx: &Ctx, eid: u16) -> Option<GameInstance> {
  let actual_id = eid & 0x3FF;
  let global_list = get_state_manager(ctx)?.get_member(ctx, "allObjects")?;
  let list = global_list.get_member(ctx, "list")?;
  list
    .element(ctx, actual_id as u32)
    .get_member(ctx, "entity")
}

pub fn four_cc_to_string(cc: u32) -> String {
  (0..4)
    .map(|i| char::from((cc >> ((3 - i) * 8)) as u8))
    .collect()
}

pub fn object_tag_to_string(ctx: &Ctx, inst: &GameInstance) -> String {
  let id = inst
    .get_member(ctx, "id")
    .and_then(|m| m.read_u32(ctx))
    .unwrap_or(0);
  let four_cc = inst
    .get_member(ctx, "fourCC")
    .and_then(|m| m.read_u32(ctx))
    .unwrap_or(0);
  format!("{id:08x}.{}", four_cc_to_string(four_cc))
}

pub fn get_all_loading_datas(ctx: &Ctx) -> Vec<GameInstance> {
  let mut res: Vec<GameInstance> = Vec::new();

  let Some(list) = get_main(ctx)
    .and_then(|m| m.get_member(ctx, "globalObjects"))
    .and_then(|g| g.get_member(ctx, "gameResFactory"))
    .and_then(|f| f.get_member(ctx, "loadList"))
  else {
    return res;
  };

  let size = list
    .get_member(ctx, "size")
    .and_then(|m| m.read_u32(ctx))
    .unwrap_or(0);

  let Some(end) = list.get_member(ctx, "end") else {
    return res;
  };
  let Some(mut current) = list.get_member(ctx, "first") else {
    return res;
  };

  while current.address != end.address && current.address != 0 {
    // Emergency exit in case of bad timing.
    if res.len() as u32 > size {
      break;
    }
    let Some(item) = current.get_member(ctx, "item") else {
      break;
    };
    res.push(item);
    let Some(next) = current.get_member(ctx, "next") else {
      break;
    };
    current = next;
  }

  res
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mem::game_memory::GameMemory;
  use crate::mem::game_version::GameVersion;
  use crate::structs::prime_structs::{GameMember, GameStruct, GameStructs};
  use crate::test_support::{
    load_defs, load_defs_for, load_mem1, load_mem1_echoes, load_mem1_echoes_biostorage,
    load_mem1_echoes_gyro, load_mem1_echoes_hive_gyro, load_mem1_echoes_room,
  };

  #[test]
  fn object_list_entry_resolves_as_struct_with_stride_8() {
    let structs = load_defs();
    let mem = GameMemory::new();
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    // A bare handle onto the slot type: `element_size` must be the struct size
    // (0x8), not the `primitive_size` fallback of 4.
    let entry = GameInstance::new(0x8000_0000, "SObjectListEntry".to_string());
    assert_eq!(entry.element_size(&ctx), 0x8);
  }

  #[test]
  fn get_all_objects_walks_the_live_list() {
    let Some(mem) = load_mem1() else { return };
    let structs = load_defs();
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());

    let objects = get_all_objects(&ctx);
    assert!(!objects.is_empty(), "expected a non-empty object list");

    for inst in objects.values() {
      // Every entity address is a `0x8...` effective address that lands inside
      // the snapshot. (The task's suggested `addr & 0xFF00_0000 == 0x8000_0000`
      // is too tight — MEM1 spans 0x80000000..0x81800000, and real entities live
      // above 0x81000000 — so verify readability instead.)
      assert_eq!(inst.address & 0x8000_0000, 0x8000_0000);
      assert!(
        ctx.mem.read_u32(inst.address).is_some(),
        "object at 0x{:08x} not readable in the snapshot",
        inst.address
      );
    }

    let retyped = objects
      .values()
      .filter(|i| i.type_name.as_ref() != "CEntity")
      .count();
    assert!(
      retyped > 0,
      "expected at least one entity retyped by vtable"
    );

    // A key from the map resolves to the same entity address via the id path.
    let (&id, inst) = objects.iter().next().unwrap();
    let looked_up = get_object_by_entity_id(&ctx, id).expect("lookup by id");
    assert_eq!(looked_up.address, inst.address);
  }

  /// `CEntity` is what an unnamed vtable falls back to, and those are never drawn.
  #[test]
  fn every_entity_in_the_echoes_dumps_has_a_class() {
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    for mem in [
      load_mem1_echoes(),
      load_mem1_echoes_gyro(),
      load_mem1_echoes_hive_gyro(),
      load_mem1_echoes_biostorage(),
    ]
    .into_iter()
    .flatten()
    {
      let ctx = Ctx::new(&structs, &mem, version);
      let objects = get_all_objects(&ctx);
      let unnamed = objects
        .values()
        .filter(|e| &*e.type_name == "CEntity")
        .count();
      assert_eq!(unnamed, 0, "of {}", objects.len());
    }
  }

  #[test]
  fn walks_an_echoes_dump() {
    let Some(mem) = load_mem1_echoes() else {
      return;
    };
    let version = GameVersion::detect(&mem).unwrap();
    assert_eq!(version, GameVersion::EchoesNtscU);
    let structs = load_defs_for(version);
    let ctx = Ctx::new(&structs, &mem, version);

    let sm = get_state_manager(&ctx).unwrap();
    let count = sm
      .member(&ctx, "allObjects")
      .member(&ctx, "size")
      .read_u16(&ctx);
    let objects = get_all_objects(&ctx);
    assert_eq!(Some(objects.len() as u16), count);
    for (&slot, e) in &objects {
      let uid = e.member(&ctx, "uniqueID").read_u16(&ctx).unwrap();
      assert_eq!(uid & 0x3FF, slot, "{}", e.type_name);
    }

    let of = |class: &str| {
      objects
        .values()
        .filter(|e| e.type_name.as_ref() == class)
        .collect::<Vec<_>>()
    };
    let player = sm.member(&ctx, "player");
    assert_eq!(of("CPlayer")[0].address, player.address);
    // From a REL module.
    assert_eq!(of("CSplitterMainChassis").len(), 2);
    assert!(of("CSplitterMainChassis")[0].extends_class(&ctx, "CPatterned"));

    // Classes left as `CEntity` are only those the decomp hasn't named.
    let resolver = ClassResolver::new(&ctx);
    for e in of("CEntity") {
      let vtable = e.member(&ctx, "vtable").read_u32(&ctx).unwrap();
      assert_eq!(resolver.class(vtable), None);
      assert!(resolver.module(vtable).is_some());
    }
  }

  #[test]
  fn get_all_objects_on_zeroed_memory_does_not_panic() {
    let structs = load_defs();
    let mem = GameMemory::new();
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let _ = get_all_objects(&ctx);
  }

  #[test]
  fn get_all_loading_datas_on_zeroed_memory_is_empty() {
    let structs = load_defs();
    let mem = GameMemory::new();
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    assert!(get_all_loading_datas(&ctx).is_empty());
  }

  #[test]
  fn get_all_loading_datas_walks_the_live_list() {
    let Some(mem) = load_mem1() else { return };
    let structs = load_defs();
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());

    // The load queue is usually empty on a settled snapshot; the contract under
    // test is that the walk terminates and every returned `SLoadingData` handle
    // is a readable `0x8...` effective address with a legible `tag`.
    let datas = get_all_loading_datas(&ctx);
    for d in &datas {
      assert_eq!(d.address & 0x8000_0000, 0x8000_0000);
      let _ = object_tag_to_string(&ctx, &d.get_member(&ctx, "tag").expect("tag member"));
    }
  }

  #[test]
  fn echoes_loading_datas_have_readable_tags() {
    let structs = load_defs_for(GameVersion::EchoesNtscU);
    for entry in std::fs::read_dir("captures/echoes/G2ME01")
      .into_iter()
      .flatten()
    {
      let path = entry.unwrap().path();
      let name = path.file_stem().unwrap().to_string_lossy().into_owned();
      let Some(mem) = name.strip_prefix("mem1_").and_then(load_mem1_echoes_room) else {
        continue;
      };
      let ctx = Ctx::new(&structs, &mem, GameVersion::EchoesNtscU);
      for d in get_all_loading_datas(&ctx) {
        let tag = d.get_member(&ctx, "tag").expect("tag member");
        let size = d.get_member(&ctx, "resLen").and_then(|m| m.read_u32(&ctx));
        let text = object_tag_to_string(&ctx, &tag);
        println!("{name}: {text} {size:?}");
        assert!(
          text[9..].chars().all(|c| c.is_ascii_alphanumeric()),
          "{text}"
        );
      }
    }
  }

  #[test]
  fn four_cc_to_string_mrea() {
    assert_eq!(four_cc_to_string(0x4D52_4541), "MREA");
    // Trailing NUL bytes are preserved verbatim.
    assert_eq!(four_cc_to_string(0x0000_0000), "\0\0\0\0");
  }

  #[test]
  fn object_tag_to_string_hand_built() {
    let member = |type_name: &str, name: &str, offset: i64| GameMember {
      type_name: type_name.into(),
      name: name.into(),
      offset,
      bit: None,
      bit_length: None,
      array_length: None,
      pointer: false,
    };
    let mut tag = GameStruct {
      name: "SObjectTag".into(),
      size: 8,
      decomp_name: "SObjectTag".into(),
      extends: vec![],
      members_by_name: BTreeMap::new(),
      members_by_order: Vec::new(),
    };
    tag.insert_member(&member("u32", "fourCC", 0));
    tag.insert_member(&member("u32", "id", 4));

    let mut structs = GameStructs::new_empty();
    structs.insert_struct(&tag);

    let mut mem = GameMemory::new();
    mem.data[0..4].copy_from_slice(&0x4D52_4541u32.to_be_bytes()); // "MREA"
    mem.data[4..8].copy_from_slice(&0x0001_2345u32.to_be_bytes());
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());

    let inst = GameInstance::new(0x8000_0000, "SObjectTag".to_string());
    assert_eq!(object_tag_to_string(&ctx, &inst), "00012345.MREA");
  }
}
