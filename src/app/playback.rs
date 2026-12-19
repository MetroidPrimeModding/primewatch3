//! Seeking through a memstream recording, finished or still being written, and the seek bar
//! that drives it.

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use memstream::Reader;

use crate::mem::dolphin_memory::DOLPHIN_MEMORY_SIZE;

/// Frames per second of game time, taking the recorded frame counter as NTSC video frames.
const RECORDED_FPS: f64 = 60.0;
/// A forward move longer than this (or any backward one) breaks continuity with what was shown.
const JUMP_FRAMES: u64 = 60;
const REC_COLOR: egui::Color32 = egui::Color32::from_rgb(0xE0, 0x40, 0x40);
const SPEEDS: [f32; 5] = [0.25, 0.5, 1.0, 2.0, 4.0];

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Update {
  Unchanged,
  Advanced,
  Jumped,
  /// The first frame of this recording.
  Opened,
}

pub(super) struct Playback {
  path: PathBuf,
  reader: Reader<File>,
  /// The frame asked for; `shown` catches up in [`Self::load`].
  position: u64,
  shown: Option<u64>,
  playing: bool,
  speed: f32,
  /// Fraction of a frame of playing time not yet applied.
  owed: f64,
  growing: Option<Growing>,
}

/// State of a recording that is still being written.
struct Growing {
  /// Frames recorded, of which the reader may not see the newest yet.
  recorded: u64,
  /// Frames that will be readable once the last requested cut lands.
  cut_covers: u64,
}

/// Whether `path` holds a memstream of any version, as opposed to a raw dump.
pub(super) fn is_recording(path: &Path) -> bool {
  let mut magic = [0u8; 5];
  File::open(path).is_ok_and(|mut f| f.read_exact(&mut magic).is_ok()) && &magic == b"MSTRM"
}

impl Playback {
  pub(super) fn open(path: &Path) -> io::Result<Self> {
    let reader = Reader::open(File::open(path)?)?;
    if reader.frame_count() == 0 {
      return Err(io::Error::other("recording has no frames"));
    }
    Self::new(path, reader)
  }

  /// Opens a recording in progress of `recorded` frames, positioned on the newest.
  pub(super) fn follow(path: &Path, recorded: u64) -> io::Result<Self> {
    let reader = Reader::open_unfinished(File::open(path)?)?;
    let mut this = Self::new(path, reader)?;
    this.growing = Some(Growing {
      recorded,
      cut_covers: 0,
    });
    this.position = this.last();
    Ok(this)
  }

  fn new(path: &Path, reader: Reader<File>) -> io::Result<Self> {
    let size = reader.config().mem_size;
    if size != DOLPHIN_MEMORY_SIZE {
      return Err(io::Error::other(format!(
        "recording holds {size:#x} bytes of memory, expected {DOLPHIN_MEMORY_SIZE:#x}"
      )));
    }
    Ok(Self {
      path: path.to_path_buf(),
      reader,
      position: 0,
      shown: None,
      playing: false,
      speed: 1.0,
      owed: 0.0,
      growing: None,
    })
  }

  pub(super) fn path(&self) -> &Path {
    &self.path
  }

  pub(super) fn position(&self) -> u64 {
    self.position
  }

