//! MEM1 images passed from the reader helper to the app without copying: a lock-free triple
//! buffer in unnamed shared memory, which only a process handed the mapping can open.
//!
//! The writer owns one buffer, the reader another, and they trade through the third.

use std::io;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::mem::dolphin_memory::DOLPHIN_MEMORY_SIZE;

const HEADER_LEN: usize = 0x1000;
const TOTAL_LEN: usize = HEADER_LEN + 3 * DOLPHIN_MEMORY_SIZE;
const FRESH: u32 = 4;
const STARTING: u32 = 0;
const READY: u32 = 1;
const FAILED: u32 = 2;
const ERROR_LEN: usize = 256;
const PATH_LEN: usize = 2048;

// `Record::state`. The app moves it to REQUESTED and STOPPING, the helper to everything else.
const IDLE: u32 = 0;
const REQUESTED: u32 = 1;
const ACTIVE: u32 = 2;
const STOPPING: u32 = 3;
const RECORD_FAILED: u32 = 4;

/// Where the helper is with a recording, as the app sees it.
pub enum RecordState {
  Idle,
  /// From the request until the file is finished.
  Busy,
  Failed(String),
}

#[repr(C)]
struct Header {
  middle: AtomicU32,
  synced: AtomicU32,
  status: AtomicU32,
  error_len: AtomicU32,
  error: [u8; ERROR_LEN],
  record: Record,
}

#[repr(C)]
struct Record {
  frames: AtomicU64,
  state: AtomicU32,
  cuts: AtomicU32,
  path_len: AtomicU32,
  error_len: AtomicU32,
  path: [u8; PATH_LEN],
  error: [u8; ERROR_LEN],
}

const _: () = assert!(size_of::<Header>() <= HEADER_LEN);

pub struct Mapping {
  base: *mut u8,
  os: os::Handle,
}

// SAFETY: the header is only touched through atomics (and `error`, ordered by `status`), and
// each image buffer has a single owner at a time under the triple buffer protocol.
unsafe impl Send for Mapping {}
// SAFETY: as above.
unsafe impl Sync for Mapping {}

impl Mapping {
  pub fn create() -> io::Result<Arc<Self>> {
    let os = os::create(TOTAL_LEN)?;
    let map = Self::map(os)?;
    map.header().middle.store(1, Ordering::Release);
    Ok(map)
  }

  /// Opens the mapping named by another process's [`Self::share_with`].
  #[cfg(any(target_os = "linux", windows))]
  pub fn open(arg: &str) -> io::Result<Arc<Self>> {
    Self::map(os::open(arg)?)
  }

  /// Lets the child spawned by `command` inherit the mapping, returning the argument that
  /// identifies it there.
  #[cfg(any(target_os = "linux", windows))]
  pub fn share_with(&self, command: &mut std::process::Command) -> String {
    os::share_with(&self.os, command)
  }

  fn map(os: os::Handle) -> io::Result<Arc<Self>> {
    let base = os::map(&os, TOTAL_LEN)?;
    Ok(Arc::new(Self { base, os }))
  }

  fn header(&self) -> &Header {
    // SAFETY: the mapping is page aligned, larger than `Header`, and zero is a valid Header.
    unsafe { &*self.base.cast::<Header>() }
  }

  fn buffer(&self, index: u32) -> *mut [u8; DOLPHIN_MEMORY_SIZE] {
    // Indices come from shared memory, so don't trust them to be in range.
    let offset = HEADER_LEN + index.min(2) as usize * DOLPHIN_MEMORY_SIZE;
    // SAFETY: the offset plus one buffer is within the TOTAL_LEN mapping.
    unsafe { self.base.add(offset).cast() }
  }

  pub fn set_synced(&self, synced: bool) {
    self.header().synced.store(synced as u32, Ordering::Relaxed);
  }

  pub fn is_synced(&self) -> bool {
    self.header().synced.load(Ordering::Relaxed) != 0
  }

  /// Writer side: reports whether it could open the target.
  pub fn set_status(&self, result: Result<(), &io::Error>) {
    let header = self.header();
    let Err(e) = result else {
      header.status.store(READY, Ordering::Release);
      return;
    };
    let text = e.to_string();
    let len = text.len().min(ERROR_LEN);
    // SAFETY: nobody reads `error` until `status` is published below.
    unsafe {
      let error = &raw mut (*self.base.cast::<Header>()).error;
      std::ptr::copy_nonoverlapping(text.as_ptr(), error.cast(), len);
    }
    header.error_len.store(len as u32, Ordering::Relaxed);
    header.status.store(FAILED, Ordering::Release);
  }

