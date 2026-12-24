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
mod objects_window;
mod patterned_window;
mod playback;
mod raw_data_view;
mod scripting;
pub(crate) mod settings;
mod state_history;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::error::Error;
use std::path::Path;
use std::time::{Duration, Instant};
use sysinfo::Pid;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::PhysicalKey;
use winit::window::WindowId;

use crate::ctx::Ctx;
use crate::inspector::Inspector;
use crate::mem::dolphin_memory::DolphinMemoryAccess;
use crate::mem::game_memory::GameMemory;
use crate::mem::game_object_utils::{TUniqueID, get_all_objects};
use crate::mem::game_version::GameVersion;
use crate::mem::live_reader::{LiveReader, Saved};
use crate::object_filter::ObjectFilter;
use crate::structs::prime_structs::{GameInstance, GameStructs};
use crate::toast::Toasts;
use crate::ui_state;

use crate::app::scripting::{CustomInspectorWindow, ScriptManager};
use app_window::AppWindow;
use input::InputState;
use objects_window::WatchedEditorId;
use playback::{Playback, Update};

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

/// The mutable game/UI state `AppWindow::render` needs from the owning [`App`].
/// Handed in by reference so the wgpu/egui render state and the game state stay
/// separate fields (no `App`-owns-`AppWindow`-owns-`App` cycle).
struct FrameState<'a> {
  dolphin: &'a mut DolphinMemoryAccess,
  reader: &'a mut Option<LiveReader>,
  /// With a `reader` too, the view is rewound from live into its recording.
  playback: &'a mut Option<Playback>,
  mem: &'a mut GameMemory,
  structs: &'a mut GameStructs,
  /// The revision this frame was read as: `version_override`, else `detected_version`.
  version: GameVersion,
  detected_version: Option<GameVersion>,
  version_override: &'a mut Option<GameVersion>,
  defs_loaded: &'a mut bool,
  status_text: &'a mut String,
  toasts: &'a mut Toasts,
  pids: &'a mut Vec<Pid>,
  show_raw_data_view: &'a mut bool,
  show_patterned_window: &'a mut bool,
  show_globals_window: &'a mut bool,
  show_objects_window: &'a mut bool,
  inspector: &'a mut Inspector,
  objects: &'a BTreeMap<TUniqueID, GameInstance>,
  /// Per-editor-ID watch windows.
  editor_ids_to_watch: &'a mut Vec<WatchedEditorId>,
  show_active_in_table_only: &'a mut bool,
  table_hovered_uid: &'a mut u16,
  object_filter: &'a mut ObjectFilter,
  unknown_vtables: &'a mut BTreeSet<u32>,
  /// Cleared on any explicit attach/detach/load-from-file so a manual detach
  /// doesn't trigger the auto-reconnect scan meant for a natural disconnect.
  awaiting_dolphin_reconnect: &'a mut bool,
  scripts: &'a mut ScriptManager,
  /// Windows built by the frame's script run (in [`App::redraw`]); drawn by
  /// `AppWindow::render` with the normal inspector.
  script_windows: &'a [CustomInspectorWindow],
}

fn report_recording(result: std::io::Result<Saved>, toasts: &mut Toasts) {
  match result {
    Ok(Saved { frames: 0, .. }) => toasts.info("Recording stopped before any frame arrived"),
    Ok(Saved { path, frames }) => {
      println!("Recorded {frames} frames to {}", path.display());
      toasts.info(format!("Recorded {frames} frames to {}", path.display()));
    }
    Err(e) => {
      eprintln!("Recording failed: {e}");
      toasts.error(format!("Recording failed: {e}"));
    }
  }
}

/// Detaches, reporting on any recording this cuts off.
fn close_reader(reader: &mut Option<LiveReader>, toasts: &mut Toasts) {
  if let Some(result) = reader.take().and_then(LiveReader::close) {
    report_recording(result, toasts);
  }
}

/// Stops following a recording that has ended, keeping the view where it was.
fn finish_following(playback: &mut Option<Playback>, toasts: &mut Toasts) {
  if let Some(Err(e)) = playback.as_mut().map(Playback::finish_following) {
    toasts.error(format!("Failed to read recording: {e}"));
    *playback = None;
  }
}

