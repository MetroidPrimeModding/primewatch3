//! Application shell: winit event loop + wgpu device/surface + the egui UI.
//!
//! Frame order: accumulate input -> per-frame memory parse ->
//! walk the live object list -> build the egui UI -> render the 3D world -> paint
//! egui. winit is event-driven, so input is accumulated from `WindowEvent`s and
//! consumed at the top of `RedrawRequested`.

mod app_window;
mod fsm_diagram;
mod fsm_layout;
mod icons;
mod input;
mod menu_action;
mod menu_bar;
mod objects_window;
mod patterned_window;
mod playback;
mod raw_data_view;
mod scripting;
mod scripting_windows;
mod session;
pub(crate) mod settings;
mod state_history;

use std::error::Error;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::PhysicalKey;
use winit::window::WindowId;

use crate::ctx::Ctx;
use crate::inspector::Inspector;
use crate::ui_state;

use app_window::AppWindow;
use input::InputState;
use objects_window::ObjectsWindow;
use session::Session;
pub(crate) use session::{DEFS_DIR, load_defs};

/// Build the event loop and run the app.
pub fn run() -> Result<(), Box<dyn Error>> {
  let event_loop = EventLoop::new()?;
  // Ctrl+C and friends must go through a normal exit so the watchpoints get cleared.
  #[cfg(any(target_os = "linux", windows))]
  dolphin_capture::stop::install_handlers(None);
  let mut app = App::new();
  event_loop.run_app(&mut app)?;
  Ok(())
}

/// Which windows are open, and what they remember between frames.
struct Panels {
  inspector: Inspector,
  objects: ObjectsWindow,
  show_globals: bool,
  show_raw_data: bool,
  show_patterned: bool,
}

impl Default for Panels {
  fn default() -> Self {
    Self {
      inspector: Inspector::new(),
      objects: ObjectsWindow::default(),
      show_globals: true,
      show_raw_data: false,
      show_patterned: false,
    }
  }
}

struct App {
  session: Session,
  panels: Panels,
  input: InputState,
  last_frame: Instant,
  /// Render state — `None` until `resumed` (Wayland/macOS require deferred creation).
  window: Option<AppWindow>,
}

impl App {
  fn new() -> Self {
    Self {
      session: Session::new(),
      panels: Panels::default(),
      input: InputState::default(),
      last_frame: Instant::now(),
      window: None,
    }
  }

  /// One `RedrawRequested`: consume accumulated input, refresh memory, walk the
  /// object list, update + render the world, paint egui
  fn redraw(&mut self) {
    self.session.poll_dolphin_connection();

    // Real time since the last redraw, clamped so a stall (e.g. a dragged
    // window) can't fling the camera on the next frame; feeds `input.plan`
    // so held-key camera motion is frame-rate independent.
    let now = Instant::now();
    let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.25);
    self.last_frame = now;

    let App {
      session,
      panels,
      input,
      window: Some(window),
      ..
    } = self
    else {
      return;
    };

    session.advance(dt);
    window.show_playback(session);
    session.update_version();
    session.script_windows.clear();

    if session.defs_loaded {
      let wants_kb = window.egui_ctx.egui_wants_keyboard_input();
      let plan = input.plan(
        wants_kb,
        window.world.settings.camera_mode,
        window.world_view_input,
        dt,
      );

      for (i, &rec) in plan.ghost_record.iter().enumerate() {
        if rec {
          window.world.record_player_ghost(i);
        }
      }
      for (i, &clr) in plan.ghost_clear.iter().enumerate() {
        if clr {
          window.world.clear_player_ghost(i);
        }
      }
      let (mf, mr, mu) = plan.detached_move;
      if mf != 0.0 || mr != 0.0 || mu != 0.0 {
        window.world.move_detached_camera(mf, mr, mu);
      }

      session.update_objects();
      window.world.update(
        &Ctx::new(&session.structs, &session.mem, session.version),
        &plan.world_input,
        window.world_view_px,
        &session.objects,
        &panels.objects.highlighted(),
      );
      session.run_scripts();
    }

    window.render(session, panels);

    // Flush periodically so a crash doesn't lose UI state (the authoritative
    // save is in `exiting`).
    if window.last_ui_save.elapsed() >= ui_state::AUTOSAVE_INTERVAL {
      window.last_ui_save = Instant::now();
      self.save_ui_state();
    }
  }

  /// Accumulate one `WindowEvent` into [`InputState`] (called after egui has had
  /// its chance to claim the event).
  fn accumulate_input(&mut self, event: &WindowEvent) {
    match event {
      WindowEvent::KeyboardInput { event, .. } => {
        if let PhysicalKey::Code(code) = event.physical_key {
          match event.state {
            ElementState::Pressed => {
              self.input.keys_down.insert(code);
            }
            ElementState::Released => {
              self.input.keys_down.remove(&code);
            }
          }
        }
      }
      WindowEvent::ModifiersChanged(m) => self.input.modifiers = m.state(),
      WindowEvent::Focused(false) => {
        // Drop held keys so nothing sticks while unfocused.
        self.input.keys_down.clear();
      }
      _ => {}
    }
  }
}

impl ApplicationHandler for App {
  fn resumed(&mut self, event_loop: &ActiveEventLoop) {
    if self.window.is_some() {
      return;
    }
    match AppWindow::new(event_loop) {
      Ok(mut window) => {
        // Restore window positions/sizes, collapsed/scroll state, and settings
        // from the last run.
        if let Some(settings) = ui_state::load(&window.egui_ctx) {
          self.apply_settings(&mut window, &settings);
        }
        window.window.request_redraw();
        self.window = Some(window);
      }
      Err(err) => {
        eprintln!("Failed to create window: {err}");
        event_loop.exit();
      }
    }
  }

  fn window_event(
    &mut self,
    event_loop: &ActiveEventLoop,
    _window_id: WindowId,
    event: WindowEvent,
  ) {
    // Route to egui first so it can claim the event
    if let Some(window) = self.window.as_mut() {
      let _ = window.egui_state.on_window_event(&window.window, &event);
    } else {
      return;
    }

    self.accumulate_input(&event);

    match event {
      WindowEvent::CloseRequested => event_loop.exit(),
      WindowEvent::Resized(size) => {
        if let Some(window) = self.window.as_mut() {
          window.resize(size);
        }
      }
      WindowEvent::ScaleFactorChanged { .. } => {
        if let Some(window) = self.window.as_ref() {
          window.window.request_redraw();
        }
      }
      WindowEvent::RedrawRequested => self.redraw(),
      _ => {}
    }
  }

  fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
    #[cfg(any(target_os = "linux", windows))]
    if dolphin_capture::stop::requested() {
      event_loop.exit();
    }
    if let Some(window) = self.window.as_ref() {
      window.schedule_redraw(event_loop);
    }
  }

  fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
    // Leaving the watchpoints armed crashes Dolphin.
    self.session.close_reader();
    self.save_ui_state();
    if let Some(window) = self.window.as_mut() {
      window.world.flush_timeline();
    }
    // egui-winit's Wayland clipboard borrows the display, which `run_app` closes on return:
    // dropping the window any later is a use-after-free.
    self.window = None;
  }
}
