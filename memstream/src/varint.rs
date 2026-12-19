pub fn put(out: &mut Vec<u8>, mut v: u64) {
  while v >= 0x80 {
    out.push((v as u8) | 0x80);
    v >>= 7;
  }
  out.push(v as u8);
}

pub fn put_signed(out: &mut Vec<u8>, v: i64) {
  put(out, ((v << 1) ^ (v >> 63)) as u64);
}

pub struct Cursor<'a> {
  buf: &'a [u8],
  pos: usize,
}

impl<'a> Cursor<'a> {
  pub fn new(buf: &'a [u8]) -> Self {
    Self { buf, pos: 0 }
  }

  pub fn get(&mut self) -> std::io::Result<u64> {
    let mut v = 0u64;
    let mut shift = 0;
    loop {
      let b = *self
        .buf
        .get(self.pos)
        .ok_or_else(|| std::io::Error::other("truncated varint"))?;
      self.pos += 1;
      v |= ((b & 0x7F) as u64) << shift;
      if b & 0x80 == 0 {
        return Ok(v);
      }
      shift += 7;
      if shift > 63 {
        return Err(std::io::Error::other("varint overflow"));
      }
    }
  }

  pub fn get_signed(&mut self) -> std::io::Result<i64> {
    let v = self.get()?;
    Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
  }

  pub fn get_u8(&mut self) -> std::io::Result<u8> {
    let b = *self
      .buf
      .get(self.pos)
      .ok_or_else(|| std::io::Error::other("truncated meta"))?;
    self.pos += 1;
    Ok(b)
  }
}
