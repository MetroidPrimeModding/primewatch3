use crate::{FrameDriver, FrameInfo, Poll, stop};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
  CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED, EXCEPTION_BREAKPOINT,
  EXCEPTION_SINGLE_STEP, HANDLE,
};
use windows::Win32::System::Diagnostics::Debug::{
  CONTEXT, CONTEXT_DEBUG_REGISTERS_AMD64, CREATE_PROCESS_DEBUG_EVENT, CREATE_THREAD_DEBUG_EVENT,
  ContinueDebugEvent, DEBUG_EVENT, DebugActiveProcess, DebugActiveProcessStop,
  DebugSetProcessKillOnExit, EXCEPTION_DEBUG_EVENT, EXIT_PROCESS_DEBUG_EVENT,
  EXIT_THREAD_DEBUG_EVENT, GetThreadContext, LOAD_DLL_DEBUG_EVENT, ReadProcessMemory,
  SetThreadContext, WaitForDebugEvent,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
  CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
  TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::Memory::{
  MEM_COMMIT, MEM_MAPPED, MEMORY_BASIC_INFORMATION, VirtualQueryEx,
};
use windows::Win32::System::ProcessStatus::{PSAPI_WORKING_SET_EX_INFORMATION, QueryWorkingSetEx};
use windows::Win32::System::Threading::{
  OpenProcess, OpenThread, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ, ResumeThread, SuspendThread,
  THREAD_GET_CONTEXT, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
};

pub const MEM1_SIZE: usize = 0x1800000;
/// Dolphin maps its 32 MiB of emulated RAM into several views of one section; MEM1 is the
/// first `MEM1_SIZE` bytes of each.
const VIEW_SIZE: usize = 0x2000000;
const MAX_WATCH: usize = 4;
const ERROR_SEM_TIMEOUT: i32 = 121;
/// Long enough for several frames at any plausible rate, short enough to scan ~20 views.
const ROTATE_AFTER: Duration = Duration::from_millis(300);

fn werr(what: &str, e: windows::core::Error) -> io::Error {
  io::Error::other(format!("{what}: {e}"))
}

fn snapshot<T>(
  flags: windows::Win32::System::Diagnostics::ToolHelp::CREATE_TOOLHELP_SNAPSHOT_FLAGS,
  mut entry: T,
  first: unsafe fn(HANDLE, *mut T) -> windows::core::Result<()>,
  next: unsafe fn(HANDLE, *mut T) -> windows::core::Result<()>,
  mut visit: impl FnMut(&T),
) {
  // SAFETY: the snapshot handle is closed below; `entry` has its `dwSize` set by the caller.
  unsafe {
    let Ok(snap) = CreateToolhelp32Snapshot(flags, 0) else {
      return;
    };
    let mut ok = first(snap, &mut entry).is_ok();
    while ok {
      visit(&entry);
      ok = next(snap, &mut entry).is_ok();
    }
    let _ = CloseHandle(snap);
  }
}

pub fn find_dolphin() -> Option<i32> {
  let mut found = None;
  let entry = PROCESSENTRY32W {
    dwSize: size_of::<PROCESSENTRY32W>() as u32,
    ..Default::default()
  };
  snapshot(
    TH32CS_SNAPPROCESS,
    entry,
    Process32FirstW,
    Process32NextW,
    |e| {
      let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
      let name = String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase();
      if found.is_none() && name.starts_with("dolphin") && !name.contains("memory") {
        found = Some(e.th32ProcessID as i32);
      }
    },
  );
  found
}

fn thread_ids(pid: u32) -> Vec<u32> {
  let mut tids = Vec::new();
  let entry = THREADENTRY32 {
    dwSize: size_of::<THREADENTRY32>() as u32,
    ..Default::default()
  };
  snapshot(TH32CS_SNAPTHREAD, entry, Thread32First, Thread32Next, |e| {
    if e.th32OwnerProcessID == pid {
      tids.push(e.th32ThreadID);
    }
  });
  tids
}

fn verbose() -> bool {
  std::env::var_os("CAPTURE_VERBOSE").is_some()
}

struct Process(HANDLE);

impl Process {
  fn open(pid: u32) -> io::Result<Self> {
    // SAFETY: plain handle open; closed in Drop.
    unsafe { OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, false, pid) }
      .map(Self)
      .map_err(|e| werr("OpenProcess", e))
  }

  fn resident(&self, base: usize) -> bool {
    let mut ws = PSAPI_WORKING_SET_EX_INFORMATION {
      VirtualAddress: base as *mut c_void,
      ..Default::default()
    };
    // SAFETY: `ws` is a correctly sized buffer; `self.0` is a live process handle.
    let ok = unsafe {
      QueryWorkingSetEx(
        self.0,
        (&raw mut ws).cast(),
        size_of::<PSAPI_WORKING_SET_EX_INFORMATION>() as u32,
      )
    }
    .is_ok();
    // SAFETY: all union members are plain usize-sized integers.
    ok && (unsafe { ws.VirtualAttributes.Flags } & 1) != 0
  }

  /// Base addresses of every view of the emulated RAM, those with resident pages first (the
  /// others may be views the emulator never touches).
  fn views(&self) -> Vec<usize> {
    let (mut resident, mut cold) = (Vec::new(), Vec::new());
    let mut addr = 0usize;
    loop {
      let mut info = MEMORY_BASIC_INFORMATION::default();
      // SAFETY: `info` is a correctly sized output buffer; `addr` is never dereferenced.
      let n = unsafe {
        VirtualQueryEx(
          self.0,
          Some(addr as *const c_void),
          &mut info,
          size_of::<MEMORY_BASIC_INFORMATION>(),
        )
      };
      if n != size_of::<MEMORY_BASIC_INFORMATION>() || info.RegionSize == 0 {
        break;
      }
      let base = info.BaseAddress as usize;
      if info.Type == MEM_MAPPED && info.RegionSize >= 0x100_0000 && verbose() {
        eprintln!(
          "mapped region {base:#x} size {:#x} state {:#x} protect {:#x}",
          info.RegionSize, info.State.0, info.Protect.0
        );
      }
      // Adjacent views of the same section can be reported as one region, and the logical
      // view of just MEM1 is 24 MiB rather than 32.
      let views_here = if info.RegionSize == MEM1_SIZE {
        1
      } else if info.RegionSize.is_multiple_of(VIEW_SIZE)
        && info.RegionSize <= MAX_WATCH * VIEW_SIZE
      {
        info.RegionSize / VIEW_SIZE
      } else {
        0
      };
      if info.Type == MEM_MAPPED && info.State == MEM_COMMIT {
        for k in 0..views_here {
          let view = base + k * VIEW_SIZE;
          if self.resident(view) {
            resident.push(view);
          } else {
            cold.push(view);
          }
        }
      }
      match base.checked_add(info.RegionSize) {
        Some(next) => addr = next,
        None => break,
      }
    }
    resident.extend(cold);
    resident
  }

  fn read(&self, addr: usize, buf: &mut [u8]) -> io::Result<()> {
    // SAFETY: `buf` is valid for `buf.len()` bytes of writes.
    unsafe {
      ReadProcessMemory(
        self.0,
        addr as *const c_void,
        buf.as_mut_ptr().cast(),
        buf.len(),
        None,
      )
    }
    .map_err(|e| werr("ReadProcessMemory", e))
  }
}

