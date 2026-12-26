//! The "Objects" window (count, vtable aggregation, "List of types" table,
//! filter + entity table) plus the per-`WatchedEditorId` watch windows.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ctx::Ctx;
use crate::inspector::Inspector;
use crate::mem::game_object_utils::TUniqueID;
use crate::mem::modules::ClassResolver;
use crate::object_filter::ObjectFilter;
use crate::structs::prime_structs::GameInstance;

/// One entry in the "watch this editor ID" list.
/// Clicking a row in the "Objects" entity table upserts one of these; each
/// drives its own egui window and contributes its `last_known_uid` to the world
/// highlight set.
struct WatchedEditorId {
  eid: u32,
  last_known_uid: u16,
  type_name: String,
}

pub struct ObjectsWindow {
  pub open: bool,
  pub show_active_only: bool,
  /// Per-editor-ID watch windows.
  watched: Vec<WatchedEditorId>,
  /// The entity-table row under the pointer, if any.
  hovered_uid: Option<u16>,
  filter: ObjectFilter,
  unknown_vtables: BTreeSet<u32>,
}

impl Default for ObjectsWindow {
  fn default() -> Self {
    Self {
      open: true,
      show_active_only: true,
      watched: Vec::new(),
      hovered_uid: None,
      filter: ObjectFilter::default(),
      unknown_vtables: BTreeSet::new(),
    }
  }
}

impl ObjectsWindow {
  /// The entities to highlight in the world view: the hovered table row's and every watched one's.
  pub fn highlighted(&self) -> HashSet<u16> {
    self
      .hovered_uid
      .into_iter()
      .chain(self.watched.iter().map(|w| w.last_known_uid))
      .collect()
  }

