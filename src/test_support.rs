//! Helpers shared by the tests.

use std::collections::HashMap;

use glam::Vec3;

use crate::ctx::Ctx;
use crate::mem::game_memory::GameMemory;
use crate::mem::game_version::GameVersion;
use crate::mem::globals::get_state_manager;
use crate::mem::math_utils::read_as_vec3;
use crate::structs::prime_structs::{GameInstance, GameStructs};

/// The real `.bs` schema from this crate's `prime_defs/`.
pub fn load_defs() -> GameStructs {
  load_defs_for(GameVersion::default())
}

pub fn load_defs_for(version: GameVersion) -> GameStructs {
  let mut structs = GameStructs::new_empty();
  structs
    .load_from_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/prime_defs"), version)
    .expect("load prime_defs");
  structs
}

/// A raw dump, from the path in `env_var` or else `file_name` under `captures/`.
/// `None` if there's no such file, so tests can skip.
pub fn load_dump(env_var: &str, file_name: &str) -> Option<GameMemory> {
  let path = std::env::var(env_var)
    .unwrap_or_else(|_| format!("{}/captures/{file_name}", env!("CARGO_MANIFEST_DIR")));
  if !std::path::Path::new(&path).exists() {
    eprintln!("skipping dump test: {path} not found");
    return None;
  }
  let mut mem = GameMemory::new();
  mem.load_from_file(&path).expect("read dump");
  Some(mem)
}

pub fn load_mem1() -> Option<GameMemory> {
  load_dump("PRIMEWATCH_MEM1_RAW", "prime1/GM8E01_00/mem1.raw")
}

/// A G2ME01 dump taken in Sanctuary Temple.
pub fn load_mem1_echoes() -> Option<GameMemory> {
  load_dump(
    "PRIMEWATCH_MEM1_ECHOES_RAW",
    "echoes/G2ME01/mem1_echoes_sanc_temple.raw",
  )
}

/// A G2ME01 dump taken in Main Gyro Chamber: moving platforms and every trigger shape.
pub fn load_mem1_echoes_gyro() -> Option<GameMemory> {
  load_dump(
    "PRIMEWATCH_MEM1_ECHOES_GYRO_RAW",
    "echoes/G2ME01/mem1_main_gyro_chamber.raw",
  )
}

/// A G2ME01 dump taken in Hive Gyro Chamber, in Dark Aether: safe zones and a pickup.
pub fn load_mem1_echoes_hive_gyro() -> Option<GameMemory> {
  load_dump(
    "PRIMEWATCH_MEM1_ECHOES_HIVE_GYRO_RAW",
    "echoes/G2ME01/mem1_hive_gyro_chamber.raw",
  )
}

/// A G2ME01 dump taken in Biostorage Station, with Space Pirates.
pub fn load_mem1_echoes_biostorage() -> Option<GameMemory> {
  load_dump(
    "PRIMEWATCH_MEM1_ECHOES_BIOSTORAGE_RAW",
    "echoes/G2ME01/mem1_biostorage_station.raw",
  )
}

/// A G2ME01 dump named after the room it was taken in.
pub fn load_mem1_echoes_room(room: &str) -> Option<GameMemory> {
  load_dump(
    &format!("PRIMEWATCH_MEM1_ECHOES_{}_RAW", room.to_uppercase()),
    &format!("echoes/G2ME01/mem1_{room}.raw"),
  )
}

/// The world bounds the game's `CSortedListManager` holds for each actor, by address.
pub fn sorted_list_bounds(ctx: &Ctx) -> HashMap<u32, (Vec3, Vec3)> {
  let manager = get_state_manager(ctx).expect("state manager");
  let nodes = manager
    .get_member(ctx, "sortedLists")
    .and_then(|lists| lists.get_member(ctx, "nodes"))
    .expect("sorted lists");
  let vec3 = |node: &GameInstance, end| {
    let bounds = node.get_member(ctx, "bounds").expect("bounds");
    read_as_vec3(ctx, &bounds.get_member(ctx, end).expect("corner")).expect("vector")
  };
  (0..1024)
    .map(|i| nodes.element(ctx, i))
    .filter(|node| {
      node
        .get_member(ctx, "populated")
        .and_then(|m| m.read_bool(ctx))
        .expect("populated")
    })
    .map(|node| {
      let actor = node.get_member(ctx, "actor").expect("actor").address;
      (actor, (vec3(&node, "min"), vec3(&node, "max")))
    })
    .collect()
}

pub fn approx(a: Vec3, b: Vec3) {
  assert!((a - b).length() < 1e-3, "{a:?} != {b:?}");
}