struct App {
  /// Local MEM1 snapshot, refreshed each frame from `dolphin`.
  mem: GameMemory,
  /// Only used to find Dolphin processes; `reader` does the reading.
  dolphin: DolphinMemoryAccess,
  reader: Option<LiveReader>,
  playback: Option<Playback>,
  structs: GameStructs,
  detected_version: Option<GameVersion>,
  version_override: Option<GameVersion>,
  /// Live object list, walked off `g_stateManager` once per frame
  objects: BTreeMap<TUniqueID, GameInstance>,
  defs_loaded: bool,
  // todo: this may not be necessary anymore?
  // or at least should be renamed
  status_text: String,
  dolphin_pids: Vec<Pid>,
  show_raw_data_view: bool,
  show_patterned_window: bool,
  show_globals_window: bool,
  show_objects_window: bool,
  inspector: Inspector,
  editor_ids_to_watch: Vec<WatchedEditorId>,
  show_active_in_table_only: bool,
  table_hovered_uid: u16,
  object_filter: ObjectFilter,
  unknown_vtables: BTreeSet<u32>,
  awaiting_dolphin_reconnect: bool,
  last_dolphin_poll: Instant,
  last_frame: Instant,
  toasts: Toasts,
  input: InputState,
  /// Render state — `None` until `resumed` (Wayland/macOS require deferred creation).
  window: Option<AppWindow>,
  scripts: ScriptManager,
}

/// `.bs` files and per-revision layouts, relative to the working directory (shipped next
/// to the binary in releases).
pub(super) const DEFS_DIR: &str = "prime_defs";

/// Replaces `structs` with `DEFS_DIR` resolved for `version` (a fresh registry, so
/// removed `.bs` entries don't linger), returning a status line.
pub(super) fn load_defs(structs: &mut GameStructs, version: GameVersion) -> Result<String, String> {
  let mut fresh = GameStructs::new_empty();
  fresh.load_from_dir(DEFS_DIR, version)?;
  *structs = fresh;
  Ok(format!(
    "Loaded {} structs and {} enums ({} layouts)",
    structs.structs.len(),
    structs.enums.len(),
    structs.layout_version.id()
  ))
}

impl App {
  fn new() -> Self {
    let mut mem = GameMemory::new();
    let mut dolphin = DolphinMemoryAccess::new();
    let mut reader = None;
    let mut toasts = Toasts::default();

    let mut structs = GameStructs::new_empty();
    let (defs_loaded, status_text) = match load_defs(&mut structs, GameVersion::default()) {
      Ok(text) => {
        println!("{text}");
        (true, text)
      }
      Err(err) => {
        println!("Error loading structs: {err}");
        (false, err)
      }
    };

    // Offline dump path: auto-load
    // `./mem1.raw` when it sits next to the binary. A later live memcpy simply
    // overwrites it; a missing/short file is not fatal.
    if std::path::Path::new("./mem1.raw").exists() {
      match mem.load_from_file("./mem1.raw") {
        Ok(()) => println!("Loaded ./mem1.raw"),
        Err(err) => {
          eprintln!("Failed to load ./mem1.raw: {err}");
          toasts.error(format!("Failed to load ./mem1.raw: {err}"));
        }
      }
    }

    // Auto-attach only when exactly one Dolphin is running
    let pids = dolphin.get_dolphin_pids();
    if pids.len() == 1 {
      let pid = pids[0].as_u32() as i32;
      match LiveReader::attach(pid) {
        Ok(r) => {
          reader = Some(r);
          println!("Attached to Dolphin pid {pid}");
        }
        Err(e) => {
          eprintln!("Failed to attach to Dolphin pid {pid}: {e}");
          toasts.error(format!("Failed to attach to Dolphin pid {pid}: {e}"));
        }
      }
    } else if pids.len() > 1 {
      println!("{} Dolphin processes found; not auto-attaching", pids.len());
    }

    if defs_loaded {
      toasts.info(&status_text);
    }

    // Discover + compile `./scripts/*.rhai`.
    let scripts = ScriptManager::new();

    Self {
      mem,
      dolphin,
      reader,
      playback: None,
      structs,
      detected_version: None,
      version_override: None,
      objects: BTreeMap::new(),
      defs_loaded,
      status_text,
      dolphin_pids: pids,
      toasts,
      show_raw_data_view: false,
      show_patterned_window: false,
      show_globals_window: true,
      show_objects_window: true,
      inspector: Inspector::new(),
      editor_ids_to_watch: Vec::new(),
      show_active_in_table_only: true,
      table_hovered_uid: 0xFFFF,
      object_filter: ObjectFilter::default(),
      unknown_vtables: BTreeSet::new(),
      awaiting_dolphin_reconnect: true,
      last_dolphin_poll: Instant::now(),
      last_frame: Instant::now(),
      input: InputState::default(),
      window: None,
      scripts,
    }
  }

