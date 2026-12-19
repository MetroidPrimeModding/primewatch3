//! The "Camera Hints" window: per-hint editing for [`CameraHints`].

use egui::{DragValue, Slider, SliderClamping};

use std::path::Path;

use super::WorldRenderer;
use super::camera_hints::{
  AngleHint, CameraHint, CameraHints, DEFAULT_ANGLE, DEFAULT_ELEVATION_DEG, DEFAULT_LEAD_S,
};
use crate::toast::Toasts;

impl WorldRenderer {
  /// Keeps the hints matched to the recording being played back, if any, saving the previous
  /// one's first.
  pub fn sync_camera_hints(&mut self, recording: Option<&Path>, toasts: &mut Toasts) {
    let hints = &mut self.camera_hints;
    if hints.recording() == recording {
      return;
    }
    if let Err(e) = hints.flush() {
      toasts.error(e);
    }
    if let Err(e) = hints.open(recording) {
      toasts.error(e);
    }
  }

  pub fn autosave_camera_hints(&mut self, toasts: &mut Toasts) {
    if let Err(e) = self.camera_hints.autosave() {
      toasts.error(e);
    }
  }

  pub fn flush_camera_hints(&mut self) {
    if let Err(e) = self.camera_hints.flush() {
      eprintln!("{e}");
    }
  }

  pub fn render_camera_hints(&mut self, ui: &mut egui::Ui) {
    let igt = self.igt;
    let hints = &mut self.camera_hints;
    file_row(ui, hints);
    ui.separator();
    add_row(ui, hints, igt);
    ui.separator();
    status_row(ui, hints, igt);
    ui.separator();

    let active = igt.and_then(|t| hints.resolve(t).active);
    let mut remove = None;
    let mut changed = false;
    egui::ScrollArea::vertical()
      .max_height(420.0)
      .auto_shrink([false, true])
      .show(ui, |ui| {
        if hints.hints().is_empty() {
          ui.weak("No hints. The camera uses its defaults.");
        }
        for hint in hints.hints_mut() {
          let (c, r) = hint_editor(ui, hint, igt, active == Some(hint.uid));
          changed |= c;
          if r {
            remove = Some(hint.uid);
          }
        }
      });
    if let Some(uid) = remove {
      hints.remove(uid);
    } else if changed {
      hints.touch();
    }
  }
}

fn file_row(ui: &mut egui::Ui, hints: &CameraHints) {
  let Some(path) = hints.path() else {
    ui.colored_label(
      ui.visuals().warn_fg_color,
      "The hint file couldn't be read, so changes won't be saved.",
    );
    return;
  };
  let name = path.file_name().unwrap_or(path.as_os_str());
  ui.strong(name.to_string_lossy())
    .on_hover_text(path.display().to_string());
  if hints.save_failed() {
    ui.colored_label(ui.visuals().warn_fg_color, "Not saved.");
  }
}

fn add_row(ui: &mut egui::Ui, hints: &mut CameraHints, igt: Option<f64>) {
  ui.horizontal_wrapped(|ui| {
    let Some(now) = igt else {
      ui.weak("No in-game time available; hints can't be placed.");
      return;
    };
    ui.label(format!("IGT {now:.3}s"));
    if ui.button("Add hint here").clicked() {
      hints.add(CameraHint::new(now));
    }
    if ui
      .button("Pause")
      .on_hover_text("Freeze the camera from here")
      .clicked()
    {
      let mut h = CameraHint::new(now);
      h.hold = Some(true);
      hints.add(h);
    }
    if ui
      .button("Resume")
      .on_hover_text("Unfreeze the camera from here")
      .clicked()
    {
      let mut h = CameraHint::new(now);
      h.hold = Some(false);
      hints.add(h);
    }
  });
}

fn status_row(ui: &mut egui::Ui, hints: &CameraHints, igt: Option<f64>) {
  let r = igt.map_or_else(Default::default, |t| hints.resolve(t));
  ui.weak(format!(
    "Now: elev {:.0}°, dist {}, {}, lead {:.2}s, smooth ×{:.2}{}",
    r.elevation_deg,
    r.distance.map_or("zoom".to_string(), |d| format!("{d:.0}")),
    angle_summary(r.angle),
    r.lead,
    r.smoothing,
    if r.hold { ", HELD" } else { "" },
  ));
}

fn angle_summary(a: AngleHint) -> String {
  match a {
    AngleHint::Relative(d) => format!("{d:.0}° to motion"),
    AngleHint::Nearest(d) => format!("nearest ±{d:.0}°"),
    AngleHint::World(d) => format!("bearing {d:.0}°"),
  }
}