  pub fn render(
    &mut self,
    egui_ctx: &egui::Context,
    ctx: &Ctx,
    inspector: &Inspector,
    objects: &BTreeMap<TUniqueID, GameInstance>,
  ) {
    let Self {
      open: show_objects_window,
      show_active_only,
      watched,
      hovered_uid,
      filter,
      unknown_vtables,
    } = self;
    // Build the lookup maps and vtable histogram from the live object list.
    let mut vtables: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    let mut eid_to_entity: HashMap<u32, &GameInstance> = HashMap::new();
    let mut uid_to_entity: HashMap<u16, &GameInstance> = HashMap::new();
    for entity in objects.values() {
      let vtable = entity
        .get_member(ctx, "vtable")
        .and_then(|m| m.read_u32(ctx))
        .unwrap_or(0);
      let active = entity
        .get_member(ctx, "active")
        .and_then(|m| m.read_bool(ctx))
        .unwrap_or(false);
      let slot = vtables.entry(vtable).or_insert((0, 0));
      if active {
        slot.0 += 1;
      } else {
        slot.1 += 1;
      }
      let eid = entity
        .get_member(ctx, "editorID")
        .and_then(|m| m.read_u32(ctx))
        .unwrap_or(0);
      let uid = entity
        .get_member(ctx, "uniqueID")
        .and_then(|m| m.read_u16(ctx))
        .unwrap_or(0);
      eid_to_entity.insert(eid, entity);
      uid_to_entity.insert(uid, entity);
    }

    // Accumulate never-before-seen vtable addresses: those in the DOL or in a loaded
    // module, to skip whatever a half-updated entity points at.
    let resolver = ClassResolver::new(ctx);
    for &vtable in vtables.keys() {
      let in_dol = vtable > 0x8000_0000 && vtable < 0x8070_0000;
      if resolver.class(vtable).is_none() && (in_dol || resolver.module(vtable).is_some()) {
        unknown_vtables.insert(vtable);
      }
    }

    let ordered: Vec<(&TUniqueID, &GameInstance)> = objects.iter().collect();

    // The window closure below is what clears the hover, so do it here when it won't run.
    if !*show_objects_window {
      *hovered_uid = None;
    }
    egui::Window::new("Objects")
      .open(show_objects_window)
      .show(egui_ctx, |ui| {
        ui.label(format!("Current object count: {}", objects.len()));

        if ui
          .button(format!("Copy unknowns ({})", unknown_vtables.len()))
          .clicked()
        {
          let mut clip = String::new();
          for vt in unknown_vtables.iter() {
            clip.push_str(&format!("{{0x{vt:08x}, \"\"}},\n"));
          }
          ui.ctx().copy_text(clip);
        }

        // "List of types" 5-col table.
        egui::CollapsingHeader::new("List of types").show(ui, |ui| {
          egui::Grid::new("objects_vtables")
            .striped(true)
            .show(ui, |ui| {
              ui.label("address");
              ui.label("name");
              ui.label("module");
              ui.label("active");
              ui.label("inactive");
              ui.end_row();
              for (&vtable, &(active, inactive)) in &vtables {
                if ui
                  .selectable_label(false, format!("{vtable:08x}"))
                  .clicked()
                {
                  ui.ctx().copy_text(format!("{{0x{vtable:08x}, \"\"}},"));
                }
                ui.label(resolver.class(vtable).unwrap_or("unknown"));
                ui.label(resolver.module(vtable).unwrap_or_default());
                ui.label(active.to_string());
                ui.label(inactive.to_string());
                ui.end_row();
              }
            });
        });

        // Filter hint, filter box, "show active only".
        ui.label("Editor ID: #38 Class: @CPlayer name: &name");
        ui.label("(or just type what you're looking for)");
        filter.ui(ui);
        ui.checkbox(show_active_only, "Show active only");

        // Reset before the table; row hover sets it.
        *hovered_uid = None;

        // The 5-col scrolling entity table.
        egui::ScrollArea::vertical()
          .max_height(400.0)
          .auto_shrink([false, false])
          .show(ui, |ui| {
            egui::Grid::new("objects_entities")
              .striped(true)
              .show(ui, |ui| {
                ui.label("class");
                ui.label("editorID");
                ui.label("uniqueID");
                ui.label("active");
                ui.label("name");
                ui.end_row();

                for (_, entity) in &ordered {
                  let active = entity
                    .get_member(ctx, "active")
                    .and_then(|m| m.read_bool(ctx))
                    .unwrap_or(false);
                  if *show_active_only && !active {
                    continue;
                  }
                  let uid = entity
                    .get_member(ctx, "uniqueID")
                    .and_then(|m| m.read_u16(ctx))
                    .unwrap_or(0);
                  let eid = entity
                    .get_member(ctx, "editorID")
                    .and_then(|m| m.read_u32(ctx))
                    .unwrap_or(0);
                  let name = entity
                    .get_member(ctx, "name")
                    .and_then(|m| m.read_string(ctx))
                    .unwrap_or_default();

                  // An entity whose class isn't known can still be told apart by its module.
                  let module = entity
                    .get_member(ctx, "vtable")
                    .and_then(|m| m.read_u32(ctx))
                    .filter(|&vtable| resolver.class(vtable).is_none())
                    .and_then(|vtable| resolver.module(vtable));
                  let class = match module {
                    Some(module) => format!("{} ({module})", entity.type_name),
                    None => entity.type_name.to_string(),
                  };

                  let probe = format!("#{eid:08x}#{eid:08}@{class}&{name}");
                  if !filter.passes(&probe) {
                    continue;
                  }

                  let resp = ui.selectable_label(false, class);
                  if resp.clicked() {
                    if let Some(watch) = watched.iter_mut().find(|w| w.eid == eid) {
                      watch.last_known_uid = uid;
                      watch.type_name = entity.type_name.to_string();
                    } else {
                      watched.push(WatchedEditorId {
                        eid,
                        last_known_uid: uid,
                        type_name: entity.type_name.to_string(),
                      });
                    }
                  }
                  if resp.hovered() {
                    *hovered_uid = Some(uid);
                  }

                  ui.label(format!("{eid:08x}"));
                  ui.label(format!("{uid:04x}"));
                  ui.label(if active { "yes" } else { "no" });
                  ui.label(name);
                  ui.end_row();
                }
              });
          });

        ui.label(format!(
          "tableHoveredUid: {}",
          hovered_uid.unwrap_or(0xFFFF)
        ));
      });

    // One window per watched editor ID. Index-based loop so a window closing
    // (removing its entry) can't skip or panic on the next.
    let mut i = 0;
    while i < watched.len() {
      let (eid, last_known_uid, type_name) = {
        let w = &watched[i];
        (w.eid, w.last_known_uid, w.type_name.clone())
      };
      let title = format!("{type_name} {eid:08x}");
      let mut open = true;
      let mut new_last_known: Option<u16> = None;

      egui::Window::new(&title)
        .open(&mut open)
        .id(egui::Id::unique(("watch", eid)))
        .min_size([240.0, 200.0])
        .show(egui_ctx, |ui| {
          egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
              // Resolve by last-known uid, then by editor ID, then give up.
              let mut handled = false;
              if let Some(entity) = uid_to_entity.get(&last_known_uid) {
                let e_eid = entity
                  .get_member(ctx, "editorID")
                  .and_then(|m| m.read_u32(ctx))
                  .unwrap_or(0);
                if e_eid == eid && entity.type_name.as_ref() == type_name {
                  inspector.render(ui, ctx, &type_name, entity, false);
                  handled = true;
                }
              }
              if !handled && let Some(entity) = eid_to_entity.get(&eid) {
                let uid = entity
                  .get_member(ctx, "uniqueID")
                  .and_then(|m| m.read_u16(ctx))
                  .unwrap_or(0);
                new_last_known = Some(uid);
                inspector.render(ui, ctx, &type_name, entity, false);
                handled = true;
              }
              if !handled {
                ui.label("Not loaded");
              }
            });
        });

      if let Some(uid) = new_last_known {
        watched[i].last_known_uid = uid;
      }
      if open {
        i += 1;
      } else {
        watched.remove(i);
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mem::game_object_utils::get_all_objects;
  use crate::mem::game_version::GameVersion;
  use crate::test_support::{load_defs_for, load_mem1, load_mem1_echoes};

  /// Echoes entities have no `name`, among others.
  #[test]
  fn draws_either_games_entities() {
    for mem in [load_mem1(), load_mem1_echoes()].into_iter().flatten() {
      let version = GameVersion::detect(&mem).unwrap();
      let structs = load_defs_for(version);
      let ctx = Ctx::new(&structs, &mem, version);
      let objects = get_all_objects(&ctx);
      let mut window = ObjectsWindow {
        show_active_only: false,
        ..Default::default()
      };
      let entity = objects.values().next().unwrap();
      window.watched.push(WatchedEditorId {
        eid: entity
          .member(&ctx, "editorID")
          .read_u32(&ctx)
          .unwrap_or_default(),
        last_known_uid: 0,
        type_name: entity.type_name.to_string(),
      });
      let egui_ctx = egui::Context::default();
      for _ in 0..2 {
        let mut output = egui_ctx.run_ui(egui::RawInput::default(), |ui| {
          window.render(ui.ctx(), &ctx, &Inspector::new(), &objects);
        });
        output.textures_delta.clear();
      }
    }
  }
}