  /// `None` until the writer has called [`Self::set_status`].
  pub fn status(&self) -> Option<io::Result<()>> {
    let header = self.header();
    match header.status.load(Ordering::Acquire) {
      STARTING => None,
      READY => Some(Ok(())),
      _ => {
        let len = (header.error_len.load(Ordering::Relaxed) as usize).min(ERROR_LEN);
        let text = String::from_utf8_lossy(&header.error[..len]).into_owned();
        Some(Err(io::Error::other(text)))
      }
    }
  }
}

/// Recording control. The app and the helper each call their own half.
impl Mapping {
  /// App side. Fails if a recording is in progress or the path can't be passed on.
  pub fn request_record(&self, path: &Path) -> io::Result<()> {
    let record = &self.header().record;
    let path = path
      .to_str()
      .filter(|p| p.len() <= PATH_LEN)
      .ok_or_else(|| io::Error::other("the path is too long or not valid UTF-8"))?;
    if !matches!(record.state.load(Ordering::Acquire), IDLE | RECORD_FAILED) {
      return Err(io::Error::other("already recording"));
    }
    // SAFETY: the helper only reads `path` once `state` says REQUESTED, set below.
    unsafe {
      let dst = &raw mut (*self.base.cast::<Header>()).record.path;
      std::ptr::copy_nonoverlapping(path.as_ptr(), dst.cast(), path.len());
    }
    record.path_len.store(path.len() as u32, Ordering::Relaxed);
    record.frames.store(0, Ordering::Relaxed);
    record.state.store(REQUESTED, Ordering::Release);
    Ok(())
  }

  /// App side.
  pub fn request_stop(&self) {
    let state = &self.header().record.state;
    // A request the helper hasn't taken is simply withdrawn. STOPPING is only ever seen by a
    // helper with a recorder to stop.
    for (from, to) in [(REQUESTED, IDLE), (ACTIVE, STOPPING)] {
      let _ = state.compare_exchange(from, to, Ordering::AcqRel, Ordering::Relaxed);
    }
  }

  /// App side: asks for every frame recorded so far to be made readable.
  pub fn request_cut(&self) {
    self.header().record.cuts.fetch_add(1, Ordering::Relaxed);
  }

  pub fn record_state(&self) -> RecordState {
    let record = &self.header().record;
    match record.state.load(Ordering::Acquire) {
      IDLE => RecordState::Idle,
      RECORD_FAILED => {
        let len = (record.error_len.load(Ordering::Relaxed) as usize).min(ERROR_LEN);
        RecordState::Failed(String::from_utf8_lossy(&record.error[..len]).into_owned())
      }
      _ => RecordState::Busy,
    }
  }

  pub fn recorded_frames(&self) -> u64 {
    self.header().record.frames.load(Ordering::Acquire)
  }

  /// Helper side: the path of a newly requested recording.
  pub fn take_record_request(&self) -> Option<PathBuf> {
    let record = &self.header().record;
    record
      .state
      .compare_exchange(REQUESTED, ACTIVE, Ordering::AcqRel, Ordering::Relaxed)
      .ok()?;
    let len = (record.path_len.load(Ordering::Relaxed) as usize).min(PATH_LEN);
    Some(PathBuf::from(
      String::from_utf8_lossy(&record.path[..len]).into_owned(),
    ))
  }

  /// Helper side.
  pub fn stop_requested(&self) -> bool {
    self.header().record.state.load(Ordering::Acquire) == STOPPING
  }

  pub fn cut_requests(&self) -> u32 {
    self.header().record.cuts.load(Ordering::Relaxed)
  }

  pub fn set_recorded_frames(&self, frames: u64) {
    self.header().record.frames.store(frames, Ordering::Release);
  }

  pub fn finish_record(&self, result: Result<(), &io::Error>) {
    let record = &self.header().record;
    let Err(e) = result else {
      record.state.store(IDLE, Ordering::Release);
      return;
    };
    let text = e.to_string();
    let len = text.len().min(ERROR_LEN);
    // SAFETY: the app reads `error` only once `state` is published below.
    unsafe {
      let error = &raw mut (*self.base.cast::<Header>()).record.error;
      std::ptr::copy_nonoverlapping(text.as_ptr(), error.cast(), len);
    }
    record.error_len.store(len as u32, Ordering::Relaxed);
    record.state.store(RECORD_FAILED, Ordering::Release);
  }
}

