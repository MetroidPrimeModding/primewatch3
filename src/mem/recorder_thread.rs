//! The helper's side of a recording: frames are copied into a small pool of buffers and
//! compressed on their own thread.

use std::fs::File;
use std::io::{self, BufWriter};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use memstream::{Config, DeferredRecorder};

use crate::mem::dolphin_memory::DOLPHIN_MEMORY_SIZE;
use crate::mem::shared_frames::Mapping;

/// How far compression may fall behind before [`RecorderThread::push`] blocks.
const BUFFERS: usize = 4;

enum Message {
  Frame {
    frame_no: u64,
    flags: u8,
    mem: Vec<u8>,
  },
  Cut,
}

/// Dropping this finishes the file and waits for that.
pub struct RecorderThread {
  messages: Option<Sender<Message>>,
  free: Receiver<Vec<u8>>,
  thread: Option<JoinHandle<()>>,
}

impl RecorderThread {
  /// The file isn't touched until the first frame. The outcome is reported through `map`.
  pub fn start(path: PathBuf, map: Arc<Mapping>) -> Self {
    let (messages, inbox) = channel();
    let (recycle, free) = channel();
    for _ in 0..BUFFERS {
      let _ = recycle.send(Vec::new());
    }
    let thread = thread::spawn(move || {
      let result = write(&path, &map, inbox, recycle);
      map.finish_record(result.as_ref().map(|_| ()));
    });
    Self {
      messages: Some(messages),
      free,
      thread: Some(thread),
    }
  }

  /// Blocks while every buffer is waiting to be written, which in turn stalls the emulator
  /// rather than dropping frames. Does nothing once writing has failed.
  pub fn push(&self, mem: &[u8], frame_no: u64, flags: u8) {
    if self.messages.is_none() {
      return;
    }
    let Ok(mut buf) = self.free.recv() else {
      return;
    };
    buf.clear();
    buf.extend_from_slice(mem);
    self.send(Message::Frame {
      frame_no,
      flags,
      mem: buf,
    });
  }

  pub fn cut(&self) {
    self.send(Message::Cut);
  }

  /// Lets the file finish in the background.
  pub fn stop(&mut self) {
    self.messages = None;
  }

  fn send(&self, message: Message) {
    if let Some(messages) = &self.messages {
      let _ = messages.send(message);
    }
  }
}

impl Drop for RecorderThread {
  fn drop(&mut self) {
    self.stop();
    if let Some(thread) = self.thread.take() {
      let _ = thread.join();
    }
  }
}

/// The stream and effect buffers move, so unlike [`exclusions`] they are zeroed frame by frame.
pub fn clear_audio_buffers(_mem: &mut [u8]) {
  #[cfg(any(target_os = "linux", windows))]
  if let Some(version) = dolphin_capture::versions::detect(_mem) {
    version.clear_audio_buffers(_mem);
  }
}

/// The scratch memory that `capture record` leaves out too.
pub fn exclusions(_mem: &[u8]) -> Vec<Range<usize>> {
  #[cfg(any(target_os = "linux", windows))]
  if let Some(version) = dolphin_capture::versions::detect(_mem) {
    return version.transient_ranges(_mem);
  }
  Vec::new()
}

fn write(
  path: &Path,
  map: &Mapping,
  inbox: Receiver<Message>,
  recycle: Sender<Vec<u8>>,
) -> io::Result<()> {
  let mut recorder = None;
  for message in inbox {
    match message {
      Message::Frame {
        frame_no,
        flags,
        mut mem,
      } => {
        clear_audio_buffers(&mut mem);
        let recorder = match &mut recorder {
          Some(r) => r,
          None => {
            let file = BufWriter::new(File::create(path)?);
            let config = Config::new(DOLPHIN_MEMORY_SIZE);
            recorder.insert(DeferredRecorder::new(file, config, exclusions))
          }
        };
        recorder.push_frame(frame_no, flags, &mem)?;
        map.set_recorded_frames(recorder.frames());
        let _ = recycle.send(mem);
      }
      Message::Cut => {
        if let Some(r) = &mut recorder {
          r.cut()?;
        }
      }
    }
  }
  if let Some(r) = recorder {
    r.finish()?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use memstream::Reader;

  use super::*;
  use crate::mem::shared_frames::RecordState;

  #[test]
  fn records_on_request_and_finishes_when_dropped() {
    let path = std::env::temp_dir().join(format!("pw-recorder-{}", std::process::id()));
    let map = Mapping::create().unwrap();
    map.request_record(&path).unwrap();
    assert!(map.request_record(&path).is_err());
    let requested = map.take_record_request().unwrap();
    assert_eq!(requested, path);

    let recorder = RecorderThread::start(requested, map.clone());
    let mut mem = vec![0u8; DOLPHIN_MEMORY_SIZE];
    for i in 0..6 {
      mem[0] = i;
      recorder.push(&mem, u64::from(i), 0);
    }
    map.request_stop();
    assert!(map.stop_requested());
    drop(recorder);

    assert!(matches!(map.record_state(), RecordState::Idle));
    assert_eq!(map.recorded_frames(), 6);
    let mut reader = Reader::open(File::open(&path).unwrap()).unwrap();
    assert_eq!(reader.frame_count(), 6);
    assert_eq!(reader.seek(5).unwrap()[0], 5);
    std::fs::remove_file(path).unwrap();
  }

  #[test]
  fn stopping_before_the_helper_takes_the_request_withdraws_it() {
    let map = Mapping::create().unwrap();
    map
      .request_record(Path::new("never-created.mstrm"))
      .unwrap();
    map.request_stop();
    assert!(matches!(map.record_state(), RecordState::Idle));
    assert!(map.take_record_request().is_none());
  }

  #[test]
  fn reports_a_file_it_cannot_create() {
    let map = Mapping::create().unwrap();
    let path = std::env::temp_dir().join("pw-no-such-dir/out.mstrm");
    map.request_record(&path).unwrap();
    let recorder = RecorderThread::start(map.take_record_request().unwrap(), map.clone());
    let mem = vec![0u8; DOLPHIN_MEMORY_SIZE];
    // More than the pool holds: must not block once the writer has given up.
    for i in 0..BUFFERS as u64 * 2 {
      recorder.push(&mem, i, 0);
    }
    drop(recorder);
    assert!(matches!(map.record_state(), RecordState::Failed(_)));
    map.request_record(&path).unwrap();
  }
}
