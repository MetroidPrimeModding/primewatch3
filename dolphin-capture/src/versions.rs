//! Prime 1 and Echoes revisions and where each keeps `CGraphics::mFrameCounter`, the once-per-rendered-
//! frame trigger (incremented at the end of `CGraphics::EndScene`; static, never resets).
//!
//! Addresses come from `config/<id>/symbols.txt` in `prime-decomp` and
//! `echoes-decomp`.

use crate::effects::{Effects, Streams};
use std::ops::Range;

/// Where MusyX keeps the pointers to its sample buffers: decoded and mixed audio that is rebuilt
/// every few milliseconds. The voice and studio state that says what is playing isn't listed.
pub struct Audio {
  pub ai_buffer: u32,
  pub cmd_list: u32,
  pub surround: u32,
  pub itd_buffer: u32,
  pub hrtf_history: u32,
  /// `dspStudio`, the studio array itself.
  pub studios: u32,
  pub num_studios: u32,
  pub num_voices: u32,
}

pub struct Version {
  pub id: &'static str,
  pub game_id: &'static [u8; 6],
  pub revision: u8,
  pub frame_counter: u32,
  /// Address of the `!#$MetroidBuildInfo` string, for booting a bare DOL (`-e main.dol`)
  /// where no disc header is copied to `0x80000000`. NTSC-J has no such symbol.
  pub build_info: Option<u32>,
  /// `(address, size)` of transient render scratch that the game rewrites every frame: in
  /// Prime 1, the GX command FIFO (`sGraphicsFifo`) and `Skinning::sStaticSkinningData`.
  /// Together they are about 70% of all changed bytes in a typical recording and are of no use
  /// for inspecting game state. Empty for Prime 1 PAL, whose buffers are heap-allocated.
  pub render_buffers: &'static [(u32, u32)],
  /// The same for buffers allocated at boot, as `(address of the base pointer, address of the
  /// size)`: in Echoes, `FifoObj`, and `GPUMemory`'s `sBufferBase` and `sBufferSize`.
  pub heap_render_buffers: &'static [(u32, u32)],
  /// `(mpSpareBuffer, mSpareBufferSize)`: a scratch framebuffer for screen effects.
  pub spare_buffer: (u32, u32),
  pub audio: Audio,
  pub effects: Effects,
  pub streams: Streams,
}

