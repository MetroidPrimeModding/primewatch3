use crate::format::*;
use crate::par::{default_threads, par_map};
use crate::varint;
use std::io::{self, Write};

/// Compressed bytes written so far, by kind (excludes the chunk being built).
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
  pub meta: u64,
  pub keyframes: u64,
  pub deltas: u64,
  pub chunks: u64,
}

/// Per-page handling of excluded ranges.
#[derive(Clone, Copy)]
enum PageKind {
  Normal,
  /// Entirely excluded: never recorded.
  Skipped,
  /// Partly excluded: compared and stored with the excluded bytes zeroed. Index into
  /// `Recorder::partials`.
  Partial(usize),
}

struct Partial {
  page: usize,
  /// Excluded byte ranges relative to the page start.
  zero: Vec<std::ops::Range<usize>>,
  scratch: Vec<u8>,
}

pub struct Recorder<W: Write> {
  w: W,
  cfg: Config,
  excluded: Vec<std::ops::Range<usize>>,
  kinds: Vec<PageKind>,
  partials: Vec<Partial>,
  /// Previous frame with excluded bytes zeroed.
  prev: Vec<u8>,
  meta: Vec<u8>,
  group_buf: Vec<u8>,
  key_segs: Vec<Vec<u8>>,
  threads: usize,
  groups: Vec<(u32, Vec<u8>)>,
  page_scratch: Vec<u8>,
  changed: Vec<u32>,
  frames_in_chunk: usize,
  deltas_in_group: usize,
  chain_bytes: usize,
  last_frame_no: i64,
  index: Vec<(u64, u32)>,
  offset: u64,
  total_frames: u64,
  stats: Stats,
  compressor: zstd::bulk::Compressor<'static>,
}

fn make_compressor(cfg: &Config) -> io::Result<zstd::bulk::Compressor<'static>> {
  let mut c = zstd::bulk::Compressor::new(cfg.zstd_level)?;
  if cfg.long_window {
    c.set_parameter(zstd::zstd_safe::CParameter::WindowLog(27))?;
    c.set_parameter(zstd::zstd_safe::CParameter::EnableLongDistanceMatching(
      true,
    ))?;
  }
  Ok(c)
}

impl<W: Write> Recorder<W> {
  pub fn new(mut w: W, cfg: Config) -> io::Result<Self> {
    cfg.validate()?;
    let excluded = cfg.normalized_exclusions();
    w.write_all(MAGIC)?;
    w.write_all(&(cfg.mem_size as u64).to_le_bytes())?;
    w.write_all(&(cfg.page_size as u32).to_le_bytes())?;
    w.write_all(&[cfg.shuffle as u8, 0])?;
    w.write_all(&(cfg.group_frames as u16).to_le_bytes())?;
    w.write_all(&(cfg.key_segment as u32).to_le_bytes())?;
    w.write_all(&(excluded.len() as u32).to_le_bytes())?;
    for r in &excluded {
      w.write_all(&(r.start as u64).to_le_bytes())?;
      w.write_all(&(r.end as u64).to_le_bytes())?;
    }

    let ps = cfg.page_size;
    let mut kinds = vec![PageKind::Normal; cfg.mem_size / ps];
    let mut partials: Vec<Partial> = Vec::new();
    for r in &excluded {
      #[allow(clippy::needless_range_loop)] // `page` is also stored and used for bounds
      for page in r.start / ps..r.end.div_ceil(ps) {
        let (p0, p1) = (page * ps, (page + 1) * ps);
        let (a, b) = (r.start.max(p0), r.end.min(p1));
        if a == p0 && b == p1 {
          kinds[page] = PageKind::Skipped;
          continue;
        }
        let rel = a - p0..b - p0;
        match kinds[page] {
          PageKind::Partial(i) => partials[i].zero.push(rel),
          _ => {
            kinds[page] = PageKind::Partial(partials.len());
            partials.push(Partial {
              page,
              zero: vec![rel],
              scratch: vec![0; ps],
            });
          }
        }
      }
    }

    let compressor = make_compressor(&cfg)?;
    Ok(Self {
      compressor,
      prev: vec![0; cfg.mem_size],
      page_scratch: vec![0; ps],
      offset: cfg.header_len(),
      w,
      excluded,
      kinds,
      partials,
      cfg,
      meta: Vec::new(),
      group_buf: Vec::new(),
      key_segs: Vec::new(),
      threads: default_threads(),
      groups: Vec::new(),
      changed: Vec::new(),
      frames_in_chunk: 0,
      deltas_in_group: 0,
      chain_bytes: 0,
      last_frame_no: 0,
      index: Vec::new(),
      total_frames: 0,
      stats: Stats::default(),
    })
  }

  /// Threads used to compress the keyframe's segments. Output is identical for any count.
  pub fn set_threads(&mut self, n: usize) {
    self.threads = n.max(1);
  }

  pub fn frames(&self) -> u64 {
    self.total_frames
  }

  pub fn stats(&self) -> Stats {
    self.stats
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
      self.write_keyframe(mem)?;
    } else {
      self.write_delta(mem)?;
    }
    self.frames_in_chunk += 1;
    self.total_frames += 1;

