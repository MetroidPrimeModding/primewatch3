use crate::format::*;
use crate::varint;
use std::io::{self, Write};

pub struct Recorder<W: Write> {
  w: W,
  cfg: Config,
  prev: Vec<u8>,
  meta: Vec<u8>,
  data: Vec<u8>,
  page_scratch: Vec<u8>,
  changed: Vec<u32>,
  frames_in_chunk: usize,
  delta_bytes: usize,
  last_frame_no: i64,
  index: Vec<(u64, u32)>,
  offset: u64,
  total_frames: u64,
  meta_comp_bytes: u64,
  data_comp_bytes: u64,
  compressor: zstd::bulk::Compressor<'static>,
}

impl<W: Write> Recorder<W> {
  pub fn new(mut w: W, cfg: Config) -> io::Result<Self> {
    cfg.validate()?;
    w.write_all(MAGIC)?;
    w.write_all(&(cfg.mem_size as u64).to_le_bytes())?;
    w.write_all(&(cfg.page_size as u32).to_le_bytes())?;
    w.write_all(&[cfg.shuffle as u8, 0, 0, 0])?;
    let mut compressor = zstd::bulk::Compressor::new(cfg.zstd_level)?;
    if cfg.long_window {
      compressor.set_parameter(zstd::zstd_safe::CParameter::WindowLog(27))?;
      compressor.set_parameter(zstd::zstd_safe::CParameter::EnableLongDistanceMatching(
        true,
      ))?;
    }
    Ok(Self {
      compressor,
      prev: vec![0; cfg.mem_size],
      page_scratch: vec![0; cfg.page_size],
      w,
      cfg,
      meta: Vec::new(),
      data: Vec::new(),
      changed: Vec::new(),
      frames_in_chunk: 0,
      delta_bytes: 0,
      last_frame_no: 0,
      index: Vec::new(),
      offset: HEADER_LEN,
      total_frames: 0,
      meta_comp_bytes: 0,
      data_comp_bytes: 0,
    })
  }

  pub fn frames(&self) -> u64 {
    self.total_frames
  }

  pub fn chunk_count(&self) -> usize {
    self.index.len()
  }

  /// Compressed (metadata, page data incl. keyframes) bytes written so far.
  pub fn compressed_split(&self) -> (u64, u64) {
    (self.meta_comp_bytes, self.data_comp_bytes)
  }

  /// Compressed bytes written so far (excludes the chunk currently being built).
  pub fn bytes_written(&self) -> u64 {
    self.offset
  }

  /// `frame_no` need not be contiguous or monotonic (dropped frames, savestate loads);
  /// the reader addresses frames by their sequence index and reports `frame_no` back.
  pub fn push_frame(&mut self, frame_no: u64, flags: u8, mem: &[u8]) -> io::Result<()> {
    if mem.len() != self.cfg.mem_size {
      return Err(io::Error::other("frame size does not match config"));
    }
    if self.frames_in_chunk == 0 {
      // Chunks decode independently, so the first frame number is absolute.
      self.last_frame_no = 0;
    }
    varint::put_signed(&mut self.meta, frame_no as i64 - self.last_frame_no);
    self.meta.push(flags);
    self.last_frame_no = frame_no as i64;

    if self.frames_in_chunk == 0 {
      self.write_keyframe(mem);
    } else {
      self.write_delta(mem);
    }
    self.frames_in_chunk += 1;
    self.total_frames += 1;

    let full = self.frames_in_chunk >= self.cfg.chunk_frames
      || (self.cfg.adaptive_chunks && self.delta_bytes >= self.cfg.mem_size);
    if full {
      self.flush_chunk()?;
    }
    Ok(())
  }

  fn write_keyframe(&mut self, mem: &[u8]) {
    self.prev.copy_from_slice(mem);
    let ps = self.cfg.page_size;
    if self.cfg.shuffle {
      let start = self.data.len();
      self.data.resize(start + mem.len(), 0);
      for (src, dst) in mem
        .chunks_exact(ps)
        .zip(self.data[start..].chunks_exact_mut(ps))
      {
        shuffle4(src, dst);
      }
    } else {
      self.data.extend_from_slice(mem);
    }
  }

  fn write_delta(&mut self, mem: &[u8]) {
    let ps = self.cfg.page_size;
    self.changed.clear();
    for (i, (cur, prev)) in mem
      .chunks_exact(ps)
      .zip(self.prev.chunks_exact(ps))
      .enumerate()
    {
      if cur != prev {
        self.changed.push(i as u32);
      }
    }

    varint::put(&mut self.meta, self.changed.len() as u64);
    let mut last = 0u32;
    for &p in &self.changed {
      varint::put(&mut self.meta, (p - last) as u64);
      last = p;
    }

    for &p in &self.changed {
      let range = p as usize * ps..(p as usize + 1) * ps;
      let cur = &mem[range.clone()];
      let prev = &mut self.prev[range];
      // XOR in place on prev then restore: avoids a second scratch page.
      xor_into(prev, cur);
      if self.cfg.shuffle {
        shuffle4(prev, &mut self.page_scratch);
        self.data.extend_from_slice(&self.page_scratch);
      } else {
        self.data.extend_from_slice(prev);
      }
      prev.copy_from_slice(cur);
    }
    self.delta_bytes += self.changed.len() * ps;
  }

  fn flush_chunk(&mut self) -> io::Result<()> {
    if self.frames_in_chunk == 0 {
      return Ok(());
    }
    let meta_c = self.compressor.compress(&self.meta)?;
    let data_c = self.compressor.compress(&self.data)?;

    self.meta_comp_bytes += meta_c.len() as u64;
    self.data_comp_bytes += data_c.len() as u64;
    for v in [
      self.frames_in_chunk as u32,
      self.meta.len() as u32,
      meta_c.len() as u32,
      self.data.len() as u32,
      data_c.len() as u32,
    ] {
      self.w.write_all(&v.to_le_bytes())?;
    }
    self.w.write_all(&meta_c)?;
    self.w.write_all(&data_c)?;

    self.index.push((self.offset, self.frames_in_chunk as u32));
    self.offset += (CHUNK_HEADER_LEN + meta_c.len() + data_c.len()) as u64;
    self.meta.clear();
    self.data.clear();
    self.frames_in_chunk = 0;
    self.delta_bytes = 0;
    Ok(())
  }

  /// Flushes the open chunk and writes the footer. Without this the file is a valid
  /// prefix of chunks but has no index (not openable by [`crate::Reader`]).
  pub fn finish(mut self) -> io::Result<W> {
    self.flush_chunk()?;
    let index_offset = self.offset;
    self.w.write_all(&(self.index.len() as u32).to_le_bytes())?;
    for &(off, n) in &self.index {
      self.w.write_all(&off.to_le_bytes())?;
      self.w.write_all(&n.to_le_bytes())?;
    }
    self.w.write_all(&index_offset.to_le_bytes())?;
    self.w.write_all(MAGIC)?;
    self.w.flush()?;
    Ok(self.w)
  }
}
