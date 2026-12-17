//! On-disk layout.
//!
//! ```text
//! file    := Header Chunk* Index Trailer
//! Header  := MAGIC, mem_size u64, page_size u32, shuffle u8, pad[3]
//! Chunk   := frame_count u32, meta_raw u32, meta_comp u32, data_raw u32, data_comp u32,
//!            zstd(meta), zstd(data)
//! Index   := n u32, then n * (offset u64, frame_count u32)
//! Trailer := index_offset u64, MAGIC
//! ```
//!
//! Each chunk is independently decodable: frame 0 of the chunk is a full keyframe, every
//! later frame is a sparse XOR delta against its predecessor.
//!
//! `meta` (all varints): per frame `frame_no` (zigzag delta vs previous frame), `flags`
//! (u8), and for non-keyframes `n_pages` followed by page indices (delta-coded).
//! `data`: keyframe memory, then the XOR'd pages of each delta frame in order. Pages are
//! optionally byte-plane shuffled (4-byte words) before compression.

pub const MAGIC: &[u8; 8] = b"MSTRM001";
pub const HEADER_LEN: u64 = 24;
pub const CHUNK_HEADER_LEN: usize = 20;
pub const TRAILER_LEN: u64 = 16;

#[derive(Clone, Debug)]
pub struct Config {
  pub mem_size: usize,
  /// Granularity of dirty tracking. Must divide `mem_size` and be a multiple of 4.
  pub page_size: usize,
  /// Hard cap on frames per chunk (a keyframe is emitted at least this often).
  pub chunk_frames: usize,
  /// Also end a chunk early once its raw delta payload reaches `mem_size`, so busy
  /// stretches get more keyframes (a delta stream that big is worse than a keyframe).
  pub adaptive_chunks: bool,
  pub zstd_level: i32,
  /// Byte-plane shuffle within each page. Groups the mostly-zero high bytes of
  /// big-endian word XORs together.
  pub shuffle: bool,
  /// zstd long-distance matching with a 128 MiB window, so a page can match its own or
  /// other pages' content from many frames earlier (ring buffers repeat on a longer period
  /// than one frame). Costs compressor memory; decoding is unaffected beyond window size.
  pub long_window: bool,
}

impl Config {
  pub fn new(mem_size: usize) -> Self {
    Self {
      mem_size,
      page_size: 1024,
      chunk_frames: 300,
      adaptive_chunks: true,
      zstd_level: 3,
      shuffle: true,
      long_window: false,
    }
  }

  pub fn validate(&self) -> std::io::Result<()> {
    let ok = self.page_size >= 4
      && self.page_size.is_multiple_of(4)
      && self.mem_size.is_multiple_of(self.page_size)
      && self.chunk_frames >= 1;
    if ok {
      Ok(())
    } else {
      Err(std::io::Error::other("invalid memstream config"))
    }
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
