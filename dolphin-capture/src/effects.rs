//! Audio buffers that come and go during play: those of the MusyX streams (music and other audio
//! played off the disc) and of its aux effects (reverb, chorus, delay and the games' own). Unlike
//! the other scratch memory they can't be excluded in the header: they are zeroed in each frame
//! instead.
//!
//! Layouts are from `stream.h` and `musyx.h`, and `CAuxEffect` and `CAuxEffectManager` in
//! `prime-decomp`.

use std::ops::Range;

/// Where a game keeps the effects it is running.
pub enum Effects {
  /// Prime 1: one static struct per effect type, and `CSfxManager::mCurrentAuxEffect`.
  Statics {
    current: u32,
    /// `sReverbHi`, `sChorus`, `sReverbStd` and `sDelay`, in `EAuxEffect` order.
    effects: [u32; 4],
  },
  /// Echoes: `CSfxManager::mAuxEffectManager`.
  Manager(u32),
}

/// MusyX's `streamInfo`, an array of `STREAM_INFO`.
pub struct Streams {
  pub table: u32,
  pub entry_size: u32,
}

const STREAMS: u32 = 64;
const STREAM_STATE: u32 = 0xC;
const STREAM_BUFFER: u32 = 0x14;
const STREAM_BYTES: u32 = 0x1C;
const STREAM_FREE: u32 = 0;
const STREAM_INACTIVE: u32 = 3;

const REVERB_HI: u32 = 0;
const CHORUS: u32 = 1;
const REVERB_STD: u32 = 2;
const DELAY: u32 = 3;
const FLANGER: u32 = 4;
const BITCRUSHER: u32 = 5;
const PHASER: u32 = 6;
const FILTERED_DELAY: u32 = 7;

const BUSES: u32 = 3;
const SLOTS: u32 = 4;
const BUS_SIZE: u32 = 0x804;
const SLOT_SIZE: u32 = 0x200;
const SLOT_STATE: u32 = 0x4;
const SLOT_TYPE: u32 = 0xC;
const SLOT_PARAMETERS: u32 = 0x20;
const STATE_FREE: u32 = 2;
const STATE_LAST: u32 = 8;

/// `_SND_REVHI_DELAYLINE` and `_SND_REVSTD_DELAYLINE`, with `length` in bytes.
const LINE_SIZE: u32 = 0x14;
const LINE_LENGTH: u32 = 0x8;
const LINE_INPUTS: u32 = 0xC;
/// One block of samples.
const BLOCK: u32 = 160 * 4;
/// Larger allocations come from `CGameAllocator`'s heap, which puts a header before each.
const MAX_POOLED: u32 = 0x400;
const MAX_BUFFER: u32 = 0x10_0000;

impl Effects {
  /// Zeroes the buffers of the running effects in `mem` (MEM1).
  pub fn clear_buffers(&self, mem: &mut [u8]) {
    for range in self.buffers(mem) {
      mem[range].fill(0);
    }
  }

  fn buffers(&self, mem: &[u8]) -> Vec<Range<usize>> {
    let mut found = Buffers {
      mem,
      ranges: Vec::new(),
    };
    match *self {
      Effects::Statics { current, effects } => {
        let kind = found.word(current);
        // A blank word reads as `ReverbHi`, which then has no buffers to find.
        if let Some(&effect) = effects.get(kind as usize) {
          found.effect(kind, effect);
        }
      }
      Effects::Manager(manager) => {
        for bus in 0..found.word(manager).min(BUSES) {
          let bus = manager + 4 + bus * BUS_SIZE;
          for slot in 0..found.word(bus).min(SLOTS) {
            let slot = bus + 4 + slot * SLOT_SIZE;
            let state = found.word(slot + SLOT_STATE);
            if state != STATE_FREE && state <= STATE_LAST {
              found.effect(found.word(slot + SLOT_TYPE), slot + SLOT_PARAMETERS);
            }
          }
        }
      }
    }
    found.ranges
  }
}

impl Streams {
  /// Zeroes the buffers of the allocated streams in `mem` (MEM1).
  pub fn clear_buffers(&self, mem: &mut [u8]) {
    for range in self.buffers(mem) {
      mem[range].fill(0);
    }
  }

  fn buffers(&self, mem: &[u8]) -> Vec<Range<usize>> {
    let mut found = Buffers {
      mem,
      ranges: Vec::new(),
    };
    for stream in 0..STREAMS {
      let entry = self.table + stream * self.entry_size;
      let state = found.word(entry + STREAM_STATE) >> 24;
      // A freed stream keeps its pointer to memory that may since have been reused.
      if state != STREAM_FREE && state <= STREAM_INACTIVE {
        found.push(
          found.word(entry + STREAM_BUFFER),
          found.word(entry + STREAM_BYTES),
        );
      }
    }
    found.ranges
  }
}

struct Buffers<'a> {
  mem: &'a [u8],
  ranges: Vec<Range<usize>>,
}

