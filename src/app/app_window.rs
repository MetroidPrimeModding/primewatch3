//! wgpu + egui render state: window/surface/device setup and the per-frame
//! `render` pass (menu bar, world view, inspector windows, egui paint).

use std::error::Error;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::dpi::{LogicalPosition, LogicalSize, PhysicalSize};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::Window;

use crate::ctx::Ctx;
use crate::mem::game_version::GameVersion;
use crate::mem::globals::{get_main, get_memory_card, get_state_manager, get_tweak_player};
use crate::mem::live_reader::LiveReader;
use crate::mem::resource_names::ResourceNameDisplay;
use crate::ui_state;
use crate::world::renderer::{TrailColorMode, VelocityDisplay};

use super::Panels;
use super::icons;
use super::input::WorldViewInput;
use super::menu_action::MenuAction;
use super::patterned_window::{self, render_patterned_window};
use super::playback::{Playback, Update, live_bar};
use super::raw_data_view::render_raw_data_view;
use super::scripting::{AnchorAlign, CustomInspectorRow, WindowAnchor};
use super::session::{DEFS_DIR, Session};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) enum FrameLimit {
  Fps15,
  Fps30,
  #[default]
  Fps60,
  Fps120,
  Vsync,
  Unlimited,
}

impl FrameLimit {
  const ALL: [FrameLimit; 6] = [
    FrameLimit::Fps15,
    FrameLimit::Fps30,
    FrameLimit::Fps60,
    FrameLimit::Fps120,
    FrameLimit::Vsync,
    FrameLimit::Unlimited,
  ];

  fn label(self) -> &'static str {
    match self {
      FrameLimit::Fps15 => "15 fps",
      FrameLimit::Fps30 => "30 fps",
      FrameLimit::Fps60 => "60 fps",
      FrameLimit::Fps120 => "120 fps",
      FrameLimit::Vsync => "VSync",
      FrameLimit::Unlimited => "Unlimited",
    }
  }

  fn interval(self) -> Option<Duration> {
    let fps = match self {
      FrameLimit::Fps15 => 15.0,
      FrameLimit::Fps30 => 30.0,
      FrameLimit::Fps60 => 60.0,
      FrameLimit::Fps120 => 120.0,
      FrameLimit::Vsync | FrameLimit::Unlimited => return None,
    };
    Some(Duration::from_secs_f64(1.0 / fps))
  }

  /// Whether presenting must be allowed to run faster than the display refresh
  /// for this limit to be reachable (a 120 fps cap on a 60 Hz Fifo swapchain
  /// would otherwise be silently clamped).
  fn wants_uncapped_present(self) -> bool {
    matches!(self, FrameLimit::Fps120 | FrameLimit::Unlimited)
  }
}

/// What one frame's egui passes hand back to [`AppWindow::render`].
struct UiResults {
  menu_actions: Vec<MenuAction>,
  frame_limit: FrameLimit,
  world_view_size_pts: Option<egui::Vec2>,
  world_view_input: Option<WorldViewInput>,
}

