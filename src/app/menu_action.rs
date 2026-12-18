//! Deferred menu actions, collected during the egui pass (which only holds
//! shared borrows) and applied afterwards against the mutable game state.

use super::{FrameState, load_defs};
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
      *fs.reader = None;
      match LiveReader::attach(pid as i32) {
        Ok(r) => {
          *fs.reader = Some(r);
          println!("Attached to Dolphin pid {pid}");
        }
        Err(e) => eprintln!("Failed to attach to Dolphin pid {pid}: {e}"),
      }
    }
    MenuAction::Detach => {
      *fs.awaiting_dolphin_reconnect = false;
      *fs.reader = None;
    }
    MenuAction::LoadFromFile => {
      // `rfd` native picker; detach before loading a dump.
      if let Some(path) = rfd::FileDialog::new()
        .add_filter("Memory dump", &["raw"])
        .set_directory(".")
        .pick_file()
      {
        *fs.awaiting_dolphin_reconnect = false;
        *fs.reader = None;
        match fs.mem.load_from_file(&path.to_string_lossy()) {
          Ok(()) => println!("Loaded {}", path.display()),
          Err(err) => eprintln!("Failed to load {}: {err}", path.display()),
        }
      }
    }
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
