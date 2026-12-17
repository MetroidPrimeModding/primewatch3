//! Sweeps recorder settings over one source of frames and reports size/speed.
//!
//! ```text
//! memstream-bench --capture cap.msraw      (raw capture)
//! memstream-bench --stream rec.mstrm       (re-encode an existing delta stream)
//! memstream-bench --synthetic [--frames 600] [--mem-size 0x1800000] [--base mem1.raw]
//!                 [--write-capture out.msraw]
//! sweeps (comma lists): --pages 256  --chunks 300  --groups 30  --budgets 0  --levels 3
//!   --shuffle on|off|both  --long on|off
//! --budgets are max chain bytes as multiples of mem_size (0 = unlimited)
//! --exclude ADDR:LEN[,ADDR:LEN...]   guest addresses (0x80...), hex; read back as zeros
//! ```
//! The source is re-read for every configuration, so captures larger than RAM are fine.

use memstream::{Config, Reader, Recorder, rawcap, synth::Synth};
use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor};
use std::time::{Duration, Instant};

enum Source {
  Capture(String),
  /// A memstream file, re-encoded frame by frame.
  Stream(String),
  Synthetic {
    frames: usize,
    mem_size: usize,
    base: Option<Vec<u8>>,
  },
}

trait FrameIter {
  fn next(&mut self, buf: &mut Vec<u8>) -> Option<(u64, u8)>;
}

struct CapIter(rawcap::Reader<BufReader<File>>);
impl FrameIter for CapIter {
  fn next(&mut self, buf: &mut Vec<u8>) -> Option<(u64, u8)> {
    self.0.next_frame(buf).expect("read capture")
  }
}

struct StreamIter {
  r: Reader<File>,
  i: u64,
}
impl FrameIter for StreamIter {
  fn next(&mut self, buf: &mut Vec<u8>) -> Option<(u64, u8)> {
    if self.i >= self.r.frame_count() {
      return None;
    }
    let mem = self.r.seek(self.i).expect("read stream");
    buf.clear();
    buf.extend_from_slice(mem);
    self.i += 1;
    self.r.current_info()
  }
}

struct SynthIter {
  s: Synth,
  left: usize,
}
impl FrameIter for SynthIter {
  fn next(&mut self, buf: &mut Vec<u8>) -> Option<(u64, u8)> {
    if self.left == 0 {
      return None;
    }
    self.left -= 1;
    self.s.step();
    buf.clear();
    buf.extend_from_slice(self.s.memory());
    Some((self.s.frame_no(), 0))
  }
}

impl Source {
  fn mem_size(&self) -> usize {
    match self {
      Source::Capture(p) => rawcap::Reader::new(BufReader::new(File::open(p).unwrap()))
        .unwrap()
        .mem_size(),
      Source::Stream(p) => {
        Reader::open(File::open(p).unwrap())
          .unwrap()
          .config()
          .mem_size
      }
      Source::Synthetic { mem_size, .. } => *mem_size,
    }
  }

  fn iter(&self) -> Box<dyn FrameIter> {
    match self {
      Source::Capture(p) => Box::new(CapIter(
        rawcap::Reader::new(BufReader::new(File::open(p).unwrap())).unwrap(),
      )),
      Source::Stream(p) => Box::new(StreamIter {
        r: Reader::open(File::open(p).unwrap()).unwrap(),
        i: 0,
      }),
      Source::Synthetic {
        frames,
        mem_size,
        base,
      } => Box::new(SynthIter {
        s: Synth::new(*mem_size, base.as_deref(), 1234),
        left: *frames,
      }),
    }
  }
}

fn parse_num(s: &str) -> usize {
  match s.strip_prefix("0x") {
    Some(h) => usize::from_str_radix(h, 16).unwrap(),
    None => s.parse().unwrap(),
  }
}

fn list(s: &str) -> Vec<usize> {
  s.split(',').map(parse_num).collect()
}