  pub(super) fn name(&self) -> std::borrow::Cow<'_, str> {
    let name = self.path.file_name().unwrap_or(self.path.as_os_str());
    name.to_string_lossy()
  }

  /// Whether the recording is still being written.
  pub(super) fn is_growing(&self) -> bool {
    self.growing.is_some()
  }

  /// Takes in the progress of a recording being followed. True if the caller should cut the
  /// recording to make the requested frame readable.
  pub(super) fn follow_to(&mut self, recorded: u64) -> io::Result<bool> {
    let Some(growing) = &mut self.growing else {
      return Ok(false);
    };
    growing.recorded = recorded;
    self.reader.refresh()?;
    let cut = self.position >= self.reader.frame_count() && self.position >= growing.cut_covers;
    if cut {
      growing.cut_covers = recorded;
    }
    Ok(cut)
  }

  /// The recording being followed has ended.
  pub(super) fn finish_following(&mut self) -> io::Result<()> {
    if self.growing.take().is_some() {
      self.reader.refresh()?;
      self.position = self.position.min(self.last());
    }
    Ok(())
  }

  /// Whether playing has run into the newest frame of a recording in progress.
  pub(super) fn caught_up(&self) -> bool {
    self.playing && self.is_growing() && self.position == self.last()
  }

  fn last(&self) -> u64 {
    let recorded = self.growing.as_ref().map_or(0, |g| g.recorded);
    self.reader.frame_count().max(recorded).saturating_sub(1)
  }

  pub(super) fn seek_to(&mut self, frame: u64) {
    self.position = frame.min(self.last());
  }

  fn step(&mut self, frames: i64) {
    self.playing = false;
    self.seek_to(self.position.saturating_add_signed(frames));
  }

  fn toggle_play(&mut self) {
    self.playing = !self.playing;
    self.owed = 0.0;
    if self.playing && self.position == self.last() {
      self.position = 0;
    }
  }

  /// Advances playback by `dt` seconds of wall time.
  pub(super) fn tick(&mut self, dt: f32) {
    if !self.playing {
      return;
    }
    self.owed += f64::from(dt) * RECORDED_FPS * f64::from(self.speed);
    let frames = self.owed.floor();
    self.owed -= frames;
    self.seek_to(self.position + frames as u64);
    // A growing recording stays playing at its end, for `caught_up`.
    self.playing = self.is_growing() || self.position < self.last();
  }

  /// Copies the requested frame into `mem` if it isn't there already. A frame that fails to
  /// decode pauses playback and isn't retried until another is asked for.
  pub(super) fn load(&mut self, mem: &mut [u8]) -> io::Result<Update> {
    if self.shown == Some(self.position) || self.position >= self.reader.frame_count() {
      return Ok(Update::Unchanged);
    }
    let previous = self.shown.replace(self.position);
    match self.reader.seek(self.position) {
      Ok(frame) => mem.copy_from_slice(frame),
      Err(e) => {
        self.playing = false;
        return Err(e);
      }
    }
    Ok(match previous {
      None => Update::Opened,
      Some(p) if p < self.position && self.position - p <= JUMP_FRAMES => Update::Advanced,
      Some(_) => Update::Jumped,
    })
  }

  /// The bar along the bottom of the screen, plus its keys: space plays or pauses, comma and
  /// period step a frame. With `attached` there is a live view to return to; true means do so.
  /// `above` draws over the controls, given the position and newest frame, and returns a frame to
  /// seek to. `show_timeline` is toggled by a button, offered once the recording is finished.
  pub(super) fn seek_bar(
    &mut self,
    egui_ctx: &egui::Context,
    attached: bool,
    show_timeline: &mut bool,
    above: impl FnOnce(&mut egui::Ui, u64, u64) -> Option<u64>,
  ) -> bool {
    let mut play = false;
    let mut live = false;
    if !egui_ctx.egui_wants_keyboard_input() {
      let pressed = |key| egui_ctx.input(|i| i.key_pressed(key));
      play = pressed(egui::Key::Space);
      if pressed(egui::Key::Comma) {
        self.step(-1);
      }
      if pressed(egui::Key::Period) {
        self.step(1);
      }
    }

    bottom_bar(egui_ctx, |ui| {
      if let Some(frame) = above(ui, self.position, self.last()) {
        self.seek_to(frame);
      }
      ui.horizontal(|ui| self.controls(ui, attached, show_timeline, &mut play, &mut live));
    });
    if play {
      // Playing on from the newest frame is the live view.
      if attached && !self.playing && self.position == self.last() {
        live = true;
      } else {
        self.toggle_play();
      }
    }
    live
  }

  fn controls(
    &mut self,
    ui: &mut egui::Ui,
    attached: bool,
    show_timeline: &mut bool,
    play: &mut bool,
    live: &mut bool,
  ) {
    let button = egui::Button::new(if self.playing { "Pause" } else { "Play" })
      .min_size(egui::vec2(48.0, 0.0));
    if ui.add(button).on_hover_text("Space").clicked() {
      *play = true;
    }
    if ui.button("-1").on_hover_text("Comma").clicked() {
      self.step(-1);
    }
    if ui.button("+1").on_hover_text("Period").clicked() {
      self.step(1);
    }
    egui::ComboBox::from_id_salt("playback-speed")
      .width(48.0)
      .selected_text(format!("{}x", self.speed))
      .show_ui(ui, |ui| {
        for speed in SPEEDS {
          ui.selectable_value(&mut self.speed, speed, format!("{speed}x"));
        }
      });
    if attached {
      *live |= ui.button("Live").clicked();
    }
    if self.is_growing() {
      ui.colored_label(REC_COLOR, "⏺ REC");
    } else if ui
      .add(egui::Button::new("Timeline").selected(*show_timeline))
      .on_hover_text("Show or hide the camera timeline editor")
      .clicked()
    {
      *show_timeline = !*show_timeline;
    }

    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
      let last = self.last();
      let mut frame = self.position;
      if let Some((frame_no, flags)) = self.reader.current_info() {
        let torn = if flags & memstream::FLAG_TORN != 0 {
          "torn"
        } else {
          "    "
        };
        ui.monospace(format!("game {frame_no:>7} {torn}"));
      }
      ui.monospace(format!("/ {last}"));
      let typed = ui.add(egui::DragValue::new(&mut frame).range(0..=last));
      ui.spacing_mut().slider_width = ui.available_width();
      let dragged = ui.add(egui::Slider::new(&mut frame, 0..=last).show_value(false));
      if typed.changed() || dragged.changed() {
        self.seek_to(frame);
      }
    });
  }
}

