//! Frame-synchronous memory capture from a running Dolphin.
//!
//! A [`FrameDriver`] hands back one full memory image per emulated frame. Both backends work
//! by putting a hardware write watchpoint on a guest word the game updates once per frame:
//! [`linux::WatchpointDriver`] (ptrace, needs the shm arena exposed) and
//! [`win::WatchpointDriver`] (debug API, reads the mapped arena with `ReadProcessMemory`).

use std::io;

pub mod effects;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod versions;
#[cfg(windows)]
pub mod win;

/// Guest offsets (add `0x80000000`) of words that only step by +1..=3 and do so about
/// `20 * secs` times or more, sorted by increment count. `load` fills the buffer with the
/// current memory image; it is called in a loop for `secs` seconds.
pub fn find_counters(
  mem_size: usize,
  secs: f64,
  mut load: impl FnMut(&mut [u8]) -> io::Result<()>,
) -> io::Result<Vec<(u32, u32)>> {
  let words = mem_size / 4;
  let mut prev = vec![0u32; words];
  let mut cur = vec![0u32; words];
  let mut incs = vec![0u16; words];
  let mut bad = vec![false; words];
  let mut fill = |dst: &mut [u32]| {
    // SAFETY: u32 has no invalid bit patterns and the byte view covers exactly the slice.
    let bytes = unsafe { std::slice::from_raw_parts_mut(dst.as_mut_ptr() as *mut u8, words * 4) };
    load(bytes)
  };
  fill(&mut prev)?;
  let start = std::time::Instant::now();
  while start.elapsed().as_secs_f64() < secs {
    fill(&mut cur)?;
    for i in 0..words {
      if cur[i] != prev[i] && !bad[i] {
        let d = cur[i].swap_bytes().wrapping_sub(prev[i].swap_bytes());
        if (1..=3).contains(&d) {
          incs[i] += 1;
        } else {
          bad[i] = true;
        }
      }
    }
    std::mem::swap(&mut prev, &mut cur);
  }
  let mut out: Vec<_> = (0..words)
    .filter(|&i| !bad[i] && incs[i] >= (secs * 20.0) as u16)
    .map(|i| (0x8000_0000 + i as u32 * 4, incs[i] as u32))
    .collect();
  out.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
  Ok(out)
}

pub struct FrameInfo {
  pub frame_no: u64,
  pub flags: u8,
}

pub enum Poll {
  Frame(FrameInfo),
  TimedOut,
  /// The emulator's CPU thread or process is gone, or [`stop::requested`] became true.
  Ended,
}

pub trait FrameDriver {
  fn mem_size(&self) -> usize;

  /// Blocks until the next frame boundary, then fills `buf` (`mem_size()` bytes) with memory
  /// as of that instant. The emulator is already running again when this returns, so the
  /// caller may take as long as it likes; if it takes longer than a frame, the emulator
  /// stalls at the next boundary (backpressure) rather than skipping frames.
  ///
  /// `Ok(None)` means capture ended: the emulator exited or [`stop::requested`] became true.
  fn next_frame(&mut self, buf: &mut [u8]) -> io::Result<Option<FrameInfo>>;

  /// Like [`Self::next_frame`], but gives up after `timeout`, e.g. while emulation is paused.
  fn poll_frame(&mut self, buf: &mut [u8], timeout: std::time::Duration) -> io::Result<Poll>;
}

pub mod stop {
  use std::sync::atomic::{AtomicBool, Ordering};

  static STOP: AtomicBool = AtomicBool::new(false);

  pub fn requested() -> bool {
    STOP.load(Ordering::Relaxed)
  }

  pub fn request() {
    STOP.store(true, Ordering::Relaxed);
  }

  #[cfg(unix)]
  extern "C" fn on_signal(_: libc::c_int) {
    request();
  }

  /// Makes SIGINT, SIGTERM, SIGHUP (and SIGALRM after `seconds`) set the stop flag and interrupt blocking
  /// syscalls (no SA_RESTART), so drivers notice promptly.
  #[cfg(unix)]
  pub fn install_handlers(seconds: Option<u32>) {
    // SAFETY: the handler only stores to an atomic.
    unsafe {
      let mut sa: libc::sigaction = std::mem::zeroed();
      sa.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
      libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
      libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
      libc::sigaction(libc::SIGHUP, &sa, std::ptr::null_mut());
      libc::sigaction(libc::SIGALRM, &sa, std::ptr::null_mut());
      if let Some(s) = seconds {
        libc::alarm(s);
      }
    }
  }

  /// Makes Ctrl-C set the stop flag, and does the same after `seconds`. Drivers poll
  /// [`requested`] between debug events.
  #[cfg(windows)]
  pub fn install_handlers(seconds: Option<u32>) {
    use windows::Win32::System::Console::SetConsoleCtrlHandler;
    unsafe extern "system" fn on_ctrl(event: u32) -> windows::core::BOOL {
      request();
      // For close/logoff/shutdown the process is killed as soon as this returns, which
      // would leave the watchpoints armed in Dolphin.
      if event > 1 {
        std::thread::sleep(std::time::Duration::from_secs(2));
      }
      true.into()
    }
    // SAFETY: the handler only stores to an atomic.
    unsafe {
      let _ = SetConsoleCtrlHandler(Some(on_ctrl), true);
    }
    if let Some(s) = seconds {
      std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(s.into()));
        request();
      });
    }
  }
}