impl Drop for Process {
  fn drop(&mut self) {
    // SAFETY: handle came from OpenProcess.
    unsafe {
      let _ = CloseHandle(self.0);
    }
  }
}

/// Guest-word watch on every view of the arena, armed on every thread of the process.
///
/// Dolphin builds that can't be modified cannot be asked for a frame boundary, but they all
/// write the game's own frame counter through some view of the arena. A debug event freezes
/// the whole process (not just the CPU thread, unlike the Linux backend) while the image is
/// copied.
///
/// The debug API is bound to the thread that attached: create the driver and call
/// [`FrameDriver::next_frame`] from the same thread. Dropping it clears the registers and
/// detaches without killing Dolphin.
pub struct WatchpointDriver {
  pid: u32,
  process: Process,
  mem_base: usize,
  counter_off: usize,
  /// Every view aliasing the arena; the debug registers cover [`MAX_WATCH`] of them at a time.
  views: Vec<usize>,
  /// Where in `views` the watched window starts.
  window: usize,
  /// Host addresses currently watched.
  targets: Vec<usize>,
  /// True once a watchpoint has fired, which pins the window.
  locked: bool,
  last_rotate: Instant,
  version: Option<&'static crate::versions::Version>,
  threads: HashMap<u32, HANDLE>,
  exited: bool,
}

