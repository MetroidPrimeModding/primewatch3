use memstream::{Config, FLAG_TORN, Reader, Recorder, rawcap, synth::Synth};
use std::io::Cursor;

const MEM: usize = 256 * 1024;

fn frames(n: usize) -> Vec<Vec<u8>> {
  let mut s = Synth::new(MEM, None, 42);
  (0..n)
    .map(|_| {
      s.step();
      s.memory().to_vec()
    })
    .collect()
}

fn record(cfg: Config, frames: &[Vec<u8>]) -> Vec<u8> {
  let mut r = Recorder::new(Vec::new(), cfg).unwrap();
  for (i, f) in frames.iter().enumerate() {
    // Non-contiguous, partly decreasing numbers: a savestate load rewinds the counter.
    let no = if i < 20 { i as u64 * 2 } else { 10 + i as u64 };
    r.push_frame(no, (i % 7 == 0) as u8 * FLAG_TORN, f).unwrap();
  }
  assert_eq!(r.frames(), frames.len() as u64);
  r.finish().unwrap()
}

fn configs() -> Vec<Config> {
  let mut out = Vec::new();
  for page_size in [256, 1024, 4096] {
    for shuffle in [false, true] {
      for (i, (chunk_frames, group_frames, budget)) in [
        (1, 1, 0),
        (7, 3, 0),
        (25, 4, 20 * 4096),
        (1000, 30, 0),
        (50, 1, 0),
      ]
      .into_iter()
      .enumerate()
      {
        let mut c = Config::new(MEM);
        c.page_size = page_size;
        c.shuffle = shuffle;
        c.chunk_frames = chunk_frames;
        c.group_frames = group_frames;
        c.max_chain_bytes = budget;
        // MEM isn't a multiple of 3 pages, so the last segment is short.
        c.key_segment = [0, page_size, 3 * page_size][i % 3];
        out.push(c);
      }
    }
  }
  out
}

#[test]
fn sequential_and_random_seeks_match() {
  let src = frames(60);
  for cfg in configs() {
    let desc = format!("{cfg:?}");
    let file = record(cfg, &src);
    let mut r = Reader::open(Cursor::new(file)).unwrap();
    assert_eq!(r.frame_count(), src.len() as u64, "{desc}");

    for (i, f) in src.iter().enumerate() {
      assert!(r.seek(i as u64).unwrap() == &f[..], "forward {i} {desc}");
    }
    for i in (0..src.len()).rev() {
      assert!(
        r.seek(i as u64).unwrap() == &src[i][..],
        "backward {i} {desc}"
      );
    }
    let mut x = 12345u64;
    for _ in 0..100 {
      x = x
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
      let i = (x >> 33) as usize % src.len();
      assert!(
        r.seek(i as u64).unwrap() == &src[i][..],
        "random {i} {desc}"
      );
    }
  }
}

#[test]
fn frame_numbers_and_flags_roundtrip() {
  let src = frames(40);
  let mut cfg = Config::new(MEM);
  cfg.chunk_frames = 9;
  let mut r = Reader::open(Cursor::new(record(cfg, &src))).unwrap();
  for i in 0..src.len() {
    r.seek(i as u64).unwrap();
    let want_no = if i < 20 { i as u64 * 2 } else { 10 + i as u64 };
    let want_flags = (i % 7 == 0) as u8 * FLAG_TORN;
    assert_eq!(r.current_info(), Some((want_no, want_flags)), "frame {i}");
  }
}

#[test]
fn identical_frames_cost_almost_nothing() {
  let one = frames(1).remove(0);
  let many: Vec<_> = (0..100).map(|_| one.clone()).collect();
  let mut cfg = Config::new(MEM);
  cfg.chunk_frames = 1000;
  let file = record(cfg, &many);
  let single = record(Config::new(MEM), &many[..1]);
  assert!(
    file.len() < single.len() + 2000,
    "{} vs {}",
    file.len(),
    single.len()
  );
}

#[test]
fn rejects_wrong_size_and_unfinished() {
  let mut r = Recorder::new(Vec::new(), Config::new(MEM)).unwrap();
  assert!(r.push_frame(0, 0, &[0u8; 16]).is_err());

  let mut r = Recorder::new(Vec::new(), Config::new(MEM)).unwrap();
  r.push_frame(0, 0, &vec![0u8; MEM]).unwrap();
  let mut bytes = r.finish().unwrap();
  bytes.truncate(bytes.len() - 5);
  assert!(Reader::open(Cursor::new(bytes)).is_err());

  let r = Reader::open(Cursor::new(record(Config::new(MEM), &frames(3)))).unwrap();
  assert_eq!(r.frame_count(), 3);
  let mut r = r;
  assert!(r.seek(3).is_err());
}

