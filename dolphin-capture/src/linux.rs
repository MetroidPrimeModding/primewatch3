use crate::{FrameDriver, FrameInfo, Poll, stop};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};
use std::{fs, io, mem, ptr};

pub const MEM1_SIZE: usize = 0x1800000;
const SHM_SIZE: usize = 0x2040000;
const PTRACE_EVENT_STOP: i32 = 128;

fn err(what: &str) -> io::Error {
  io::Error::other(format!("{what}: {}", io::Error::last_os_error()))
}

pub fn find_dolphin() -> Option<i32> {
  for e in fs::read_dir("/proc").ok()?.flatten() {
    let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else {
      continue;
    };
    let Ok(exe) = fs::read_link(e.path().join("exe")) else {
      continue;
    };
    let name = exe.file_name()?.to_string_lossy().to_lowercase();
    if name.starts_with("dolphin-emu") && !name.contains("memory") {
      return Some(pid);
    }
  }
  None
}

/// Opens Dolphin's emulated RAM read-only. Dolphin unlinks `/dev/shm/dolphin-emu.<pid>` as
/// soon as it has created it, so this goes through the descriptor Dolphin keeps open.
pub fn open_arena(pid: i32) -> io::Result<fs::File> {
  let name = format!("/dev/shm/dolphin-emu.{pid}");
  if let Ok(file) = fs::File::open(&name) {
    return Ok(file);
  }
  let unlinked = format!("{name} (deleted)");
  for entry in fs::read_dir(format!("/proc/{pid}/fd"))?.flatten() {
    if fs::read_link(entry.path()).is_ok_and(|target| target.as_os_str() == unlinked.as_str()) {
      return fs::File::open(entry.path());
    }
  }
  Err(io::Error::other(
    "Dolphin has no emulated RAM open (is a game running?)",
  ))
}

/// Read-only mapping of Dolphin's shm arena.
struct Shm {
  base: *const u8,
}

impl Shm {
  fn open(pid: i32) -> io::Result<Self> {
    let file = open_arena(pid)?;
    // SAFETY: fd is a valid shm descriptor; kernel picks the address.
    let m = unsafe {
      libc::mmap(
        ptr::null_mut(),
        SHM_SIZE,
        libc::PROT_READ,
        libc::MAP_SHARED,
        file.as_raw_fd(),
        0,
      )
    };
    if m == libc::MAP_FAILED {
      return Err(err("mmap shm"));
    }
    Ok(Self {
      base: m as *const u8,
    })
  }

  fn mem1(&self) -> &[u8] {
    // SAFETY: the mapping is SHM_SIZE >= MEM1_SIZE bytes and outlives self. Dolphin mutates
    // it concurrently; callers only read while the CPU thread is stopped.
    unsafe { std::slice::from_raw_parts(self.base, MEM1_SIZE) }
  }
}

impl Drop for Shm {
  fn drop(&mut self) {
    // SAFETY: unmapping the region mapped in `open`.
    unsafe { libc::munmap(self.base as *mut _, SHM_SIZE) };
  }
}

pub fn discover_counters(pid: i32, secs: f64) -> io::Result<Vec<(u32, u32)>> {
  let shm = Shm::open(pid)?;
  crate::find_counters(MEM1_SIZE, secs, |dst| {
    dst.copy_from_slice(shm.mem1());
    Ok(())
  })
}

fn dr_off(i: usize) -> usize {
  mem::offset_of!(libc::user, u_debugreg) + i * 8
}

fn pt(req: libc::c_uint, tid: i32, addr: usize, data: usize) -> libc::c_long {
  // SAFETY: plain ptrace request; arguments are integers the kernel treats as values.
  unsafe { libc::ptrace(req as _, tid, addr, data) }
}

/// Retries EINTR unless a stop was requested, in which case the Interrupted error escapes.
fn wait(tid: i32, honor_stop: bool) -> io::Result<i32> {
  let mut status = 0;
  loop {
    // SAFETY: valid out pointer.
    let r = unsafe { libc::waitpid(tid, &mut status, libc::__WALL) };
    if r == tid {
      return Ok(status);
    }
    let e = io::Error::last_os_error();
    if e.kind() != io::ErrorKind::Interrupted || (honor_stop && stop::requested()) {
      return Err(e);
    }
  }
}

/// `Ok(None)` once `deadline` passes. `waitpid` has no timeout, so this polls; `idle_since`
/// backs the interval off while nothing is happening, since every pending stop holds the CPU
/// thread until it is collected.
fn wait_until(tid: i32, deadline: Instant, idle_since: Instant) -> io::Result<Option<i32>> {
  let mut status = 0;
  loop {
    // SAFETY: valid out pointer.
    let r = unsafe { libc::waitpid(tid, &mut status, libc::__WALL | libc::WNOHANG) };
    if r == tid {
      return Ok(Some(status));
    }
    if r < 0 {
      let e = io::Error::last_os_error();
      if e.kind() != io::ErrorKind::Interrupted {
        return Err(e);
      }
    }
    if stop::requested() || Instant::now() >= deadline {
      return Ok(None);
    }
    let idle = idle_since.elapsed() > Duration::from_millis(100);
    std::thread::sleep(Duration::from_micros(if idle { 2000 } else { 100 }));
  }
}

