//! Frame-synchronous memory capture from a running Dolphin.
//!
//! A [`FrameDriver`] hands back one full memory image per emulated frame. The Linux backend
//! ([`linux::WatchpointDriver`]) works on stock Dolphin (apart from exposing the shm arena)
//! by putting a hardware write watchpoint on a guest word the game updates once per frame.

use std::io;

#[cfg(target_os = "linux")]
pub mod linux;
pub mod versions;

pub struct FrameInfo {
  pub frame_no: u64,
  pub flags: u8,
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

  /// Makes SIGINT (and SIGALRM after `seconds`) set the stop flag and interrupt blocking
  /// syscalls (no SA_RESTART), so drivers notice promptly.
  #[cfg(unix)]
  pub fn install_handlers(seconds: Option<u32>) {
    // SAFETY: the handler only stores to an atomic.
    unsafe {
      let mut sa: libc::sigaction = std::mem::zeroed();
      sa.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
      libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
      libc::sigaction(libc::SIGALRM, &sa, std::ptr::null_mut());
      if let Some(s) = seconds {
        libc::alarm(s);
      }
    }
  }
}