    let full = self.frames_in_chunk >= self.cfg.chunk_frames
      || (self.cfg.max_chain_bytes > 0 && self.chain_bytes >= self.cfg.max_chain_bytes);
    if full {
      self.flush_chunk()?;
    }
    Ok(())
  }

  fn write_keyframe(&mut self, mem: &[u8]) -> io::Result<()> {
    self.prev.copy_from_slice(mem);
    for r in &self.excluded {
      self.prev[r.clone()].fill(0);
    }
    let ps = self.cfg.page_size;
    let raw = if self.cfg.shuffle {
      let mut out = vec![0u8; mem.len()];
      for (src, dst) in self.prev.chunks_exact(ps).zip(out.chunks_exact_mut(ps)) {
        shuffle4(src, dst);
      }
      out
    } else {
      std::mem::take(&mut self.prev)
    };
    let cfg = &self.cfg;
    self.key_segs = par_map(
      raw.chunks(cfg.key_segment_len()).collect(),
      self.threads,
      |seg| make_compressor(cfg)?.compress(seg),
    )?;
    if self.cfg.shuffle {
      // `prev` was left intact; `raw` is the shuffled copy.
    } else {
      self.prev = raw;
    }
    self.deltas_in_group = 0;
    self.chain_bytes = 0;
    Ok(())
  }

  fn write_delta(&mut self, mem: &[u8]) -> io::Result<()> {
    let ps = self.cfg.page_size;
    for p in &mut self.partials {
      p.scratch
        .copy_from_slice(&mem[p.page * ps..(p.page + 1) * ps]);
      for z in &p.zero {
        p.scratch[z.clone()].fill(0);
      }
    }

    self.changed.clear();
    for (i, prev) in self.prev.chunks_exact(ps).enumerate() {
      let cur = match self.kinds[i] {
        PageKind::Normal => &mem[i * ps..(i + 1) * ps],
        PageKind::Skipped => continue,
        PageKind::Partial(j) => &self.partials[j].scratch[..],
      };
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
      let cur = match self.kinds[p as usize] {
        PageKind::Partial(j) => &self.partials[j].scratch[..],
        _ => &mem[range.clone()],
      };
      let prev = &mut self.prev[range];
      // XOR in place on prev, emit, then restore it to the current page.
      xor_into(prev, cur);
      if self.cfg.shuffle {
        shuffle4(prev, &mut self.page_scratch);
        self.group_buf.extend_from_slice(&self.page_scratch);
      } else {
        self.group_buf.extend_from_slice(prev);
      }
      prev.copy_from_slice(cur);
    }
    self.chain_bytes += self.changed.len() * ps;

    self.deltas_in_group += 1;
    if self.deltas_in_group == self.cfg.group_frames {
      self.flush_group()?;
    }
    Ok(())
  }

  fn flush_group(&mut self) -> io::Result<()> {
    if self.deltas_in_group == 0 {
      return Ok(());
    }
    let comp = self.compressor.compress(&self.group_buf)?;
    self.groups.push((self.group_buf.len() as u32, comp));
    self.group_buf.clear();
    self.deltas_in_group = 0;
    Ok(())
  }

  fn flush_chunk(&mut self) -> io::Result<()> {
    if self.frames_in_chunk == 0 {
      return Ok(());
    }
    self.flush_group()?;
    let meta_c = self.compressor.compress(&self.meta)?;

    let key_comp: usize = self.key_segs.iter().map(Vec::len).sum();
    for v in [
      self.frames_in_chunk as u32,
      self.meta.len() as u32,
      meta_c.len() as u32,
      key_comp as u32,
      self.groups.len() as u32,
    ] {
      self.w.write_all(&v.to_le_bytes())?;
    }
    let mut size = CHUNK_HEADER_LEN + meta_c.len() + key_comp;
    for (raw, comp) in &self.groups {
      self.w.write_all(&raw.to_le_bytes())?;
      self.w.write_all(&(comp.len() as u32).to_le_bytes())?;
      size += 8 + comp.len();
    }
    for seg in &self.key_segs {
      self.w.write_all(&(seg.len() as u32).to_le_bytes())?;
      size += 4;
    }
    self.w.write_all(&meta_c)?;
    for seg in &self.key_segs {
      self.w.write_all(seg)?;
    }
    let mut delta_bytes = 0;
    for (_, comp) in &self.groups {
      self.w.write_all(comp)?;
      delta_bytes += comp.len() as u64;
    }

    self.stats.meta += meta_c.len() as u64;
    self.stats.keyframes += key_comp as u64;
    self.stats.deltas += delta_bytes;
    self.stats.chunks += 1;
    self.index.push((self.offset, self.frames_in_chunk as u32));
    self.offset += size as u64;
    self.meta.clear();
    self.groups.clear();
    self.frames_in_chunk = 0;
    self.deltas_in_group = 0;
    Ok(())
  }

  /// Ends the open chunk early and flushes, so that a [`crate::Reader::open_unfinished`] can
  /// see every frame pushed so far. Costs an extra keyframe.
  pub fn cut(&mut self) -> io::Result<()> {
    self.flush_chunk()?;
    self.w.flush()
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