/// Frame-synchronous capture: a hardware write watchpoint on a guest word that the game
/// updates once per frame stops Dolphin's CPU thread at a deterministic guest-instruction
/// boundary, where memory is consistent.
///
/// Dropping the driver clears the watchpoints. If the process is SIGKILLed first, Dolphin
/// takes a SIGTRAP on its next write to the word and dies.
pub struct WatchpointDriver {
  shm: Shm,
  tid: i32,
  counter_off: usize,
  version: Option<&'static crate::versions::Version>,
  stopped: bool,
  last_event: Instant,
}

impl WatchpointDriver {
  /// `counter_addr` is a guest effective address (`0x80......`) of a 32-bit word written once
  /// per frame. Uses the first Dolphin process found when `pid` is `None`.
  pub fn attach(pid: Option<i32>, counter_addr: u32) -> io::Result<Self> {
    let pid = pid
      .or_else(find_dolphin)
      .ok_or_else(|| io::Error::other("no dolphin-emu process found"))?;
    let shm = Shm::open(pid)?;
    let off = (counter_addr & 0x7FFF_FFFF) as usize;
    if off + 4 > MEM1_SIZE || !off.is_multiple_of(4) {
      return Err(io::Error::other(
        "counter address must be 4-aligned and inside MEM1",
      ));
    }

    // Dolphin maps the arena many times; the JIT writes through one view, interpreter and
    // slow paths may use others, so watch every view that holds the word (4 debug registers).
    let needle = format!("dolphin-emu.{pid}");
    let mut targets = Vec::new();
    for line in fs::read_to_string(format!("/proc/{pid}/maps"))?
      .lines()
      .filter(|l| l.contains(&needle))
    {
      let mut f = line.split_whitespace();
      let range = f.next().unwrap();
      let file_off = u64::from_str_radix(f.nth(1).unwrap(), 16).unwrap();
      let (a, b) = range.split_once('-').unwrap();
      let start = u64::from_str_radix(a, 16).unwrap();
      let len = u64::from_str_radix(b, 16).unwrap() - start;
      if file_off <= off as u64 && (off as u64) < file_off + len {
        targets.push(start + (off as u64 - file_off));
      }
    }
    targets.truncate(4);
    if targets.is_empty() {
      return Err(io::Error::other(
        "no host view of the arena contains that address",
      ));
    }

    let tid = fs::read_dir(format!("/proc/{pid}/task"))?
      .flatten()
      .filter_map(|e| {
        let tid: i32 = e.file_name().to_string_lossy().parse().ok()?;
        let comm = fs::read_to_string(e.path().join("comm")).ok()?;
        comm.trim().starts_with("CPU").then_some(tid)
      })
      .next()
      .ok_or_else(|| io::Error::other("Dolphin has no CPU thread (is a game running?)"))?;

    if pt(libc::PTRACE_SEIZE, tid, 0, 0) < 0 {
      return Err(err("PTRACE_SEIZE (permission? ptrace_scope?)"));
    }
    pt(libc::PTRACE_INTERRUPT, tid, 0, 0);
    wait(tid, false)?;
    let version = crate::versions::detect(shm.mem1());
    let mut d = Self {
      shm,
      tid,
      counter_off: off,
      version,
      stopped: true,
      last_event: Instant::now(),
    };

    let mut dr7 = 0u64;
    for (i, &t) in targets.iter().enumerate() {
      if pt(libc::PTRACE_POKEUSER, tid, dr_off(i), t as usize) < 0 {
        return Err(err("set debug register address"));
      }
      // local enable, break on write, 4 bytes
      dr7 |= (1 << (i * 2)) | (0b01 << (16 + i * 4)) | (0b11 << (18 + i * 4));
    }
    if pt(libc::PTRACE_POKEUSER, tid, dr_off(7), dr7 as usize) < 0 {
      return Err(err("set DR7"));
    }
    d.resume(0);
    Ok(d)
  }

  /// Retries [`Self::attach`] until it succeeds or `timeout` passes, for attaching to a
  /// Dolphin that is still booting (no arena, game or CPU thread yet).
  ///
  /// With `counter_addr: None` the game revision is detected from memory and its
  /// `CGraphics::mFrameCounter` is used (see [`crate::versions`]).
  pub fn attach_retry(
    pid: Option<i32>,
    counter_addr: Option<u32>,
    timeout: std::time::Duration,
  ) -> io::Result<Self> {
    let start = Instant::now();
    let mut announced = false;
    loop {
      let attempt = counter_addr.map_or_else(
        || {
          let pid = pid
            .or_else(find_dolphin)
            .ok_or_else(|| io::Error::other("no dolphin-emu process found"))?;
          let v = crate::versions::detect(Shm::open(pid)?.mem1()).ok_or_else(|| {
            io::Error::other("Prime 1 revision not detected (is the game loaded?)")
          })?;
          if !announced {
            eprintln!(
              "detected {}, frame counter at {:#010x}",
              v.id, v.frame_counter
            );
            announced = true;
          }
          Self::attach(Some(pid), v.frame_counter)
        },
        |a| Self::attach(pid, a),
      );
      match attempt {
        Ok(d) => return Ok(d),
        Err(e) if start.elapsed() > timeout || stop::requested() => return Err(e),
        Err(_) => std::thread::sleep(std::time::Duration::from_millis(2)),
      }
    }
  }

