//! Attaches to a child process and checks the frames the Windows driver hands back against
//! the deterministic data `fake-dolphin` writes.
//!
//! ```text
//! win_smoke FRAMES fake-dolphin.exe [fake-dolphin args...]
//! ```

#[cfg(not(windows))]
fn main() {
  eprintln!("win_smoke is Windows-only (run it under Wine from Linux)");
  std::process::exit(1);
}

#[cfg(windows)]
fn main() {
  use dolphin_capture::FrameDriver;
  use dolphin_capture::win::WatchpointDriver;
  use std::time::{Duration, Instant};

  const DATA_OFF: usize = 0x100000;
  const MUL: u32 = 0x9E37_79B1;

  let mut args = std::env::args().skip(1);
  let want: u64 = args.next().and_then(|n| n.parse().ok()).expect("FRAMES");
  let exe = args.next().expect("fake-dolphin path");
  let mut child = std::process::Command::new(exe)
    .args(args)
    .spawn()
    .expect("spawn");

  let t0 = Instant::now();
  let mut driver =
    WatchpointDriver::attach_retry(Some(child.id() as i32), None, Duration::from_secs(30))
      .expect("attach");
  println!(
    "attached in {:?}, version {:?}, watching {} views",
    t0.elapsed(),
    driver.version().map(|v| v.id),
    driver.watched().len()
  );

  let mut buf = vec![0u8; driver.mem_size()];
  let (mut prev, mut got, mut skips, mut wrong) = (None::<u64>, 0u64, 0u64, 0u64);
  let mut worst = Duration::ZERO;
  let start = Instant::now();
  while got < want {
    let t = Instant::now();
    let Some(info) = driver.next_frame(&mut buf).expect("next_frame") else {
      println!("capture ended early");
      break;
    };
    worst = worst.max(t.elapsed());
    let c = info.frame_no;
    skips += prev.is_some_and(|p| c != p + 1) as u64;
    prev = Some(c);
    let slot = DATA_OFF + (c as usize % 1024) * 4;
    let v = u32::from_be_bytes(buf[slot..slot + 4].try_into().unwrap());
    wrong += (v != (c as u32).wrapping_mul(MUL)) as u64;
    got += 1;
  }
  let secs = start.elapsed().as_secs_f64();
  println!(
    "{got} frames in {secs:.2}s ({:.0} fps), skipped {skips}, wrong data {wrong}, longest wait {worst:?}",
    got as f64 / secs
  );

  drop(driver);
  std::thread::sleep(Duration::from_millis(300));
  println!(
    "target still running after detach: {}",
    child.try_wait().unwrap().is_none()
  );
  let _ = child.kill();
  if skips != 0 || wrong != 0 {
    std::process::exit(1);
  }
}
