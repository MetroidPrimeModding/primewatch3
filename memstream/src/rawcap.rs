//! Plain capture format: every frame independently zstd-compressed. Trivial to write
//! while driving the emulator and cheap to re-read, so it is the input the delta format
//! is tuned against (a minute of 60fps MEM1 is far too big to hold uncompressed).
//!
//! ```text
//! file  := MAGIC, mem_size u64, Frame*
//! Frame := frame_no u64, flags u8, comp_len u32, zstd(mem)
//! ```

use std::io::{self, Read, Write};

pub const MAGIC: &[u8; 8] = b"MSRAW001";

/// Compresses frames independently of any [`Writer`], so several threads can compress in
/// parallel and one thread can write the results in order with [`Writer::push_compressed`].
pub struct FrameCompressor(zstd::bulk::Compressor<'static>);

impl FrameCompressor {
  pub fn new(zstd_level: i32) -> io::Result<Self> {
    Ok(Self(zstd::bulk::Compressor::new(zstd_level)?))
  }

  pub fn compress(&mut self, mem: &[u8]) -> io::Result<Vec<u8>> {
    self.0.compress(mem)
  }
}

pub struct Writer<W: Write> {
  w: W,
  mem_size: usize,
  compressor: zstd::bulk::Compressor<'static>,
}

impl<W: Write> Writer<W> {
  pub fn new(mut w: W, mem_size: usize, zstd_level: i32) -> io::Result<Self> {
    w.write_all(MAGIC)?;
    w.write_all(&(mem_size as u64).to_le_bytes())?;
    Ok(Self {
      w,
      mem_size,
      compressor: zstd::bulk::Compressor::new(zstd_level)?,
    })
  }

  pub fn push_frame(&mut self, frame_no: u64, flags: u8, mem: &[u8]) -> io::Result<()> {
    if mem.len() != self.mem_size {
      return Err(io::Error::other("frame size does not match capture"));
    }
    let c = self.compressor.compress(mem)?;
    self.push_compressed(frame_no, flags, &c)
  }

  /// `comp` must come from [`FrameCompressor::compress`] on a frame of this capture's size.
  pub fn push_compressed(&mut self, frame_no: u64, flags: u8, comp: &[u8]) -> io::Result<()> {
    let c = comp;
    self.w.write_all(&frame_no.to_le_bytes())?;
    self.w.write_all(&[flags])?;
    self.w.write_all(&(c.len() as u32).to_le_bytes())?;
    self.w.write_all(c)
  }

  pub fn finish(mut self) -> io::Result<W> {
    self.w.flush()?;
    Ok(self.w)
  }
}

pub struct Reader<R: Read> {
  r: R,
  mem_size: usize,
  comp: Vec<u8>,
}

impl<R: Read> Reader<R> {
  pub fn new(mut r: R) -> io::Result<Self> {
    let mut h = [0u8; 16];
    r.read_exact(&mut h)?;
    if &h[..8] != MAGIC {
      return Err(io::Error::other("not a raw capture"));
    }
    Ok(Self {
      r,
      mem_size: u64::from_le_bytes(h[8..].try_into().unwrap()) as usize,
      comp: Vec::new(),
    })
  }

  pub fn mem_size(&self) -> usize {
    self.mem_size
  }

  /// Fills `mem` (resized to `mem_size`) with the next frame; `None` at a clean EOF.
  pub fn next_frame(&mut self, mem: &mut Vec<u8>) -> io::Result<Option<(u64, u8)>> {
    let mut h = [0u8; 13];
    match self.r.read_exact(&mut h) {
      Ok(()) => {}
      Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
      Err(e) => return Err(e),
    }
    let frame_no = u64::from_le_bytes(h[..8].try_into().unwrap());
    let len = u32::from_le_bytes(h[9..].try_into().unwrap()) as usize;
    self.comp.resize(len, 0);
    self.r.read_exact(&mut self.comp)?;
    mem.resize(self.mem_size, 0);
    let n = zstd::bulk::decompress_to_buffer(&self.comp[..], &mut mem[..])?;
    if n != self.mem_size {
      return Err(io::Error::other("short frame in raw capture"));
    }
    Ok(Some((frame_no, h[8])))
  }
}