  /// The Prime 1 revision detected from memory at attach time, if recognised.
  pub fn version(&self) -> Option<&'static crate::versions::Version> {
    self.version
  }

  fn resume(&mut self, sig: i32) {
    pt(libc::PTRACE_CONT, self.tid, 0, sig as usize);
    self.stopped = false;
  }

  fn disarm(&mut self) {
    if self.tid <= 0 {
      return;
    }
    if !self.stopped {
      pt(libc::PTRACE_INTERRUPT, self.tid, 0, 0);
      let _ = wait(self.tid, false);
    }
    pt(libc::PTRACE_POKEUSER, self.tid, dr_off(7), 0);
    self.drain_traps();
    pt(libc::PTRACE_POKEUSER, self.tid, dr_off(6), 0);
    pt(libc::PTRACE_DETACH, self.tid, 0, 0);
    self.tid = -1;
  }
}

impl WatchpointDriver {
  /// Handles one stop of the CPU thread; `TimedOut` means it was not a frame boundary.
  fn on_stop(&mut self, status: i32, buf: &mut [u8]) -> Poll {
    self.stopped = true;
    self.last_event = Instant::now();
    if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
      self.tid = -1;
      return Poll::Ended;
    }
    let sig = libc::WSTOPSIG(status);
    if status >> 16 == PTRACE_EVENT_STOP {
      self.resume(0);
    } else if sig == libc::SIGTRAP {
      let dr6 = pt(libc::PTRACE_PEEKUSER, self.tid, dr_off(6), 0) as u64;
      if dr6 & 0xF == 0 {
        self.resume(sig);
        return Poll::TimedOut;
      }
      pt(libc::PTRACE_POKEUSER, self.tid, dr_off(6), 0);
      buf.copy_from_slice(self.shm.mem1());
      self.resume(0);
      let c = &buf[self.counter_off..self.counter_off + 4];
      let frame_no = u32::from_be_bytes(c.try_into().unwrap()) as u64;
      return Poll::Frame(FrameInfo { frame_no, flags: 0 });
    } else {
      // Dolphin's own signals (fastmem SIGSEGV backpatching, ...) must reach it untouched.
      self.resume(sig);
    }
    Poll::TimedOut
  }
}

impl WatchpointDriver {
  /// A hit from just before the watchpoint was cleared can still be queued, and delivered
  /// to an untraced Dolphin it is fatal. `PTRACE_INTERRUPT` overtakes queued signals, so let
  /// the thread run briefly to surface it.
  fn drain_traps(&mut self) {
    let mut sig = 0;
    loop {
      pt(libc::PTRACE_CONT, self.tid, 0, sig as usize);
      std::thread::sleep(Duration::from_millis(1));
      pt(libc::PTRACE_INTERRUPT, self.tid, 0, 0);
      let Ok(status) = wait(self.tid, false) else {
        return;
      };
      if !libc::WIFSTOPPED(status) || status >> 16 == PTRACE_EVENT_STOP {
        return;
      }
      sig = libc::WSTOPSIG(status);
      if sig == libc::SIGTRAP {
        sig = 0;
      }
    }
  }
}

impl Drop for WatchpointDriver {
  fn drop(&mut self) {
    self.disarm();
  }
}

impl FrameDriver for WatchpointDriver {
  fn mem_size(&self) -> usize {
    MEM1_SIZE
  }

  fn next_frame(&mut self, buf: &mut [u8]) -> io::Result<Option<FrameInfo>> {
    assert_eq!(buf.len(), MEM1_SIZE);
    if self.tid <= 0 {
      return Ok(None);
    }
    loop {
      let status = match wait(self.tid, true) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(None),
        Err(e) => return Err(e),
      };
      match self.on_stop(status, buf) {
        Poll::Frame(info) => return Ok(Some(info)),
        Poll::Ended => return Ok(None),
        Poll::TimedOut => {}
      }
    }
  }

  fn poll_frame(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<Poll> {
    assert_eq!(buf.len(), MEM1_SIZE);
    if self.tid <= 0 {
      return Ok(Poll::Ended);
    }
    let deadline = Instant::now() + timeout;
    loop {
      let Some(status) = wait_until(self.tid, deadline, self.last_event)? else {
        return Ok(if stop::requested() {
          Poll::Ended
        } else {
          Poll::TimedOut
        });
      };
      match self.on_stop(status, buf) {
        Poll::TimedOut => {}
        other => return Ok(other),
      }
    }
  }
}