pub const VERSIONS: &[Version] = &[
  Version {
    id: "GM8E01_00",
    game_id: b"GM8E01",
    revision: 0,
    frame_counter: 0x805A_93C0,
    build_info: Some(0x803C_C588),
    render_buffers: &[(0x803F7560, 0x60000), (0x804BFFC0, 0x80000)],
    heap_render_buffers: &[],
    spare_buffer: (0x805A_93E8, 0x805A_93E4),
    audio: Audio {
      ai_buffer: 0x805A_9B8C,
      cmd_list: 0x805A_9B00,
      surround: 0x805A_9B0C,
      itd_buffer: 0x805A_9B10,
      hrtf_history: 0x805A_9B08,
      studios: 0x8055_F260,
      num_studios: 0x805A_9B4C,
      num_voices: 0x805A_9B4D,
    },
    effects: Effects::Statics {
      current: 0x805A_8770,
      effects: [0x805A_4B68, 0x805A_4D48, 0x805A_4DE4, 0x805A_4F38],
    },
    streams: Streams {
      table: 0x8055_13F8,
      entry_size: 0x64,
    },
  },
  Version {
    id: "GM8E01_01",
    game_id: b"GM8E01",
    revision: 1,
    frame_counter: 0x805A_95A0,
    build_info: Some(0x803C_C768),
    render_buffers: &[(0x803F7740, 0x60000), (0x804C01A0, 0x80000)],
    heap_render_buffers: &[],
    spare_buffer: (0x805A_95C8, 0x805A_95C4),
    audio: Audio {
      ai_buffer: 0x805A_9D6C,
      cmd_list: 0x805A_9CE0,
      surround: 0x805A_9CEC,
      itd_buffer: 0x805A_9CF0,
      hrtf_history: 0x805A_9CE8,
      studios: 0x8055_F440,
      num_studios: 0x805A_9D2C,
      num_voices: 0x805A_9D2D,
    },
    effects: Effects::Statics {
      current: 0x805A_8950,
      effects: [0x805A_4D48, 0x805A_4F28, 0x805A_4FC4, 0x805A_5118],
    },
    streams: Streams {
      table: 0x8055_15D8,
      entry_size: 0x64,
    },
  },
  Version {
    id: "GM8E01_02",
    game_id: b"GM8E01",
    revision: 2,
    frame_counter: 0x805A_A460,
    build_info: Some(0x803C_D648),
    render_buffers: &[(0x803F85C0, 0x60000), (0x804C1040, 0x80000)],
    heap_render_buffers: &[],
    spare_buffer: (0x805A_A488, 0x805A_A484),
    audio: Audio {
      ai_buffer: 0x805A_AC3C,
      cmd_list: 0x805A_ABB0,
      surround: 0x805A_ABBC,
      itd_buffer: 0x805A_ABC0,
      hrtf_history: 0x805A_ABB8,
      studios: 0x8056_02E0,
      num_studios: 0x805A_ABFC,
      num_voices: 0x805A_ABFD,
    },
    effects: Effects::Statics {
      current: 0x805A_9800,
      effects: [0x805A_5BE8, 0x805A_5DC8, 0x805A_5E64, 0x805A_5FB8],
    },
    streams: Streams {
      table: 0x8055_2478,
      entry_size: 0x64,
    },
  },
  Version {
    id: "GM8E01_48",
    game_id: b"GM8E01",
    revision: 48,
    frame_counter: 0x805A_90A0,
    build_info: Some(0x803C_C688),
    render_buffers: &[(0x803F7240, 0x60000), (0x804BFCA0, 0x80000)],
    heap_render_buffers: &[],
    spare_buffer: (0x805A_90C8, 0x805A_90C4),
    audio: Audio {
      ai_buffer: 0x805A_986C,
      cmd_list: 0x805A_97E0,
      surround: 0x805A_97EC,
      itd_buffer: 0x805A_97F0,
      hrtf_history: 0x805A_97E8,
      studios: 0x8055_EF40,
      num_studios: 0x805A_982C,
      num_voices: 0x805A_982D,
    },
    effects: Effects::Statics {
      current: 0x805A_8450,
      effects: [0x805A_4848, 0x805A_4A28, 0x805A_4AC4, 0x805A_4C18],
    },
    streams: Streams {
      table: 0x8055_10D8,
      entry_size: 0x64,
    },
  },
  Version {
    id: "GM8P01_00",
    game_id: b"GM8P01",
    revision: 0,
    frame_counter: 0x8046_B4F0,
    build_info: Some(0x803B_6924),
    render_buffers: &[],
    heap_render_buffers: &[],
    spare_buffer: (0x8046_B518, 0x8046_B514),
    audio: Audio {
      ai_buffer: 0x8046_BCCC,
      cmd_list: 0x8046_BC40,
      surround: 0x8046_BC4C,
      itd_buffer: 0x8046_BC50,
      hrtf_history: 0x8046_BC48,
      studios: 0x8042_1300,
      num_studios: 0x8046_BC8C,
      num_voices: 0x8046_BC8D,
    },
    effects: Effects::Statics {
      current: 0x8046_A848,
      effects: [0x8046_6C08, 0x8046_6DE8, 0x8046_6E84, 0x8046_6FD8],
    },
    streams: Streams {
      table: 0x8041_3498,
      entry_size: 0x64,
    },
  },
  Version {
    id: "GM8J01_00",
    game_id: b"GM8J01",
    revision: 0,
    frame_counter: 0x8059_2480,
    build_info: None,
    render_buffers: &[(0x803E03E0, 0x60000), (0x804A9020, 0x80000)],
    heap_render_buffers: &[],
    spare_buffer: (0x8059_24A8, 0x8059_24A4),
    audio: Audio {
      ai_buffer: 0x8059_2C64,
      cmd_list: 0x8059_2BD8,
      surround: 0x8059_2BE4,
      itd_buffer: 0x8059_2BE8,
      hrtf_history: 0x8059_2BE0,
      studios: 0x8054_82C0,
      num_studios: 0x8059_2C24,
      num_voices: 0x8059_2C25,
    },
    effects: Effects::Statics {
      current: 0x8059_1808,
      effects: [0x8058_DBC8, 0x8058_DDA8, 0x8058_DE44, 0x8058_DF98],
    },
    streams: Streams {
      table: 0x8053_A458,
      entry_size: 0x64,
    },
  },
  Version {
    id: "G2ME01",
    game_id: b"G2ME01",
    revision: 0,
    frame_counter: 0x8041_9988,
    build_info: Some(0x803A_C3B0),
    render_buffers: &[],
    heap_render_buffers: &[(0x803E_1248, 0x803E_1250), (0x8041_9C58, 0x8041_8C78)],
    spare_buffer: (0x8041_99B8, 0x8041_99B4),
    audio: Audio {
      ai_buffer: 0x8041_A39C,
      cmd_list: 0x8041_A308,
      surround: 0x8041_A318,
      itd_buffer: 0x8041_A31C,
      hrtf_history: 0x8041_A314,
      studios: 0x803F_FC98,
      num_studios: 0x8041_A351,
      num_voices: 0x8041_A352,
    },
    effects: Effects::Manager(0x8041_52DC),
    streams: Streams {
      table: 0x803F_1918,
      entry_size: 0x68,
    },
  },
  Version {
    id: "G2MP01",
    game_id: b"G2MP01",
    revision: 0,
    frame_counter: 0x8041_AC70,
    build_info: Some(0x803A_D710),
    render_buffers: &[],
    heap_render_buffers: &[(0x803E_2468, 0x803E_2470), (0x8041_AF50, 0x8041_9F68)],
    spare_buffer: (0x8041_ACA0, 0x8041_AC9C),
    audio: Audio {
      ai_buffer: 0x8041_B69C,
      cmd_list: 0x8041_B608,
      surround: 0x8041_B618,
      itd_buffer: 0x8041_B61C,
      hrtf_history: 0x8041_B614,
      studios: 0x8040_0EB8,
      num_studios: 0x8041_B651,
      num_voices: 0x8041_B652,
    },
    effects: Effects::Manager(0x8041_65BC),
    streams: Streams {
      table: 0x803F_2B38,
      entry_size: 0x68,
    },
  },
  Version {
    id: "G2MJ01",
    game_id: b"G2MJ01",
    revision: 0,
    frame_counter: 0x8041_CA08,
    build_info: Some(0x803A_F944),
    render_buffers: &[],
    heap_render_buffers: &[(0x803E_41E8, 0x803E_41F0), (0x8041_CCD8, 0x8041_BD20)],
    spare_buffer: (0x8041_CA38, 0x8041_CA34),
    audio: Audio {
      ai_buffer: 0x8041_D41C,
      cmd_list: 0x8041_D388,
      surround: 0x8041_D398,
      itd_buffer: 0x8041_D39C,
      hrtf_history: 0x8041_D394,
      studios: 0x8040_2C38,
      num_studios: 0x8041_D3D1,
      num_voices: 0x8041_D3D2,
    },
    effects: Effects::Manager(0x8041_833C),
    streams: Streams {
      table: 0x803F_48B8,
      entry_size: 0x68,
    },
  },
];