fn bottom_bar(egui_ctx: &egui::Context, contents: impl FnOnce(&mut egui::Ui)) {
  let screen_width = egui_ctx.content_rect().width();
  egui::Area::new(egui::Id::unique("seek-bar"))
    .order(egui::Order::Foreground)
    .anchor(egui::Align2::LEFT_BOTTOM, egui::Vec2::ZERO)
    .show(egui_ctx, |ui| {
      let frame = egui::Frame::menu(ui.style());
      let margin = frame.total_margin().sum().x;
      frame.show(ui, |ui| {
        ui.set_width(screen_width - margin);
        contents(ui);
      });
    });
}

/// The bar while recording the live view. Returns the frame to rewind to, if the user asked to
/// leave the live view; space pauses on the newest frame and comma steps back from it.
pub(super) fn live_bar(egui_ctx: &egui::Context, recorded: u64) -> Option<u64> {
  let newest = recorded.checked_sub(1);
  let mut rewind = None;
  if let Some(newest) = newest
    && !egui_ctx.egui_wants_keyboard_input()
  {
    let pressed = |key| egui_ctx.input(|i| i.key_pressed(key));
    if pressed(egui::Key::Space) {
      rewind = Some(newest);
    }
    if pressed(egui::Key::Comma) {
      rewind = Some(newest.saturating_sub(1));
    }
  }

  bottom_bar(egui_ctx, |ui| {
    ui.horizontal(|ui| live_controls(ui, recorded, &mut rewind));
  });
  rewind
}

fn live_controls(ui: &mut egui::Ui, recorded: u64, rewind: &mut Option<u64>) {
  ui.colored_label(REC_COLOR, "⏺ REC");
  let Some(newest) = recorded.checked_sub(1) else {
    ui.label("waiting for a frame…");
    return;
  };
  if ui.button("Pause").on_hover_text("Space").clicked() {
    *rewind = Some(newest);
  }
  if ui.button("-1").on_hover_text("Comma").clicked() {
    *rewind = Some(newest.saturating_sub(1));
  }
  ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
    ui.monospace(format!("{recorded:>7} frames"));
    ui.label("Live");
    let mut frame = newest;
    ui.spacing_mut().slider_width = ui.available_width();
    let slider = egui::Slider::new(&mut frame, 0..=newest).show_value(false);
    if ui.add(slider).changed() {
      *rewind = Some(frame);
    }
  });
}

#[cfg(test)]
mod tests {
  use memstream::{Config, Recorder};

  use super::*;

  const FRAMES: u64 = 200;