/// Returns `(changed, remove_requested)`.
fn hint_editor(
  ui: &mut egui::Ui,
  hint: &mut CameraHint,
  igt: Option<f64>,
  active: bool,
) -> (bool, bool) {
  let mut changed = false;
  let mut remove = false;
  let title = {
    let mut tags = String::new();
    if hint.elevation.is_some() {
      tags.push('E');
    }
    if hint.distance.is_some() {
      tags.push('D');
    }
    if hint.angle.is_some() {
      tags.push('A');
    }
    match hint.hold {
      Some(true) => tags.push_str(" ⏸"),
      Some(false) => tags.push_str(" ▶"),
      None => {}
    }
    if hint.cut {
      tags.push_str(" ✂");
    }
    format!(
      "{}{:.3}s  {tags}  {}",
      if active { "▶ " } else { "" },
      hint.time,
      hint.note
    )
  };
  egui::CollapsingHeader::new(egui::RichText::new(title).strong().color(if active {
    ui.visuals().strong_text_color()
  } else {
    ui.visuals().text_color()
  }))
  .id_salt(("camera-hint", hint.uid))
  .show(ui, |ui| {
    ui.horizontal(|ui| {
      ui.label("Time");
      changed |= ui
        .add(
          DragValue::new(&mut hint.time)
            .speed(0.01)
            .suffix("s")
            .fixed_decimals(3),
        )
        .changed();
      if ui
        .add_enabled(igt.is_some(), egui::Button::new("Now"))
        .on_hover_text("Move this hint to the current in-game time")
        .clicked()
        && let Some(t) = igt
      {
        hint.time = t;
        changed = true;
      }
      if ui.button("🗑 Delete").clicked() {
        remove = true;
      }
    });
    ui.horizontal(|ui| {
      ui.label("Note");
      changed |= ui.text_edit_singleline(&mut hint.note).changed();
    });

    changed |= optional(
      ui,
      "Elevation",
      &mut hint.elevation,
      DEFAULT_ELEVATION_DEG,
      |ui, v| {
        ui.add(
          Slider::new(v, -85.0..=85.0)
            .suffix("°")
            .clamping(SliderClamping::Always),
        )
      },
    );
    changed |= optional(ui, "Distance", &mut hint.distance, 20.0, |ui, v| {
      ui.add(Slider::new(v, 1.0..=100.0).clamping(SliderClamping::Always))
    });
    changed |= angle_editor(ui, &mut hint.angle);
    changed |= hold_editor(ui, &mut hint.hold);
    changed |= optional(ui, "Lead", &mut hint.lead, DEFAULT_LEAD_S, |ui, v| {
      ui.add(
        Slider::new(v, 0.0..=2.0)
          .suffix("s")
          .clamping(SliderClamping::Always),
      )
    });
    changed |= optional(ui, "Smoothing", &mut hint.smoothing, 1.0, |ui, v| {
      ui.add(
        Slider::new(v, 0.1..=5.0)
          .logarithmic(true)
          .prefix("×")
          .clamping(SliderClamping::Always),
      )
    });
    ui.horizontal(|ui| {
      changed |= ui
        .checkbox(&mut hint.cut, "Cut")
        .on_hover_text("Jump straight to the new framing instead of easing")
        .changed();
      ui.add_enabled_ui(!hint.cut, |ui| {
        ui.label("Blend");
        changed |= ui
          .add(
            Slider::new(&mut hint.blend, 0.0..=5.0)
              .suffix("s")
              .clamping(SliderClamping::Always),
          )
          .on_hover_text("Seconds for elevation/distance to reach this hint's values")
          .changed();
      });
    });
  });
  (changed, remove)
}

/// A checkbox-gated setting: unchecked means "leave as it was".
fn optional(
  ui: &mut egui::Ui,
  label: &str,
  value: &mut Option<f32>,
  default: f32,
  edit: impl FnOnce(&mut egui::Ui, &mut f32) -> egui::Response,
) -> bool {
  let mut changed = false;
  ui.horizontal(|ui| {
    let mut on = value.is_some();
    if ui.checkbox(&mut on, label).changed() {
      *value = on.then_some(default);
      changed = true;
    }
    if let Some(v) = value {
      changed |= edit(ui, v).changed();
    }
  });
  changed
}

fn angle_editor(ui: &mut egui::Ui, angle: &mut Option<AngleHint>) -> bool {
  let mut changed = false;
  ui.horizontal(|ui| {
    let mut on = angle.is_some();
    if ui.checkbox(&mut on, "Angle").changed() {
      *angle = on.then_some(DEFAULT_ANGLE);
      changed = true;
    }
    let Some(a) = angle else { return };
    let kind = |a: &AngleHint| match a {
      AngleHint::Relative(_) => "To motion",
      AngleHint::Nearest(_) => "Nearest ±",
      AngleHint::World(_) => "World bearing",
    };
    egui::ComboBox::from_id_salt(ui.next_auto_id())
      .selected_text(kind(a))
      .show_ui(ui, |ui| {
        let deg = match *a {
          AngleHint::Relative(d) | AngleHint::Nearest(d) | AngleHint::World(d) => d,
        };
        for (label, make) in [
          ("To motion", AngleHint::Relative as fn(f32) -> AngleHint),
          ("Nearest ±", AngleHint::Nearest),
          ("World bearing", AngleHint::World),
        ] {
          if ui.selectable_label(kind(a) == label, label).clicked() {
            *a = make(deg);
            changed = true;
          }
        }
      });
    let (deg, range, hover) = match a {
      AngleHint::Relative(d) => (
        d,
        -180.0..=180.0,
        "0 = chase cam, 90 = right side, -90 = left side, 180 = head-on",
      ),
      AngleHint::Nearest(d) => (
        d,
        0.0..=180.0,
        "Picks +angle or -angle, whichever is nearer the camera's current position",
      ),
      AngleHint::World(d) => (
        d,
        -180.0..=180.0,
        "Compass bearing from the player: 0 = +X, 90 = +Y",
      ),
    };
    changed |= ui
      .add(
        Slider::new(deg, range)
          .suffix("°")
          .clamping(SliderClamping::Always),
      )
      .on_hover_text(hover)
      .changed();
  });
  changed
}

fn hold_editor(ui: &mut egui::Ui, hold: &mut Option<bool>) -> bool {
  let mut changed = false;
  ui.horizontal(|ui| {
    ui.label("Movement");
    for (label, value) in [
      ("unchanged", None),
      ("Pause", Some(true)),
      ("Resume", Some(false)),
    ] {
      changed |= ui.selectable_value(hold, value, label).changed();
    }
  });
  changed
}
