//! Helpers shared by the tests.

use glam::Vec3;

use crate::mem::game_memory::GameMemory;
use crate::mem::game_version::GameVersion;
use crate::structs::prime_structs::GameStructs;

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

/// A raw dump, from the path in `env_var` or else `file_name` next to the crate.
/// `None` if there's no such file, so tests can skip.
pub fn load_dump(env_var: &str, file_name: &str) -> Option<GameMemory> {
  let path = std::env::var(env_var)
    .unwrap_or_else(|_| format!("{}/{file_name}", env!("CARGO_MANIFEST_DIR")));
  if !std::path::Path::new(&path).exists() {
    eprintln!("skipping dump test: {path} not found");
    return None;
  }
  let mut mem = GameMemory::new();
  mem.load_from_file(&path).expect("read dump");
  Some(mem)
}

pub fn load_mem1() -> Option<GameMemory> {
  load_dump("PRIMEWATCH_MEM1_RAW", "mem1.raw")
}

/// A G2ME01 dump taken in Sanctuary Temple.
pub fn load_mem1_echoes() -> Option<GameMemory> {
  load_dump("PRIMEWATCH_MEM1_ECHOES_RAW", "mem1_echoes_sanc_temple.raw")
}

/// A G2ME01 dump taken in Main Gyro Chamber: moving platforms and every trigger shape.
pub fn load_mem1_echoes_gyro() -> Option<GameMemory> {
  load_dump(
    "PRIMEWATCH_MEM1_ECHOES_GYRO_RAW",
    "mem1_main_gyro_chamber.raw",
  )
}

/// A G2ME01 dump taken in Hive Gyro Chamber, in Dark Aether: safe zones and a pickup.
pub fn load_mem1_echoes_hive_gyro() -> Option<GameMemory> {
  load_dump(
    "PRIMEWATCH_MEM1_ECHOES_HIVE_GYRO_RAW",
    "mem1_hive_gyro_chamber.raw",
  )
}

pub fn approx(a: Vec3, b: Vec3) {
  assert!((a - b).length() < 1e-3, "{a:?} != {b:?}");
}