#[test]
fn rawcap_roundtrip() {
  let src = frames(5);
  let mut w = rawcap::Writer::new(Vec::new(), MEM, 1).unwrap();
  for (i, f) in src.iter().enumerate() {
    w.push_frame(i as u64 + 100, 0, f).unwrap();
  }
  let bytes = w.finish().unwrap();
  let mut r = rawcap::Reader::new(Cursor::new(bytes)).unwrap();
  let mut buf = Vec::new();
  for (i, f) in src.iter().enumerate() {
    assert_eq!(r.next_frame(&mut buf).unwrap(), Some((i as u64 + 100, 0)));
    assert!(&buf == f);
  }
  assert_eq!(r.next_frame(&mut buf).unwrap(), None);
}

#[test]
fn excluded_ranges_read_back_as_zero_and_dont_disturb_neighbours() {
  let src = frames(40);
  // Unaligned on both ends so partial pages are exercised, plus one whole-page span.
  let excluded = [1000..5003, 70_000..71_024, MEM - 7..MEM];
  for page_size in [256, 1024, 4096] {
    for shuffle in [false, true] {
      let mut cfg = Config::new(MEM);
      cfg.page_size = page_size;
      cfg.shuffle = shuffle;
      cfg.chunk_frames = 13;
      cfg.group_frames = 5;
      cfg.exclude = excluded.to_vec();
      let mut r = Reader::open(Cursor::new(record(cfg, &src))).unwrap();
      assert_eq!(r.config().exclude.len(), 3);
      for (i, f) in src.iter().enumerate() {
        let mut want = f.clone();
        for e in &excluded {
          want[e.clone()].fill(0);
        }
        assert!(
          r.seek(i as u64).unwrap() == &want[..],
          "frame {i} page {page_size}"
        );
      }
    }
  }
}

#[test]
fn excluding_a_noisy_region_shrinks_the_stream() {
  let src = frames(60);
  let plain = record(Config::new(MEM), &src).len();
  let mut cfg = Config::new(MEM);
  // synth's particle region (last 8 KiB) changes every frame
  cfg.exclude = std::iter::once(MEM - 8 * 1024..MEM).collect();
  assert!(record(cfg, &src).len() < plain);
}

#[test]
fn keyframe_encoding_is_thread_count_independent() {
  let src = frames(30);
  let encode = |threads| {
    let mut cfg = Config::new(MEM);
    cfg.key_segment = 4096;
    cfg.chunk_frames = 10;
    let mut r = Recorder::new(Vec::new(), cfg).unwrap();
    r.set_threads(threads);
    for (i, f) in src.iter().enumerate() {
      r.push_frame(i as u64, 0, f).unwrap();
    }
    r.finish().unwrap()
  };
  let one = encode(1);
  assert!(one == encode(5));
  let mut rd = Reader::open(Cursor::new(one)).unwrap();
  for threads in [1, 3] {
    rd.set_threads(threads);
    for i in [29, 0, 15, 11, 3] {
      assert!(rd.seek(i).unwrap() == &src[i as usize][..]);
    }
  }
}

#[test]
fn an_unfinished_file_can_be_followed() {
  let path = std::env::temp_dir().join(format!("memstream-follow-{}", std::process::id()));
  let src = frames(30);
  let mut cfg = Config::new(MEM);
  cfg.chunk_frames = 12;
  cfg.group_frames = 4;
  let mut rec = Recorder::new(std::fs::File::create(&path).unwrap(), cfg).unwrap();
  rec.cut().unwrap();
  let mut r = Reader::open_unfinished(std::fs::File::open(&path).unwrap()).unwrap();
  assert_eq!(r.frame_count(), 0);

  for (i, f) in src.iter().enumerate() {
    rec.push_frame(i as u64, 0, f).unwrap();
    // Chunks fill by themselves at 12 and 24; the cut at 17 ends one early.
    if i == 16 {
      rec.cut().unwrap();
    }
    r.refresh().unwrap();
    let want = match i + 1 {
      0..12 => 0,
      12..17 => 12,
      17..29 => 17,
      _ => 29,
    };
    assert_eq!(r.frame_count(), want, "after {i}");
    if want > 0 {
      let last = want as usize - 1;
      assert!(r.seek(last as u64).unwrap() == &src[last][..]);
    }
  }
  // A partly written chunk at the end is ignored.
  rec.cut().unwrap();
  let len = std::fs::metadata(&path).unwrap().len();
  let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
  file.set_len(len - 1).unwrap();
  let r = Reader::open_unfinished(std::fs::File::open(&path).unwrap()).unwrap();
  assert_eq!(r.frame_count(), 29);

  // Finishing swaps the scan for the index.
  let mut r = Reader::open_unfinished(std::fs::File::open(&path).unwrap()).unwrap();
  let mut rec = Recorder::new(std::fs::File::create(&path).unwrap(), Config::new(MEM)).unwrap();
  rec.push_frame(0, 0, &src[0]).unwrap();
  rec.finish().unwrap();
  r.refresh().unwrap();
  r.refresh().unwrap();
  assert_eq!(r.frame_count(), 1);
  assert!(r.seek(0).unwrap() == &src[0][..]);
  std::fs::remove_file(path).unwrap();
}
