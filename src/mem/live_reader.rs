//! Keeps a MEM1 image of the attached Dolphin up to date.
//!
//! The image is normally copied at a frame boundary (see the `dolphin_capture` drivers), so it
//! is never torn. While no frame fires (emulation paused or booting, unrecognised game, attach
//! refused, unsupported platform) it falls back to copying on a timer.
//!
//! A Dolphin left with watchpoints armed crashes on its next frame, so the reading is done by a
//! helper process (this executable again). If the app crashes or is killed, the helper's stdin
//! closes and it detaches cleanly. macOS has no watchpoints and uses a thread instead.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use crate::mem::dolphin_memory::{DOLPHIN_MEMORY_SIZE, DolphinMemoryAccess};
use crate::mem::shared_frames::{Image, Mapping, Reader, Writer};

#[cfg(any(target_os = "linux", windows))]
const HELPER_FLAG: &str = "--dolphin-reader";
const START_TIMEOUT: Duration = Duration::from_secs(5);

pub struct LiveReader {
  pid: i32,
  frames: Reader,
  worker: worker::Worker,
}

impl LiveReader {
  /// Fails if the process's memory can't be opened (on Linux, no game running yet).
  pub fn attach(pid: i32) -> io::Result<Self> {
    let map = Mapping::create()?;
    let mut worker = worker::Worker::start(pid, &map)?;
    let started = std::time::Instant::now();
    loop {
      if let Some(status) = map.status() {
        status?;
        break;
      }
      if !worker.is_running() || started.elapsed() > START_TIMEOUT {
        return Err(io::Error::other("the reader helper did not start"));
      }
      std::thread::sleep(Duration::from_millis(1));
    }
    Ok(Self {
      pid,
      frames: Reader::new(map),
      worker,
    })
  }

  pub fn pid(&self) -> i32 {
    self.pid
  }

  /// False once the helper has exited, after which no more images arrive.
  pub fn is_running(&mut self) -> bool {
    self.worker.is_running()
  }

  /// Points `image` at the newest frame, if there is one it hasn't seen.
  pub fn take_latest(&mut self, image: &mut Image) {
    self.frames.take(image);
  }

  /// Whether images are currently being copied at frame boundaries.
  pub fn is_synced(&self) -> bool {
    self.frames.mapping().is_synced()
  }
}

/// Runs the reader helper if this process was started as one.
#[cfg(any(target_os = "linux", windows))]
pub fn run_helper_if_requested() -> Option<io::Result<()>> {
  let mut args = std::env::args().skip(1);
  if args.next()? != HELPER_FLAG {
    return None;
  }
  Some((|| {
    let bad = || io::Error::other("bad reader helper arguments");
    let pid = args.next().and_then(|a| a.parse().ok()).ok_or_else(bad)?;
    let map = Mapping::open(&args.next().ok_or_else(bad)?)?;
    // A name of its own, so that `pkill primewatch3` leaves the helper to clean up.
    #[cfg(target_os = "linux")]
    // SAFETY: valid NUL-terminated name.
    unsafe {
      libc::prctl(libc::PR_SET_NAME, c"pw-reader".as_ptr());
    }
    dolphin_capture::stop::install_handlers(None);

    let quit = Arc::new(AtomicBool::new(false));
    let parent_gone = quit.clone();
    thread::spawn(move || {
      wait_for_stdin_close();
      parent_gone.store(true, Ordering::Relaxed);
    });
    serve(pid, map, &quit);
    Ok(())
  })())
}

/// Nothing is ever sent: this returns when the parent closes the pipe or dies.
#[cfg(target_os = "linux")]
fn wait_for_stdin_close() {
  let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
}

/// Peeks rather than reads: while a read is pending on a synchronous pipe, Windows blocks every
/// other call on the handle, including those made while loading a DLL.
#[cfg(windows)]
fn wait_for_stdin_close() {
  use std::os::windows::io::AsRawHandle;
  use windows::Win32::Foundation::HANDLE;
  use windows::Win32::System::Pipes::PeekNamedPipe;

  let stdin = HANDLE(io::stdin().as_raw_handle());
  // SAFETY: a live handle, and no output is requested.
  while unsafe { PeekNamedPipe(stdin, None, 0, None, None, None) }.is_ok() {
    thread::sleep(PAUSED_REFRESH);
  }
}

/// Opens the target, reports how that went, then copies images until told to quit.
fn serve(pid: i32, map: Arc<Mapping>, quit: &AtomicBool) {
  let mut memory = DolphinMemoryAccess::new();
  let attached = memory.attach_to_process(pid);
  map.set_status(attached.as_ref().map(|_| ()));
  if attached.is_ok() {
    run(pid, memory, &mut Writer::new(map), quit);
  }
}

#[cfg(any(target_os = "linux", windows))]
mod worker {
  use std::io;
  use std::process::{Child, Command, Stdio};
  use std::sync::Arc;
  use std::time::{Duration, Instant};

