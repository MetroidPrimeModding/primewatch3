//! The menu bar across the top of the window. The view and object menus' contents live with
//! the renderer (`WorldRenderer::render_view_menu` / `render_world_object_menus`).

use std::path::Path;

use crate::mem::game_version::Game;
use crate::mem::live_reader::LiveReader;
use crate::mem::resource_names::ResourceNameDisplay;
use crate::world::renderer::{TrailColorMode, VelocityDisplay, WorldRenderer};

use super::Panels;
use super::app_window::{FrameLimit, UiResults};
use super::icons;
use super::menu_action::MenuAction;
use super::session::{DEFS_DIR, Session};

pub struct MenuBar<'a> {
  pub world: &'a mut WorldRenderer,
  pub session: &'a mut Session,
  pub panels: &'a mut Panels,
  pub results: &'a mut UiResults,
  pub fps: u32,
}

impl MenuBar<'_> {
  pub fn show(mut self, egui_ctx: &egui::Context) {
    // egui has no context-level `TopBottomPanel`, so the bar is a top-anchored `Area`.
    egui::Area::new(egui::Id::unique("menu_bar"))
      .fixed_pos(egui::pos2(0.0, 0.0))
      .show(egui_ctx, |ui| {
        egui::Frame::menu(ui.style()).show(ui, |ui| {
          egui::MenuBar::new().ui(ui, |ui| {
            self.source_menu(ui);
            ui.menu_button("View", |ui| self.world.render_view_menu(ui));
            self.overlays_menu(ui);
            self.windows_menu(ui);
            self.settings_menu(ui);
            self.status(ui);
          });
        });
      });
  }

  /// Attaching, recording and loading, titled with where the memory is coming from.
  fn source_menu(&mut self, ui: &mut egui::Ui) {
    let attached = self.session.reader.as_ref().map_or(-1, |r| r.pid());

    let source_title = match (self.session.reader.as_ref(), self.session.playback.as_ref()) {
      (Some(_), Some(_)) => format!("Attached ({attached}, rewound)"),
      (Some(r), _) if r.is_synced() => format!("Attached ({attached}, frame sync)"),
      (Some(_), _) => format!("Attached ({attached}, polling)"),
      (None, Some(p)) => format!("Recording ({})", p.name()),
      (None, None) => "Detached".to_string(),
    };
    ui.menu_button(source_title, |ui| {
      ui.menu_button("Attach", |ui| {
        if ui.button("Refresh").clicked() {
          self.results.menu_actions.push(MenuAction::RefreshPids);
        }
        ui.separator();
        for pid in self.session.pids.iter() {
          if ui.button(format!("{pid}")).clicked() {
            self
              .results
              .menu_actions
              .push(MenuAction::Attach(pid.as_u32()));
          }
        }
      });
      let (open, close) = match (self.session.reader.as_ref(), self.session.playback.as_ref()) {
        (None, Some(_)) => (true, "Close recording"),
        _ => (attached > 0, "Detach"),
      };
      if ui.add_enabled(open, egui::Button::new(close)).clicked() {
        self.results.menu_actions.push(MenuAction::Detach);
      }
      let recording = self.session.reader.as_ref().and_then(LiveReader::recording);
      let (label, action) = match recording {
        Some(_) => ("⏹ Stop recording", MenuAction::StopRecording),
        None => ("⏺ Record…", MenuAction::StartRecording),
      };
      let record = ui.add_enabled(self.session.reader.is_some(), egui::Button::new(label));
      if record.clicked() {
        self.results.menu_actions.push(action);
      }
      if ui.button("Load from file…").clicked() {
        self.results.menu_actions.push(MenuAction::LoadFromFile);
      }
      // Elsewhere there is nothing extra to leave out.
      if cfg!(any(target_os = "linux", windows)) {
        let idle = self.session.reencode.is_none();
        let reencode = egui::Button::new("Re-encode recording…");
        if ui
          .add_enabled(idle, reencode)
          .on_hover_text("Shrink an old recording by leaving out what new ones do")
          .clicked()
        {
          self.results.menu_actions.push(MenuAction::Reencode);
        }
      }
      ui.separator();
      ui.menu_button("Game version", |ui| {
        let auto = match self.session.detected_version {
          Some(v) => format!("Auto: {v}"),
          None => format!("Auto: not detected, using {}", self.session.version),
        };
        ui.radio_value(&mut self.session.version_override, None, auto);
        for game in Game::ALL {
          ui.separator();
          ui.label(game.label());
          for v in game.versions() {
            let label = if v.is_supported(Path::new(DEFS_DIR)) {
              v.to_string()
            } else {
              format!("{v} - no layouts")
            };
            ui.radio_value(&mut self.session.version_override, Some(v), label);
          }
        }
      });
    });
  }

  fn overlays_menu(&mut self, ui: &mut egui::Ui) {
    ui.menu_button("Overlays", |ui| {
      self.world.render_world_object_menus(ui);
      ui.checkbox(
        &mut self.world.settings.tri_picker_enabled,
        "Collision triangle picker",
      );
      ui.checkbox(
        &mut self.world.settings.reposition_failsafe_enabled,
        "Collision reposition failsafe",
      );
      ui.separator();
      ui.menu_button("Position trail (30s)", |ui| {
        ui.checkbox(&mut self.world.settings.position_trail_enabled, "Enabled");
        ui.checkbox(
          &mut self.world.settings.position_trail_icons,
          "State change icons",
        );
        ui.separator();
        let color = &mut self.world.settings.position_trail_color;
        ui.radio_value(color, TrailColorMode::Speed, "Color by speed");
        ui.radio_value(
          color,
          TrailColorMode::MovementState,
          "Color by movement state",
        );
        ui.separator();
        ui.label("Icon key");
        icons::legend(ui);
      });
      ui.menu_button("Velocity vector", |ui| {
        let display = &mut self.world.settings.velocity_display;
        ui.radio_value(display, VelocityDisplay::Off, "Off");
        ui.radio_value(display, VelocityDisplay::Line, "Line");
        ui.radio_value(
          display,
          VelocityDisplay::Components,
          "Player-relative components",
        );
      });
      ui.checkbox(&mut self.world.settings.shot_path_enabled, "Beam shot path");
      ui.menu_button("Loading status", |ui| {
        let display = &mut self.world.settings.resource_name_display;
        ui.radio_value(display, ResourceNameDisplay::Disabled, "Disabled");
        ui.radio_value(display, ResourceNameDisplay::Hash, "Hash");
        ui.radio_value(display, ResourceNameDisplay::Path, "Path");
      });
    });
  }

  fn windows_menu(&mut self, ui: &mut egui::Ui) {
    let has_timeline = self
      .session
      .playback
      .as_ref()
      .is_some_and(|pb| !pb.is_growing());
    ui.menu_button("Windows", |ui| {
      ui.checkbox(&mut self.panels.show_globals, "Globals");
      ui.checkbox(&mut self.panels.objects.open, "Objects");
      ui.checkbox(&mut self.panels.show_raw_data, "Raw Data View");
      ui.checkbox(&mut self.panels.show_patterned, "Patterned AI States");
      ui.checkbox(&mut self.session.scripts.show_window, "Scripting");
      ui.add_enabled(
        has_timeline,
        egui::Checkbox::new(&mut self.world.settings.show_timeline, "Camera Timeline"),
      )
      .on_disabled_hover_text("Only available while playing back a finished recording");
      ui.checkbox(
        &mut self.world.settings.show_exact_camera_controls,
        "Camera Controls",
      );
    });
  }

  fn settings_menu(&mut self, ui: &mut egui::Ui) {
    ui.menu_button("Settings", |ui| {
      ui.menu_button("Frame limit", |ui| {
        for limit in FrameLimit::ALL {
          ui.radio_value(&mut self.results.frame_limit, limit, limit.label());
        }
      });
      ui.checkbox(
        &mut self.panels.inspector.exact_values,
        "Show exact floating point values",
      );
      ui.separator();
      if ui.button("Reload Definitions").clicked() {
        self.results.menu_actions.push(MenuAction::ReloadDefs);
      }
      if ui.button("Reload Scripts").clicked() {
        self.results.menu_actions.push(MenuAction::ReloadScripts);
      }
      ui.separator();
      ui.label(concat!("Prime Watch 3 version ", env!("CARGO_PKG_VERSION")));
      ui.hyperlink_to(
        "Github Releases",
        "https://github.com/MetroidPrimeModding/primewatch3/releases",
      );
    });
  }

  /// The game version and FPS counter, pinned to the end of the bar.
  fn status(&self, ui: &mut egui::Ui) {
    let version = match (self.session.version_override, self.session.detected_version) {
      (Some(v), _) => format!("{} (override)", v.id()),
      (None, Some(v)) => v.id().to_string(),
      (None, None) => format!("{}?", self.session.version.id()),
    };
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
      ui.label(format!("{} FPS", self.fps));
      ui.label(version);
    });
  }
}
