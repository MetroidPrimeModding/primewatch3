use crate::{Config, Recorder};
use std::io::{self, Write};
use std::ops::Range;

/// A [`Recorder`] whose excluded ranges depend on what is in memory. They have to be in the
/// header, and the first frame of a recording can be nearly blank, so nothing is written until
/// the second frame: whichever of the two yields more excluded bytes decides.
pub struct DeferredRecorder<W: Write, F> {
  state: State<W>,
  exclusions: F,
}

struct First {
  frame_no: u64,
  flags: u8,
  mem: Vec<u8>,
}

enum State<W: Write> {
  Waiting {
    w: W,
    cfg: Config,
    first: Option<First>,
  },
  Recording(Box<Recorder<W>>),
  Failed,
}

impl<W: Write, F: Fn(&[u8]) -> Vec<Range<usize>>> DeferredRecorder<W, F> {
  /// `exclusions` adds to `cfg.exclude`.
  pub fn new(w: W, cfg: Config, exclusions: F) -> Self {
    Self {
      state: State::Waiting {
        w,
        cfg,
        first: None,
      },
      exclusions,
    }
  }

  /// Frames written so far, which is none until the second one arrives.
  pub fn frames(&self) -> u64 {
    match &self.state {
      State::Recording(r) => r.frames(),
      _ => 0,
    }
  }

  pub fn cut(&mut self) -> io::Result<()> {
    match &mut self.state {
      State::Recording(r) => r.cut(),
      _ => Ok(()),
    }
  }

  pub fn push_frame(&mut self, frame_no: u64, flags: u8, mem: &[u8]) -> io::Result<()> {
    match std::mem::replace(&mut self.state, State::Failed) {
      State::Waiting {
        w,
        cfg,
        first: None,
      } => {
        let first = Some(First {
          frame_no,
          flags,
          mem: mem.to_vec(),
        });
        self.state = State::Waiting { w, cfg, first };
        Ok(())
      }
      State::Waiting {
        w,
        cfg,
        first: Some(first),
      } => {
        let mut recorder = self.start(w, cfg, Some(&first), Some(mem))?;
        recorder.push_frame(frame_no, flags, mem)?;
        self.state = State::Recording(Box::new(recorder));
        Ok(())
      }
      State::Recording(mut recorder) => {
        recorder.push_frame(frame_no, flags, mem)?;
        self.state = State::Recording(recorder);
        Ok(())
      }
      State::Failed => Err(io::Error::other("an earlier write failed")),
    }
  }

  pub fn finish(mut self) -> io::Result<W> {
    match std::mem::replace(&mut self.state, State::Failed) {
      State::Waiting { w, cfg, first } => self.start(w, cfg, first.as_ref(), None)?.finish(),
      State::Recording(recorder) => (*recorder).finish(),
      State::Failed => Err(io::Error::other("an earlier write failed")),
    }
  }

  /// Writes the header, then `first`.
  fn start(
    &self,
    w: W,
    mut cfg: Config,
    first: Option<&First>,
    second: Option<&[u8]>,
  ) -> io::Result<Recorder<W>> {
    let excluded = [first.map(|f| &f.mem[..]), second]
      .into_iter()
      .flatten()
      .map(&self.exclusions)
      .max_by_key(|ranges| ranges.iter().map(Range::len).sum::<usize>());
    cfg.exclude.extend(excluded.unwrap_or_default());
    let mut recorder = Recorder::new(w, cfg)?;
    recorder.cut()?;
    if let Some(f) = first {
      recorder.push_frame(f.frame_no, f.flags, &f.mem)?;
    }
    Ok(recorder)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::Reader;
  use std::io::Cursor;

  // Excludes the second half of memory once the first byte says it is in use.
  fn exclusions(mem: &[u8]) -> Vec<Range<usize>> {
    if mem[0] == 0 {
      Vec::new()
    } else {
      let second_half = mem.len() / 2..mem.len();
      vec![second_half]
    }
  }

  #[test]
  fn a_blank_first_frame_does_not_decide_the_exclusions() {
    let mut rec = DeferredRecorder::new(Vec::new(), Config::new(1024), exclusions);
    rec.push_frame(1, 0, &[0; 1024]).unwrap();
    assert_eq!(rec.frames(), 0);
    rec.push_frame(2, 0, &[1; 1024]).unwrap();
    assert_eq!(rec.frames(), 2);
    let mut reader = Reader::open(Cursor::new(rec.finish().unwrap())).unwrap();
    let second = reader.seek(1).unwrap();
    assert_eq!((second[511], second[512]), (1, 0));
  }

  #[test]
  fn a_single_frame_is_kept() {
    let mut rec = DeferredRecorder::new(Vec::new(), Config::new(1024), exclusions);
    rec.push_frame(1, 0, &[1; 1024]).unwrap();
    let reader = Reader::open(Cursor::new(rec.finish().unwrap())).unwrap();
    assert_eq!(reader.frame_count(), 1);
  }
}
