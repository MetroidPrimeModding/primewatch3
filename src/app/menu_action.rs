//! Deferred menu actions, collected during the egui pass (which only holds
//! shared borrows) and applied afterwards against the mutable game state.

use super::playback::{Playback, is_recording};
use super::{FrameState, close_reader, load_defs, report_recording};
use crate::mem::live_reader::LiveReader;

/// Deferred menu action — collected during the egui pass (which only holds
/// shared borrows) and applied afterwards against the mutable game state.
pub(super) enum MenuAction {
  RefreshPids,
  Attach(u32),
  Detach,
  LoadFromFile,
  ReloadDefs,
  ReloadScripts,
  /// Prompts for a file and starts recording the attached Dolphin into it.
  StartRecording,
  StopRecording,
  /// Leaves the live view for a frame of the recording in progress.
  Rewind(u64),
  GoLive,
}

/// Apply one deferred [`MenuAction`] against the mutable game state.
pub(super) fn apply_menu_action(action: MenuAction, fs: &mut FrameState) {
  match action {
    MenuAction::RefreshPids => {
      *fs.pids = fs.dolphin.get_dolphin_pids();
    }
    MenuAction::Attach(pid) => {
      *fs.awaiting_dolphin_reconnect = false;
      // The old reader must let go first: Dolphin takes only one tracer.
      close_reader(fs.reader, fs.toasts);
      *fs.playback = None;
      match LiveReader::attach(pid as i32) {
        Ok(r) => {
          *fs.reader = Some(r);
          println!("Attached to Dolphin pid {pid}");
        }
        Err(e) => {
          eprintln!("Failed to attach to Dolphin pid {pid}: {e}");
          fs.toasts.error(format!("Failed to attach to Dolphin: {e}"));
        }
      }
    }
    MenuAction::Detach => {
      *fs.awaiting_dolphin_reconnect = false;
      close_reader(fs.reader, fs.toasts);
      *fs.playback = None;
    }
    MenuAction::LoadFromFile => {
      // `rfd` native picker; detach before loading a file.
      if let Some(path) = rfd::FileDialog::new()
        .add_filter("Memory dump or recording", &["raw", "mstrm"])
        .add_filter("All files", &["*"])
        .set_directory(".")
        .pick_file()
      {
        *fs.awaiting_dolphin_reconnect = false;
        close_reader(fs.reader, fs.toasts);
        *fs.playback = None;
        if is_recording(&path) {
          match Playback::open(&path) {
            Ok(playback) => *fs.playback = Some(playback),
            Err(err) => {
              eprintln!("Failed to open {}: {err}", path.display());
              fs.toasts.error(format!("Failed to open recording: {err}"));
            }
          }
        } else {
          match fs.mem.load_from_file(&path.to_string_lossy()) {
            Ok(()) => println!("Loaded {}", path.display()),
            Err(err) => {
              eprintln!("Failed to load {}: {err}", path.display());
              fs.toasts
                .error(format!("Failed to load memory dump: {err}"));
            }
          }
        }
      }
    }
    MenuAction::StartRecording => {
      let Some(reader) = fs.reader.as_mut() else {
        return;
      };
      if let Some(mut path) = rfd::FileDialog::new()
        .add_filter("Recording", &["mstrm"])
        .set_file_name("recording.mstrm")
        .set_directory(".")
        .save_file()
      {
        // Not every platform's dialog adds it. Never redirect onto a file it didn't confirm.
        let with_extension = path.with_extension("mstrm");
        if path.extension().is_none() && !with_extension.exists() {
          path = with_extension;
        }
        *fs.playback = None;
        if let Err(e) = reader.start_recording(path) {
          report_recording(Err(e), fs.toasts);
        }
      }
    }
    MenuAction::StopRecording => {
      if let Some(reader) = fs.reader {
        reader.stop_recording();
      }
    }
    MenuAction::Rewind(frame) => {
      let Some((path, recorded)) = fs.reader.as_ref().and_then(LiveReader::recording) else {
        return;
      };
      match Playback::follow(path, recorded) {
        Ok(mut playback) => {
          playback.seek_to(frame);
          *fs.playback = Some(playback);
        }
        Err(e) => fs.toasts.error(format!("Failed to read recording: {e}")),
      }
    }
    MenuAction::GoLive => *fs.playback = None,
    MenuAction::ReloadDefs => match load_defs(fs.structs, fs.version) {
      Ok(text) => {
        *fs.status_text = text;
        *fs.defs_loaded = true;
        println!("{}", fs.status_text);
        fs.toasts.info(fs.status_text.as_str());
      }
      Err(err) => {
        *fs.defs_loaded = false;
        eprintln!("Error loading structs: {err}");
        fs.toasts
          .error(format!("Failed to load definitions: {err}"));
        *fs.status_text = err;
      }
    },
    MenuAction::ReloadScripts => {
      fs.scripts.reload();
      let compiled = fs
        .scripts
        .entries
        .iter()
        .filter(|s| s.compiled.is_ok())
        .count();
      let total = fs.scripts.entries.len();
      fs.toasts.info(format!("Loaded {compiled}/{total} scripts"));
    }
  }
}