/// wgpu + egui render state. Created in `resumed`, dropped when the app exits.
pub(super) struct AppWindow {
  pub(super) window: Arc<Window>,
  surface: wgpu::Surface<'static>,
  device: wgpu::Device,
  queue: wgpu::Queue,
  config: wgpu::SurfaceConfiguration,
  present_modes: Vec<wgpu::PresentMode>,
  pub(super) frame_limit: FrameLimit,
  next_frame: Instant,
  pub(super) egui_ctx: egui::Context,
  pub(super) egui_state: egui_winit::State,
  egui_renderer: egui_wgpu::Renderer,
  pub(super) world: crate::world::renderer::WorldRenderer,
  /// egui user-texture id for `world`'s colour target. `None` until the first
  /// `register_native_texture`; reused via `update_egui_texture_from_wgpu_texture`
  /// thereafter (that call rebuilds the bind group, so it survives target resize).
  world_texture: Option<egui::TextureId>,
  /// Last frame's "World" panel size in physical pixels — fed to
  /// `WorldRenderer::update` this frame (documented one-frame lag). Seeded with
  /// the initial target size.
  pub(super) world_view_px: (u32, u32),
  /// Last frame's drag/scroll over the "World" image — fed to [`super::input::InputState::plan`]
  /// this frame (same one-frame lag as `world_view_px`).
  pub(super) world_view_input: WorldViewInput,
  /// Last time the UI state was flushed to disk (see [`crate::ui_state`]).
  /// Re-saved at most once per [`ui_state::AUTOSAVE_INTERVAL`] from
  /// `App::redraw`, plus a final save in `App::exiting`.
  pub(super) last_ui_save: Instant,
  /// FPS counter shown at the end of the toolbar. `fps_window_start` /
  /// `fps_window_frames` accumulate over the current one-second window;
  /// `fps_display` is the last computed value (rounded to whole fps).
  fps_window_start: Instant,
  fps_window_frames: u32,
  fps_display: u32,
}