  use super::{HELPER_FLAG, Mapping};

  pub struct Worker(Child);

  impl Worker {
    pub fn start(pid: i32, map: &Arc<Mapping>) -> io::Result<Self> {
      // /proc/self/exe stays this build even if the file on disk has since been replaced.
      #[cfg(target_os = "linux")]
      let mut command = Command::new("/proc/self/exe");
      #[cfg(windows)]
      let mut command = Command::new(std::env::current_exe()?);

      // Its own process group, so signals aimed at the app's group don't reach it first.
      #[cfg(target_os = "linux")]
      std::os::unix::process::CommandExt::process_group(&mut command, 0);
      #[cfg(windows)]
      std::os::windows::process::CommandExt::creation_flags(
        &mut command,
        windows::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP.0,
      );

      let arg = map.share_with(&mut command);
      command
        .arg(HELPER_FLAG)
        .arg(pid.to_string())
        .arg(arg)
        .stdin(Stdio::piped());
      command.spawn().map(Self)
    }

    pub fn is_running(&mut self) -> bool {
      matches!(self.0.try_wait(), Ok(None))
    }
  }

  impl Drop for Worker {
    fn drop(&mut self) {
      drop(self.0.stdin.take());
      let start = Instant::now();
      // Never kill it: that would leave the watchpoints armed.
      while self.is_running() && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(1));
      }
    }
  }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod worker {
  use std::io;
  use std::sync::Arc;
  use std::sync::atomic::{AtomicBool, Ordering};
  use std::thread::{self, JoinHandle};

  use super::{Mapping, serve};

  pub struct Worker {
    quit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
  }

  impl Worker {
    pub fn start(pid: i32, map: &Arc<Mapping>) -> io::Result<Self> {
      let quit = Arc::new(AtomicBool::new(false));
      let (map, theirs) = (map.clone(), quit.clone());
      let thread = thread::Builder::new()
        .name("dolphin-reader".into())
        .spawn(move || serve(pid, map, &theirs))?;
      Ok(Self {
        quit,
        thread: Some(thread),
      })
    }

    pub fn is_running(&mut self) -> bool {
      self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
  }

  impl Drop for Worker {
    fn drop(&mut self) {
      self.quit.store(true, Ordering::Relaxed);
      if let Some(t) = self.thread.take() {
        let _ = t.join();
      }
    }
  }
}

const PAUSED_REFRESH: Duration = Duration::from_millis(16);

#[cfg(not(any(target_os = "linux", windows)))]
fn run(_pid: i32, mut memory: DolphinMemoryAccess, frames: &mut Writer, quit: &AtomicBool) {
  while !quit.load(Ordering::Relaxed) {
    if memory.dolphin_memcpy(frames.back(), 0, DOLPHIN_MEMORY_SIZE) {
      frames.publish();
    }
    thread::sleep(PAUSED_REFRESH);
  }
}

#[cfg(any(target_os = "linux", windows))]
fn run(pid: i32, mut memory: DolphinMemoryAccess, frames: &mut Writer, quit: &AtomicBool) {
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

  let mut sync: Option<Sync> = None;
  let mut last_attempt: Option<Instant> = None;
  let mut last_error = String::new();

  while !quit.load(Ordering::Relaxed) && !stop::requested() {
    if let Some(s) = sync.as_mut() {
      match s.driver.poll_frame(frames.back(), PAUSED_REFRESH) {
        Ok(Poll::Frame(_)) => {
          s.last_hit = Instant::now();
          s.counter_at_hit = counter(frames.back(), s.version);
          frames.mapping().set_synced(true);
          frames.publish();
          continue;
        }
        Ok(Poll::TimedOut) if s.last_hit.elapsed() < PAUSED_AFTER => continue,
        Ok(Poll::TimedOut) => {
          if memory.dolphin_memcpy(frames.back(), 0, DOLPHIN_MEMORY_SIZE) {
            let back = frames.back();
            // A counter that moves without tripping the watchpoint means the arena was
            // remapped (game restarted) or another revision was loaded.
            let lost = s.last_hit.elapsed() > LOST_AFTER
              && (versions::detect(back).map(|v| v.id) != s.version.map(|v| v.id)
                || counter(back, s.version) != s.counter_at_hit);
            frames.publish();
            if !lost {
              continue;
            }
          }
        }
        Ok(Poll::Ended) => {}
        Err(e) => eprintln!("Frame sync lost: {e}"),
      }
      sync = None;
      frames.mapping().set_synced(false);
      // On Linux a restarted game has a new arena under the same name.
      let _ = memory.attach_to_process(pid);
      continue;
    }

    let copied = memory.dolphin_memcpy(frames.back(), 0, DOLPHIN_MEMORY_SIZE);
    let seen = copied.then(|| versions::detect(frames.back())).flatten();
    let seen_counter = counter(frames.back(), seen);
    if copied {
      frames.publish();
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
  frames.mapping().set_synced(false);
}
