use crate::format::*;
use crate::varint;
use std::io::{self, Read, Seek, SeekFrom};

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
}

/// Decompressed groups kept around; two so that stepping back and forth across a group
/// boundary doesn't thrash.
const GROUP_CACHE: usize = 2;

pub struct Reader<R: Read + Seek> {
  r: R,
  cfg: Config,
  /// (file offset, frame_count, first sequence index)
  chunks: Vec<(u64, u32, u64)>,
  total_frames: u64,
  loaded: Option<Loaded>,
  cache: Vec<(usize, Vec<u8>)>,
  /// Frame index within the loaded chunk that `mem` currently holds.
  cur: usize,
  mem: Vec<u8>,
}

fn u32_at(b: &[u8], i: usize) -> u32 {
  u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], i: usize) -> u64 {
  u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

impl<R: Read + Seek> Reader<R> {
  pub fn open(mut r: R) -> io::Result<Self> {
    let mut head = [0u8; FIXED_HEADER_LEN + 4];
    r.read_exact(&mut head)?;
    if &head[..8] != MAGIC {
      return Err(io::Error::other("not a memstream (version 2) file"));
    }
    let mut cfg = Config::new(u64_at(&head, 8) as usize);
    cfg.page_size = u32_at(&head, 16) as usize;
    cfg.shuffle = head[20] != 0;
    cfg.group_frames = u16::from_le_bytes([head[22], head[23]]) as usize;
    let n_excl = u32_at(&head, FIXED_HEADER_LEN) as usize;
    let mut raw = vec![0u8; n_excl * 16];
    r.read_exact(&mut raw)?;
    cfg.exclude = raw
      .chunks_exact(16)
      .map(|e| u64_at(e, 0) as usize..u64_at(e, 8) as usize)
      .collect();
    cfg.validate()?;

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
    let mut chunks = Vec::with_capacity(n);
    let mut first = 0u64;
    for e in raw.chunks_exact(12) {
      let count = u32_at(e, 8);
      chunks.push((u64_at(e, 0), count, first));
      first += count as u64;
    }

    Ok(Self {
      mem: vec![0; cfg.mem_size],
      r,
      cfg,
      chunks,
      total_frames: first,
      loaded: None,
      cache: Vec::new(),
      cur: 0,
    })
  }

  pub fn config(&self) -> &Config {
    &self.cfg
  }

  pub fn frame_count(&self) -> u64 {
    self.total_frames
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
  /// groups it passes through; crossing into another chunk decompresses its keyframe.
  pub fn seek(&mut self, idx: u64) -> io::Result<&[u8]> {
    if idx >= self.total_frames {
      return Err(io::Error::other("frame index out of range"));
    }
    let c = self.chunks.partition_point(|&(_, _, first)| first <= idx) - 1;
    let target = (idx - self.chunks[c].2) as usize;
    if self.loaded.as_ref().is_none_or(|l| l.chunk != c) {
      self.load_chunk(c)?;
    }

    let ps = self.cfg.page_size;
    let gf = self.cfg.group_frames;
    // XOR is its own inverse: re-applying delta k undoes the move from k-1 to k.
    let order: Box<dyn Iterator<Item = usize>> = if target > self.cur {
      Box::new(self.cur + 1..=target)
    } else {
      Box::new((target + 1..=self.cur).rev())
    };
    for k in order {
      let ci = self.ensure_group((k - 1) / gf)?;
      let l = self.loaded.as_ref().unwrap();
      let f = &l.frames[k];
      let data = &self.cache[ci].1;
      for (n, &p) in l.pages[f.pages.clone()].iter().enumerate() {
        let src = &data[f.data_off + n * ps..f.data_off + (n + 1) * ps];
        xor_into(&mut self.mem[p as usize * ps..(p as usize + 1) * ps], src);
      }
    }
    self.cur = target;
    Ok(&self.mem)
  }

  /// Returns the `self.cache` index holding group `g` of the loaded chunk.
  fn ensure_group(&mut self, g: usize) -> io::Result<usize> {
    if let Some(i) = self.cache.iter().position(|(n, _)| *n == g) {
      return Ok(i);
    }
    let info = &self.loaded.as_ref().unwrap().groups[g];
    self.r.seek(SeekFrom::Start(info.file_off))?;
    let mut comp = vec![0u8; info.comp];
    self.r.read_exact(&mut comp)?;
    let mut data = zstd::bulk::decompress(&comp, info.raw)?;
    if self.cfg.shuffle {
      unshuffle_pages(&mut data, self.cfg.page_size);
    }
    if self.cache.len() >= GROUP_CACHE {
      self.cache.remove(0);
    }
    self.cache.push((g, data));
    Ok(self.cache.len() - 1)
  }

  fn load_chunk(&mut self, c: usize) -> io::Result<()> {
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
    let mut table = vec![0u8; n_groups * 8];
    self.r.read_exact(&mut table)?;
    let mut comp = vec![0u8; meta_comp + key_comp];
    self.r.read_exact(&mut comp)?;

    let mut file_off = off + (CHUNK_HEADER_LEN + table.len() + comp.len()) as u64;
    let groups: Vec<GroupInfo> = table
      .chunks_exact(8)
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
    let mut key = zstd::bulk::decompress(&comp[meta_comp..], self.cfg.mem_size)?;
    if self.cfg.shuffle {
      unshuffle_pages(&mut key, self.cfg.page_size);
    }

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

    self.mem.copy_from_slice(&key);
    self.cur = 0;
    self.cache.clear();
    self.loaded = Some(Loaded {
      chunk: c,
      frames,
      pages,
      groups,
    });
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