  /// Once per `DOLPHIN_POLL_INTERVAL`: notice a Dolphin process that exited on
  /// its own and, while awaiting reconnect, rescan for a single Dolphin
  /// instance to auto-attach to (same rule as the startup auto-attach).
  const DOLPHIN_POLL_INTERVAL: Duration = Duration::from_secs(5);

  fn poll_dolphin_connection(&mut self) {
    if self.last_dolphin_poll.elapsed() < Self::DOLPHIN_POLL_INTERVAL {
      return;
    }
    self.last_dolphin_poll = Instant::now();

    if let Some(reader) = self.reader.as_mut() {
      if !self.dolphin.is_process_alive(reader.pid()) || !reader.is_running() {
        println!("Lost Dolphin; scanning for a new instance");
        close_reader(&mut self.reader, &mut self.toasts);
        finish_following(&mut self.playback, &mut self.toasts);
        self
          .toasts
          .info("Dolphin disconnected; scanning for a new instance...");
        self.awaiting_dolphin_reconnect = true;
      }
      return;
    }

    if !self.awaiting_dolphin_reconnect {
      return;
    }

    self.dolphin_pids = self.dolphin.get_dolphin_pids();
    if self.dolphin_pids.len() == 1 {
      let pid = self.dolphin_pids[0].as_u32() as i32;
      match LiveReader::attach(pid) {
        Ok(r) => {
          self.reader = Some(r);
          println!("Reattached to Dolphin pid {pid}");
          self.toasts.info(format!("Reattached to Dolphin pid {pid}"));
          self.awaiting_dolphin_reconnect = false;
        }
        Err(e) => eprintln!("Failed to reattach to Dolphin pid {pid}: {e}"),
      }
    }
  }

  /// One `RedrawRequested`: consume accumulated input, refresh memory, walk the
  /// object list, update + render the world, paint egui
  fn redraw(&mut self) {
    self.poll_dolphin_connection();

    // Real time since the last redraw, clamped so a stall (e.g. a dragged
    // window) can't fling the camera on the next frame; feeds `input.plan`
    // so held-key camera motion is frame-rate independent.
    let now = Instant::now();
    let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.25);
    self.last_frame = now;

    let App {
      window,
      mem,
      dolphin,
      reader,
      playback,
      structs,
      detected_version,
      version_override,
      objects,
      defs_loaded,
      status_text,
      toasts,
      dolphin_pids: pids,
      show_raw_data_view,
      show_patterned_window,
      show_globals_window,
      show_objects_window,
      inspector,
      editor_ids_to_watch,
      show_active_in_table_only,
      table_hovered_uid,
      object_filter,
      unknown_vtables,
      awaiting_dolphin_reconnect,
      input,
      last_dolphin_poll: _,
      last_frame: _,
      scripts,
    } = self;
    let Some(window) = window.as_mut() else {
      return;
    };

    // Populated by the per-frame script run below; borrowed by `FrameState`.
    let mut script_windows: Vec<CustomInspectorWindow> = Vec::new();

    if let Some(result) = reader.as_mut().and_then(LiveReader::poll_recording) {
      report_recording(result, toasts);
      finish_following(playback, toasts);
    }
    if let (Some(pb), Some(reader)) = (playback.as_mut(), reader.as_ref())
      && let Some((_, recorded)) = reader.recording()
    {
      match pb.follow_to(recorded) {
        Ok(true) => reader.cut_recording(),
        Ok(false) => {}
        Err(e) => {
          toasts.error(format!("Failed to read recording: {e}"));
          *playback = None;
        }
      }
    }
    if let Some(pb) = playback.as_mut() {
      pb.tick(dt);
      if pb.caught_up() {
        *playback = None;
      }
    }