  /// Each frame stamps its index into the first bytes.
  fn recording(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("pw-playback-{name}-{}", std::process::id()));
    let cfg = Config::new(DOLPHIN_MEMORY_SIZE);
    let mut rec = Recorder::new(File::create(&path).unwrap(), cfg).unwrap();
    let mut mem = vec![0u8; DOLPHIN_MEMORY_SIZE];
    for i in 0..FRAMES {
      mem[..8].copy_from_slice(&i.to_le_bytes());
      rec.push_frame(1000 + i, 0, &mem).unwrap();
    }
    rec.finish().unwrap();
    path
  }

  fn stamp(mem: &[u8]) -> u64 {
    u64::from_le_bytes(mem[..8].try_into().unwrap())
  }

  #[test]
  fn loads_the_requested_frame_and_reports_jumps() {
    let path = recording("seek");
    assert!(is_recording(&path));
    let mut pb = Playback::open(&path).unwrap();
    let mut mem = vec![0u8; DOLPHIN_MEMORY_SIZE];

    let at = |pb: &mut Playback, mem: &mut Vec<u8>, update| {
      assert_eq!(pb.load(mem).unwrap(), update);
      assert_eq!(stamp(mem), pb.position);
    };
    at(&mut pb, &mut mem, Update::Opened);
    at(&mut pb, &mut mem, Update::Unchanged);
    pb.step(1);
    at(&mut pb, &mut mem, Update::Advanced);
    pb.seek_to(150);
    at(&mut pb, &mut mem, Update::Jumped);
    pb.step(-1);
    at(&mut pb, &mut mem, Update::Jumped);
    pb.seek_to(u64::MAX);
    at(&mut pb, &mut mem, Update::Advanced);
    assert_eq!(pb.position, FRAMES - 1);
    std::fs::remove_file(path).unwrap();
  }

  #[test]
  fn playing_follows_wall_time_and_stops_at_the_end() {
    let path = recording("play");
    let mut pb = Playback::open(&path).unwrap();

    pb.toggle_play();
    for _ in 0..4 {
      pb.tick(1.0 / 120.0);
    }
    assert_eq!(pb.position, 2);
    pb.speed = 4.0;
    pb.tick(0.25);
    assert_eq!(pb.position, 62);
    pb.tick(10.0);
    assert_eq!((pb.position, pb.playing), (FRAMES - 1, false));
    pb.toggle_play();
    assert_eq!((pb.position, pb.playing), (0, true));
    std::fs::remove_file(path).unwrap();
  }

  #[test]
  fn follows_a_recording_in_progress() {
    let path = std::env::temp_dir().join(format!("pw-playback-follow-{}", std::process::id()));
    let cfg = Config::new(DOLPHIN_MEMORY_SIZE);
    let mut rec = Recorder::new(File::create(&path).unwrap(), cfg).unwrap();
    let mut frame = vec![0u8; DOLPHIN_MEMORY_SIZE];
    let mut push = |rec: &mut Recorder<File>, range: std::ops::Range<u64>| {
      for i in range {
        frame[..8].copy_from_slice(&i.to_le_bytes());
        rec.push_frame(i, 0, &frame).unwrap();
      }
    };
    push(&mut rec, 0..10);

    let mut pb = Playback::follow(&path, 10).unwrap();
    let mut mem = vec![0u8; DOLPHIN_MEMORY_SIZE];
    assert_eq!(pb.position, 9);
    // Nothing is readable until the recorder cuts, which is asked for once.
    assert!(pb.follow_to(10).unwrap());
    assert!(!pb.follow_to(11).unwrap());
    assert_eq!(pb.load(&mut mem).unwrap(), Update::Unchanged);
    rec.cut().unwrap();
    assert!(!pb.follow_to(11).unwrap());
    assert_eq!(pb.load(&mut mem).unwrap(), Update::Opened);
    assert_eq!(stamp(&mem), 9);

    // Playing runs on into newer frames, asking for them, until it reaches the newest.
    push(&mut rec, 10..100);
    assert!(!pb.follow_to(100).unwrap());
    pb.toggle_play();
    pb.tick(0.5);
    assert_eq!((pb.position, pb.caught_up()), (39, false));
    assert!(pb.follow_to(100).unwrap());
    rec.cut().unwrap();
    pb.follow_to(100).unwrap();
    pb.load(&mut mem).unwrap();
    assert_eq!(stamp(&mem), 39);
    pb.tick(2.0);
    assert!(pb.caught_up());

    push(&mut rec, 100..120);
    rec.finish().unwrap();
    pb.finish_following().unwrap();
    assert!(!pb.is_growing());
    pb.seek_to(u64::MAX);
    pb.load(&mut mem).unwrap();
    assert_eq!(stamp(&mem), 119);
    std::fs::remove_file(path).unwrap();
  }

  #[test]
  fn the_seek_bar_spans_the_bottom_of_the_screen() {
    let path = recording("bar");
    let mut pb = Playback::open(&path).unwrap();
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
    let run = |pb: &mut Playback, events| {
      let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
      };
      let mut output = ctx.run_ui(input, |ui| {
        pb.seek_bar(ui.ctx(), false, &mut false, |_, _, _| None);
      });
      output.textures_delta.clear();
    };
    for _ in 0..3 {
      run(&mut pb, Vec::new());
    }
    let bar = ctx
      .memory(|m| m.area_rect(egui::Id::unique("seek-bar")))
      .unwrap();
    assert!((bar.width() - screen.width()).abs() < 2.0, "{bar:?}");
    assert!((bar.bottom() - screen.bottom()).abs() < 2.0, "{bar:?}");
    assert!(bar.height() < 40.0, "{bar:?}");

    // Press partway along the slider, which fills the middle of the bar.
    let pos = egui::pos2(screen.center().x, bar.center().y);
    let button = |pressed| egui::Event::PointerButton {
      pos,
      button: egui::PointerButton::Primary,
      pressed,
      modifiers: Default::default(),
    };
    run(&mut pb, vec![egui::Event::PointerMoved(pos), button(true)]);
    run(&mut pb, vec![button(false)]);
    assert!((50..150).contains(&pb.position), "{}", pb.position);
    std::fs::remove_file(path).unwrap();
  }
}