/// `__OSActiveThreadQueue.head`. The main thread, created by `OSInit`, is first in it.
const ACTIVE_THREADS: u32 = 0x8000_00DC;
/// `OSThread::stackBase`, the high end, and `OSThread::stackEnd`.
const STACK_BASE_OFFSET: u32 = 0x304;
const STACK_END_OFFSET: u32 = 0x308;
const STUDIO_SIZE: u32 = 0xBC;
/// `DSPstudioinfo::main[0]`, which starts one allocation holding all of a studio's mix buffers.
const STUDIO_MIX_OFFSET: u32 = 0x28;
const STUDIO_MIX_SIZE: u32 = 0x3C00;
const MAX_STUDIOS: u32 = 8;
const MAX_VOICES: u32 = 64;
const MAX_HEAP_BUFFER: u32 = 0x10_0000;

impl Version {
  /// The ranges to leave out of a recording that starts with `mem` (MEM1). A heap buffer that
  /// isn't allocated yet in `mem` is recorded.
  /// Zeroes, in one frame of MEM1, the audio buffers that can't be excluded in a recording's
  /// header because they are allocated and freed during play.
  pub fn clear_audio_buffers(&self, mem: &mut [u8]) {
    self.effects.clear_buffers(mem);
    self.streams.clear_buffers(mem);
  }

