//! Background thread that keeps a MEM1 image of the attached Dolphin up to date.
//!
//! The image is normally copied at a frame boundary (see the `dolphin_capture` drivers), so it
//! is never torn. While no frame fires (emulation paused or booting, unrecognised game, attach
//! refused, unsupported platform) it falls back to copying on a timer.
//!
//! The drivers are tied to the thread that attached, and must be dropped before the process
//! exits: a Dolphin left with watchpoints armed crashes on its next frame.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::mem::dolphin_memory::{DOLPHIN_MEMORY_SIZE, DolphinMemoryAccess};

pub type Image = Box<[u8; DOLPHIN_MEMORY_SIZE]>;

pub fn blank_image() -> Image {
  // `vec!` allocates straight on the heap; `Box::new([0; N])` would overflow the stack.
  vec![0u8; DOLPHIN_MEMORY_SIZE]
    .into_boxed_slice()
    .try_into()
    .expect("vec is exactly DOLPHIN_MEMORY_SIZE bytes")
}

struct Shared {
  latest: Mutex<(Image, bool)>,
  synced: AtomicBool,
  quit: AtomicBool,
}

pub struct LiveReader {
  pid: i32,
  shared: Arc<Shared>,
  thread: Option<JoinHandle<()>>,
}

impl LiveReader {
  /// Fails if the process's memory can't be opened (on Linux, no game running yet).
  pub fn attach(pid: i32) -> io::Result<Self> {
    let shared = Arc::new(Shared {
      latest: Mutex::new((blank_image(), false)),
      synced: AtomicBool::new(false),
      quit: AtomicBool::new(false),
    });
    let (ready_tx, ready_rx) = sync_channel(1);
    let theirs = shared.clone();
    let thread = thread::Builder::new()
      .name("dolphin-reader".into())
      .spawn(move || {
        let mut memory = DolphinMemoryAccess::new();
        let attached = memory.attach_to_process(pid);
        let ok = attached.is_ok();
        let _ = ready_tx.send(attached);
        if ok {
          run(pid, memory, &theirs);
        }
      })?;
    let reader = Self {
      pid,
      shared,
      thread: Some(thread),
    };
    ready_rx.recv().map_err(io::Error::other)??;
    Ok(reader)
  }

  pub fn pid(&self) -> i32 {
    self.pid
  }

  /// Swaps the newest image into `image`, if there is one it hasn't seen.
  pub fn take_latest(&self, image: &mut Image) {
    let mut latest = self.shared.latest.lock().unwrap();
    if latest.1 {
      std::mem::swap(&mut latest.0, image);
      latest.1 = false;
    }
  }

  /// Whether images are currently being copied at frame boundaries.
  pub fn is_synced(&self) -> bool {
    self.shared.synced.load(Ordering::Relaxed)
  }
}

impl Drop for LiveReader {
  fn drop(&mut self) {
    self.shared.quit.store(true, Ordering::Relaxed);
    if let Some(t) = self.thread.take() {
      let _ = t.join();
    }
  }
}

fn publish(shared: &Shared, back: &mut Image) {
  let mut latest = shared.latest.lock().unwrap();
  std::mem::swap(&mut latest.0, back);
  latest.1 = true;
}

const PAUSED_REFRESH: Duration = Duration::from_millis(16);

#[cfg(not(any(target_os = "linux", windows)))]
fn run(_pid: i32, mut memory: DolphinMemoryAccess, shared: &Shared) {
  let mut back = blank_image();
  while !shared.quit.load(Ordering::Relaxed) {
    if memory.dolphin_memcpy(&mut back[..], 0, DOLPHIN_MEMORY_SIZE) {
      publish(shared, &mut back);
    }
    thread::sleep(PAUSED_REFRESH);
  }
}