impl Buffers<'_> {
  fn word(&self, addr: u32) -> u32 {
    let at = (addr & 0x7FFF_FFFF) as usize;
    self
      .mem
      .get(at..at + 4)
      .map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()))
  }

  /// Takes a buffer of `len` bytes, unless it can't be a live allocation.
  fn push(&mut self, ptr: u32, len: u32) {
    if ptr >> 24 < 0x80 || !ptr.is_multiple_of(32) || !(1..=MAX_BUFFER).contains(&len) {
      return;
    }
    let at = (ptr & 0x7FFF_FFFF) as usize;
    let end = at + len as usize;
    let live = len <= MAX_POOLED
      || (self.word(ptr - 32) == 0xEFEF_EFEF
        && self.word(ptr - 28) == len
        // The allocated flag, in the low bits of the previous-block pointer.
        && self.word(ptr - 16) & 1 == 1
        && self.word(ptr - 4) == 0xEAEA_EAEA);
    if live && end <= self.mem.len() {
      self.ranges.push(at..end);
    }
  }

  fn effect(&mut self, kind: u32, at: u32) {
    match kind {
      REVERB_HI => self.reverb(at, 9, 0x1A4, 0x1AC),
      REVERB_STD => self.reverb(at, 6, 0x120, 0x124),
      // One allocation, split between the channels.
      CHORUS => self.push(self.word(at), 9 * BLOCK),
      DELAY => {
        for channel in 0..3 {
          let blocks = self.word(at + channel * 4);
          self.push(
            self.word(at + 0x30 + channel * 4),
            blocks.saturating_mul(BLOCK),
          );
        }
      }
      // `SAuxEffectProcessingState`'s float buffers. The flanger's own delay lines, inside its
      // processor object, are left alone.
      FLANGER | BITCRUSHER | PHASER => {
        for channel in 0..3 {
          self.push(self.word(at + 0x8 + channel * 4), BLOCK);
        }
      }
      FILTERED_DELAY => {
        for channel in 0..3 {
          let blocks = self.word(at + channel * 4);
          self.push(
            self.word(at + 0x38 + channel * 4),
            blocks.saturating_mul(BLOCK),
          );
        }
      }
      _ => {}
    }
  }

  /// `count` all-pass and then `count` comb delay lines, and a pre-delay line per channel.
  fn reverb(&mut self, at: u32, count: u32, pre_delay_time: u32, pre_delay_lines: u32) {
    for line in 0..count * 2 {
      let line = at + line * LINE_SIZE;
      self.push(self.word(line + LINE_INPUTS), self.word(line + LINE_LENGTH));
    }
    let len = self.word(at + pre_delay_time).saturating_mul(4);
    for channel in 0..3 {
      self.push(self.word(at + pre_delay_lines + channel * 4), len);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn put(mem: &mut [u8], addr: u32, value: u32) {
    let at = (addr & 0x7FFF_FFFF) as usize;
    mem[at..at + 4].copy_from_slice(&value.to_be_bytes());
  }

  fn allocate(mem: &mut [u8], ptr: u32, len: u32) {
    put(mem, ptr - 32, 0xEFEF_EFEF);
    put(mem, ptr - 28, len);
    put(mem, ptr - 16, 0x8000_0001);
    put(mem, ptr - 4, 0xEAEA_EAEA);
  }

  #[test]
  fn stream_buffers_are_cleared_unless_free() {
    let streams = Streams {
      table: 0x8000_1000,
      entry_size: 0x64,
    };
    let mut mem = vec![0; 0x4_0000];
    let entry = 0x8000_1000 + 0x64;
    put(&mut mem, entry + STREAM_BUFFER, 0x8001_0000);
    put(&mut mem, entry + STREAM_BYTES, 0x800);
    allocate(&mut mem, 0x8001_0000, 0x800);
    assert!(streams.buffers(&mem).is_empty());

    // The state is the first byte of its word.
    put(&mut mem, entry + STREAM_STATE, 2 << 24);
    let buffer = 0x1_0000..0x1_0800;
    assert_eq!(streams.buffers(&mem), [buffer]);
  }

  #[test]
  fn only_the_current_static_effect_is_cleared() {
    let effects = Effects::Statics {
      current: 0x8000_0100,
      effects: [0x8000_1000, 0x8000_2000, 0x8000_3000, 0x8000_4000],
    };
    let mut mem = vec![0u8; 0x2_0000];
    // Both the delay and the chorus point somewhere, but only the delay is running.
    put(&mut mem, 0x8000_0100, DELAY);
    put(&mut mem, 0x8000_4000, 2);
    put(&mut mem, 0x8000_4030, 0x8001_0000);
    allocate(&mut mem, 0x8001_0000, 2 * BLOCK);
    put(&mut mem, 0x8000_2000, 0x8001_8000);
    allocate(&mut mem, 0x8001_8000, 9 * BLOCK);
    let delay = 0x1_0000..0x1_0000 + 2 * BLOCK as usize;
    assert_eq!(effects.buffers(&mem), [delay]);

    put(&mut mem, 0x8000_0100, u32::MAX);
    assert!(effects.buffers(&mem).is_empty());
  }

  #[test]
  fn manager_slots_are_followed_unless_free_or_reallocated() {
    let manager = 0x8000_1000;
    let effects = Effects::Manager(manager);
    let mut mem = vec![0u8; 0x2_0000];
    put(&mut mem, manager, 3);
    // The second slot of the second bus.
    let bus = manager + 4 + BUS_SIZE;
    let slot = bus + 4 + SLOT_SIZE;
    put(&mut mem, bus, 2);
    put(&mut mem, slot + SLOT_TYPE, REVERB_STD);
    let comb = slot + SLOT_PARAMETERS + 6 * LINE_SIZE;
    put(&mut mem, comb + LINE_LENGTH, 0x800);
    put(&mut mem, comb + LINE_INPUTS, 0x8001_0000);
    allocate(&mut mem, 0x8001_0000, 0x800);
    let line = 0x1_0000..0x1_0800;
    assert_eq!(effects.buffers(&mem), [line]);

    // Something else was allocated there since.
    put(&mut mem, 0x8001_0000 - 28, 0x900);
    assert!(effects.buffers(&mem).is_empty());
    put(&mut mem, 0x8001_0000 - 28, 0x800);
    put(&mut mem, slot + SLOT_STATE, STATE_FREE);
    assert!(effects.buffers(&mem).is_empty());
  }
}
