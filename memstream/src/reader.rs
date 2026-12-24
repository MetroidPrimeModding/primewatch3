use crate::format::*;
use crate::par::{default_threads, par_map};
use crate::varint;
use std::io::{self, Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

struct FrameEntry {
  frame_no: u64,
  flags: u8,
  /// Range into `Loaded::pages`; empty for the keyframe.
  pages: std::ops::Range<usize>,
  /// Byte offset of this frame's first page within its group's data.
  data_off: usize,
}

struct GroupInfo {
  file_off: u64,
  raw: usize,
  comp: usize,
}

struct Loaded {
  chunk: usize,
  frames: Vec<FrameEntry>,
  pages: Vec<u32>,
  groups: Vec<GroupInfo>,
  /// Compressed keyframe segments, taken by the first `seek` into the chunk so it can be decoded
  /// alongside that seek's first groups.
  key_segs: Option<Vec<Vec<u8>>>,
}

/// Default number of decompressed groups kept. Eight covers a 100-frame hop back and forth
/// with the default 15-frame groups (about 40 MiB).
const GROUP_CACHE: usize = 8;

/// Cumulative cost of the slow paths of `seek`, for benchmarking.
#[derive(Clone, Copy, Debug, Default)]
pub struct ReadStats {
  pub chunk_loads: u64,
  /// Reading and parsing a chunk's header and meta.
  pub chunk_time: Duration,
  pub group_loads: u64,
  /// Wall time spent decompressing groups, including the keyframe decoded alongside them.
  pub group_time: Duration,
}

pub struct Reader<R: Read + Seek> {
  r: R,
  cfg: Config,
  /// (file offset, frame_count, first sequence index)
  chunks: Vec<(u64, u32, u64)>,
  total_frames: u64,
  /// Where the next chunk will start, for a file opened while still being written.
  scanned: u64,
  loaded: Option<Loaded>,
  cache: Vec<(usize, Vec<u8>)>,
  /// Frame index within the loaded chunk that `mem` currently holds.
  cur: usize,
  mem: Vec<u8>,
  stats: ReadStats,
  threads: usize,
  cache_groups: usize,
}

fn u32_at(b: &[u8], i: usize) -> u32 {
  u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], i: usize) -> u64 {
  u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

impl<R: Read + Seek> Reader<R> {
  pub fn open(r: R) -> io::Result<Self> {
    let mut this = Self::open_header(r)?;
    this.read_index()?;
    Ok(this)
  }

  /// Opens a file that has no index yet because it is still being recorded (or its recorder
  /// died). It holds the complete chunks found by the last [`Self::refresh`].
  pub fn open_unfinished(r: R) -> io::Result<Self> {
    let mut this = Self::open_header(r)?;
    this.refresh()?;
    Ok(this)
  }

  /// Picks up chunks written since the last call, and the index once the recording is finished.
  /// Only for [`Self::open_unfinished`].
  pub fn refresh(&mut self) -> io::Result<()> {
    let len = self.r.seek(SeekFrom::End(0))?;
    if len >= self.cfg.header_len() + TRAILER_LEN {
      let mut magic = [0u8; 8];
      self.r.seek(SeekFrom::End(-8))?;
      self.r.read_exact(&mut magic)?;
      if &magic == MAGIC {
        return self.read_index();
      }
    }
    let n_key = self.cfg.key_segments() as u64;
    while self.scanned + CHUNK_HEADER_LEN as u64 <= len {
      self.r.seek(SeekFrom::Start(self.scanned))?;
      let mut h = [0u8; CHUNK_HEADER_LEN];
      self.r.read_exact(&mut h)?;
      let count = u32_at(&h, 0);
      let n_groups = u32_at(&h, 16) as u64;
      let table_len = n_groups * 8 + n_key * 4;
      let mut size = CHUNK_HEADER_LEN as u64 + table_len;
      if self.scanned + size > len {
        break;
      }
      let mut groups = vec![0u8; n_groups as usize * 8];
      self.r.read_exact(&mut groups)?;
      size += u64::from(u32_at(&h, 8)) + u64::from(u32_at(&h, 12));
      size += groups
        .as_chunks::<8>()
        .0
        .iter()
        .map(|g| u64::from(u32_at(g, 4)))
        .sum::<u64>();
      if self.scanned + size > len {
        break;
      }
      self.chunks.push((self.scanned, count, self.total_frames));
      self.total_frames += u64::from(count);
      self.scanned += size;
    }
    Ok(())
  }

  fn open_header(mut r: R) -> io::Result<Self> {
    let mut head = [0u8; FIXED_HEADER_LEN + 4];
    r.read_exact(&mut head)?;
    if &head[..8] != MAGIC {
      return Err(io::Error::other("not a memstream (version 2) file"));
    }
    let mut cfg = Config::new(u64_at(&head, 8) as usize);
    cfg.page_size = u32_at(&head, 16) as usize;
    cfg.shuffle = head[20] != 0;
    cfg.group_frames = u16::from_le_bytes([head[22], head[23]]) as usize;
    cfg.key_segment = u32_at(&head, 24) as usize;
    let n_excl = u32_at(&head, FIXED_HEADER_LEN) as usize;
    let mut raw = vec![0u8; n_excl * 16];
    r.read_exact(&mut raw)?;
    cfg.exclude = raw
      .as_chunks::<16>()
      .0
      .iter()
      .map(|e| u64_at(e, 0) as usize..u64_at(e, 8) as usize)
      .collect();
    cfg.validate()?;

    Ok(Self {
      mem: vec![0; cfg.mem_size],
      r,
      scanned: cfg.header_len(),
      cfg,
      chunks: Vec::new(),
      total_frames: 0,
      loaded: None,
      cache: Vec::new(),
      cur: 0,
      stats: ReadStats::default(),
      threads: default_threads(),
      cache_groups: GROUP_CACHE,
    })
  }

  fn read_index(&mut self) -> io::Result<()> {
    let r = &mut self.r;
    r.seek(SeekFrom::End(-(TRAILER_LEN as i64)))?;
    let mut tr = [0u8; TRAILER_LEN as usize];
    r.read_exact(&mut tr)?;
    if &tr[8..] != MAGIC {
      return Err(io::Error::other(
        "missing memstream footer (unfinished recording?)",
      ));
    }
    r.seek(SeekFrom::Start(u64_at(&tr, 0)))?;
    let mut n = [0u8; 4];
    r.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n) as usize;
    let mut raw = vec![0u8; n * 12];
    r.read_exact(&mut raw)?;
    self.chunks.clear();
    self.total_frames = 0;
    for e in raw.as_chunks::<12>().0 {
      let count = u32_at(e, 8);
      self.chunks.push((u64_at(e, 0), count, self.total_frames));
      self.total_frames += u64::from(count);
    }
    Ok(())
  }

  pub fn config(&self) -> &Config {
    &self.cfg
  }

  pub fn frame_count(&self) -> u64 {
    self.total_frames
  }

  /// Worker threads used to decompress groups (and the keyframe) during a `seek`; 1 is serial.
  pub fn set_threads(&mut self, n: usize) {
    self.threads = n.max(1);
  }

  /// Decompressed groups kept between seeks (each is about `group_frames` frames of deltas).
  /// Larger values make backward and back-and-forth scrubbing cheaper.
  pub fn set_cache_groups(&mut self, n: usize) {
    self.cache_groups = n.max(1);
  }

  /// Bytes of decompressed group data currently held.
  pub fn cache_bytes(&self) -> usize {
    self.cache.iter().map(|(_, d)| d.len()).sum()
  }

  pub fn stats(&self) -> ReadStats {
    self.stats
  }

  /// Memory as of the most recent `seek`.
  pub fn memory(&self) -> &[u8] {
    &self.mem
  }

  /// `(frame_no, flags)` of the frame the reader is positioned on.
  pub fn current_info(&self) -> Option<(u64, u8)> {
    let l = self.loaded.as_ref()?;
    let f = &l.frames[self.cur];
    Some((f.frame_no, f.flags))
  }

  /// Positions on sequence index `idx` and returns that frame's memory. Moving within the
  /// loaded chunk (forward or backward) only XORs the pages that changed, decompressing the
  /// groups it passes through (in parallel batches); crossing into another chunk also
  /// decompresses its keyframe.
  pub fn seek(&mut self, idx: u64) -> io::Result<&[u8]> {
    if let Err(e) = self.apply_to(idx) {
      // `mem` may be partly updated, so the next seek must start from a keyframe.
      self.loaded = None;
      return Err(e);
    }
    Ok(&self.mem)
  }

  fn apply_to(&mut self, idx: u64) -> io::Result<()> {
    if idx >= self.total_frames {
      return Err(io::Error::other("frame index out of range"));
    }
    let c = self.chunks.partition_point(|&(_, _, first)| first <= idx) - 1;
    let target = (idx - self.chunks[c].2) as usize;
    if self.loaded.as_ref().is_none_or(|l| l.chunk != c) {
      self.load_chunk(c)?;
    }

    let gf = self.cfg.group_frames;
    // XOR is its own inverse: re-applying delta k undoes the move from k-1 to k.
    let forward = target > self.cur;
    let (lo, hi) = if forward {
      (self.cur + 1, target)
    } else {
      (target + 1, self.cur)
    };
    let mut groups: Vec<usize> = if lo <= hi {
      ((lo - 1) / gf..=(hi - 1) / gf).collect()
    } else {
      Vec::new()
    };
    if !forward {
      groups.reverse();
    }

    let mut key = self.loaded.as_mut().unwrap().key_segs.take();
    let batch_len = self.threads;
    let mut batches: Vec<&[usize]> = groups.chunks(batch_len).collect();
    if batches.is_empty() && key.is_some() {
      batches.push(&[]);
    }
    for batch in batches {
      let mut slots: Vec<(usize, Option<Vec<u8>>)> =
        batch.iter().map(|&g| (g, self.take_cached(g))).collect();
      let mut jobs = Vec::new();
      for (i, (g, data)) in slots.iter().enumerate() {
        if data.is_none() {
          jobs.push(self.read_group(i, *g)?);
        }
      }
      let t = Instant::now();
      let key_segs = key.take();
      let decoded = decode_all(
        jobs,
        key_segs.as_deref().map(|k| (k, &mut self.mem[..])),
        self.cfg.key_segment_len(),
        self.threads,
        self.cfg.shuffle.then_some(self.cfg.page_size),
      )?;
      for (i, data) in decoded {
        slots[i].1 = Some(data);
      }
      self.stats.group_time += t.elapsed();

      let ps = self.cfg.page_size;
      let l = self.loaded.as_ref().unwrap();
      for (g, data) in &slots {
        let data = data.as_ref().unwrap();
        let (first, last) = (g * gf + 1, (g + 1) * gf);
        let ks = first.max(lo)..=last.min(hi);
        let apply = |k: usize, mem: &mut [u8]| {
          let f = &l.frames[k];
          for (n, &p) in l.pages[f.pages.clone()].iter().enumerate() {
            let src = &data[f.data_off + n * ps..f.data_off + (n + 1) * ps];
            xor_into(&mut mem[p as usize * ps..(p as usize + 1) * ps], src);
          }
        };
        if forward {
          ks.for_each(|k| apply(k, &mut self.mem));
        } else {
          ks.rev().for_each(|k| apply(k, &mut self.mem));
        }
      }
      for (g, data) in slots {
        self.cache.push((g, data.unwrap()));
      }
      let excess = self.cache.len().saturating_sub(self.cache_groups);
      self.cache.drain(..excess);
    }
    self.cur = target;
    Ok(())
  }

  fn take_cached(&mut self, g: usize) -> Option<Vec<u8>> {
    let i = self.cache.iter().position(|(n, _)| *n == g)?;
    Some(self.cache.remove(i).1)
  }

  /// Reads group `g`'s compressed bytes; `slot` is echoed back so the caller can match results.
  fn read_group(&mut self, slot: usize, g: usize) -> io::Result<Job> {
    let info = &self.loaded.as_ref().unwrap().groups[g];
    self.r.seek(SeekFrom::Start(info.file_off))?;
    let mut comp = vec![0u8; info.comp];
    self.r.read_exact(&mut comp)?;
    self.stats.group_loads += 1;
    Ok(Job {
      slot,
      comp,
      raw: info.raw,
    })
  }

  fn load_chunk(&mut self, c: usize) -> io::Result<()> {
    let t = Instant::now();
    let (off, count, _) = self.chunks[c];
    self.r.seek(SeekFrom::Start(off))?;
    let mut h = [0u8; CHUNK_HEADER_LEN];
    self.r.read_exact(&mut h)?;
    let (meta_raw, meta_comp, key_comp, n_groups) = (
      u32_at(&h, 4) as usize,
      u32_at(&h, 8) as usize,
      u32_at(&h, 12) as usize,
      u32_at(&h, 16) as usize,
    );
    let n_key = self.cfg.key_segments();
    let mut table = vec![0u8; n_groups * 8 + n_key * 4];
    self.r.read_exact(&mut table)?;
    let mut comp = vec![0u8; meta_comp + key_comp];
    self.r.read_exact(&mut comp)?;

    let mut file_off = off + (CHUNK_HEADER_LEN + table.len() + comp.len()) as u64;
    let (group_table, key_table) = table.split_at(n_groups * 8);
    let groups: Vec<GroupInfo> = group_table
      .as_chunks::<8>()
      .0
      .iter()
      .map(|e| {
        let g = GroupInfo {
          file_off,
          raw: u32_at(e, 0) as usize,
          comp: u32_at(e, 4) as usize,
        };
        file_off += g.comp as u64;
        g
      })
      .collect();

    let meta = zstd::bulk::decompress(&comp[..meta_comp], meta_raw)?;

    let ps = self.cfg.page_size;
    let gf = self.cfg.group_frames;
    let mut cur = varint::Cursor::new(&meta);
    let mut frames = Vec::with_capacity(count as usize);
    let mut pages = Vec::new();
    let mut frame_no = 0i64;
    let mut data_off = 0;
    for i in 0..count as usize {
      frame_no += cur.get_signed()?;
      let flags = cur.get_u8()?;
      let start = pages.len();
      if i > 0 {
        if (i - 1) % gf == 0 {
          data_off = 0;
        }
        let n = cur.get()? as usize;
        let mut last = 0u32;
        for _ in 0..n {
          last += cur.get()? as u32;
          pages.push(last);
        }
      }
      let n = pages.len() - start;
      frames.push(FrameEntry {
        frame_no: frame_no as u64,
        flags,
        pages: start..pages.len(),
        data_off,
      });
      data_off += n * ps;
    }
    if (count as usize).saturating_sub(1).div_ceil(gf) != n_groups {
      return Err(io::Error::other("corrupt chunk: group count mismatch"));
    }

    let mut rest = &comp[meta_comp..];
    let mut key_segs = Vec::with_capacity(n_key);
    for e in key_table.as_chunks::<4>().0 {
      let (seg, tail) = rest
        .split_at_checked(u32_at(e, 0) as usize)
        .ok_or_else(|| io::Error::other("corrupt chunk: key segment table"))?;
      key_segs.push(seg.to_vec());
      rest = tail;
    }
    self.cur = 0;
    self.cache.clear();
    self.loaded = Some(Loaded {
      chunk: c,
      frames,
      pages,
      groups,
      key_segs: Some(key_segs),
    });
    self.stats.chunk_loads += 1;
    self.stats.chunk_time += t.elapsed();
    Ok(())
  }
}

