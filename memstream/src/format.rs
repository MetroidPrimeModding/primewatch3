//! On-disk layout.
//!
//! ```text
//! file    := Header Chunk* Index Trailer
//! Header  := MAGIC, mem_size u64, page_size u32, shuffle u8, pad u8, group_frames u16,
//!            key_segment u32, n_excluded u32, n_excluded * (start u64, end u64)
//! Chunk   := frame_count u32, meta_raw u32, meta_comp u32, key_comp u32, n_groups u32,
//!            n_groups * (raw u32, comp u32), n_key_segments * (comp u32),
//!            zstd(meta), zstd(key segment)*, zstd(group)*
//! Index   := n u32, then n * (offset u64, frame_count u32)
//! Trailer := index_offset u64, MAGIC
//! ```
//!
//! Each chunk is independently decodable: frame 0 of the chunk is a full keyframe, every
//! later frame is a sparse XOR delta against its predecessor. Deltas are split into groups of
//! `group_frames`, each its own zstd frame, so a seek decompresses only the groups between the
//! keyframe and the target and a long keyframe interval stays cheap to seek in.
//!
//! The keyframe is cut into `key_segment`-byte pieces (the last may be shorter), each its own
//! zstd frame, so it can be decoded on several threads; `n_key_segments` follows from
//! `mem_size` and `key_segment`, and `key_comp` is the sum of their sizes. 0 means one segment.
//!
//! `meta` (all varints): per frame `frame_no` (zigzag delta vs previous frame in the chunk,
//! absolute for the first), `flags` (u8), and for non-keyframes `n_pages` followed by page
//! indices (delta-coded). A group holds the XOR'd pages of its frames in order. Pages are
//! optionally byte-plane shuffled (4-byte words) before compression.
//!
//! Excluded ranges read back as zeros in every frame.

use std::ops::Range;

pub const MAGIC: &[u8; 8] = b"MSTRM003";
pub const FIXED_HEADER_LEN: usize = 28;
pub const CHUNK_HEADER_LEN: usize = 20;
pub const TRAILER_LEN: u64 = 16;

#[derive(Clone, Debug)]
pub struct Config {
  pub mem_size: usize,
  /// Granularity of dirty tracking. Must divide `mem_size` and be a multiple of 4.
  pub page_size: usize,
  /// Hard cap on frames per chunk (a keyframe is emitted at least this often).
  pub chunk_frames: usize,
  /// End a chunk early once the raw bytes of its dirty pages reach this (0 = no limit).
  /// Decoding cost on seek scales with this, not with frame count, so this bounds the worst
  /// seek through a busy stretch such as a room load.
  pub max_chain_bytes: usize,
  /// Delta frames per independently compressed group.
  pub group_frames: usize,
  pub zstd_level: i32,
  /// Keyframe segment size in bytes (0 = whole keyframe in one zstd frame). Smaller segments
  /// decode in parallel but lose matches across segment boundaries.
  pub key_segment: usize,
  /// Byte-plane shuffle within each page. Groups the mostly-zero high bytes of
  /// big-endian word XORs together.
  pub shuffle: bool,
  /// zstd long-distance matching with a 128 MiB window, so a page can match its own or
  /// other pages' content from many frames earlier (ring buffers repeat on a longer period
  /// than one frame). Costs compressor memory; decoding is unaffected beyond window size.
  pub long_window: bool,
  /// Byte ranges (offsets into memory) that are not recorded and read back as zeros.
  pub exclude: Vec<Range<usize>>,
}

impl Config {
  pub fn new(mem_size: usize) -> Self {
    Self {
      mem_size,
      page_size: 256,
      chunk_frames: 600,
      max_chain_bytes: 0,
      group_frames: 15,
      zstd_level: 3,
      key_segment: 1 << 20,
      shuffle: false,
      long_window: false,
      exclude: Vec::new(),
    }
  }

  pub fn validate(&self) -> std::io::Result<()> {
    let ok = self.page_size >= 4
      && self.page_size.is_multiple_of(4)
      && self.mem_size.is_multiple_of(self.page_size)
      && self.chunk_frames >= 1
      && self.key_segment.is_multiple_of(self.page_size)
      && (1..=u16::MAX as usize).contains(&self.group_frames)
      && self
        .exclude
        .iter()
        .all(|r| r.start < r.end && r.end <= self.mem_size);
    if ok {
      Ok(())
    } else {
      Err(std::io::Error::other("invalid memstream config"))
    }
  }

  /// Sorted, non-overlapping, merged copy of `exclude`.
  pub fn normalized_exclusions(&self) -> Vec<Range<usize>> {
    let mut v = self.exclude.clone();
    v.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in v {
      match out.last_mut() {
        Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
        _ => out.push(r),
      }
    }
    out
  }

  pub fn key_segment_len(&self) -> usize {
    match self.key_segment {
      0 => self.mem_size,
      n => n.min(self.mem_size),
    }
  }

  pub fn key_segments(&self) -> usize {
    self.mem_size.div_ceil(self.key_segment_len())
  }

  pub fn header_len(&self) -> u64 {
    (FIXED_HEADER_LEN + 4 + 16 * self.normalized_exclusions().len()) as u64
  }
}

/// `out[j * (n/4) + i] = input[i * 4 + j]`
pub fn shuffle4(input: &[u8], out: &mut [u8]) {
  let q = input.len() / 4;
  for (i, w) in input.as_chunks::<4>().0.iter().enumerate() {
    out[i] = w[0];
    out[q + i] = w[1];
    out[2 * q + i] = w[2];
    out[3 * q + i] = w[3];
  }
}

pub fn unshuffle4(input: &[u8], out: &mut [u8]) {
  let q = input.len() / 4;
  for (i, w) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
    w[0] = input[i];
    w[1] = input[q + i];
    w[2] = input[2 * q + i];
    w[3] = input[3 * q + i];
  }
}

pub fn xor_into(dst: &mut [u8], src: &[u8]) {
  debug_assert_eq!(dst.len(), src.len());
  // u64 chunks autovectorize well; the tail handles non-multiple-of-8 lengths.
  let mut d = dst.chunks_exact_mut(8);
  let mut s = src.chunks_exact(8);
  for (d, s) in (&mut d).zip(&mut s) {
    let v = u64::from_ne_bytes(d.try_into().unwrap()) ^ u64::from_ne_bytes(s.try_into().unwrap());
    d.copy_from_slice(&v.to_ne_bytes());
  }
  for (d, s) in d.into_remainder().iter_mut().zip(s.remainder()) {
    *d ^= *s;
  }
}
