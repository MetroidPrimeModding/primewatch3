//! User-configurable settings persisted across runs alongside the egui layout
//! (see [`crate::ui_state`]).

use serde::{Deserialize, Serialize};

use super::App;
use super::app_window::{AppWindow, FrameLimit};
use crate::world::renderer::WorldSettings;

/// `#[serde(default)]` throughout, so a file saved by an older build (missing
/// fields) still loads with the rest of its settings intact.
#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
  world: WorldSettings,
  frame_limit: FrameLimit,
  show_raw_data_view: bool,
  show_patterned_window: bool,
  show_globals_window: bool,
  show_objects_window: bool,
  exact_values: bool,
  show_active_in_table_only: bool,
  show_scripting: bool,
}

impl Default for Settings {
  fn default() -> Self {
    Self {
      world: WorldSettings::default(),
      frame_limit: FrameLimit::default(),
      show_raw_data_view: false,
      show_patterned_window: false,
      show_globals_window: true,
      show_objects_window: true,
      exact_values: false,
      show_active_in_table_only: true,
      show_scripting: false,
    }
  }
}

impl App {
  pub(super) fn settings(&self, window: &AppWindow) -> Settings {
    Settings {
      world: window.world.user_settings(),
      frame_limit: window.frame_limit,
      show_raw_data_view: self.panels.show_raw_data,
      show_patterned_window: self.panels.show_patterned,
      show_globals_window: self.panels.show_globals,
      show_objects_window: self.panels.objects.open,
      exact_values: self.panels.inspector.exact_values,
      show_active_in_table_only: self.panels.objects.show_active_only,
      show_scripting: self.session.scripts.show_window,
    }
  }

  pub(super) fn apply_settings(&mut self, window: &mut AppWindow, s: &Settings) {
    window.world.apply_settings(&s.world);
    if s.frame_limit != window.frame_limit {
      window.set_frame_limit(s.frame_limit);
    }
    self.panels.show_raw_data = s.show_raw_data_view;
    self.panels.show_patterned = s.show_patterned_window;
    self.panels.show_globals = s.show_globals_window;
    self.panels.objects.open = s.show_objects_window;
    self.panels.inspector.exact_values = s.exact_values;
    self.panels.objects.show_active_only = s.show_active_in_table_only;
    self.session.scripts.show_window = s.show_scripting;
  }

  pub(super) fn save_ui_state(&self) {
    if let Some(window) = self.window.as_ref() {
      crate::ui_state::save(&window.egui_ctx, &window.window, &self.settings(window));
    }
  }
}