impl Drop for Mapping {
  fn drop(&mut self) {
    os::unmap(self.base, TOTAL_LEN);
  }
}

pub struct Writer {
  map: Arc<Mapping>,
  back: u32,
}

impl Writer {
  /// There must be only one per mapping.
  pub fn new(map: Arc<Mapping>) -> Self {
    Self { map, back: 0 }
  }

  pub fn back(&mut self) -> &mut [u8] {
    // SAFETY: the back buffer is ours until `publish`, which needs `&mut self`.
    unsafe { &mut *self.map.buffer(self.back) }
  }

  pub fn publish(&mut self) {
    let middle = &self.map.header().middle;
    self.back = middle.swap(self.back | FRESH, Ordering::AcqRel) & 3;
  }

  pub fn mapping(&self) -> &Mapping {
    &self.map
  }

  pub fn shared(&self) -> &Arc<Mapping> {
    &self.map
  }
}

pub struct Reader {
  map: Arc<Mapping>,
  front: u32,
}

impl Reader {
  /// There must be only one per mapping.
  pub fn new(map: Arc<Mapping>) -> Self {
    Self { map, front: 2 }
  }

  /// Points `image` at the newest frame, if there is one it hasn't seen. Always pass the same
  /// `image`: the buffer it pointed at before goes back to the writer.
  pub fn take(&mut self, image: &mut Image) {
    let middle = &self.map.header().middle;
    if middle.load(Ordering::Acquire) & FRESH != 0 {
      self.front = middle.swap(self.front, Ordering::AcqRel) & 3;
      *image = Image::Shared(self.map.clone(), self.front);
    }
  }

  pub fn mapping(&self) -> &Mapping {
    &self.map
  }
}

/// A MEM1 image: the app's own, or the frame it is currently reading out of a [`Mapping`].
pub enum Image {
  Owned(Box<[u8; DOLPHIN_MEMORY_SIZE]>),
  Shared(Arc<Mapping>, u32),
}

impl Image {
  pub fn blank() -> Self {
    // `vec!` allocates straight on the heap; `Box::new([0; N])` would overflow the stack.
    Self::Owned(
      vec![0u8; DOLPHIN_MEMORY_SIZE]
        .into_boxed_slice()
        .try_into()
        .expect("vec is exactly DOLPHIN_MEMORY_SIZE bytes"),
    )
  }
}

impl Deref for Image {
  type Target = [u8; DOLPHIN_MEMORY_SIZE];

  fn deref(&self) -> &Self::Target {
    match self {
      Self::Owned(data) => data,
      // SAFETY: the writer leaves this buffer alone until `Reader::take` replaces the image.
      Self::Shared(map, index) => unsafe { &*map.buffer(*index) },
    }
  }
}

impl DerefMut for Image {
  /// Writing (loading a dump over a live frame) takes a private copy first.
  fn deref_mut(&mut self) -> &mut Self::Target {
    if let Self::Shared(..) = self {
      let mut owned = Self::blank();
      if let Self::Owned(data) = &mut owned {
        data.copy_from_slice(&**self);
      }
      *self = owned;
    }
    match self {
      Self::Owned(data) => data,
      Self::Shared(..) => unreachable!("converted to owned above"),
    }
  }
}

#[cfg(unix)]
mod os {
  use std::io;
  use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

  pub type Handle = Option<OwnedFd>;

