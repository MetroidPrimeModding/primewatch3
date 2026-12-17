//! Deterministic fake gameplay: not representative enough to tune compression ratios, but
//! it exercises every code path (sparse writes, dense regions, periodic bulk rewrites).

pub struct Synth {
  rng: u64,
  mem: Vec<u8>,
  frame: u32,
  objects: Vec<usize>,
}

const COUNTER_OFFSET: usize = 0x100;
const PARTICLE_BYTES: usize = 8 * 1024;
const BULK_BYTES: usize = 16 * 1024;

impl Synth {
  /// `base` seeds the initial memory (e.g. a real `.raw` dump); otherwise the first quarter
  /// is random "code" and the rest sparse.
  pub fn new(mem_size: usize, base: Option<&[u8]>, seed: u64) -> Self {
    let mut s = Self {
      rng: seed | 1,
      mem: vec![0; mem_size],
      frame: 0,
      objects: Vec::new(),
    };
    match base {
      Some(b) => {
        let n = b.len().min(mem_size);
        s.mem[..n].copy_from_slice(&b[..n]);
      }
      None => {
        for i in 0..mem_size / 4 {
          s.mem[i] = s.next() as u8;
        }
        for _ in 0..mem_size / 64 {
          let i = mem_size / 4 + (s.next() as usize % (mem_size * 3 / 4));
          s.mem[i] = s.next() as u8;
        }
      }
    }
    let heap = mem_size / 2;
    for _ in 0..200 {
      let off = (heap + s.next() as usize % (mem_size / 2 - 64)) & !3;
      s.objects.push(off);
    }
    s
  }

  fn next(&mut self) -> u64 {
    self.rng ^= self.rng << 13;
    self.rng ^= self.rng >> 7;
    self.rng ^= self.rng << 17;
    self.rng
  }

  fn add_f32(&mut self, off: usize, delta: f32) {
    let v = f32::from_be_bytes(self.mem[off..off + 4].try_into().unwrap());
    let v = if v.is_finite() { v } else { 0.0 };
    self.mem[off..off + 4].copy_from_slice(&(v + delta).to_be_bytes());
  }

  pub fn memory(&self) -> &[u8] {
    &self.mem
  }

  pub fn frame_no(&self) -> u64 {
    self.frame as u64
  }

  pub fn step(&mut self) {
    self.frame += 1;
    let f = self.frame.to_be_bytes();
    self.mem[COUNTER_OFFSET..COUNTER_OFFSET + 4].copy_from_slice(&f);

    for i in 0..self.objects.len() {
      let off = self.objects[i];
      if i % 3 == 0 {
        for axis in 0..3 {
          let d = (self.next() % 2000) as f32 / 10000.0 - 0.1;
          self.add_f32(off + axis * 4, d);
        }
      }
    }

    for _ in 0..20 {
      let i = self.next() as usize % self.mem.len();
      self.mem[i] = self.next() as u8;
    }

    let particles = self.mem.len() - PARTICLE_BYTES;
    for off in (particles..self.mem.len()).step_by(4) {
      self.add_f32(off, 0.01);
    }

    if self.frame.is_multiple_of(60) {
      let start = (self.next() as usize % (self.mem.len() - BULK_BYTES)) & !3;
      for i in start..start + BULK_BYTES {
        self.mem[i] = self.next() as u8;
      }
    }
  }
}
