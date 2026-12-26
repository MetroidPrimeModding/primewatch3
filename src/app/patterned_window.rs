//! "Patterned AI" window: every `CPatterned`-derived object with its current
//! AI state-machine state, and the selected one's full state machine.

use std::collections::BTreeMap;

use crate::ctx::Ctx;
use crate::mem::ai_fsm::{FsmChain, FsmGraph, read_fsm};
use crate::mem::echoes_fsm::read_dispatcher;
use crate::mem::game_object_utils::{
  TUniqueID, has_state_machine, patterned_state_name, patterned_state_time,
};
use crate::mem::game_version::Game;
use crate::structs::prime_structs::GameInstance;

use super::fsm_diagram::{RECENT_COLORS, show_diagram};
use super::state_history::{HISTORY_LEN, HistoryMap, StateHistory, observe_all};

fn history_id() -> egui::Id {
  egui::Id::unique("patterned-state-history")
}

pub fn clear_history(egui_ctx: &egui::Context) {
  egui_ctx.data_mut(|d| d.remove::<HistoryMap>(history_id()));
}

pub fn render_patterned_window(
  egui_ctx: &egui::Context,
  ctx: &Ctx,
  objects: &BTreeMap<TUniqueID, GameInstance>,
  open: &mut bool,
) {
  let history: HistoryMap = egui_ctx.data_mut(|d| {
    let map = d.get_temp_mut_or_default::<HistoryMap>(history_id());
    observe_all(ctx, objects, map);
    map.clone()
  });
  let selected_id = egui::Id::unique("patterned-selected-uid");
  let mut selected: Option<TUniqueID> = egui_ctx.data(|d| d.get_temp(selected_id));
  let diagram_id = egui::Id::unique("patterned-diagram-open");
  let mut diagram_open: bool = egui_ctx.data(|d| d.get_temp(diagram_id)).unwrap_or(false);
  let labels_id = egui::Id::unique("patterned-diagram-labels");
  let mut show_labels: bool = egui_ctx.data(|d| d.get_temp(labels_id)).unwrap_or(false);

  let view_id = egui::Id::unique("patterned-view");
  let mut view: View = egui_ctx.data(|d| d.get_temp(view_id)).unwrap_or_default();
  let prime1 = ctx.version.game() == Game::Prime1;

  egui::Window::new("Patterned AI")
    .open(open)
    .default_width(420.0)
    .show(egui_ctx, |ui| {
      egui::ScrollArea::vertical()
        .id_salt("patterned-table")
        .max_height(220.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
          egui::Grid::new("patterned_states")
            .striped(true)
            .show(ui, |ui| {
              let headers = ["uid", "class", "state", "time", "anim", "move", "patrol"];
              for h in &headers[..if prime1 { 7 } else { 4 }] {
                ui.strong(*h);
              }
              ui.end_row();
              for (uid, entity) in objects {
                if !has_state_machine(ctx, entity) {
                  continue;
                }
                let time = patterned_state_time(ctx, entity);
                let enum_cell = |name: &str| {
                  entity
                    .get_member(ctx, name)
                    .and_then(|m| m.read_u32(ctx))
                    .map_or("?".to_string(), |v| (v as i32).to_string())
                };
                if ui
                  .selectable_label(selected == Some(*uid), format!("{uid:#06x}"))
                  .clicked()
                {
                  selected = Some(*uid);
                }
                ui.label(&*entity.type_name);
                ui.label(patterned_state_name(ctx, entity).unwrap_or_else(|| "-".into()));
                ui.label(time.map_or("?".to_string(), |t| format!("{t:.2}")));
                if prime1 {
                  ui.label(enum_cell("animState"));
                  ui.label(enum_cell("moveState"));
                  ui.label(enum_cell("patrolState"));
                }
                ui.end_row();
              }
            });
        });

      ui.separator();
      let Some(entity) = selected.and_then(|uid| objects.get(&uid)) else {
        ui.label("Click a uid to show its state machine.");
        return;
      };
      ui.horizontal(|ui| {
        ui.checkbox(&mut diagram_open, "Diagram window");
        ui.checkbox(&mut show_labels, "Edge labels");
      });
      let history = selected.and_then(|u| history.get(&u));
      match view.graph(ctx, entity, selected) {
        Some((graph, crumbs)) => {
          view.breadcrumbs(ui, &crumbs);
          let recent = recent_states(&graph, history);
          if let Some(node) = render_graph(ui, &graph, recent) {
            view.enter(node);
          }
        }
        None => {
          ui.label("No state machine loaded for this object.");
        }
      }
    });

  if diagram_open {
    let mut window_open = true;
    egui::Window::new("Patterned FSM diagram")
      .open(&mut window_open)
      .default_size([760.0, 480.0])
      .show(egui_ctx, |ui| {
        match selected.and_then(|uid| objects.get(&uid)) {
          None => {
            ui.label("Select a patterned object in the Patterned AI window.");
          }
          Some(entity) => match view.graph(ctx, entity, selected) {
            Some((graph, crumbs)) => {
              ui.label(format!(
                "{} {:#06x}",
                entity.type_name,
                selected.unwrap_or(0)
              ));
              view.breadcrumbs(ui, &crumbs);
              let recent = recent_states(&graph, selected.and_then(|u| history.get(&u)));
              if let Some(node) = show_diagram(ui, &graph, show_labels, recent) {
                view.enter(node);
              }
            }
            None => {
              ui.label("No state machine loaded for this object.");
            }
          },
        };
      });
    diagram_open = window_open;
  }

  egui_ctx.data_mut(|d| {
    if let Some(uid) = selected {
      d.insert_temp(selected_id, uid);
    }
    d.insert_temp(diagram_id, diagram_open);
    d.insert_temp(labels_id, show_labels);
    d.insert_temp(view_id, view);
  });
}

