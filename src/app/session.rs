//! Where the memory being viewed comes from (live Dolphin, a recording or a dump), and
//! everything read out of it.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use sysinfo::Pid;

use super::playback::Playback;
use super::scripting::{CustomInspectorWindow, ScriptManager};
use crate::ctx::Ctx;
use crate::mem::dolphin_memory::DolphinMemoryAccess;
use crate::mem::game_memory::GameMemory;
use crate::mem::game_object_utils::{TUniqueID, get_all_objects};
use crate::mem::game_version::GameVersion;
use crate::mem::live_reader::{LiveReader, Saved};
use crate::mem::reencode::Reencode;
use crate::structs::prime_structs::{GameInstance, GameStructs};
use crate::toast::Toasts;
use crate::world::renderer::sidecar_path;

/// `.bs` files and per-revision layouts, relative to the working directory (shipped next
/// to the binary in releases).
pub const DEFS_DIR: &str = "prime_defs";

/// Replaces `structs` with `DEFS_DIR` resolved for `version` (a fresh registry, so
/// removed `.bs` entries don't linger), returning a status line.
pub fn load_defs(structs: &mut GameStructs, version: GameVersion) -> Result<String, String> {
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

pub struct Session {
  /// MEM1 snapshot, refreshed each frame from `reader` or `playback`.
  pub mem: GameMemory,
  /// Only used to find Dolphin processes; `reader` does the reading.
  dolphin: DolphinMemoryAccess,
  pub pids: Vec<Pid>,
  pub reader: Option<LiveReader>,
  /// With a `reader` too, the view is rewound from live into its recording.
  pub playback: Option<Playback>,
  pub reencode: Option<Reencode>,
  /// Cleared on any explicit attach/detach/load-from-file so a manual detach
  /// doesn't trigger the auto-reconnect scan meant for a natural disconnect.
  pub awaiting_reconnect: bool,
  last_dolphin_poll: Instant,

  pub structs: GameStructs,
  pub defs_loaded: bool,
  /// The outcome of the last definitions load.
  pub defs_status: String,
  /// The revision last loaded for, successfully or not, so a failure isn't retried every frame.
  defs_attempted: GameVersion,
  /// The revision this frame was read as: `version_override`, else `detected_version`.
  pub version: GameVersion,
  pub detected_version: Option<GameVersion>,
  pub version_override: Option<GameVersion>,

  /// Live object list, walked off `g_stateManager` once per frame
  pub objects: BTreeMap<TUniqueID, GameInstance>,
  pub scripts: ScriptManager,
  /// Windows built by this frame's script run.
  pub script_windows: Vec<CustomInspectorWindow>,
  pub toasts: Toasts,
}

impl Session {
  pub fn new() -> Self {
    let mut mem = GameMemory::new();
    let mut dolphin = DolphinMemoryAccess::new();
    let mut reader = None;
    let mut toasts = Toasts::default();

    let mut structs = GameStructs::new_empty();
    let (defs_loaded, defs_status) = match load_defs(&mut structs, GameVersion::default()) {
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
    // `captures/prime1/GM8E01_00/mem1.raw` when it's under the working directory. A later live memcpy
    // simply overwrites it; a missing/short file is not fatal.
    const DUMP: &str = "./captures/prime1/GM8E01_00/mem1.raw";
    if Path::new(DUMP).exists() {
      match mem.load_from_file(DUMP) {
        Ok(()) => println!("Loaded {DUMP}"),
        Err(err) => {
          eprintln!("Failed to load {DUMP}: {err}");
          toasts.error(format!("Failed to load {DUMP}: {err}"));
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
      toasts.info(&defs_status);
    }

    Self {
      mem,
      dolphin,
      pids,
      reader,
      playback: None,
      reencode: None,
      awaiting_reconnect: true,
      last_dolphin_poll: Instant::now(),
      structs,
      defs_loaded,
      defs_status,
      defs_attempted: GameVersion::default(),
      version: GameVersion::default(),
      detected_version: None,
      version_override: None,
      objects: BTreeMap::new(),
      // Discover + compile `./scripts/*.rhai`.
      scripts: ScriptManager::new(),
      script_windows: Vec::new(),
      toasts,
    }
  }

  pub fn report_recording(&mut self, result: std::io::Result<Saved>) {
    match result {
      Ok(Saved { frames: 0, .. }) => self
        .toasts
        .info("Recording stopped before any frame arrived"),
      Ok(Saved { path, frames }) => {
        println!("Recorded {frames} frames to {}", path.display());
        self
          .toasts
          .info(format!("Recorded {frames} frames to {}", path.display()));
      }
      Err(e) => {
        eprintln!("Recording failed: {e}");
        self.toasts.error(format!("Recording failed: {e}"));
      }
    }
  }

  fn poll_reencode(&mut self) {
    let Some(result) = self.reencode.as_mut().and_then(Reencode::poll) else {
      return;
    };
    let Some(job) = self.reencode.take() else {
      return;
    };
    match result {
      Ok(Some(sizes)) => {
        let mib = |bytes: u64| bytes as f64 / f64::from(1 << 20);
        let text = format!(
          "Re-encoded to {}: {:.1} MiB, was {:.1} MiB",
          job.output().display(),
          mib(sizes.after),
          mib(sizes.before)
        );
        println!("{text}");
        self.toasts.info(text);
        // Its camera timeline goes with it, without replacing one already there.
        let (from, to) = (sidecar_path(job.input()), sidecar_path(job.output()));
        if from.exists()
          && !to.exists()
          && let Err(e) = fs::copy(&from, &to)
        {
          self
            .toasts
            .error(format!("Failed to copy the camera timeline: {e}"));
        }
      }
      Ok(None) => self.toasts.info("Re-encode cancelled"),
      Err(e) => {
        eprintln!("Re-encode failed: {e}");
        self.toasts.error(format!("Re-encode failed: {e}"));
      }
    }
  }

  /// Detaches, reporting on any recording this cuts off.
  pub fn close_reader(&mut self) {
    if let Some(result) = self.reader.take().and_then(LiveReader::close) {
      self.report_recording(result);
    }
  }

  /// Stops following a recording that has ended, keeping the view where it was.
  fn finish_following(&mut self) {
    if let Some(Err(e)) = self.playback.as_mut().map(Playback::finish_following) {
      self.toasts.error(format!("Failed to read recording: {e}"));
      self.playback = None;
    }
  }

  pub fn refresh_pids(&mut self) {
    self.pids = self.dolphin.get_dolphin_pids();
  }

  const DOLPHIN_POLL_INTERVAL: Duration = Duration::from_secs(5);

  /// Once per `DOLPHIN_POLL_INTERVAL`: notice a Dolphin process that exited on
  /// its own and, while awaiting reconnect, rescan for a single Dolphin
  /// instance to auto-attach to (same rule as the startup auto-attach).
  pub fn poll_dolphin_connection(&mut self) {
    if self.last_dolphin_poll.elapsed() < Self::DOLPHIN_POLL_INTERVAL {
      return;
    }
    self.last_dolphin_poll = Instant::now();

    if let Some(reader) = self.reader.as_mut() {
      if !self.dolphin.is_process_alive(reader.pid()) || !reader.is_running() {
        println!("Lost Dolphin; scanning for a new instance");
        self.close_reader();
        self.finish_following();
        self
          .toasts
          .info("Dolphin disconnected; scanning for a new instance...");
        self.awaiting_reconnect = true;
      }
      return;
    }

    if !self.awaiting_reconnect {
      return;
    }

    self.refresh_pids();
    if self.pids.len() == 1 {
      let pid = self.pids[0].as_u32() as i32;
      match LiveReader::attach(pid) {
        Ok(r) => {
          self.reader = Some(r);
          println!("Reattached to Dolphin pid {pid}");
          self.toasts.info(format!("Reattached to Dolphin pid {pid}"));
          self.awaiting_reconnect = false;
        }
        Err(e) => eprintln!("Failed to reattach to Dolphin pid {pid}: {e}"),
      }
    }
  }

  /// Moves recording and playback on by `dt` seconds, and takes the latest live image unless
  /// the view is rewound.
  pub fn advance(&mut self, dt: f32) {
    self.poll_reencode();
    if let Some(result) = self.reader.as_mut().and_then(LiveReader::poll_recording) {
      self.report_recording(result);
      self.finish_following();
    }
    if let (Some(pb), Some(reader)) = (self.playback.as_mut(), self.reader.as_ref())
      && let Some((_, recorded)) = reader.recording()
    {
      match pb.follow_to(recorded) {
        Ok(true) => reader.cut_recording(),
        Ok(false) => {}
        Err(e) => {
          self.toasts.error(format!("Failed to read recording: {e}"));
          self.playback = None;
        }
      }
    }
    if let Some(pb) = self.playback.as_mut() {
      pb.tick(dt);
      if pb.caught_up() {
        self.playback = None;
      }
    }

    // While rewound or detached the last image shown stays. Frames are taken even without
    // definitions: a change of game is only noticed in them, and reloads the definitions.
    if self.playback.is_none()
      && let Some(reader) = &mut self.reader
    {
      reader.take_latest(&mut self.mem.data);
    }
  }

  /// Works out which revision the memory is from, reloading the definitions if it changed.
  pub fn update_version(&mut self) {
    let detected = GameVersion::detect(&self.mem);
    if detected != self.detected_version {
      self.detected_version = detected;
      if let Some(v) = detected {
        println!("Detected {v}");
        if !v.is_supported(Path::new(DEFS_DIR)) && self.version_override.is_none() {
          self.toasts.error(format!(
            "Detected {v}: no decomp layouts for it yet, so struct offsets are {}'s and some values may be wrong",
            v.layout_version(Path::new(DEFS_DIR)).id()
          ));
        }
      }
    }
    // Until a disc is detected, fall back to the revision every offset was written against.
    self.version = self.version_override.or(detected).unwrap_or_default();
    if self.version != self.defs_attempted {
      self.defs_attempted = self.version;
      match load_defs(&mut self.structs, self.version) {
        Ok(text) => {
          println!("{text}");
          self.defs_loaded = true;
          self.defs_status = text;
        }
        Err(err) => {
          eprintln!("Error loading structs: {err}");
          self.toasts.error(format!(
            "Failed to load definitions for {}: {err}",
            self.version
          ));
          self.defs_loaded = false;
          self.defs_status = err;
        }
      }
    }
  }

  pub fn update_objects(&mut self) {
    self.objects = get_all_objects(&Ctx::new(&self.structs, &self.mem, self.version));
  }

  /// Runs every enabled `*.rhai` script against this frame's memory.
  pub fn run_scripts(&mut self) {
    let ctx = Ctx::new(&self.structs, &self.mem, self.version);
    self.script_windows = self.scripts.run_frame(&ctx, &self.objects);
  }
}
