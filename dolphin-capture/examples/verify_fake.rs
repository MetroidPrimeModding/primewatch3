//! Reads back a memstream recorded from `fake-dolphin` and checks every frame: consecutive
//! counters and the deterministic data slot (see `fake_dolphin.rs`).
//!
//! ```text
//! verify_fake FILE.mstrm
//! ```

use memstream::Reader;
use std::fs::File;
use std::io::BufReader;

const COUNTER_OFF: usize = 0x5A93C0;
const DATA_OFF: usize = 0x100000;
const MUL: u32 = 0x9E37_79B1;

fn word(mem: &[u8], off: usize) -> u32 {
  u32::from_be_bytes(mem[off..off + 4].try_into().unwrap())
}

fn main() {
  let path = std::env::args().nth(1).expect("FILE.mstrm");
  let mut r = Reader::open(BufReader::new(File::open(path).unwrap())).unwrap();
  let n = r.frame_count();
  let (mut skips, mut wrong, mut label_mismatch) = (0u64, 0u64, 0u64);
  let mut prev = None::<u32>;
  for i in 0..n {
    let mem = r.seek(i).unwrap();
    let c = word(mem, COUNTER_OFF);
    skips += prev.is_some_and(|p| c != p + 1) as u64;
    prev = Some(c);
    wrong += (word(mem, DATA_OFF + (c as usize % 1024) * 4) != c.wrapping_mul(MUL)) as u64;
    label_mismatch += (r.current_info().map(|(no, _)| no) != Some(c as u64)) as u64;
  }
  println!(
    "{n} frames: skipped {skips}, wrong data {wrong}, frame label != counter {label_mismatch}"
  );
  if skips + wrong + label_mismatch != 0 {
    std::process::exit(1);
  }
}