  pub fn transient_ranges(&self, mem: &[u8]) -> Vec<Range<usize>> {
    let offset = |addr: u32| (addr & 0x7FFF_FFFF) as usize;
    let bytes = |addr: u32, len: usize| mem.get(offset(addr)..offset(addr) + len);
    let byte = |addr| bytes(addr, 1).map_or(0, |b| u32::from(b[0]));
    let word = |addr| bytes(addr, 4).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()));
    // Guards against reading the pointers and sizes before the game has filled them in.
    let allocated = |base: u32, size: u32| {
      base >> 24 >= 0x80
        && (1..=MAX_HEAP_BUFFER).contains(&size)
        && offset(base) + size as usize <= mem.len()
    };

    let main_thread = word(ACTIVE_THREADS);
    let stack = if main_thread >> 24 >= 0x80 {
      let base = word(main_thread + STACK_BASE_OFFSET);
      let end = word(main_thread + STACK_END_OFFSET);
      (end, base.saturating_sub(end))
    } else {
      (0, 0)
    };
    let (spare_base, spare_size) = self.spare_buffer;
    let spare = (word(spare_base), word(spare_size));

    let audio = &self.audio;
    let num_studios = byte(audio.num_studios).min(MAX_STUDIOS);
    let num_voices = byte(audio.num_voices).min(MAX_VOICES);
    let studio_mixes = (0..num_studios).map(|i| {
      let mix = word(audio.studios + i * STUDIO_SIZE + STUDIO_MIX_OFFSET);
      (mix, STUDIO_MIX_SIZE)
    });
    let heap = self
      .heap_render_buffers
      .iter()
      .map(|&(base, size)| (word(base), word(size)))
      .chain([
        stack,
        spare,
        (word(audio.ai_buffer), 0xA00),
        (word(audio.cmd_list), 0x800),
        (word(audio.surround), 0x280),
        (word(audio.itd_buffer), num_voices * 0x40),
        (word(audio.hrtf_history), 0x100),
      ])
      .chain(studio_mixes)
      .filter(|&(base, size)| allocated(base, size));

    self
      .render_buffers
      .iter()
      .copied()
      .chain(heap)
      .map(|(addr, len)| offset(addr)..offset(addr) + len as usize)
      .collect()
  }
}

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
  fn heap_buffers_are_followed_once_allocated() {
    let version = VERSIONS.iter().find(|v| v.id == "G2ME01").unwrap();
    let mut mem = vec![0u8; 0x1800000];
    assert!(version.transient_ranges(&mem).is_empty());
    for (addr, value) in [
      (0x3E_1248, 0x8057_A8A0u32),
      (0x3E_1250, 0x6_0000),
      (0x41_9C58, 0x8062_08A0),
      (0x41_8C78, 0x4_0000),
      (0x41_A39C, 0x807B_7B40),
      // The main thread and its stack bounds, then the spare framebuffer.
      (0xDC, 0x803E_2090),
      (0x3E_2090 + 0x304, 0x8043_5908),
      (0x3E_2090 + 0x308, 0x8041_F904),
      (0x41_99B8, 0x805D_A8A0),
      (0x41_99B4, 0x4_6000),
      // The second studio's mix buffers.
      (0x3F_FC98 + 0xBC + 0x28, 0x807B_CD00),
    ] {
      mem[addr..addr + 4].copy_from_slice(&value.to_be_bytes());
    }
    mem[0x41_A351] = 2;
    let fifo = 0x57_A8A0..0x5D_A8A0;
    let gpu_memory = 0x62_08A0..0x66_08A0;
    let ai = 0x7B_7B40..0x7B_8540;
    let mix = 0x7B_CD00..0x7C_0900;
    let stack = 0x41_F904..0x43_5908;
    let spare = 0x5D_A8A0..0x62_08A0;
    assert_eq!(
      version.transient_ranges(&mem),
      [fifo, gpu_memory, stack, spare, ai, mix]
    );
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
