//! Stand-in for a Windows Dolphin, for exercising `dolphin_capture::win` (under Wine or on
//! real Windows) without a game: a 32 MiB section mapped as several views, a "CPU" thread
//! that bumps a big-endian frame counter through the last view, and a noise thread.
//!
//! Each frame the CPU thread stores `frame * 0x9E3779B1` at slot `frame % 1024` of the data
//! page (`DATA_OFF`) *before* bumping the counter, so a snapshot taken at the counter write
//! always holds that frame's slot. The noise thread scribbles unsynchronised and is not
//! checkable.

#[cfg(not(windows))]
fn main() {
  eprintln!("fake-dolphin is Windows-only");
  std::process::exit(1);
}

#[cfg(windows)]
fn main() {
  fake::run();
}

#[cfg(windows)]
mod fake {
  use std::time::{Duration, Instant};
  use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
  use windows::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH,
    EXCEPTION_POINTERS, RaiseException,
  };
  use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MapViewOfFile, PAGE_READWRITE,
  };
  use windows::core::PCWSTR;

  const VIEW_SIZE: usize = 0x2000000;
  const COUNTER_OFF: usize = 0x5A93C0;
  const DATA_OFF: usize = 0x100000;
  const NOISE_OFF: usize = 0x300000;
  const THREAD_NAME_EXCEPTION: u32 = 0x406D1388;
  const MUL: u32 = 0x9E37_79B1;

  struct Args {
    fps: u32,
    views: usize,
    boot_ms: u64,
    late_writer_ms: u64,
    frames: u64,
    exception_every: u64,
  }

  fn args() -> Args {
    let mut a = Args {
      fps: 60,
      views: 3,
      boot_ms: 0,
      late_writer_ms: 0,
      frames: 0,
      exception_every: 0,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
      let v: u64 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
      match k.as_str() {
        "--fps" => a.fps = v as u32,
        "--views" => a.views = v as usize,
        "--boot-ms" => a.boot_ms = v,
        "--late-writer-ms" => a.late_writer_ms = v,
        "--frames" => a.frames = v,
        "--exception-every" => a.exception_every = v,
        other => panic!("unknown argument {other}"),
      }
    }
    a
  }

  unsafe extern "system" fn swallow_thread_name(p: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the OS hands us a valid record.
    let code = unsafe { (*(*p).ExceptionRecord).ExceptionCode.0 } as u32;
    if code == THREAD_NAME_EXCEPTION {
      EXCEPTION_CONTINUE_EXECUTION
    } else {
      EXCEPTION_CONTINUE_SEARCH
    }
  }

  #[derive(Clone, Copy)]
  struct View(*mut u8);
  // SAFETY: the view outlives the process's threads and is only accessed with volatile ops.
  unsafe impl Send for View {}

  impl View {
    fn store(self, off: usize, v: u32) {
      // SAFETY: callers keep `off` inside the 32 MiB view and 4-aligned.
      unsafe { std::ptr::write_volatile(self.0.add(off) as *mut u32, v.to_be()) }
    }
  }

  pub fn run() {
    let a = args();
    std::thread::sleep(Duration::from_millis(a.boot_ms));
    // SAFETY: plain section creation and mapping; handles live for the whole process.
    let views: Vec<View> = unsafe {
      let section = CreateFileMappingW(
        INVALID_HANDLE_VALUE,
        None,
        PAGE_READWRITE,
        0,
        VIEW_SIZE as u32,
        PCWSTR::null(),
      )
      .expect("CreateFileMappingW");
      (0..a.views)
        .map(|_| {
          let v = MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, 0);
          assert!(!v.Value.is_null(), "MapViewOfFile");
          View(v.Value as *mut u8)
        })
        .collect()
    };
    let write_view = *views.last().unwrap();
    for (i, b) in b"GM8E01\0\0".iter().enumerate() {
      // SAFETY: inside the view.
      unsafe { std::ptr::write_volatile(views[0].0.add(i), *b) };
    }
    // SAFETY: handler is a plain function that only inspects the record.
    unsafe {
      AddVectoredExceptionHandler(1, Some(swallow_thread_name));
    }

    let noise = write_view;
    std::thread::spawn(move || {
      let mut x = 1u32;
      loop {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        noise.store(NOISE_OFF + (x as usize >> 20 & 0x3FF) * 4, x);
        std::thread::sleep(Duration::from_micros(500));
      }
    });

    let cpu = std::thread::spawn(move || {
      std::thread::sleep(Duration::from_millis(a.late_writer_ms));
      let period = if a.fps == 0 {
        Duration::ZERO
      } else {
        Duration::from_secs_f64(1.0 / a.fps as f64)
      };
      let start = Instant::now();
      let mut frame = 1000u32;
      let mut n = 0u64;
      loop {
        write_view.store(
          DATA_OFF + (frame as usize % 1024) * 4,
          frame.wrapping_mul(MUL),
        );
        write_view.store(COUNTER_OFF, frame);
        frame += 1;
        n += 1;
        if a.exception_every != 0 && n.is_multiple_of(a.exception_every) {
          // SAFETY: the vectored handler resumes execution for this code.
          unsafe { RaiseException(THREAD_NAME_EXCEPTION, 0, Some(&[0x1000, 0, 0, 0])) };
        }
        if a.frames != 0 && n >= a.frames {
          return;
        }
        let due = start + period * n as u32;
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
          std::thread::sleep(wait);
        }
      }
    });
    cpu.join().unwrap();
  }
}