impl AppWindow {
  pub(super) fn new(event_loop: &ActiveEventLoop) -> Result<Self, Box<dyn Error>> {
    // Recreate the window at its last saved size/position (if any) *before*
    // `App::resumed` reinstalls the egui layout via `ui_state::load` — egui's window/area
    // positions are only meaningful relative to the viewport they were saved
    // against, so mismatching them here is what causes saved layouts to look
    // like they "moved" (egui clamps them back inside a smaller viewport).
    let geometry = ui_state::load_window_geometry();
    let size = geometry.as_ref().map(|g| g.size).unwrap_or((1200.0, 800.0));
    let mut attrs = Window::default_attributes()
      .with_title("Prime Watch 3")
      .with_inner_size(LogicalSize::new(size.0, size.1));
    if let Some(pos) = geometry.and_then(|g| g.position) {
      attrs = attrs.with_position(LogicalPosition::new(pos.0, pos.1));
    }
    let window = Arc::new(event_loop.create_window(attrs)?);

    let instance = wgpu::Instance::default();
    let surface = instance.create_surface(window.clone())?;

    let (adapter, device, queue) = pollster::block_on(async {
      let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
          compatible_surface: Some(&surface),
          ..Default::default()
        })
        .await?;
      let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor::default())
        .await?;
      Ok::<_, Box<dyn Error>>((adapter, device, queue))
    })?;

    let size = window.inner_size();
    let mut config = surface
      .get_default_config(&adapter, size.width.max(1), size.height.max(1))
      .ok_or("surface is not supported by the adapter")?;
    let caps = surface.get_capabilities(&adapter);
    let frame_limit = FrameLimit::default();
    config.present_mode = pick_present_mode(&caps.present_modes, frame_limit);
    if let Some(srgb) = caps.formats.iter().copied().find(|f| f.is_srgb()) {
      config.format = srgb;
    }
    surface.configure(&device, &config);

    let egui_ctx = egui::Context::default();
    egui_extras::install_image_loaders(&egui_ctx);
    egui_ctx.add_font_provider(Arc::new(
      egui_system_font_provider::SystemFontProvider::new(),
    ));
    let egui_state = egui_winit::State::new(
      egui_ctx.clone(),
      egui::ViewportId::ROOT,
      &*window,
      Some(window.scale_factor() as f32),
      None,
      Some(device.limits().max_texture_dimension_2d as usize),
    );
    let egui_renderer = egui_wgpu::Renderer::new(
      &device,
      config.format,
      egui_wgpu::RendererOptions::default(),
    );

    let world = crate::world::renderer::WorldRenderer::new(&device, (800, 600));

    Ok(Self {
      window,
      surface,
      device,
      queue,
      config,
      present_modes: caps.present_modes,
      frame_limit,
      next_frame: Instant::now(),
      egui_ctx,
      egui_state,
      egui_renderer,
      world,
      world_texture: None,
      world_view_px: (800, 600),
      world_view_input: WorldViewInput::default(),
      last_ui_save: Instant::now(),
      fps_window_start: Instant::now(),
      fps_window_frames: 0,
      fps_display: 0,
    })
  }

  pub(super) fn set_frame_limit(&mut self, limit: FrameLimit) {
    self.frame_limit = limit;
    self.config.present_mode = pick_present_mode(&self.present_modes, limit);
    self.surface.configure(&self.device, &self.config);
  }

  /// Schedules the next redraw: immediately when uncapped, otherwise once the
  /// frame interval has elapsed.
  pub(super) fn schedule_redraw(&self, event_loop: &ActiveEventLoop) {
    match self.frame_limit.interval() {
      Some(_) if Instant::now() < self.next_frame => {
        event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_frame));
      }
      _ => {
        event_loop.set_control_flow(ControlFlow::Poll);
        self.window.request_redraw();
      }
    }
  }

  /// Reconfigure the swapchain on window resize
  pub(super) fn resize(&mut self, size: PhysicalSize<u32>) {
    if size.width > 0 && size.height > 0 {
      self.config.width = size.width;
      self.config.height = size.height;
      self.surface.configure(&self.device, &self.config);
    }
    self.window.request_redraw();
  }

  /// Brings the world view and timeline into line with what is being played back, and loads its
  /// current frame into memory.
  pub(super) fn show_playback(&mut self, session: &mut Session) {
    // A recording in progress has no timeline yet.
    let finished = session.playback.as_ref().filter(|pb| !pb.is_growing());
    self
      .world
      .sync_timeline(finished.map(Playback::path), &mut session.toasts);
    if let Some(pb) = finished {
      self.world.apply_timeline(pb.position());
    }
    if self.world.set_scrubbing(session.playback.is_some()) {
      patterned_window::clear_history(&self.egui_ctx);
    }
    if let Some(playback) = &mut session.playback {
      match playback.load(&mut session.mem.data[..]) {
        Ok(update @ (Update::Opened | Update::Jumped)) => {
          // The trail otherwise sorts itself out by in-game time.
          if update == Update::Opened {
            self.world.clear_position_trail();
          }
          // Built up from consecutive frames.
          patterned_window::clear_history(&self.egui_ctx);
        }
        Ok(_) => {}
        Err(e) => session
          .toasts
          .error(format!("Failed to read recording: {e}")),
      }
    }
  }

  /// One frame: build the egui UI, render the 3D world, clear to black, paint
  /// egui.
  pub(super) fn render(&mut self, session: &mut Session, panels: &mut Panels) {
    let frame_start = Instant::now();
    if let Some(interval) = self.frame_limit.interval() {
      // Anchor to the previous deadline to avoid drift, but don't try to catch up after a stall.
      self.next_frame = (self.next_frame + interval).max(frame_start);
    }

    // FPS counter: count frames, recompute at most once per second.
    self.fps_window_frames += 1;
    let fps_elapsed = self.fps_window_start.elapsed().as_secs_f32();
    if fps_elapsed >= 1.0 {
      self.fps_display = (self.fps_window_frames as f32 / fps_elapsed).round() as u32;
      self.fps_window_start = Instant::now();
      self.fps_window_frames = 0;
    }

    let frame = match self.surface.get_current_texture() {
      wgpu::CurrentSurfaceTexture::Success(frame)
      | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
      wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
        self.surface.configure(&self.device, &self.config);
        return;
      }
      wgpu::CurrentSurfaceTexture::Timeout
      | wgpu::CurrentSurfaceTexture::Occluded
      | wgpu::CurrentSurfaceTexture::Validation => return,
    };

    let view = frame
      .texture
      .create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = self
      .device
      .create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("primewatch"),
      });

    // 3D world first, into its own offscreen target. Separate pass, same encoder + submit.
    self.world.render(&self.device, &self.queue, &mut encoder);

    // Register (first use / after resize) or reuse the egui user texture that
    // wraps the world's colour target.
    let world_texture = match self.world_texture {
      Some(id) => {
        self.egui_renderer.update_egui_texture_from_wgpu_texture(
          &self.device,
          self.world.color_view(),
          wgpu::FilterMode::Linear,
          id,
        );
        id
      }
      None => {
        let id = self.egui_renderer.register_native_texture(
          &self.device,
          self.world.color_view(),
          wgpu::FilterMode::Linear,
        );
        self.world_texture = Some(id);
        id
      }
    };

    let raw_input = self.egui_state.take_egui_input(&self.window);
    let egui_ctx = self.egui_ctx.clone();
    let mut ui_results = UiResults {
      menu_actions: Vec::new(),
      frame_limit: self.frame_limit,
      world_view_size_pts: None,
      world_view_input: None,
    };
    // Must be `run_ui`: `begin_pass`/`end_pass` skip egui's plugin pass hooks,
    // which leaves label text selection stuck in drag mode after a click.
    let mut full_output = egui_ctx.run_ui(raw_input, |_| {
      self.build_ui(&egui_ctx, world_texture, session, panels, &mut ui_results)
    });
    let UiResults {
      menu_actions,
      frame_limit: new_frame_limit,
      world_view_size_pts,
      world_view_input,
    } = ui_results;
    self.world_view_input = world_view_input.unwrap_or_default();

    self
      .egui_state
      .handle_platform_output(&self.window, full_output.platform_output);

    let tris = self
      .egui_ctx
      .tessellate(full_output.shapes, full_output.pixels_per_point);

    for (id, deltas) in &full_output.textures_delta.set {
      for delta in deltas {
        self
          .egui_renderer
          .update_texture(&self.device, &self.queue, *id, delta);
      }
    }

    let screen_desc = egui_wgpu::ScreenDescriptor {
      size_in_pixels: [self.config.width, self.config.height],
      pixels_per_point: full_output.pixels_per_point,
    };
    let user_cmd_bufs = self.egui_renderer.update_buffers(
      &self.device,
      &self.queue,
      &mut encoder,
      &tris,
      &screen_desc,
    );

    {
      let mut pass = encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
          label: Some("egui"),
          color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: &view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
              load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
              store: wgpu::StoreOp::Store,
            },
          })],
          depth_stencil_attachment: None,
          timestamp_writes: None,
          occlusion_query_set: None,
          multiview_mask: None,
        })
        .forget_lifetime();
      self.egui_renderer.render(&mut pass, &tris, &screen_desc);
    }

    for id in &full_output.textures_delta.free {
      self.egui_renderer.free_texture(id);
    }
    full_output.textures_delta.clear();

    self.queue.submit(
      user_cmd_bufs
        .into_iter()
        .chain(std::iter::once(encoder.finish())),
    );
    self.window.pre_present_notify();
    self.queue.present(frame);

    if new_frame_limit != self.frame_limit {
      self.set_frame_limit(new_frame_limit);
    }

    // Apply the menu actions collected during the egui pass
    for action in menu_actions {
      session.apply(action);
    }

    // Resize the offscreen target to match the "World" panel for the next frame
    // (documented one-frame lag).
    if let Some(sz) = world_view_size_pts {
      let ppp = full_output.pixels_per_point;
      let w = (sz.x * ppp).round().max(1.0) as u32;
      let h = (sz.y * ppp).round().max(1.0) as u32;
      self.world_view_px = (w, h);
      let _recreated = self.world.resize(&self.device, (w, h));
    }
  }

  /// Declares every egui widget for one pass. egui may run this twice in a frame
  /// to settle layout.
  fn build_ui(
    &mut self,
    egui_ctx: &egui::Context,
    world_texture: egui::TextureId,
    session: &mut Session,
    panels: &mut Panels,
    results: &mut UiResults,
  ) {
    let defs_loaded = session.defs_loaded;
    let ctx = if defs_loaded {
      Some(Ctx::new(&session.structs, &session.mem, session.version))
    } else {
      None
    };

    // --- menu bar --------------------------------------------------------------
    //
    // egui has no context-level `TopBottomPanel`, so the bar is
    // a top-anchored `Area` + `Frame::menu`. The render-config menus live on
    // `WorldRenderer::render_view_menu` / `render_world_object_menus`.
    if defs_loaded {
      egui::Area::new(egui::Id::unique("menu_bar"))
        .fixed_pos(egui::pos2(0.0, 0.0))
        .show(egui_ctx, |ui| {
          egui::Frame::menu(ui.style()).show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
              let attached = session.reader.as_ref().map_or(-1, |r| r.pid());

              let source_title = match (session.reader.as_ref(), session.playback.as_ref()) {
                (Some(_), Some(_)) => format!("Attached ({attached}, rewound)"),
                (Some(r), _) if r.is_synced() => format!("Attached ({attached}, frame sync)"),
                (Some(_), _) => format!("Attached ({attached}, polling)"),
                (None, Some(p)) => format!("Recording ({})", p.name()),
                (None, None) => "Detached".to_string(),
              };
              ui.menu_button(source_title, |ui| {
                ui.menu_button("Attach", |ui| {
                  if ui.button("Refresh").clicked() {
                    results.menu_actions.push(MenuAction::RefreshPids);
                  }
                  ui.separator();
                  for pid in session.pids.iter() {
                    if ui.button(format!("{pid}")).clicked() {
                      results.menu_actions.push(MenuAction::Attach(pid.as_u32()));
                    }
                  }
                });
                let (open, close) = match (session.reader.as_ref(), session.playback.as_ref()) {
                  (None, Some(_)) => (true, "Close recording"),
                  _ => (attached > 0, "Detach"),
                };
                if ui.add_enabled(open, egui::Button::new(close)).clicked() {
                  results.menu_actions.push(MenuAction::Detach);
                }
                let recording = session.reader.as_ref().and_then(LiveReader::recording);
                let (label, action) = match recording {
                  Some(_) => ("⏹ Stop recording", MenuAction::StopRecording),
                  None => ("⏺ Record…", MenuAction::StartRecording),
                };
                let record = ui.add_enabled(session.reader.is_some(), egui::Button::new(label));
                if record.clicked() {
                  results.menu_actions.push(action);
                }
                if ui.button("Load from file…").clicked() {
                  results.menu_actions.push(MenuAction::LoadFromFile);
                }
                ui.separator();
                ui.menu_button("Game version", |ui| {
                  let auto = match session.detected_version {
                    Some(v) => format!("Auto: {v}"),
                    None => format!("Auto: not detected, using {}", session.version),
                  };
                  ui.radio_value(&mut session.version_override, None, auto);
                  ui.separator();
                  for v in GameVersion::ALL {
                    let label = if v.is_supported(Path::new(DEFS_DIR)) {
                      v.to_string()
                    } else {
                      format!("{v} - no layouts")
                    };
                    ui.radio_value(&mut session.version_override, Some(v), label);
                  }
                });
              });

              let has_timeline = session.playback.as_ref().is_some_and(|pb| !pb.is_growing());
              ui.menu_button("View", |ui| self.world.render_view_menu(ui));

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

              ui.menu_button("Windows", |ui| {
                ui.checkbox(&mut panels.show_globals, "Globals");
                ui.checkbox(&mut panels.objects.open, "Objects");
                ui.checkbox(&mut panels.show_raw_data, "Raw Data View");
                ui.checkbox(&mut panels.show_patterned, "Patterned AI States");
                ui.checkbox(&mut session.scripts.show_window, "Scripting");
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

              ui.menu_button("Settings", |ui| {
                ui.menu_button("Frame limit", |ui| {
                  for limit in FrameLimit::ALL {
                    ui.radio_value(&mut results.frame_limit, limit, limit.label());
                  }
                });
                ui.checkbox(
                  &mut panels.inspector.exact_values,
                  "Show exact floating point values",
                );
                ui.separator();
                if ui.button("Reload Definitions").clicked() {
                  results.menu_actions.push(MenuAction::ReloadDefs);
                }
                if ui.button("Reload Scripts").clicked() {
                  results.menu_actions.push(MenuAction::ReloadScripts);
                }
              });

              let version = match (session.version_override, session.detected_version) {
                (Some(v), _) => format!("{} (override)", v.id()),
                (None, Some(v)) => v.id().to_string(),
                (None, None) => format!("{}?", session.version.id()),
              };
              // FPS counter, pinned to the end of the toolbar.
              ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(format!("{} FPS", self.fps_display));
                ui.label(version);
              });
            });
          });
        });

      // "Camera Controls" window
      if self.world.settings.show_exact_camera_controls {
        let mut open = true;
        egui::Window::new("Camera Controls")
          .resizable(false)
          .open(&mut open)
          .show(egui_ctx, |ui| self.world.render_camera_controls(ui));
        if !open {
          self.world.settings.show_exact_camera_controls = false;
        }
      }
    }

    // Not mid-drag, which would write on every frame of it.
    if !egui_ctx.input(|i| i.pointer.any_down()) {
      self.world.autosave_timeline(&mut session.toasts);
    }

    // --- NOT LOADED error panel -------------------------------------
    //
    // Only shown while defs are missing — it's a blocking error with a Reload
    // action. The former loaded-state "Prime Watch" window was pure noise; the
    // "Loaded N structs" confirmation is a toast now (`Session::new` / `ReloadDefs`).
    if !defs_loaded {
      egui::Window::new("NOT LOADED")
        .resizable(false)
        .collapsible(false)
        .show(egui_ctx, |ui| {
          ui.label("Script definitions are not currently loaded.");
          ui.label("These are required to function.");
          ui.label("Current error:");
          ui.label(session.defs_status.as_str());
          if ui.button("Reload").clicked() {
            results.menu_actions.push(MenuAction::ReloadDefs);
          }
        });
    }

    // --- the offscreen 3D target + screen-space text overlays ---------------
    //
    // Drawn as a full-window background: an `Area` in egui's background layer
    // pinned to the screen rect, so every `Window`/`Area` floats above it and the
    // camera look/zoom drag is picked up on any part of the view not covered by
    // another window (no more fighting a monitored-object window for the pointer).
    let mut world_view_input = WorldViewInput::default();
    let screen_rect = egui_ctx.content_rect();
    egui::Area::new(egui::Id::unique("world-background"))
      .order(egui::Order::Background)
      .fixed_pos(screen_rect.min)
      .show(egui_ctx, |ui| {
        ui.set_min_size(screen_rect.size());
        let avail = screen_rect.size();
        results.world_view_size_pts = Some(avail);
        // Sense drag/scroll on the image itself — this is the camera look/zoom
        // input (see `WorldViewInput`), consumed next frame by `InputState::plan`.
        // Primary drag orbits/looks; middle drag pans the detached camera.
        let resp = ui.add(
          egui::Image::new(egui::load::SizedTexture::new(world_texture, avail))
            .sense(egui::Sense::click_and_drag()),
        );
        let rect = resp.rect;
        if resp.dragged_by(egui::PointerButton::Primary)
          || resp.dragged_by(egui::PointerButton::Secondary)
        {
          let d = resp.drag_delta();
          world_view_input.drag = (d.x, d.y);
        }
        if resp.dragged_by(egui::PointerButton::Middle) {
          let d = resp.drag_delta();
          world_view_input.middle_drag = (d.x, d.y);
        }
        if resp.hovered() {
          world_view_input.scroll = ui.input(|i| i.smooth_scroll_delta.y);
        }
        // Pointer position over the image, in world-target physical pixels
        // (image-local, top-left origin) — drives the hovered-triangle pick.
        if let Some(p) = resp.hover_pos() {
          let ppp = ui.ctx().pixels_per_point();
          let local = (p - rect.min) * ppp;
          world_view_input.hover_pos = Some((local.x, local.y));
        }

        // Paint the queued overlays. `screen_pos` is in world-target physical pixels (Y-down,
        // already flipped by `getScreenspacePosFor*`); map it into the image
        // rect. Exact glyph centering is approximate — no shared font metrics.
        let (tw, th) = self.world_view_px;
        let sx = rect.width() / tw.max(1) as f32;
        let sy = rect.height() / th.max(1) as f32;
        let painter = ui.painter_at(rect);
        for ov in &self.world.icon_overlays {
          let pos = rect.min + egui::vec2(ov.screen_pos.x * sx, ov.screen_pos.y * sy);
          icons::paint(ui, rect, ov.icon, pos);
        }
        for ov in &self.world.text_overlays {
          let pos = rect.min + egui::vec2(ov.screen_pos.x * sx, ov.screen_pos.y * sy);
          painter.text(
            pos,
            egui::Align2::CENTER_CENTER,
            ov.text.as_str(),
            egui::FontId::proportional(13.0),
            egui::Color32::WHITE,
          );
        }
      });
    // A repeated pass sees no input events, so only the first has the real deltas.
    results.world_view_input.get_or_insert(world_view_input);

    // --- globals inspector --------------- -------------------------
    if let Some(ctx) = ctx.as_ref() {
      let mut globals_open = panels.show_globals;
      egui::Window::new("globals")
        .open(&mut globals_open)
        .show(egui_ctx, |ui| {
          egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
              if let Some(sm) = get_state_manager(ctx) {
                panels
                  .inspector
                  .render(ui, ctx, "g_stateManager", &sm, true);
              }
              if let Some(main) = get_main(ctx) {
                panels.inspector.render(ui, ctx, "g_main", &main, true);
              }
              if let Some(mc) = get_memory_card(ctx) {
                panels.inspector.render(ui, ctx, "gp_MemoryCard", &mc, true);
              }
              if let Some(tp) = get_tweak_player(ctx) {
                panels
                  .inspector
                  .render(ui, ctx, "gp_TweakPlayer", &tp, true);
              }
            });
        });
      panels.show_globals = globals_open;

      // --- Objects window + per-editor-ID watch windows --------------
      panels
        .objects
        .render(egui_ctx, ctx, &panels.inspector, &session.objects);

      if panels.show_patterned {
        render_patterned_window(egui_ctx, ctx, &session.objects, &mut panels.show_patterned);
      }
    }

    // --- Raw Data View --------------------------------------------
    if panels.show_raw_data {
      let mut open = true;
      egui::Window::new("Raw view")
        .open(&mut open)
        .show(egui_ctx, |ui| {
          render_raw_data_view(ui, &session.mem.data[..])
        });
      if !open {
        panels.show_raw_data = false;
      }
    }

    // --- Scripting: management window + the windows scripts built this frame ---
    if session.scripts.show_window {
      let mut open = true;
      egui::Window::new("Scripting")
        .open(&mut open)
        .show(egui_ctx, |ui| {
          ui.horizontal(|ui| {
            if ui.button("Reload").clicked() {
              results.menu_actions.push(MenuAction::ReloadScripts);
            }
            ui.label(format!("dir: {}", session.scripts.dir_display()));
          });
          if let Some(err) = session.scripts.scan_error.as_ref() {
            ui.colored_label(egui::Color32::RED, err);
          }
          if session.scripts.entries.is_empty() {
            ui.label("No .rhai scripts found.");
          }
          let mut enabled_changed = false;
          for script in session.scripts.entries.iter_mut() {
            ui.separator();
            if ui
              .checkbox(&mut script.enabled, &script.name)
              .on_hover_text(script.path.display().to_string())
              .changed()
            {
              enabled_changed = true;
            }
            if let Err(err) = &script.compiled {
              ui.colored_label(egui::Color32::RED, format!("compile error: {err}"));
            }
            if let Some(err) = &script.runtime_error {
              ui.colored_label(
                egui::Color32::from_rgb(0xFF, 0x99, 0x00),
                format!("runtime error: {err}"),
              );
            }
          }
          if enabled_changed {
            session.scripts.persist_enabled();
          }
        });
      if !open {
        session.scripts.show_window = false;
      }
    }

    if let Some(ctx) = ctx.as_ref() {
      for (i, sw) in session.script_windows.iter().enumerate() {
        let mut window = egui::Window::new(&sw.title)
          .id(egui::Id::unique(("script_window", i, sw.title.as_str())))
          .title_bar(sw.title_bar);
        if let Some(anchor) = sw.anchor {
          window = window.anchor(
            to_align2(anchor),
            egui::vec2(anchor.offset.0, anchor.offset.1),
          );
        }
        window.show(egui_ctx, |ui| {
          egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
              for row in &sw.rows {
                match row {
                  CustomInspectorRow::Instance { label, instance } => {
                    panels.inspector.render(ui, ctx, label, instance, true);
                  }
                  CustomInspectorRow::Text(text) => {
                    ui.label(text);
                  }
                }
              }
            });
        });
      }
    }

    // --- WorldStatus / PlayerStatus overlays, only while the memory parse is live.
    if let Some(ctx) = ctx.as_ref() {
      egui::Area::new(egui::Id::unique("world-status-host"))
        .fixed_pos(egui::pos2(0.0, 24.0))
        .show(egui_ctx, |ui| {
          self
            .world
            .render_status_windows(ctx, ui, panels.inspector.exact_values);
        });
    }

    if let Some(playback) = session.playback.as_mut() {
      let world = &mut self.world;
      let mut show_timeline = world.settings.show_timeline;
      if playback.seek_bar(
        egui_ctx,
        session.reader.is_some(),
        &mut show_timeline,
        |ui, frame, last| world.render_timeline(ui, frame, last),
      ) {
        results.menu_actions.push(MenuAction::GoLive);
      }
      self.world.settings.show_timeline = show_timeline;
    } else if let Some((_, recorded)) = session.reader.as_ref().and_then(LiveReader::recording)
      && let Some(frame) = live_bar(egui_ctx, recorded)
    {
      results.menu_actions.push(MenuAction::Rewind(frame));
    }

    // Ephemeral notifications, on top of everything else.
    session.toasts.ui(egui_ctx);
  }
}

fn pick_present_mode(supported: &[wgpu::PresentMode], limit: FrameLimit) -> wgpu::PresentMode {
  if limit.wants_uncapped_present() {
    for mode in [wgpu::PresentMode::Immediate, wgpu::PresentMode::Mailbox] {
      if supported.contains(&mode) {
        return mode;
      }
    }
  }
  wgpu::PresentMode::Fifo
}

/// [`WindowAnchor`] -> `egui::Align2`. Kept here rather than in `scripting`
/// so that module stays free of an `egui` dependency.
fn to_align2(anchor: WindowAnchor) -> egui::Align2 {
  fn conv(a: AnchorAlign) -> egui::Align {
    match a {
      AnchorAlign::Min => egui::Align::Min,
      AnchorAlign::Center => egui::Align::Center,
      AnchorAlign::Max => egui::Align::Max,
    }
  }
  egui::Align2([conv(anchor.align.0), conv(anchor.align.1)])
}