  #[cfg(target_os = "linux")]
  pub fn create(len: usize) -> io::Result<Handle> {
    // SAFETY: valid NUL-terminated name.
    let fd = unsafe { libc::memfd_create(c"primewatch-frames".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
      return Err(io::Error::last_os_error());
    }
    // SAFETY: `memfd_create` just returned this descriptor to us.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: plain call on a descriptor we own.
    if unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) } != 0 {
      return Err(io::Error::last_os_error());
    }
    Ok(Some(fd))
  }

  /// No helper process here, so the reader thread shares plain anonymous memory.
  #[cfg(not(target_os = "linux"))]
  pub fn create(_len: usize) -> io::Result<Handle> {
    Ok(None)
  }

  #[cfg(target_os = "linux")]
  pub fn open(arg: &str) -> io::Result<Handle> {
    let fd = arg.parse().map_err(io::Error::other)?;
    // SAFETY: the parent left this descriptor open for us to take over.
    Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }))
  }

  #[cfg(target_os = "linux")]
  pub fn share_with(handle: &Handle, command: &mut std::process::Command) -> String {
    use std::os::unix::process::CommandExt;
    let fd = handle.as_ref().map_or(-1, |fd| fd.as_raw_fd());
    // SAFETY: `fcntl` is async-signal-safe. Clearing CLOEXEC here affects only the child.
    unsafe {
      command.pre_exec(move || match libc::fcntl(fd, libc::F_SETFD, 0) {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
      });
    }
    fd.to_string()
  }

  pub fn map(handle: &Handle, len: usize) -> io::Result<*mut u8> {
    let (flags, fd) = match handle {
      Some(fd) => (libc::MAP_SHARED, fd.as_raw_fd()),
      None => (libc::MAP_PRIVATE | libc::MAP_ANON, -1),
    };
    // Fault everything in now rather than while Dolphin is stopped mid-copy.
    #[cfg(target_os = "linux")]
    let flags = flags | libc::MAP_POPULATE;
    // SAFETY: a fresh mapping at a kernel-chosen address.
    let m = unsafe {
      libc::mmap(
        std::ptr::null_mut(),
        len,
        libc::PROT_READ | libc::PROT_WRITE,
        flags,
        fd,
        0,
      )
    };
    if m == libc::MAP_FAILED {
      return Err(io::Error::last_os_error());
    }
    Ok(m.cast())
  }

  pub fn unmap(base: *mut u8, len: usize) {
    // SAFETY: unmapping exactly what `map` returned.
    unsafe { libc::munmap(base.cast(), len) };
  }
}

#[cfg(windows)]
mod os {
  use std::io;
  use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
  use windows::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
  use windows::Win32::Security::SECURITY_ATTRIBUTES;
  use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
    PAGE_READWRITE, UnmapViewOfFile,
  };

  pub type Handle = OwnedHandle;

  /// The handle is inheritable, which is how the helper (the only child) receives it.
  pub fn create(len: usize) -> io::Result<Handle> {
    let security = SECURITY_ATTRIBUTES {
      nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
      bInheritHandle: true.into(),
      ..Default::default()
    };
    // SAFETY: an unnamed, pagefile-backed section; `security` outlives the call.
    let handle = unsafe {
      CreateFileMappingW(
        INVALID_HANDLE_VALUE,
        Some(&security),
        PAGE_READWRITE,
        0,
        len as u32,
        None,
      )
    }
    .map_err(io::Error::other)?;
    // SAFETY: we own the handle just returned.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
  }

  pub fn open(arg: &str) -> io::Result<Handle> {
    let value: usize = arg.parse().map_err(io::Error::other)?;
    // SAFETY: the parent left this handle for us to take over.
    Ok(unsafe { OwnedHandle::from_raw_handle(value as *mut _) })
  }

  pub fn share_with(handle: &Handle, _: &mut std::process::Command) -> String {
    (handle.as_raw_handle() as usize).to_string()
  }

  pub fn map(handle: &Handle, len: usize) -> io::Result<*mut u8> {
    // SAFETY: maps a view of a section we hold a handle to.
    let view = unsafe {
      MapViewOfFile(
        HANDLE(handle.as_raw_handle()),
        FILE_MAP_ALL_ACCESS,
        0,
        0,
        len,
      )
    };
    if view.Value.is_null() {
      return Err(io::Error::last_os_error());
    }
    Ok(view.Value.cast())
  }

  pub fn unmap(base: *mut u8, _len: usize) {
    // SAFETY: unmapping exactly what `map` returned.
    unsafe {
      let _ = UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: base.cast() });
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn newest_frame_wins_and_is_not_overwritten_while_held() {
    let map = Mapping::create().unwrap();
    let (mut writer, mut reader) = (Writer::new(map.clone()), Reader::new(map));
    let mut image = Image::blank();
    for n in 1..=2 {
      writer.back()[0] = n;
      writer.publish();
    }
    reader.take(&mut image);
    assert_eq!(image[0], 2);
    for n in 3..=6 {
      writer.back()[0] = n;
      writer.publish();
      assert_eq!(image[0], 2);
    }
    reader.take(&mut image);
    assert_eq!(image[0], 6);

    image[0] = 9;
    assert!(matches!(image, Image::Owned(_)));
    assert_eq!(image[0], 9);
  }
}
