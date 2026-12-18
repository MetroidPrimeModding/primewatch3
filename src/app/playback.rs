//! Seeking through a memstream recording, and the seek bar that drives it.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use memstream::Reader;

use crate::mem::dolphin_memory::DOLPHIN_MEMORY_SIZE;

/// Frames per second of game time, taking the recorded frame counter as NTSC video frames.
const RECORDED_FPS: f64 = 60.0;
/// A forward move longer than this (or any backward one) breaks continuity with what was shown.
const JUMP_FRAMES: u64 = 60;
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
  name: String,
  reader: Reader<File>,
  /// The frame asked for; `shown` catches up in [`Self::load`].
  position: u64,
  shown: Option<u64>,
  playing: bool,
  speed: f32,
  /// Fraction of a frame of playing time not yet applied.
  owed: f64,
}

/// Whether `path` holds a memstream of any version, as opposed to a raw dump.
pub(super) fn is_recording(path: &Path) -> bool {
  let mut magic = [0u8; 5];
  File::open(path).is_ok_and(|mut f| f.read_exact(&mut magic).is_ok()) && &magic == b"MSTRM"
}

impl Playback {
  pub(super) fn open(path: &Path) -> io::Result<Self> {
    let reader = Reader::open(File::open(path)?)?;
    let size = reader.config().mem_size;
    if size != DOLPHIN_MEMORY_SIZE {
      return Err(io::Error::other(format!(
        "recording holds {size:#x} bytes of memory, expected {DOLPHIN_MEMORY_SIZE:#x}"
      )));
    }
    if reader.frame_count() == 0 {
      return Err(io::Error::other("recording has no frames"));
    }
    let name = path.file_name().unwrap_or(path.as_os_str());
    Ok(Self {
      name: name.to_string_lossy().into_owned(),
      reader,
      position: 0,
      shown: None,
      playing: false,
      speed: 1.0,
      owed: 0.0,
    })
  }

  pub(super) fn name(&self) -> &str {
    &self.name
  }

  fn last(&self) -> u64 {
    self.reader.frame_count() - 1
  }

  fn seek_to(&mut self, frame: u64) {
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
    self.playing = self.position < self.last();
  }

  /// Copies the requested frame into `mem` if it isn't there already. A frame that fails to
  /// decode pauses playback and isn't retried until another is asked for.
  pub(super) fn load(&mut self, mem: &mut [u8]) -> io::Result<Update> {
    if self.shown == Some(self.position) {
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
  /// period step a frame.
  pub(super) fn seek_bar(&mut self, egui_ctx: &egui::Context) {
    if !egui_ctx.egui_wants_keyboard_input() {
      let pressed = |key| egui_ctx.input(|i| i.key_pressed(key));
      if pressed(egui::Key::Space) {
        self.toggle_play();
      }
      if pressed(egui::Key::Comma) {
        self.step(-1);
      }
      if pressed(egui::Key::Period) {
        self.step(1);
      }
    }

    let screen_width = egui_ctx.content_rect().width();
    egui::Area::new(egui::Id::unique("seek-bar"))
      .order(egui::Order::Foreground)
      .anchor(egui::Align2::LEFT_BOTTOM, egui::Vec2::ZERO)
      .show(egui_ctx, |ui| {
        let frame = egui::Frame::menu(ui.style());
        let margin = frame.total_margin().sum().x;
        frame.show(ui, |ui| {
          ui.set_width(screen_width - margin);
          ui.horizontal(|ui| self.controls(ui));
        });
      });
  }

  fn controls(&mut self, ui: &mut egui::Ui) {
    let play = egui::Button::new(if self.playing { "Pause" } else { "Play" })
      .min_size(egui::vec2(48.0, 0.0));
    if ui.add(play).on_hover_text("Space").clicked() {
      self.toggle_play();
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
      let mut output = ctx.run_ui(input, |ui| pb.seek_bar(ui.ctx()));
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