fn unshuffle_pages(data: &mut [u8], page_size: usize) {
  let mut tmp = vec![0u8; page_size];
  for page in data.chunks_exact_mut(page_size) {
    unshuffle4(page, &mut tmp);
    page.copy_from_slice(&tmp);
  }
}

struct Job {
  slot: usize,
  comp: Vec<u8>,
  raw: usize,
}

enum Task<'a> {
  Key(&'a [u8], &'a mut [u8]),
  Group(&'a Job),
}

fn decode_task(task: Task, unshuffle: Option<usize>) -> io::Result<Option<(usize, Vec<u8>)>> {
  match task {
    Task::Key(comp, out) => {
      if zstd::bulk::decompress_to_buffer(comp, out)? != out.len() {
        return Err(io::Error::other("corrupt chunk: short keyframe segment"));
      }
      if let Some(ps) = unshuffle {
        unshuffle_pages(out, ps);
      }
      Ok(None)
    }
    Task::Group(job) => {
      let mut data = zstd::bulk::decompress(&job.comp, job.raw)?;
      if let Some(ps) = unshuffle {
        unshuffle_pages(&mut data, ps);
      }
      Ok(Some((job.slot, data)))
    }
  }
}

/// Decompresses `jobs`, and the keyframe segments into `key.1` if given, on up to `threads`
/// threads. Returns `(slot, data)` per job.
fn decode_all(
  jobs: Vec<Job>,
  key: Option<(&[Vec<u8>], &mut [u8])>,
  key_segment: usize,
  threads: usize,
  unshuffle: Option<usize>,
) -> io::Result<Vec<(usize, Vec<u8>)>> {
  let mut tasks: Vec<Task> = Vec::new();
  if let Some((segs, out)) = key {
    // Segments are queued first: they're the longest tasks.
    tasks.extend(
      segs
        .iter()
        .zip(out.chunks_mut(key_segment))
        .map(|(c, o)| Task::Key(c, o)),
    );
  }
  tasks.extend(jobs.iter().map(Task::Group));
  Ok(
    par_map(tasks, threads, |t| decode_task(t, unshuffle))?
      .into_iter()
      .flatten()
      .collect(),
  )
}