    // While rewound or detached the last image shown stays.
    if *defs_loaded
      && playback.is_none()
      && let Some(reader) = reader
    {
      reader.take_latest(&mut mem.data);
    }
    // A recording in progress has no timeline yet.
    let finished = playback.as_ref().filter(|pb| !pb.is_growing());
    window
      .world
      .sync_timeline(finished.map(Playback::path), toasts);
    if let Some(pb) = finished {
      window.world.apply_timeline(pb.position());
    }
    if window.world.set_scrubbing(playback.is_some()) {
      patterned_window::clear_history(&window.egui_ctx);
    }
    if let Some(playback) = playback {
      match playback.load(&mut mem.data[..]) {
        Ok(update @ (Update::Opened | Update::Jumped)) => {
          // The trail otherwise sorts itself out by in-game time.
          if update == Update::Opened {
            window.world.clear_position_trail();
          }
          // Built up from consecutive frames.
          patterned_window::clear_history(&window.egui_ctx);
        }
        Ok(_) => {}
        Err(e) => toasts.error(format!("Failed to read recording: {e}")),
      }
    }

    let detected = GameVersion::detect(mem);
    if detected != *detected_version {
      *detected_version = detected;
      if let Some(v) = detected {
        println!("Detected {v}");
        if !v.is_supported(Path::new(DEFS_DIR)) && version_override.is_none() {
          toasts.error(format!(
            "Detected {v}: no decomp layouts for it yet, so struct offsets are {}'s and some values may be wrong",
            v.layout_version(Path::new(DEFS_DIR)).id()
          ));
        }
      }
    }
    // Until a disc is detected, fall back to the revision every offset was written against.
    let version = version_override.or(detected).unwrap_or_default();
    if *defs_loaded && version != structs.version {
      match load_defs(structs, version) {
        Ok(text) => {
          println!("{text}");
          *status_text = text;
        }
        Err(err) => {
          eprintln!("Error loading structs: {err}");
          toasts.error(format!("Failed to load definitions for {version}: {err}"));
          *defs_loaded = false;
          *status_text = err;
        }
      }
    }

    if *defs_loaded {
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

      // Walk the live object list, then update the world.
      let ctx = Ctx::new(structs, mem, version);
      *objects = get_all_objects(&ctx);
      let viewport = window.world_view_px;
      // The world highlight set: the uid the "Objects"
      // table row cursor is over, plus every watched editor ID's last-known uid.
      let mut highlighted: HashSet<u16> = HashSet::new();
      if *table_hovered_uid != 0xFFFF {
        highlighted.insert(*table_hovered_uid);
      }
      for watch in editor_ids_to_watch.iter() {
        highlighted.insert(watch.last_known_uid);
      }
      window
        .world
        .update(&ctx, &plan.world_input, viewport, objects, &highlighted);

      // Run every enabled `*.rhai` script against this frame's live memory; the
      // windows they build are drawn by `AppWindow::render`.
      script_windows = scripts.run_frame(&ctx, objects);
    }

    // `objects` is walked above and consumed (by `&`) by `world.update`
    let mut fs = FrameState {
      dolphin,
      reader,
      playback,
      mem,
      structs,
      version,
      detected_version: *detected_version,
      version_override,
      defs_loaded,
      status_text,
      toasts,
      pids,
      show_raw_data_view,
      show_patterned_window,
      show_globals_window,
      show_objects_window,
      inspector,
      objects: &*objects,
      editor_ids_to_watch,
      show_active_in_table_only,
      table_hovered_uid,
      object_filter,
      unknown_vtables,
      awaiting_dolphin_reconnect,
      scripts,
      script_windows: &script_windows,
    };
    window.render(&mut fs);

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
    close_reader(&mut self.reader, &mut self.toasts);
    self.save_ui_state();
    if let Some(window) = self.window.as_mut() {
      window.world.flush_timeline();
    }
    // egui-winit's Wayland clipboard borrows the display, which `run_app` closes on return:
    // dropping the window any later is a use-after-free.
    self.window = None;
  }
}
