use crate::{FrameDriver, FrameInfo, stop};
use std::ffi::CString;
use std::time::Instant;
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

/// Read-only mapping of Dolphin's shm arena. Requires the build that leaves
/// `/dev/shm/dolphin-emu.<pid>` linked (see `dolphin_shm_kludge.patch`).
struct Shm {
  base: *const u8,
}

impl Shm {
  fn open(pid: i32) -> io::Result<Self> {
    let name = CString::new(format!("/dolphin-emu.{pid}")).unwrap();
    // SAFETY: valid NUL-terminated name.
    let fd = unsafe { libc::shm_open(name.as_ptr(), libc::O_RDONLY, 0) };
    if fd < 0 {
      return Err(err(
        "shm_open (is emulation running on the kludge-patched Dolphin?)",
      ));
    }
    // SAFETY: fd is a valid shm descriptor; kernel picks the address.
    let m = unsafe {
      libc::mmap(
        ptr::null_mut(),
        SHM_SIZE,
        libc::PROT_READ,
        libc::MAP_SHARED,
        fd,
        0,
      )
    };
    // SAFETY: fd is ours and no longer needed once mapped.
    unsafe { libc::close(fd) };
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

/// Guest offsets (add `0x80000000`) of words that only step by +1..=3 and do so about
/// `20 * secs` times or more, sorted by increment count. Samples while the game runs.
pub fn discover_counters(pid: i32, secs: f64) -> io::Result<Vec<(u32, u32)>> {
  let shm = Shm::open(pid)?;
  let words = MEM1_SIZE / 4;
  let mut prev = vec![0u32; words];
  let mut cur = vec![0u32; words];
  let mut incs = vec![0u16; words];
  let mut bad = vec![false; words];
  let load = |dst: &mut [u32]| {
    // SAFETY: both ranges are MEM1_SIZE bytes and u32-aligned on our side.
    unsafe { ptr::copy_nonoverlapping(shm.base, dst.as_mut_ptr() as *mut u8, MEM1_SIZE) }
  };
  load(&mut prev);
  let start = Instant::now();
  while start.elapsed().as_secs_f64() < secs {
    load(&mut cur);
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
    mem::swap(&mut prev, &mut cur);
  }
  let mut out: Vec<_> = (0..words)
    .filter(|&i| !bad[i] && incs[i] >= (secs * 20.0) as u16)
    .map(|i| (0x8000_0000 + i as u32 * 4, incs[i] as u32))
    .collect();
  out.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
  Ok(out)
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
  pending_sig: i32,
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
      pending_sig: 0,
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
    pt(libc::PTRACE_POKEUSER, self.tid, dr_off(6), 0);
    pt(libc::PTRACE_DETACH, self.tid, 0, self.pending_sig as usize);
    self.tid = -1;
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
      self.stopped = true;
      if libc::WIFEXITED(status) || libc::WIFSIGNALED(status) {
        self.tid = -1;
        return Ok(None);
      }
      let sig = libc::WSTOPSIG(status);
      if status >> 16 == PTRACE_EVENT_STOP {
        self.resume(0);
      } else if sig == libc::SIGTRAP {
        let dr6 = pt(libc::PTRACE_PEEKUSER, self.tid, dr_off(6), 0) as u64;
        if dr6 & 0xF == 0 {
          self.resume(sig);
          continue;
        }
        pt(libc::PTRACE_POKEUSER, self.tid, dr_off(6), 0);
        buf.copy_from_slice(self.shm.mem1());
        self.resume(0);
        let c = &buf[self.counter_off..self.counter_off + 4];
        let frame_no = u32::from_be_bytes(c.try_into().unwrap()) as u64;
        return Ok(Some(FrameInfo { frame_no, flags: 0 }));
      } else {
        // Dolphin's own signals (fastmem SIGSEGV backpatching, ...) must reach it untouched.
        self.resume(sig);
      }
    }
  }
}