enum Event {
  Frame,
  Breakpoint,
  Exit,
  Other,
}

fn close_file(h: HANDLE) {
  if !h.is_invalid() && !h.0.is_null() {
    // SAFETY: the debug event handed us ownership of this file handle.
    unsafe {
      let _ = CloseHandle(h);
    }
  }
}

/// Fraction of equal bytes above which two reads of live memory are taken to be one backing.
fn similar(a: &[u8], b: &[u8]) -> bool {
  let same = a.iter().zip(b).filter(|(x, y)| x == y).count();
  same * 10 >= a.len() * 9
}

struct Arena {
  /// The view that gets read for the image.
  reference: usize,
  /// Every view that aliases `reference` (including it), resident ones first.
  aliases: Vec<usize>,
  version: Option<&'static crate::versions::Version>,
  counter_off: usize,
}

impl Arena {
  /// With `counter: None` the counter comes from the detected Prime 1 revision.
  ///
  /// Dolphin also maps a zeroed 32 MiB fake-VMEM view that looks like RAM by size alone, so
  /// views are accepted only if the header and counter pages match a view that holds a
  /// recognisable game (or, failing that, the first view).
  fn locate(process: &Process, counter: Option<u32>) -> io::Result<Self> {
    let views = process.views();
    if views.is_empty() {
      return Err(io::Error::other(
        "no mapped 32 MiB arena view found (is a game running?)",
      ));
    }
    let mut mem = vec![0u8; MEM1_SIZE];
    let mut found = None;
    for &v in &views {
      if process.read(v, &mut mem).is_ok()
        && let Some(ver) = crate::versions::detect(&mem)
      {
        found = Some((v, ver));
        break;
      }
    }
    let version = found.map(|(_, ver)| ver);
    let reference = found.map_or(views[0], |(v, _)| v);
    let counter = match counter {
      Some(c) => c,
      None => version
        .map(|v| v.frame_counter)
        .ok_or_else(|| io::Error::other("Prime 1 revision not detected (is the game loaded?)"))?,
    };
    let counter_off = (counter & 0x7FFF_FFFF) as usize;
    if counter_off + 4 > MEM1_SIZE || !counter_off.is_multiple_of(4) {
      return Err(io::Error::other(
        "counter address must be 4-aligned and inside MEM1",
      ));
    }
    let page = counter_off & !0xFFF;
    let sample = |v: usize| -> io::Result<[Vec<u8>; 2]> {
      let mut head = vec![0u8; 4096];
      let mut at_counter = vec![0u8; 4096];
      process.read(v, &mut head)?;
      process.read(v + page, &mut at_counter)?;
      Ok([head, at_counter])
    };
    let r = sample(reference)?;
    if verbose() {
      eprintln!("candidate views {views:x?}, reference {reference:#x}");
    }
    let aliases = views
      .into_iter()
      .filter(|&v| {
        v == reference || sample(v).is_ok_and(|s| similar(&r[0], &s[0]) && similar(&r[1], &s[1]))
      })
      .collect();
    Ok(Self {
      reference,
      aliases,
      version,
      counter_off,
    })
  }
}

impl WatchpointDriver {
  /// `counter_addr` is a guest effective address (`0x80......`) of a 32-bit word written once
  /// per frame. Uses the first Dolphin process found when `pid` is `None`.
  pub fn attach(pid: Option<i32>, counter_addr: u32) -> io::Result<Self> {
    Self::attach_to(pid, Some(counter_addr))
  }

