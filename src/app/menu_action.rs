//! Deferred menu actions, collected during the egui pass (which only holds
//! shared borrows) and applied afterwards against the mutable game state.

use std::path::PathBuf;

use super::playback::{Playback, is_recording};
use super::session::{Session, load_defs};
use crate::mem::live_reader::LiveReader;
use crate::mem::reencode::Reencode;

/// Deferred menu action — see [`Session::apply`].
pub enum MenuAction {
  RefreshPids,
  Attach(u32),
  Detach,
  LoadFromFile,
  /// Prompts for a recording and a new file to rewrite it into.
  Reencode,
  CancelReencode,
  ReloadDefs,
  ReloadScripts,
  /// Prompts for a file and starts recording the attached Dolphin into it.
  StartRecording,
  StopRecording,
  /// Leaves the live view for a frame of the recording in progress.
  Rewind(u64),
  GoLive,
}

/// Not every platform's save dialog adds it. Never redirects onto a file the dialog didn't confirm.
fn with_recording_extension(path: PathBuf) -> PathBuf {
  let with_extension = path.with_extension("mstrm");
  if path.extension().is_none() && !with_extension.exists() {
    with_extension
  } else {
    path
  }
}

impl Session {
  fn start_reencode(&mut self) {
    if self.reencode.is_some() {
      return;
    }
    let Some(input) = rfd::FileDialog::new()
      .set_title("Recording to re-encode")
      .add_filter("Recording", &["mstrm"])
      .set_directory(".")
      .pick_file()
    else {
      return;
    };
    let mut name = input.file_stem().unwrap_or_default().to_os_string();
    name.push("-reencoded.mstrm");
    let mut dialog = rfd::FileDialog::new()
      .set_title("Save the re-encoded recording as")
      .add_filter("Recording", &["mstrm"])
      .set_file_name(name.to_string_lossy());
    if let Some(dir) = input.parent() {
      dialog = dialog.set_directory(dir);
    }
    let Some(output) = dialog.save_file() else {
      return;
    };
    match Reencode::start(input, with_recording_extension(output)) {
      Ok(job) => self.reencode = Some(job),
      Err(e) => self.toasts.error(format!("Failed to re-encode: {e}")),
    }
  }

  pub fn apply(&mut self, action: MenuAction) {
    match action {
      MenuAction::RefreshPids => {
        self.refresh_pids();
      }
      MenuAction::Attach(pid) => {
        self.awaiting_reconnect = false;
        // The old reader must let go first: Dolphin takes only one tracer.
        self.close_reader();
        self.playback = None;
        match LiveReader::attach(pid as i32) {
          Ok(r) => {
            self.reader = Some(r);
            println!("Attached to Dolphin pid {pid}");
          }
          Err(e) => {
            eprintln!("Failed to attach to Dolphin pid {pid}: {e}");
            self
              .toasts
              .error(format!("Failed to attach to Dolphin: {e}"));
          }
        }
      }
      MenuAction::Detach => {
        self.awaiting_reconnect = false;
        self.close_reader();
        self.playback = None;
      }
      MenuAction::LoadFromFile => {
        // `rfd` native picker; detach before loading a file.
        if let Some(path) = rfd::FileDialog::new()
          .add_filter("Memory dump or recording", &["raw", "mstrm"])
          .add_filter("All files", &["*"])
          .set_directory(".")
          .pick_file()
        {
          self.awaiting_reconnect = false;
          self.close_reader();
          self.playback = None;
          if is_recording(&path) {
            match Playback::open(&path) {
              Ok(playback) => self.playback = Some(playback),
              Err(err) => {
                eprintln!("Failed to open {}: {err}", path.display());
                self
                  .toasts
                  .error(format!("Failed to open recording: {err}"));
              }
            }
          } else {
            match self.mem.load_from_file(&path.to_string_lossy()) {
              Ok(()) => println!("Loaded {}", path.display()),
              Err(err) => {
                eprintln!("Failed to load {}: {err}", path.display());
                self
                  .toasts
                  .error(format!("Failed to load memory dump: {err}"));
              }
            }
          }
        }
      }
      MenuAction::Reencode => self.start_reencode(),
      MenuAction::CancelReencode => {
        if let Some(job) = &self.reencode {
          job.cancel();
        }
      }
      MenuAction::StartRecording => {
        let Some(reader) = self.reader.as_mut() else {
          return;
        };
        if let Some(mut path) = rfd::FileDialog::new()
          .add_filter("Recording", &["mstrm"])
          .set_file_name("recording.mstrm")
          .set_directory(".")
          .save_file()
        {
          path = with_recording_extension(path);
          self.playback = None;
          if let Err(e) = reader.start_recording(path) {
            self.report_recording(Err(e));
          }
        }
      }
      MenuAction::StopRecording => {
        if let Some(reader) = &self.reader {
          reader.stop_recording();
        }
      }
      MenuAction::Rewind(frame) => {
        let Some((path, recorded)) = self.reader.as_ref().and_then(LiveReader::recording) else {
          return;
        };
        match Playback::follow(path, recorded) {
          Ok(mut playback) => {
            playback.seek_to(frame);
            self.playback = Some(playback);
          }
          Err(e) => self.toasts.error(format!("Failed to read recording: {e}")),
        }
      }
      MenuAction::GoLive => self.playback = None,
      MenuAction::ReloadDefs => match load_defs(&mut self.structs, self.version) {
        Ok(text) => {
          self.defs_status = text;
          self.defs_loaded = true;
          println!("{}", self.defs_status);
          self.toasts.info(self.defs_status.as_str());
        }
        Err(err) => {
          self.defs_loaded = false;
          eprintln!("Error loading structs: {err}");
          self
            .toasts
            .error(format!("Failed to load definitions: {err}"));
          self.defs_status = err;
        }
      },
      MenuAction::ReloadScripts => {
        self.scripts.reload();
        let compiled = self
          .scripts
          .entries
          .iter()
          .filter(|s| s.compiled.is_ok())
          .count();
        let total = self.scripts.entries.len();
        self
          .toasts
          .info(format!("Loaded {compiled}/{total} scripts"));
      }
    }
  }
}
