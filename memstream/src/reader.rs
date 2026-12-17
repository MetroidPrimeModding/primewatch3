use crate::format::*;
use crate::varint;
use std::io::{self, Read, Seek, SeekFrom};

struct FrameEntry {
  frame_no: u64,
  flags: u8,
  /// Range into `Loaded::pages`; empty for the keyframe.
  pages: std::ops::Range<usize>,
  /// Byte offset of this frame's first page within the chunk's `data`.
  data_off: usize,
}

struct Loaded {
  chunk: usize,
  frames: Vec<FrameEntry>,
  pages: Vec<u32>,
  data: Vec<u8>,
}

pub struct Reader<R: Read + Seek> {
  r: R,
  cfg: Config,
  /// (file offset, frame_count, first sequence index)
  chunks: Vec<(u64, u32, u64)>,
  total_frames: u64,
  loaded: Option<Loaded>,
  /// Frame index within the loaded chunk that `mem` currently holds.
  cur: usize,
  mem: Vec<u8>,
}

fn u32_at(b: &[u8], i: usize) -> u32 {
  u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

impl<R: Read + Seek> Reader<R> {
  pub fn open(mut r: R) -> io::Result<Self> {
    let mut head = [0u8; HEADER_LEN as usize];
    r.read_exact(&mut head)?;
    if &head[..8] != MAGIC {
      return Err(io::Error::other("not a memstream file"));
    }
    let mut cfg = Config::new(u64::from_le_bytes(head[8..16].try_into().unwrap()) as usize);
    cfg.page_size = u32_at(&head, 16) as usize;
    cfg.shuffle = head[20] != 0;
    cfg.validate()?;

    r.seek(SeekFrom::End(-(TRAILER_LEN as i64)))?;
    let mut tr = [0u8; TRAILER_LEN as usize];
    r.read_exact(&mut tr)?;
    if &tr[8..] != MAGIC {
      return Err(io::Error::other(
        "missing memstream footer (unfinished recording?)",
      ));
    }
    r.seek(SeekFrom::Start(u64::from_le_bytes(
      tr[..8].try_into().unwrap(),
    )))?;
    let mut n = [0u8; 4];
    r.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n) as usize;
    let mut raw = vec![0u8; n * 12];
    r.read_exact(&mut raw)?;
    let mut chunks = Vec::with_capacity(n);
    let mut first = 0u64;
    for e in raw.as_chunks::<12>().0 {
      let count = u32_at(e, 8);
      chunks.push((u64::from_le_bytes(e[..8].try_into().unwrap()), count, first));
      first += count as u64;
    }

    Ok(Self {
      mem: vec![0; cfg.mem_size],
      r,
      cfg,
      chunks,
      total_frames: first,
      loaded: None,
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
  /// loaded chunk (forward or backward) only XORs the pages that changed; crossing into
  /// another chunk decompresses it.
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
    let l = self.loaded.as_ref().unwrap();
    let order: Vec<usize> = if target > self.cur {
      (self.cur + 1..=target).collect()
    } else {
      // XOR is its own inverse: re-applying delta k undoes the move from k-1 to k.
      (target + 1..=self.cur).rev().collect()
    };
    for k in order {
      let f = &l.frames[k];
      for (n, &p) in l.pages[f.pages.clone()].iter().enumerate() {
        let src = &l.data[f.data_off + n * ps..f.data_off + (n + 1) * ps];
        xor_into(&mut self.mem[p as usize * ps..(p as usize + 1) * ps], src);
      }
    }
    self.cur = target;
    Ok(&self.mem)
  }

  fn load_chunk(&mut self, c: usize) -> io::Result<()> {
    let (off, count, _) = self.chunks[c];
    self.r.seek(SeekFrom::Start(off))?;
    let mut h = [0u8; CHUNK_HEADER_LEN];
    self.r.read_exact(&mut h)?;
    let (meta_raw, meta_comp, data_raw, data_comp) = (
      u32_at(&h, 4) as usize,
      u32_at(&h, 8) as usize,
      u32_at(&h, 12) as usize,
      u32_at(&h, 16) as usize,
    );
    let mut comp = vec![0u8; meta_comp + data_comp];
    self.r.read_exact(&mut comp)?;
    let meta = zstd::bulk::decompress(&comp[..meta_comp], meta_raw)?;
    let mut data = zstd::bulk::decompress(&comp[meta_comp..], data_raw)?;

    let ps = self.cfg.page_size;
    if self.cfg.shuffle {
      let mut tmp = vec![0u8; ps];
      for page in data.chunks_exact_mut(ps) {
        unshuffle4(page, &mut tmp);
        page.copy_from_slice(&tmp);
      }
    }

    let mut cur = varint::Cursor::new(&meta);
    let mut frames = Vec::with_capacity(count as usize);
    let mut pages = Vec::new();
    let mut frame_no = 0i64;
    let mut data_off = self.cfg.mem_size;
    for i in 0..count as usize {
      frame_no += cur.get_signed()?;
      let flags = cur.get_u8()?;
      let start = pages.len();
      if i > 0 {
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
    if data_off != data.len() {
      return Err(io::Error::other("corrupt chunk: data length mismatch"));
    }

    self.mem.copy_from_slice(&data[..self.cfg.mem_size]);
    self.cur = 0;
    self.loaded = Some(Loaded {
      chunk: c,
      frames,
      pages,
      data,
    });
    Ok(())
  }
}
