//! Rewrites an old recording, leaving out what a new one would.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};

use memstream::{Config, DeferredRecorder, Reader};

use crate::mem::recorder_thread::{clear_audio_buffers, exclusions};

pub struct Sizes {
  pub before: u64,
  pub after: u64,
}

#[derive(Default)]
struct Progress {
  done: AtomicU64,
  cancel: AtomicBool,
}

/// A re-encode running on its own thread. Dropping it cancels and waits.
pub struct Reencode {
  input: PathBuf,
  output: PathBuf,
  frames: u64,
  progress: Arc<Progress>,
  thread: Option<JoinHandle<io::Result<Option<Sizes>>>>,
}

impl Reencode {
  /// `output` is only created once the whole recording has been written, and may not be `input`.
  pub fn start(input: PathBuf, output: PathBuf) -> io::Result<Self> {
    let reader = Reader::open(File::open(&input)?)?;
    if fs::canonicalize(&output).is_ok_and(|o| fs::canonicalize(&input).is_ok_and(|i| i == o)) {
      return Err(io::Error::other(
        "choose a different file from the original",
      ));
    }
    let frames = reader.frame_count();
    let progress = Arc::new(Progress::default());
    let thread = thread::spawn({
      let (input, output, progress) = (input.clone(), output.clone(), progress.clone());
      move || run(reader, &input, &output, &progress)
    });
    Ok(Self {
      input,
      output,
      frames,
      progress,
      thread: Some(thread),
    })
  }

  pub fn input(&self) -> &Path {
    &self.input
  }

  pub fn output(&self) -> &Path {
    &self.output
  }

  pub fn fraction(&self) -> f32 {
    self.progress.done.load(Ordering::Relaxed) as f32 / self.frames.max(1) as f32
  }

  pub fn cancel(&self) {
    self.progress.cancel.store(true, Ordering::Relaxed);
  }

  /// The outcome, once, after the thread has ended. `None` inside means it was cancelled.
  pub fn poll(&mut self) -> Option<io::Result<Option<Sizes>>> {
    let thread = self.thread.take_if(|t| t.is_finished())?;
    Some(
      thread
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("the re-encode thread panicked"))),
    )
  }
}

impl Drop for Reencode {
  fn drop(&mut self) {
    self.cancel();
    if let Some(thread) = self.thread.take() {
      let _ = thread.join();
    }
  }
}

fn run(
  reader: Reader<File>,
  input: &Path,
  output: &Path,
  progress: &Progress,
) -> io::Result<Option<Sizes>> {
  let mut partial = output.as_os_str().to_owned();
  partial.push(".partial");
  let partial = PathBuf::from(partial);
  let result = write(reader, &partial, progress).and_then(|complete| {
    if !complete {
      return Ok(None);
    }
    let sizes = Sizes {
      before: fs::metadata(input)?.len(),
      after: fs::metadata(&partial)?.len(),
    };
    fs::rename(&partial, output)?;
    Ok(Some(sizes))
  });
  if !matches!(result, Ok(Some(_))) {
    let _ = fs::remove_file(&partial);
  }
  result
}

/// False if cancelled before the end.
fn write(mut reader: Reader<File>, path: &Path, progress: &Progress) -> io::Result<bool> {
  let config = Config::new(reader.config().mem_size);
  let file = BufWriter::new(File::create(path)?);
  let mut recorder = DeferredRecorder::new(file, config, exclusions);
  let mut mem = Vec::new();
  for i in 0..reader.frame_count() {
    if progress.cancel.load(Ordering::Relaxed) {
      return Ok(false);
    }
    mem.clear();
    mem.extend_from_slice(reader.seek(i)?);
    let (frame_no, flags) = reader
      .current_info()
      .ok_or_else(|| io::Error::other("frame has no header"))?;
    clear_audio_buffers(&mut mem);
    recorder.push_frame(frame_no, flags, &mem)?;
    progress.done.store(i + 1, Ordering::Relaxed);
  }
  recorder.finish()?.flush()?;
  Ok(true)
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
  use super::*;

  const SIZE: usize = 0x180_0000;
  /// Prime 1's GX FIFO, which recordings leave out.
  const FIFO: usize = 0x3F_7560;

  fn finish(job: &mut Reencode) -> Option<Sizes> {
    loop {
      if let Some(result) = job.poll() {
        return result.unwrap();
      }
      thread::yield_now();
    }
  }

  #[test]
  fn drops_excluded_memory_and_keeps_everything_else() {
    let dir = std::env::temp_dir().join(format!("pw-reencode-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let (input, output) = (dir.join("old.mstrm"), dir.join("new.mstrm"));
    let mut recorder =
      memstream::Recorder::new(File::create(&input).unwrap(), Config::new(SIZE)).expect("recorder");
    let mut mem = vec![0; SIZE];
    mem[..6].copy_from_slice(b"GM8E01");
    for i in 1..4 {
      mem[FIFO] = i;
      mem[0x100] = i;
      recorder.push_frame(100 + u64::from(i), 0, &mem).unwrap();
    }
    recorder.finish().unwrap();

    assert!(Reencode::start(input.clone(), input.clone()).is_err());
    let mut job = Reencode::start(input.clone(), output.clone()).unwrap();
    assert!(finish(&mut job).is_some());

    let mut reader = Reader::open(File::open(&output).unwrap()).unwrap();
    assert_eq!(reader.frame_count(), 3);
    let frame = reader.seek(2).unwrap();
    assert_eq!((frame[0x100], frame[FIFO]), (3, 0));
    assert_eq!(reader.current_info(), Some((103, 0)));
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    fs::remove_dir_all(dir).unwrap();
  }
}
