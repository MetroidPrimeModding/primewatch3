//! Which game, and which revision of it, is running.
//!
//! Detected from the disc header the apploader copies to `0x80000000`: the 6-byte
//! game ID followed by the disc number and the disc revision byte.

use crate::mem::game_memory::GameMemory;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Game {
  #[default]
  Prime1,
  Echoes,
}

/// What PrimeWatch can show for a game beyond the inspector, object list and scripts.
/// Everything but `world_view` also depends on Prime 1's own structs and game logic.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GameFeatures {
  /// The 3D view and the world status table. The next three are drawn in it.
  pub world_view: bool,
  pub ball_camera_failsafe: bool,
  pub reposition_failsafe: bool,
  pub shot_path: bool,
  pub fsm_viewer: bool,
  pub trace: bool,
}

impl Game {
  pub const ALL: [Game; 2] = [Game::Prime1, Game::Echoes];

  pub fn label(self) -> &'static str {
    match self {
      Game::Prime1 => "Metroid Prime",
      Game::Echoes => "Metroid Prime 2: Echoes",
    }
  }

  /// The `prime_defs/` directory with the structs only this game has. Each game's structs
  /// reuse the same names, so only one of these can be linked at a time.
  pub fn schema_dir(self) -> &'static str {
    match self {
      Game::Prime1 => "prime1",
      Game::Echoes => "prime2",
    }
  }

  pub fn features(self) -> GameFeatures {
    let prime1 = self == Game::Prime1;
    GameFeatures {
      world_view: prime1,
      ball_camera_failsafe: prime1,
      reposition_failsafe: prime1,
      shot_path: prime1,
      fsm_viewer: prime1,
      trace: prime1,
    }
  }

  /// The revision whose layouts stand in for this game's revisions that have none.
  pub fn default_version(self) -> GameVersion {
    match self {
      Game::Prime1 => GameVersion::NtscU0_00,
      Game::Echoes => GameVersion::EchoesNtscU,
    }
  }

  pub fn versions(self) -> impl Iterator<Item = GameVersion> {
    GameVersion::ALL
      .into_iter()
      .filter(move |v| v.game() == self)
  }
}

/// Every Prime 1 revision `prime-decomp` knows about, in its `VERSIONS` order, then the
/// GameCube releases of Echoes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum GameVersion {
  /// The revision the `.bs` literal offsets were written against.
  #[default]
  NtscU0_00,
  NtscU0_01,
  NtscK,
  Pal,
  NtscJ,
  NtscU0_02,
  NewPlayControlJ,
  TrilogyNtsc,
  TrilogyPal,
  EchoesNtscU,
  EchoesPal,
  EchoesNtscJ,
}

const GAME_ID_ADDR: u32 = 0x8000_0000;
const DISC_REVISION_ADDR: u32 = 0x8000_0007;

impl GameVersion {
  pub const ALL: [GameVersion; 12] = [
    GameVersion::NtscU0_00,
    GameVersion::NtscU0_01,
    GameVersion::NtscK,
    GameVersion::Pal,
    GameVersion::NtscJ,
    GameVersion::NtscU0_02,
    GameVersion::NewPlayControlJ,
    GameVersion::TrilogyNtsc,
    GameVersion::TrilogyPal,
    GameVersion::EchoesNtscU,
    GameVersion::EchoesPal,
    GameVersion::EchoesNtscJ,
  ];

  pub fn game(self) -> Game {
    match self {
      GameVersion::EchoesNtscU | GameVersion::EchoesPal | GameVersion::EchoesNtscJ => Game::Echoes,
      _ => Game::Prime1,
    }
  }

