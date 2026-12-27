//! Prime 1 and Echoes revisions and where each keeps `CGraphics::mFrameCounter`, the once-per-rendered-
//! frame trigger (incremented at the end of `CGraphics::EndScene`; static, never resets).
//!
//! Addresses come from `config/<id>/symbols.txt` in `prime-decomp` and
//! `echoes-decomp`.

pub struct Version {
  pub id: &'static str,
  pub game_id: &'static [u8; 6],
  pub revision: u8,
  pub frame_counter: u32,
  /// Address of the `!#$MetroidBuildInfo` string, for booting a bare DOL (`-e main.dol`)
  /// where no disc header is copied to `0x80000000`. NTSC-J has no such symbol.
  pub build_info: Option<u32>,
  /// `(address, size)` of transient render scratch that the game rewrites every frame: the
  /// GX command FIFO (`sGraphicsFifo`) and `Skinning::sStaticSkinningData`. Together they are
  /// about 70% of all changed bytes in a typical recording and are of no use for inspecting
  /// game state. Empty for Prime 1 PAL and Echoes, whose buffers are heap-allocated
  /// rather than static.
  pub render_buffers: &'static [(u32, u32)],
}

pub const VERSIONS: &[Version] = &[
  Version {
    id: "GM8E01_00",
    game_id: b"GM8E01",
    revision: 0,
    frame_counter: 0x805A_93C0,
    build_info: Some(0x803C_C588),
    render_buffers: &[(0x803F7560, 0x60000), (0x804BFFC0, 0x80000)],
  },
  Version {
    id: "GM8E01_01",
    game_id: b"GM8E01",
    revision: 1,
    frame_counter: 0x805A_95A0,
    build_info: Some(0x803C_C768),
    render_buffers: &[(0x803F7740, 0x60000), (0x804C01A0, 0x80000)],
  },
  Version {
    id: "GM8E01_02",
    game_id: b"GM8E01",
    revision: 2,
    frame_counter: 0x805A_A460,
    build_info: Some(0x803C_D648),
    render_buffers: &[(0x803F85C0, 0x60000), (0x804C1040, 0x80000)],
  },
  Version {
    id: "GM8E01_48",
    game_id: b"GM8E01",
    revision: 48,
    frame_counter: 0x805A_90A0,
    build_info: Some(0x803C_C688),
    render_buffers: &[(0x803F7240, 0x60000), (0x804BFCA0, 0x80000)],
  },
  Version {
    id: "GM8P01_00",
    game_id: b"GM8P01",
    revision: 0,
    frame_counter: 0x8046_B4F0,
    build_info: Some(0x803B_6924),
    render_buffers: &[],
  },
  Version {
    id: "GM8J01_00",
    game_id: b"GM8J01",
    revision: 0,
    frame_counter: 0x8059_2480,
    build_info: None,
    render_buffers: &[(0x803E03E0, 0x60000), (0x804A9020, 0x80000)],
  },
  Version {
    id: "G2ME01",
    game_id: b"G2ME01",
    revision: 0,
    frame_counter: 0x8041_9988,
    build_info: Some(0x803A_C3B0),
    render_buffers: &[],
  },
  Version {
    id: "G2MP01",
    game_id: b"G2MP01",
    revision: 0,
    frame_counter: 0x8041_AC70,
    build_info: Some(0x803A_D710),
    render_buffers: &[],
  },
  Version {
    id: "G2MJ01",
    game_id: b"G2MJ01",
    revision: 0,
    frame_counter: 0x8041_CA08,
    build_info: Some(0x803A_F944),
    render_buffers: &[],
  },
];

const BUILD_INFO_MARKER: &[u8] = b"!#$MetroidBuildInfo!#$Build v";

/// `mem` is MEM1 (guest `0x80000000` at index 0). Prefers the disc header, then falls back
/// to the build-info string. Trilogy and New Play Control are not covered.
pub fn detect(mem: &[u8]) -> Option<&'static Version> {
  if mem.len() >= 8
    && let Some(v) = VERSIONS
      .iter()
      .find(|v| &mem[..6] == v.game_id && mem[7] == v.revision)
  {
    return Some(v);
  }
  VERSIONS.iter().find(|v| {
    v.build_info.is_some_and(|a| {
      let off = (a & 0x7FFF_FFFF) as usize;
      mem.get(off..off + BUILD_INFO_MARKER.len()) == Some(BUILD_INFO_MARKER)
    })
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn header_wins_and_blank_memory_is_unknown() {
    let mut mem = vec![0u8; 0x1800000];
    assert!(detect(&mem).is_none());
    mem[..8].copy_from_slice(b"GM8E01\0\x30");
    assert_eq!(detect(&mem).unwrap().id, "GM8E01_48");
  }

  #[test]
  fn build_string_identifies_bare_dol() {
    for v in VERSIONS.iter().filter(|v| v.build_info.is_some()) {
      let mut mem = vec![0u8; 0x1800000];
      let off = (v.build_info.unwrap() & 0x7FFF_FFFF) as usize;
      mem[off..off + BUILD_INFO_MARKER.len()].copy_from_slice(BUILD_INFO_MARKER);
      assert_eq!(detect(&mem).unwrap().id, v.id);
    }
  }
}