fn main() {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let mut capture = None;
  let mut stream = None;
  let mut synthetic = false;
  let mut frames = 600;
  let mut mem_size = 0x1800000;
  let mut base = None;
  let mut write_capture = None;
  let mut pages = vec![256];
  let mut chunks = vec![600];
  let mut groups = vec![15];
  let mut budgets = vec![0];
  let mut levels = vec![3];
  let mut shuffles = vec![false];
  let mut long = false;
  let mut exclude: Vec<std::ops::Range<usize>> = Vec::new();

  let mut it = args.iter();
  while let Some(a) = it.next() {
    let mut val = || {
      it.next()
        .unwrap_or_else(|| panic!("{a} needs a value"))
        .clone()
    };
    match a.as_str() {
      "--capture" => capture = Some(val()),
      "--stream" => stream = Some(val()),
      "--synthetic" => synthetic = true,
      "--frames" => frames = parse_num(&val()),
      "--mem-size" => mem_size = parse_num(&val()),
      "--base" => base = Some(std::fs::read(val()).expect("read base")),
      "--write-capture" => write_capture = Some(val()),
      "--pages" => pages = list(&val()),
      "--chunks" => chunks = list(&val()),
      "--groups" => groups = list(&val()),
      "--budgets" => budgets = list(&val()),
      "--levels" => levels = list(&val()),
      "--long" => long = val() == "on",
      "--exclude" => {
        for r in val().split(',') {
          let (a, l) = r.split_once(':').expect("ADDR:LEN");
          let start = parse_num(a) & 0x7FFF_FFFF;
          exclude.push(start..start + parse_num(l));
        }
      }
      "--shuffle" => {
        shuffles = match val().as_str() {
          "on" => vec![true],
          "off" => vec![false],
          _ => vec![false, true],
        }
      }
      other => panic!("unknown argument {other}"),
    }
  }

  let source = match (capture, stream, synthetic) {
    (Some(p), None, false) => Source::Capture(p),
    (None, Some(p), false) => Source::Stream(p),
    (None, None, true) => Source::Synthetic {
      frames,
      mem_size,
      base,
    },
    _ => {
      eprintln!(
        "give exactly one of --capture FILE, --stream FILE or --synthetic (see source header)"
      );
      std::process::exit(2);
    }
  };
  let mem_size = source.mem_size();

  if let Some(path) = write_capture {
    let mut w =
      rawcap::Writer::new(BufWriter::new(File::create(&path).unwrap()), mem_size, 1).unwrap();
    let mut it = source.iter();
    let mut buf = Vec::new();
    while let Some((n, f)) = it.next(&mut buf) {
      w.push_frame(n, f, &buf).unwrap();
    }
    w.finish().unwrap();
    println!("wrote {path}");
  }

  println!(
    "{:>5} {:>4} {:>5} {:>5} {:>4} {:>3} {:>4} | {:>8} {:>7} {:>8} {:>6} {:>7} {:>6} | {:>7} {:>7} {:>7}",
    "page",
    "shuf",
    "chunk",
    "group",
    "budg",
    "lvl",
    "long",
    "MiB",
    "ratio",
    "B/frame",
    "meta",
    "keyfrm",
    "chunks",
    "rec ms",
    "scan ms",
    "seek ms"
  );

  for &level in &levels {
    for &shuffle in &shuffles {
      for &page_size in &pages {
        for &chunk_frames in &chunks {
          for &group_frames in &groups {
            for &budget in &budgets {
              let mut cfg = Config::new(mem_size);
              cfg.page_size = page_size;
              cfg.chunk_frames = chunk_frames;
              cfg.group_frames = group_frames;
              cfg.max_chain_bytes = budget * mem_size;
              cfg.zstd_level = level as i32;
              cfg.shuffle = shuffle;
              cfg.long_window = long;
              cfg.exclude = exclude.clone();
              run(&source, cfg, budget);
            }
          }
        }
      }
    }
  }
}

fn run(source: &Source, cfg: Config, budget: usize) {
  let mem_size = cfg.mem_size;
  let mut rec = Recorder::new(Vec::new(), cfg.clone()).unwrap();
  let mut it = source.iter();
  let mut buf = Vec::new();
  let mut rec_time = Duration::ZERO;
  let mut n = 0u64;
  while let Some((no, flags)) = it.next(&mut buf) {
    let t = Instant::now();
    rec.push_frame(no, flags, &buf).unwrap();
    rec_time += t.elapsed();
    n += 1;
  }
  let t = Instant::now();
  let before = rec.stats();
  let file = rec.finish().unwrap();
  rec_time += t.elapsed();
  // finish() flushes the last chunk after we sampled the stats, so this undercounts by one chunk.
  let stats = before;

  let mut reader = Reader::open(Cursor::new(&file)).unwrap();

  // Verify a sample of frames against the (masked) source, and time a full forward scan.
  let exclusions = cfg.normalized_exclusions();
  let stride = (n / 16).max(1);
  let mut it = source.iter();
  let mut i = 0u64;
  while it.next(&mut buf).is_some() {
    if i.is_multiple_of(stride) || i == n - 1 {
      for r in &exclusions {
        buf[r.clone()].fill(0);
      }
      assert!(
        reader.seek(i).unwrap() == &buf[..],
        "MISMATCH at frame {i} with {cfg:?}"
      );
    }
    i += 1;
  }

  let t = Instant::now();
  for i in 0..n {
    reader.seek(i).unwrap();
  }
  let scan = t.elapsed();

  let mut x = 0x9E3779B97F4A7C15u64;
  let seeks = 30;
  let t = Instant::now();
  for _ in 0..seeks {
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    reader.seek(x % n).unwrap();
  }
  let seek = t.elapsed();

  let raw = n as f64 * mem_size as f64;
  let mib = |b: u64| b as f64 / 1048576.0;
  println!(
    "{:>5} {:>4} {:>5} {:>5} {:>4} {:>3} {:>4} | {:>8.2} {:>6.1}x {:>8.0} {:>6.1} {:>7.1} {:>6} | {:>7.2} {:>7.2} {:>7.2}",
    cfg.page_size,
    if cfg.shuffle { "on" } else { "off" },
    cfg.chunk_frames,
    cfg.group_frames,
    budget,
    cfg.zstd_level,
    if cfg.long_window { "on" } else { "off" },
    mib(file.len() as u64),
    raw / file.len() as f64,
    file.len() as f64 / n as f64,
    mib(stats.meta),
    mib(stats.keyframes),
    stats.chunks + 1,
    rec_time.as_secs_f64() * 1e3 / n as f64,
    scan.as_secs_f64() * 1e3 / n as f64,
    seek.as_secs_f64() * 1e3 / seeks as f64,
  );
}