  /// The decomp's name for this revision (`config/<id>/`, `prime_defs/layouts/<id>.json.gz`).
  pub fn id(self) -> &'static str {
    match self {
      GameVersion::NtscU0_00 => "GM8E01_00",
      GameVersion::NtscU0_01 => "GM8E01_01",
      GameVersion::NtscK => "GM8E01_48",
      GameVersion::Pal => "GM8P01_00",
      GameVersion::NtscJ => "GM8J01_00",
      GameVersion::NtscU0_02 => "GM8E01_02",
      GameVersion::NewPlayControlJ => "R3IJ01_00",
      GameVersion::TrilogyNtsc => "R3ME01_00",
      GameVersion::TrilogyPal => "R3MP01_00",
      GameVersion::EchoesNtscU => "G2ME01",
      GameVersion::EchoesPal => "G2MP01",
      GameVersion::EchoesNtscJ => "G2MJ01",
    }
  }

  pub fn label(self) -> &'static str {
    match self {
      GameVersion::NtscU0_00 => "NTSC-U 0-00",
      GameVersion::NtscU0_01 => "NTSC-U 0-01",
      GameVersion::NtscK => "NTSC-K",
      GameVersion::Pal => "PAL",
      GameVersion::NtscJ => "NTSC-J",
      GameVersion::NtscU0_02 => "NTSC-U 0-02",
      GameVersion::NewPlayControlJ => "New Play Control (JP)",
      GameVersion::TrilogyNtsc => "Trilogy NTSC",
      GameVersion::TrilogyPal => "Trilogy PAL",
      GameVersion::EchoesNtscU => "Echoes NTSC-U",
      GameVersion::EchoesPal => "Echoes PAL",
      GameVersion::EchoesNtscJ => "Echoes NTSC-J",
    }
  }

  /// Whether `defs_dir` has this revision's own decomp layouts, so `.bs` `= field`
  /// members resolve for it. Members with literal offsets are the game's default revision's
  /// regardless.
  pub fn is_supported(self, defs_dir: &Path) -> bool {
    self.layout_version(defs_dir) == self
  }

  /// The Korean release shares the NTSC-U game ID and is told apart only by its
  /// revision byte (48).
  ///
  /// Gotcha: Trilogy boots Prime 1, 2 and 3 from the same disc, so an `R3M*` ID
  /// doesn't prove Prime 1 is the game running.
  pub fn from_disc_header(game_id: &[u8], revision: u8) -> Option<GameVersion> {
    Some(match (game_id, revision) {
      (b"GM8E01", 0) => GameVersion::NtscU0_00,
      (b"GM8E01", 1) => GameVersion::NtscU0_01,
      (b"GM8E01", 2) => GameVersion::NtscU0_02,
      (b"GM8E01", 48) => GameVersion::NtscK,
      (b"GM8P01", 0) => GameVersion::Pal,
      (b"GM8J01", 0) => GameVersion::NtscJ,
      (b"R3IJ01", 0) => GameVersion::NewPlayControlJ,
      (b"R3ME01", 0) => GameVersion::TrilogyNtsc,
      (b"R3MP01", 0) => GameVersion::TrilogyPal,
      (b"G2ME01", 0) => GameVersion::EchoesNtscU,
      (b"G2MP01", 0) => GameVersion::EchoesPal,
      (b"G2MJ01", 0) => GameVersion::EchoesNtscJ,
      _ => return None,
    })
  }

  /// `None` when no game is loaded (zeroed header) or it isn't a known revision.
  pub fn detect(mem: &GameMemory) -> Option<GameVersion> {
    let mut game_id = [0u8; 6];
    for (i, byte) in game_id.iter_mut().enumerate() {
      *byte = mem.read_u8(GAME_ID_ADDR + i as u32)?;
    }
    GameVersion::from_disc_header(&game_id, mem.read_u8(DISC_REVISION_ADDR)?)
  }
}

impl std::fmt::Display for GameVersion {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{} ({})", self.label(), self.id())
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn ids_are_unique_and_decomp_shaped() {
    for (i, a) in GameVersion::ALL.iter().enumerate() {
      // Echoes has one revision per region, so its decomp IDs have no revision suffix.
      let len = if a.game() == Game::Echoes { 6 } else { 9 };
      assert_eq!(a.id().len(), len, "{a:?}");
      for b in &GameVersion::ALL[i + 1..] {
        assert_ne!(a.id(), b.id());
      }
    }
  }

  #[test]
  fn header_round_trips_through_id() {
    for v in GameVersion::ALL {
      let (game_id, rev) = v.id().split_once('_').unwrap_or((v.id(), "0"));
      let rev: u8 = rev.parse().unwrap();
      assert_eq!(
        GameVersion::from_disc_header(game_id.as_bytes(), rev),
        Some(v)
      );
    }
  }

  #[test]
  fn every_version_belongs_to_a_game_with_a_default_of_its_own() {
    for game in Game::ALL {
      assert_eq!(game.default_version().game(), game);
    }
    let listed: usize = Game::ALL.iter().map(|g| g.versions().count()).sum();
    assert_eq!(listed, GameVersion::ALL.len());
  }

  #[test]
  fn detects_from_memory() {
    let mut mem = GameMemory::new();
    assert_eq!(GameVersion::detect(&mem), None);

    mem.data[..8].copy_from_slice(b"GM8E01\0\x30");
    assert_eq!(GameVersion::detect(&mem), Some(GameVersion::NtscK));

    mem.data[..8].copy_from_slice(b"GM8P01\0\0");
    assert_eq!(GameVersion::detect(&mem), Some(GameVersion::Pal));

    mem.data[..8].copy_from_slice(b"G2ME01\0\0");
    assert_eq!(GameVersion::detect(&mem), Some(GameVersion::EchoesNtscU));

    // Prime 3
    mem.data[..8].copy_from_slice(b"RM3E01\0\0");
    assert_eq!(GameVersion::detect(&mem), None);
  }
}