/// Which level of an enemy's nested machines is being looked at. Prime 1's don't nest.
#[derive(Clone, Default)]
struct View {
  uid: Option<TUniqueID>,
  /// Stay on the innermost machine the enemy is running.
  pinned: bool,
  /// The sub-machine nodes opened, outermost first.
  path: Vec<usize>,
}

impl View {
  /// The graph to show, and the names of the sub-machines it is inside.
  fn graph(
    &mut self,
    ctx: &Ctx,
    entity: &GameInstance,
    uid: Option<TUniqueID>,
  ) -> Option<(FsmGraph, Vec<String>)> {
    if self.uid != uid {
      *self = View {
        uid,
        ..View::default()
      };
    }
    let mut graph = read_fsm(ctx, entity)?;
    let mut crumbs = Vec::new();
    let mut path = Vec::new();
    loop {
      let node = if self.pinned {
        self.path.get(path.len()).copied()
      } else {
        graph.current
      };
      let Some((node, state)) = node.and_then(|n| Some((n, graph.states.get(n)?))) else {
        break;
      };
      let Some(inner) = state.sub_machine.and_then(|m| read_dispatcher(ctx, m)) else {
        break;
      };
      crumbs.push(state.name.clone());
      path.push(node);
      graph = inner;
    }
    self.path = path;
    Some((graph, crumbs))
  }

  fn enter(&mut self, node: usize) {
    self.path.push(node);
    self.pinned = true;
  }

  fn breadcrumbs(&mut self, ui: &mut egui::Ui, crumbs: &[String]) {
    if crumbs.is_empty() && !self.pinned {
      return;
    }
    ui.horizontal_wrapped(|ui| {
      for (depth, name) in std::iter::once("Top")
        .chain(crumbs.iter().map(String::as_str))
        .enumerate()
      {
        if depth > 0 {
          ui.weak(">");
        }
        if ui.small_button(name).clicked() {
          self.path.truncate(depth);
          self.pinned = true;
        }
      }
      let mut follow = !self.pinned;
      ui.checkbox(&mut follow, "Follow active");
      self.pinned = !follow;
    });
  }
}

/// Indices of the previous states in `graph`, most recent first. A state
/// the machine no longer has (different enemy in the same slot) is `None`.
fn recent_states(graph: &FsmGraph, history: Option<&StateHistory>) -> [Option<usize>; HISTORY_LEN] {
  let mut out = [None; HISTORY_LEN];
  let mut len = 0;
  let mut last = graph.current;
  for path in history.map_or(&[][..], |h| h.previous()) {
    let node = graph.states.iter().position(|s| path.contains(&s.address));
    // Moving around inside one sub-machine is no change at this level.
    if node.is_some() && node == last {
      continue;
    }
    if len == HISTORY_LEN {
      break;
    }
    out[len] = node;
    len += 1;
    last = node;
  }
  out
}

/// Returns the sub-machine node asked to be opened.
fn render_graph(
  ui: &mut egui::Ui,
  graph: &FsmGraph,
  recent: [Option<usize>; HISTORY_LEN],
) -> Option<usize> {
  let mut open = None;
  ui.label(format!(
    "State machine @ {:#010x}, {} states",
    graph.machine,
    graph.states.len()
  ));
  egui::ScrollArea::vertical()
    .id_salt("patterned-graph")
    .auto_shrink([false, true])
    .show(ui, |ui| {
      for (i, state) in graph.states.iter().enumerate() {
        let is_current = graph.current == Some(i);
        let recent_rank = recent.iter().position(|r| *r == Some(i));
        let suffix = match recent_rank {
          Some(0) => "  [previous]",
          Some(_) => "  [2 ago]",
          None => "",
        };
        let kind = if state.sub_machine.is_some() {
          " [sub-machine]"
        } else {
          ""
        };
        let title = egui::RichText::new(format!(
          "{}{kind} ({}){suffix}",
          state.name,
          state.chains.len()
        ));
        let title = match recent_rank {
          _ if is_current => title.strong().color(egui::Color32::LIGHT_GREEN),
          Some(rank) => title.color(RECENT_COLORS[rank]),
          None => title,
        };
        egui::CollapsingHeader::new(title)
          .id_salt(("patterned-state", i))
          .open(is_current.then_some(true))
          .show(ui, |ui| {
            if state.sub_machine.is_some() && ui.small_button("Open").clicked() {
              open = Some(i);
            }
            if state.chains.is_empty() {
              ui.weak("no transitions");
            }
            for chain in &state.chains {
              ui.label(chain_text(graph, chain));
            }
          });
      }
    });
  open
}

pub fn chain_conds_text(chain: &FsmChain) -> String {
  if chain.conds.is_empty() {
    return "Always".to_string();
  }
  chain
    .conds
    .iter()
    .map(|c| {
      let not = if c.negated { "!" } else { "" };
      if c.arg == 0.0 {
        format!("{not}{}", c.name)
      } else {
        format!("{not}{}({})", c.name, c.arg)
      }
    })
    .collect::<Vec<_>>()
    .join(" & ")
}

pub fn chain_text(graph: &FsmGraph, chain: &FsmChain) -> String {
  let target = chain
    .target
    .and_then(|t| graph.states.get(t))
    .map_or("(nothing)", |s| s.name.as_str());
  let entry = chain
    .entry
    .as_ref()
    .map_or(String::new(), |e| format!(" at {e}"));
  format!("{}  ->  {target}{entry}", chain_conds_text(chain))
}