  fn attach_to(pid: Option<i32>, counter_addr: Option<u32>) -> io::Result<Self> {
    let pid = pid
      .or_else(find_dolphin)
      .ok_or_else(|| io::Error::other("no Dolphin process found"))? as u32;
    let process = Process::open(pid)?;
    let arena = Arena::locate(&process, counter_addr)?;
    // SAFETY: plain debug API calls from the thread that will keep using them.
    unsafe {
      DebugActiveProcess(pid).map_err(|e| werr("DebugActiveProcess", e))?;
      let _ = DebugSetProcessKillOnExit(false);
    }
    let mut d = Self {
      pid,
      process,
      mem_base: arena.reference,
      counter_off: arena.counter_off,
      targets: Vec::new(),
      views: arena.aliases,
      window: 0,
      locked: false,
      last_rotate: Instant::now(),
      version: arena.version,
      threads: HashMap::new(),
      exited: false,
    };
    d.select_window(0);

    // The attach floods in create/load events and ends with an injected breakpoint. Handle
    // them now so Dolphin isn't left frozen while the caller sets up its buffers.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
      let mut ev = DEBUG_EVENT::default();
      // SAFETY: valid out pointer.
      if let Err(e) = unsafe { WaitForDebugEvent(&mut ev, 100) } {
        if e.code().0 & 0xFFFF == ERROR_SEM_TIMEOUT {
          continue;
        }
        return Err(werr("WaitForDebugEvent", e));
      }
      match d.handle(&ev, None)? {
        Event::Breakpoint | Event::Exit => break,
        _ => {}
      }
    }
    Ok(d)
  }

  /// Retries [`Self::attach`] until it succeeds or `timeout` passes, for attaching to a
  /// Dolphin that is still booting.
  ///
  /// With `counter_addr: None` the game revision is detected from memory and its
  /// `CGraphics::mFrameCounter` is used (see [`crate::versions`]).
  pub fn attach_retry(
    pid: Option<i32>,
    counter_addr: Option<u32>,
    timeout: Duration,
  ) -> io::Result<Self> {
    let start = Instant::now();
    loop {
      match Self::attach_to(pid, counter_addr) {
        Ok(d) => {
          if counter_addr.is_none()
            && let Some(v) = d.version
          {
            eprintln!(
              "detected {}, frame counter at {:#010x}",
              v.id, v.frame_counter
            );
          }
          return Ok(d);
        }
        Err(e) if start.elapsed() > timeout || stop::requested() => return Err(e),
        Err(_) => std::thread::sleep(Duration::from_millis(2)),
      }
    }
  }

  fn select_window(&mut self, start: usize) {
    let n = self.views.len();
    self.window = start % n;
    self.targets = (0..MAX_WATCH.min(n))
      .map(|i| self.views[(self.window + i) % n] + self.counter_off)
      .collect();
    if verbose() {
      eprintln!("watching views {:x?}", self.targets);
    }
  }

  /// Dolphin writes a guest word through just one of its many views of the arena, and which
  /// one isn't visible from outside. With more views than debug registers, move the window
  /// along until something fires.
  fn rotate_window(&mut self) {
    self.last_rotate = Instant::now();
    self.select_window(self.window + MAX_WATCH);
    for &h in self.threads.values() {
      // SAFETY: `h` is a live thread handle; no debug event is pending on it.
      unsafe {
        SuspendThread(h);
        let _ = self.set_debug_registers(h, true);
        ResumeThread(h);
      }
    }
  }

  /// Host addresses the watchpoints sit on.
  pub fn watched(&self) -> &[usize] {
    &self.targets
  }

  /// The Prime 1 revision detected from memory at attach time, if recognised.
  pub fn version(&self) -> Option<&'static crate::versions::Version> {
    self.version
  }

  fn dr7(&self) -> u64 {
    let mut dr7 = 0u64;
    for i in 0..self.targets.len() {
      // local enable, break on write, 4 bytes
      dr7 |= (1 << (i * 2)) | (0b01 << (16 + i * 4)) | (0b11 << (18 + i * 4));
    }
    dr7
  }

  fn set_debug_registers(&self, thread: HANDLE, enable: bool) -> windows::core::Result<()> {
    let mut ctx = CONTEXT {
      ContextFlags: CONTEXT_DEBUG_REGISTERS_AMD64,
      ..Default::default()
    };
    // SAFETY: `ctx` is a valid, aligned CONTEXT; the thread is suspended or stopped in a
    // debug event.
    unsafe {
      GetThreadContext(thread, &mut ctx)?;
      let t = |i: usize| {
        if enable {
          self.targets.get(i).copied().unwrap_or(0) as u64
        } else {
          0
        }
      };
      ctx.Dr0 = t(0);
      ctx.Dr1 = t(1);
      ctx.Dr2 = t(2);
      ctx.Dr3 = t(3);
      ctx.Dr6 = 0;
      ctx.Dr7 = if enable { self.dr7() } else { 0 };
      SetThreadContext(thread, &ctx)
    }
  }

  fn arm(&mut self, tid: u32) {
    if self.threads.contains_key(&tid) {
      return;
    }
    // SAFETY: plain handle open; closed on thread exit or in `disarm`.
    let Ok(h) = (unsafe {
      OpenThread(
        THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_SUSPEND_RESUME,
        false,
        tid,
      )
    }) else {
      return;
    };
    let armed = self.set_debug_registers(h, true);
    if verbose() {
      eprintln!("arm thread {tid}: {armed:?}");
    }
    if armed.is_ok() {
      self.threads.insert(tid, h);
    } else {
      // SAFETY: handle came from OpenThread.
      unsafe {
        let _ = CloseHandle(h);
      }
    }
  }

  /// True if this single-step exception is one of our watchpoints. Clears the status so the
  /// next hit is distinguishable.
  fn watch_hit(&self, tid: u32) -> bool {
    let Some(&h) = self.threads.get(&tid) else {
      return false;
    };
    let mut ctx = CONTEXT {
      ContextFlags: CONTEXT_DEBUG_REGISTERS_AMD64,
      ..Default::default()
    };
    // SAFETY: the thread is stopped in a debug event.
    unsafe {
      if GetThreadContext(h, &mut ctx).is_err() || ctx.Dr6 & 0xF == 0 {
        return false;
      }
      ctx.Dr6 = 0;
      let _ = SetThreadContext(h, &ctx);
    }
    true
  }

  /// Handles one debug event and resumes the debuggee. A watchpoint hit copies memory first
  /// when `buf` is given (hits during attach are ignored).
  fn handle(&mut self, ev: &DEBUG_EVENT, buf: Option<&mut [u8]>) -> io::Result<Event> {
    let (pid, tid, code) = (ev.dwProcessId, ev.dwThreadId, ev.dwDebugEventCode);
    let mut status = DBG_CONTINUE;
    let mut out = Event::Other;
    let mut copied = Ok(());
    // SAFETY (union reads below): each member is read only for the event code that fills it.
    if code == CREATE_PROCESS_DEBUG_EVENT {
      close_file(unsafe { ev.u.CreateProcessInfo.hFile });
      for t in thread_ids(pid) {
        self.arm(t);
      }
    } else if code == CREATE_THREAD_DEBUG_EVENT {
      self.arm(tid);
    } else if code == EXIT_THREAD_DEBUG_EVENT {
      if let Some(h) = self.threads.remove(&tid) {
        // SAFETY: handle came from OpenThread.
        unsafe {
          let _ = CloseHandle(h);
        }
      }
    } else if code == EXIT_PROCESS_DEBUG_EVENT {
      out = Event::Exit;
    } else if code == LOAD_DLL_DEBUG_EVENT {
      close_file(unsafe { ev.u.LoadDll.hFile });
    } else if code == EXCEPTION_DEBUG_EVENT {
      let ex = unsafe { &ev.u.Exception };
      let c = ex.ExceptionRecord.ExceptionCode;
      if c == EXCEPTION_BREAKPOINT && ex.dwFirstChance != 0 {
        out = Event::Breakpoint;
      } else if c == EXCEPTION_SINGLE_STEP && self.watch_hit(tid) {
        if let Some(buf) = buf {
          copied = self.process.read(self.mem_base, buf);
          out = Event::Frame;
        }
      } else {
        // Dolphin's own exceptions (fastmem faults, thread names) must reach it untouched.
        if verbose() {
          eprintln!(
            "exception {:#x} first={} tid {tid} at {:?} armed={}",
            c.0,
            ex.dwFirstChance,
            ex.ExceptionRecord.ExceptionAddress,
            self.threads.contains_key(&tid)
          );
        }
        status = DBG_EXCEPTION_NOT_HANDLED;
      }
    }
    // SAFETY: continues the event just received.
    unsafe { ContinueDebugEvent(pid, tid, status) }.map_err(|e| werr("ContinueDebugEvent", e))?;
    copied?;
    Ok(out)
  }

  fn disarm(&mut self) {
    if self.exited {
      return;
    }
    self.exited = true;
    for (_, h) in std::mem::take(&mut self.threads) {
      // SAFETY: `h` is a live thread handle from OpenThread.
      unsafe {
        SuspendThread(h);
        let _ = self.set_debug_registers(h, false);
        ResumeThread(h);
        let _ = CloseHandle(h);
      }
    }
    // A hit that was already queued must be answered or Dolphin stays frozen.
    loop {
      let mut ev = DEBUG_EVENT::default();
      // SAFETY: valid out pointer.
      if unsafe { WaitForDebugEvent(&mut ev, 0) }.is_err() {
        break;
      }
      let exit = ev.dwDebugEventCode == EXIT_PROCESS_DEBUG_EVENT;
      let status = if ev.dwDebugEventCode == EXCEPTION_DEBUG_EVENT
        && unsafe { ev.u.Exception.ExceptionRecord.ExceptionCode } != EXCEPTION_SINGLE_STEP
      {
        DBG_EXCEPTION_NOT_HANDLED
      } else {
        DBG_CONTINUE
      };
      // SAFETY: continues the event just received.
      unsafe {
        let _ = ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, status);
      }
      if exit {
        return;
      }
    }
    // SAFETY: we attached to this pid.
    unsafe {
      let _ = DebugActiveProcessStop(self.pid);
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
    loop {
      match self.poll_frame(buf, Duration::from_millis(100))? {
        Poll::Frame(info) => return Ok(Some(info)),
        Poll::Ended => return Ok(None),
        Poll::TimedOut => {}
      }
    }
  }

  fn poll_frame(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<Poll> {
    assert_eq!(buf.len(), MEM1_SIZE);
    let deadline = Instant::now() + timeout;
    loop {
      if self.exited || stop::requested() {
        return Ok(Poll::Ended);
      }
      let now = Instant::now();
      let wait_ms = deadline.saturating_duration_since(now).as_millis().min(100) as u32;
      let mut ev = DEBUG_EVENT::default();
      // SAFETY: valid out pointer.
      if let Err(e) = unsafe { WaitForDebugEvent(&mut ev, wait_ms) } {
        if e.code().0 & 0xFFFF != ERROR_SEM_TIMEOUT {
          return Err(werr("WaitForDebugEvent", e));
        }
        if !self.locked
          && self.views.len() > MAX_WATCH
          && self.last_rotate.elapsed() >= ROTATE_AFTER
        {
          self.rotate_window();
        }
      } else {
        match self.handle(&ev, Some(buf))? {
          Event::Frame => {
            if !self.locked && verbose() {
              eprintln!("locked on views {:x?}", self.targets);
            }
            self.locked = true;
            let c = &buf[self.counter_off..self.counter_off + 4];
            let frame_no = u32::from_be_bytes(c.try_into().unwrap()) as u64;
            return Ok(Poll::Frame(FrameInfo { frame_no, flags: 0 }));
          }
          Event::Exit => {
            self.exited = true;
            return Ok(Poll::Ended);
          }
          _ => {}
        }
      }
      if Instant::now() >= deadline {
        return Ok(Poll::TimedOut);
      }
    }
  }
}

pub fn discover_counters(pid: i32, secs: f64) -> io::Result<Vec<(u32, u32)>> {
  let process = Process::open(pid as u32)?;
  let base = *process
    .views()
    .first()
    .ok_or_else(|| io::Error::other("no mapped 32 MiB arena view found"))?;
  crate::find_counters(MEM1_SIZE, secs, |dst| process.read(base, dst))
}