#[cfg(any(target_os = "linux", windows))]
fn run(pid: i32, mut memory: DolphinMemoryAccess, shared: &Shared) {
  use dolphin_capture::versions::{self, Version};
  use dolphin_capture::{FrameDriver, Poll, stop};
  use std::time::Instant;

  #[cfg(target_os = "linux")]
  use dolphin_capture::linux::WatchpointDriver;
  #[cfg(windows)]
  use dolphin_capture::win::WatchpointDriver;

  const ATTACH_RETRY: Duration = Duration::from_secs(1);
  /// Without a hit for this long the game counts as paused, and is read on a timer.
  const PAUSED_AFTER: Duration = Duration::from_millis(100);
  /// Long enough for the Windows driver to try every view of the arena.
  const LOST_AFTER: Duration = Duration::from_secs(3);

  struct Sync {
    driver: WatchpointDriver,
    version: Option<&'static Version>,
    last_hit: Instant,
    counter_at_hit: Option<u32>,
  }

  let counter = |mem: &[u8], v: Option<&'static Version>| -> Option<u32> {
    let off = (v?.frame_counter & 0x7FFF_FFFF) as usize;
    Some(u32::from_be_bytes(mem.get(off..off + 4)?.try_into().ok()?))
  };

  let mut back = blank_image();
  let mut sync: Option<Sync> = None;
  let mut last_attempt: Option<Instant> = None;
  let mut last_error = String::new();

  while !shared.quit.load(Ordering::Relaxed) && !stop::requested() {
    if let Some(s) = sync.as_mut() {
      match s.driver.poll_frame(&mut back[..], PAUSED_REFRESH) {
        Ok(Poll::Frame(_)) => {
          s.last_hit = Instant::now();
          s.counter_at_hit = counter(&back[..], s.version);
          shared.synced.store(true, Ordering::Relaxed);
          publish(shared, &mut back);
          continue;
        }
        Ok(Poll::TimedOut) if s.last_hit.elapsed() < PAUSED_AFTER => continue,
        Ok(Poll::TimedOut) => {
          if memory.dolphin_memcpy(&mut back[..], 0, DOLPHIN_MEMORY_SIZE) {
            // A counter that moves without tripping the watchpoint means the arena was
            // remapped (game restarted) or another revision was loaded.
            let lost = s.last_hit.elapsed() > LOST_AFTER
              && (versions::detect(&back[..]).map(|v| v.id) != s.version.map(|v| v.id)
                || counter(&back[..], s.version) != s.counter_at_hit);
            publish(shared, &mut back);
            if !lost {
              continue;
            }
          }
        }
        Ok(Poll::Ended) => {}
        Err(e) => eprintln!("Frame sync lost: {e}"),
      }
      sync = None;
      shared.synced.store(false, Ordering::Relaxed);
      // On Linux a restarted game has a new arena under the same name.
      let _ = memory.attach_to_process(pid);
      continue;
    }

    let copied = memory.dolphin_memcpy(&mut back[..], 0, DOLPHIN_MEMORY_SIZE);
    let seen = copied.then(|| versions::detect(&back[..])).flatten();
    let seen_counter = counter(&back[..], seen);
    if copied {
      publish(shared, &mut back);
    }
    if last_attempt.is_none_or(|t| t.elapsed() >= ATTACH_RETRY) {
      last_attempt = Some(Instant::now());
      if !copied {
        // Windows rescans for the arena by itself.
        #[cfg(target_os = "linux")]
        let _ = memory.attach_to_process(pid);
      } else if seen.is_some() {
        match WatchpointDriver::attach_retry(Some(pid), None, Duration::ZERO) {
          Ok(driver) => {
            let version = driver.version();
            sync = Some(Sync {
              driver,
              version,
              last_hit: Instant::now(),
              counter_at_hit: seen_counter,
            });
            last_error.clear();
          }
          Err(e) => {
            let e = e.to_string();
            if e != last_error {
              eprintln!("Frame sync unavailable, polling instead: {e}");
              last_error = e;
            }
          }
        }
      }
    }
    thread::sleep(PAUSED_REFRESH);
  }
  shared.synced.store(false, Ordering::Relaxed);
}
