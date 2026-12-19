//! `memstream-diff A.mstrm B.mstrm`: compares two recordings frame by frame, e.g. two runs of
//! the same movie. Exits non-zero if they differ.

use memstream::Reader;
use std::fs::File;

fn main() {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let [a, b] = &args[..] else {
    eprintln!("usage: memstream-diff A B");
    std::process::exit(2);
  };
  let mut ra = Reader::open(File::open(a).unwrap()).unwrap();
  let mut rb = Reader::open(File::open(b).unwrap()).unwrap();
  let (na, nb) = (ra.frame_count(), rb.frame_count());
  println!("frames: {na} vs {nb}");
  let page = 4096;
  let mut differing = 0u64;
  let mut first_equal_run = None;
  for i in 0..na.min(nb) {
    let ma = ra.seek(i).unwrap().to_vec();
    let (fa, _) = ra.current_info().unwrap();
    let mb = rb.seek(i).unwrap().to_vec();
    let (fb, _) = rb.current_info().unwrap();
    if ma == mb && fa == fb {
      continue;
    }
    differing += 1;
    first_equal_run.get_or_insert(i);
    if differing <= 5 {
      let pages: Vec<usize> = ma
        .chunks(page)
        .zip(mb.chunks(page))
        .enumerate()
        .filter(|(_, (x, y))| x != y)
        .map(|(p, _)| p)
        .collect();
      let shown: Vec<String> = pages
        .iter()
        .take(8)
        .map(|p| format!("0x{:08x}", 0x8000_0000 + p * page))
        .collect();
      println!(
        "frame {i} (counter {fa} vs {fb}): {} differing 4K pages, e.g. {}",
        pages.len(),
        shown.join(" ")
      );
    }
  }
  match first_equal_run {
    None => println!("identical over {} frames", na.min(nb)),
    Some(f) => {
      println!("{differing} differing frames, first at index {f}");
      std::process::exit(1);
    }
  }
}
