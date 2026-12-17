//! `memstream-info FILE`: frame count, frame-number range, gaps (dropped or lag frames,
//! rewinds) and how many pages change per frame.

use memstream::Reader;
use std::collections::BTreeMap;
use std::fs::File;

fn main() {
  let path = std::env::args()
    .nth(1)
    .expect("usage: memstream-info FILE [--regions]");
  let regions = std::env::args().any(|a| a == "--regions");
  const BUCKET: usize = 64 * 1024;
  let mut bucket_bytes: Vec<u64> = Vec::new();
  let mut bucket_frames: Vec<u64> = Vec::new();
  let size = std::fs::metadata(&path).unwrap().len();
  let mut r = Reader::open(File::open(&path).unwrap()).unwrap();
  let n = r.frame_count();
  let page = 4096;
  let mut prev: Option<(u64, Vec<u8>)> = None;
  let mut steps: BTreeMap<i64, u64> = BTreeMap::new();
  let mut dirty = Vec::with_capacity(n as usize);
  let (mut first, mut last) = (0, 0);
  for i in 0..n {
    let mem = r.seek(i).unwrap().to_vec();
    let (no, _) = r.current_info().unwrap();
    if i == 0 {
      first = no;
    }
    last = no;
    if let Some((pno, pmem)) = &prev {
      *steps.entry(no as i64 - *pno as i64).or_default() += 1;
      if regions {
        bucket_bytes.resize(mem.len().div_ceil(BUCKET), 0);
        bucket_frames.resize(bucket_bytes.len(), 0);
        for (b, (x, y)) in mem.chunks(BUCKET).zip(pmem.chunks(BUCKET)).enumerate() {
          let n = x.iter().zip(y).filter(|(p, q)| p != q).count() as u64;
          bucket_bytes[b] += n;
          bucket_frames[b] += (n > 0) as u64;
        }
      }
      dirty.push(
        mem
          .chunks(page)
          .zip(pmem.chunks(page))
          .filter(|(a, b)| a != b)
          .count(),
      );
    }
    prev = Some((no, mem));
  }
  println!(
    "{n} frames, counter {first}..{last}, {:.1} MiB",
    size as f64 / 1048576.0
  );
  println!("counter step histogram (step: count): {steps:?}");
  if !dirty.is_empty() {
    let mut d = dirty.clone();
    d.sort();
    println!(
      "dirty 4K pages/frame: min {} median {} p99 {} max {} (of {})",
      d[0],
      d[d.len() / 2],
      d[d.len() * 99 / 100],
      d[d.len() - 1],
      r.config().mem_size / page
    );
    let tail = &dirty[dirty.len().saturating_sub(100)..];
    println!(
      "last 100 frames avg dirty pages: {:.0}",
      tail.iter().sum::<usize>() as f64 / tail.len() as f64
    );
  }

  if regions {
    let total: u64 = bucket_bytes.iter().sum();
    let mut order: Vec<usize> = (0..bucket_bytes.len()).collect();
    order.sort_by_key(|&b| std::cmp::Reverse(bucket_bytes[b]));
    println!(
      "changed bytes by 64 KiB region (total {} MiB over {} frame pairs):",
      total >> 20,
      n - 1
    );
    let mut cum = 0;
    for &b in order.iter().take(25) {
      cum += bucket_bytes[b];
      println!(
        "  0x{:08x}  {:>7.1} MiB  {:>5.1}% (cum {:>5.1}%)  changes in {:>4.0}% of frames, avg {:>6.0} B/frame",
        0x8000_0000 + b * BUCKET,
        bucket_bytes[b] as f64 / 1048576.0,
        bucket_bytes[b] as f64 * 100.0 / total as f64,
        cum as f64 * 100.0 / total as f64,
        bucket_frames[b] as f64 * 100.0 / (n - 1) as f64,
        bucket_bytes[b] as f64 / (n - 1) as f64
      );
    }
  }
}
