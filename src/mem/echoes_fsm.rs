//! The state an Echoes enemy's AI is in. It runs either an `AFSM` like Prime 1's
//! (`CStateMachineState`) or an `FSM2` (`CGenericFSM2State`), which nests sub-machines.

use std::collections::HashMap;

use crate::ctx::Ctx;
use crate::mem::ai_fsm::{FsmChain, FsmCond, FsmGraph, FsmState};
use crate::structs::prime_structs::GameInstance;

const MAX_DEPTH: usize = 8;
const MAX_NODES: u32 = 256;
/// Per state, in the number of triggers and code an `FSM2` transition goes through, and in
/// the number of ways it can come out.
const MAX_CHAIN_DEPTH: usize = 16;
const MAX_CHAINS: usize = 256;

/// Where an enemy's AI is.
pub struct EchoesState {
  /// Address of the current state at each level, outermost machine first.
  pub path: Vec<u32>,
  /// Of the innermost state, as the game reports it.
  pub name: String,
  /// Seconds in the innermost state.
  pub time: f32,
}

/// `None` if `entity` has no state machine or hasn't entered a state.
pub fn echoes_state(ctx: &Ctx, entity: &GameInstance) -> Option<EchoesState> {
  let dispatcher = entity.get_member(ctx, "stateMachine")?;
  dispatcher_state(ctx, dispatcher.address, Vec::new())
}

/// The graph of the machine run by the dispatcher at `address`.
pub fn read_dispatcher(ctx: &Ctx, address: u32) -> Option<FsmGraph> {
  match class_at(ctx, address)? {
    "CStateMachineState" => read_afsm(ctx, address),
    "CGenericFSM2State" => read_fsm2(ctx, address),
    _ => None,
  }
}

fn class_at<'a>(ctx: &Ctx<'a>, object: u32) -> Option<&'a str> {
  if object < 0x8000_0000 {
    return None;
  }
  ctx.symbols()?.vtable_class(ctx.mem.read_u32(object)?)
}

fn dispatcher_state(ctx: &Ctx, address: u32, mut path: Vec<u32>) -> Option<EchoesState> {
  let class = class_at(ctx, address)?;
  let dispatcher = GameInstance::new(address, class);
  let time = || dispatcher.get_member(ctx, "time")?.read_f32(ctx);
  match class {
    "CStateMachineState" => {
      let state = dispatcher.get_member(ctx, "state")?;
      if state.address < 0x8000_0000 {
        return None;
      }
      path.push(state.address);
      Some(EchoesState {
        path,
        name: string(ctx, &state, "name")?,
        time: time()?,
      })
    }
    "CGenericFSM2State" => {
      let state = dispatcher.get_member(ctx, "state")?.read_u32(ctx)?;
      path.push(state);
      match class_at(ctx, state)? {
        "CState2SubMachine" if path.len() < MAX_DEPTH => {
          dispatcher_state(ctx, sub_machine(ctx, &dispatcher, state)?, path)
        }
        "CState2State" => Some(EchoesState {
          name: string(ctx, &GameInstance::new(state, "CState2State"), "name")?,
          time: time()?,
          path,
        }),
        // The game names no state while on a trigger or code node either.
        _ => None,
      }
    }
    _ => None,
  }
}

fn string(ctx: &Ctx, instance: &GameInstance, member: &str) -> Option<String> {
  instance.get_member(ctx, member)?.read_string(ctx)
}

fn number(ctx: &Ctx, instance: &GameInstance, member: &str) -> Option<u32> {
  instance.get_member(ctx, member)?.read_u32(ctx)
}

/// The elements of the `rstl::vector` in `member`.
fn elements(ctx: &Ctx, instance: &GameInstance, member: &str) -> Vec<GameInstance> {
  let read = || {
    let vector = instance.get_member(ctx, member)?;
    let count = number(ctx, &vector, "count")?.min(MAX_NODES);
    let first = vector.get_member(ctx, "first")?;
    (first.address >= 0x8000_0000).then(|| (0..count).map(|i| first.element(ctx, i)).collect())
  };
  read().unwrap_or_default()
}

/// The address of the dispatcher running the sub-machine node `state`.
fn sub_machine(ctx: &Ctx, dispatcher: &GameInstance, state: u32) -> Option<u32> {
  elements(ctx, dispatcher, "subMachines")
    .iter()
    .find(|entry| number(ctx, entry, "state") == Some(state))
    .and_then(|entry| entry.get_member(ctx, "machine"))
    .map(|machine| machine.address)
}

/// Prime 1's shape: each state owns chains of AND-ed triggers, the last naming the target.
fn read_afsm(ctx: &Ctx, address: u32) -> Option<FsmGraph> {
  let dispatcher = GameInstance::new(address, "CStateMachineState");
  let machine = dispatcher.get_member(ctx, "machine")?;
  if machine.address < 0x8000_0000 {
    return None;
  }
  let nodes = elements(ctx, &machine, "states");
  let index: HashMap<u32, usize> = nodes.iter().map(|n| n.address).zip(0..).collect();

  let states = nodes
    .iter()
    .map(|node| {
      let count = number(ctx, node, "numTriggers").unwrap_or(0).min(MAX_NODES);
      let heads = node
        .get_member(ctx, "firstTrigger")
        .filter(|h| h.address >= 0x8000_0000);
      let chains = heads
        .iter()
        .flat_map(|heads| (0..count).map(|i| heads.element(ctx, i)))
        .map(|head| {
          let mut conds = Vec::new();
          let mut target = None;
          let mut next = Some(head);
          while let Some(trigger) = next.take()
            && conds.len() < MAX_CHAIN_DEPTH
          {
            conds.push(condition(ctx, &trigger));
            target = trigger
              .get_member(ctx, "state")
              .and_then(|s| index.get(&s.address).copied());
            next = trigger
              .get_member(ctx, "andTrigger")
              .filter(|n| n.address >= 0x8000_0000);
          }
          FsmChain {
            conds,
            target,
            entry: None,
          }
        })
        .collect();
      FsmState {
        address: node.address,
        name: string(ctx, node, "name").unwrap_or_default(),
        chains,
        sub_machine: None,
      }
    })
    .collect();

  Some(FsmGraph {
    machine: machine.address,
    states,
    current: dispatcher
      .get_member(ctx, "state")
      .and_then(|s| index.get(&s.address).copied()),
  })
}

fn condition(ctx: &Ctx, trigger: &GameInstance) -> FsmCond {
  FsmCond {
    name: string(ctx, trigger, "name").unwrap_or_default(),
    arg: trigger
      .get_member(ctx, "arg")
      .and_then(|a| a.read_f32(ctx))
      .unwrap_or(0.0),
    negated: trigger
      .get_member(ctx, "negated")
      .and_then(|n| n.read_bool(ctx))
      .unwrap_or(false),
  }
}

/// States and sub-machines become the graph's states. Each route from one of them through
/// triggers and code to another becomes a chain, in the order the game tries them.
fn read_fsm2(ctx: &Ctx, address: u32) -> Option<FsmGraph> {
  let dispatcher = GameInstance::new(address, "CGenericFSM2State");
  let machine = dispatcher.get_member(ctx, "machine")?;
  if machine.address < 0x8000_0000 {
    return None;
  }
  let mut nodes = elements(ctx, &machine, "states");
  nodes.extend(elements(ctx, &machine, "subMachines"));
  let index: HashMap<u32, usize> = nodes.iter().map(|n| n.address).zip(0..).collect();

  let states = nodes
    .iter()
    .map(|node| {
      let mut chains = Vec::new();
      follow(
        ctx,
        &index,
        node,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut chains,
      );
      FsmState {
        address: node.address,
        name: string(ctx, node, "name").unwrap_or_default(),
        chains,
        sub_machine: sub_machine(ctx, &dispatcher, node.address),
      }
    })
    .collect();

  Some(FsmGraph {
    machine: machine.address,
    states,
    current: number(ctx, &dispatcher, "state").and_then(|s| index.get(&s).copied()),
  })
}

/// Appends the chains leaving `node`. `visited` and `conds` are the trigger and code nodes
/// already passed through to reach it.
fn follow(
  ctx: &Ctx,
  index: &HashMap<u32, usize>,
  node: &GameInstance,
  visited: &mut Vec<u32>,
  conds: &mut Vec<FsmCond>,
  chains: &mut Vec<FsmChain>,
) {
  for transition in elements(ctx, node, "transitions") {
    if chains.len() >= MAX_CHAINS {
      return;
    }
    let Some(target) = number(ctx, &transition, "target") else {
      continue;
    };
    if let Some(&state) = index.get(&target) {
      chains.push(FsmChain {
        conds: conds.clone(),
        target: Some(state),
        entry: string(ctx, &transition, "label").filter(|l| !l.is_empty()),
      });
      continue;
    }
    let class = match class_at(ctx, target) {
      Some(class @ ("CState2Trigger" | "CState2Code")) => class,
      _ => continue,
    };
    if visited.len() >= MAX_CHAIN_DEPTH || visited.contains(&target) {
      continue;
    }
    let next = GameInstance::new(target, class);
    let mut cond = condition(ctx, &next);
    // Code runs on the way past, whatever its transitions then decide.
    if class == "CState2Code" {
      cond.name = format!("[{}]", cond.name);
    }
    visited.push(target);
    conds.push(cond);
    if elements(ctx, &next, "transitions").is_empty() {
      chains.push(FsmChain {
        conds: conds.clone(),
        target: None,
        entry: None,
      });
    } else {
      follow(ctx, index, &next, visited, conds, chains);
    }
    conds.pop();
    visited.pop();
  }
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeSet;

  use super::*;
  use crate::mem::game_object_utils::get_all_objects;
  use crate::mem::game_version::GameVersion;
  use crate::test_support::{load_defs_for, load_mem1_echoes_room};

  const ROOMS: [&str; 24] = [
    "aerie",
    "aerie_2",
    "base_access",
    "biostorage_station",
    "collapsed_trooper_security_station",
    "collapsed_tunnel",
    "dark_torvus_arena",
    "dark_torvus_arena_2",
    "echoes_sanc_temple",
    "hive_gyro_chamber",
    "hive_portal_chamber",
    "hive_tunnel",
    "main_gyro_chamber",
    "phazon_grounds",
    "portal_site",
    "reliquary_access",
    "sanc_entrance",
    "sanc_entrance_2",
    "torvus_lagoon",
    "torvus_plaza",
    "torvus_plaza_2",
    "torvus_plaza_3",
    "torvus_plaza_4",
    "watch_station",
  ];

  fn printable(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_graphic() || c == ' ')
  }

  /// Checks the graph and those of its sub-machines.
  fn check(ctx: &Ctx, graph: &FsmGraph, label: &str, classes: &mut BTreeSet<String>) {
    assert!(!graph.states.is_empty(), "{label}");
    for state in &graph.states {
      assert!(printable(&state.name), "{label}: {:?}", state.name);
      assert!(state.chains.len() < MAX_CHAINS, "{label}");
      for chain in &state.chains {
        for cond in &chain.conds {
          assert!(printable(&cond.name), "{label}: {} {cond:?}", state.name);
        }
        assert!(chain.target.is_none_or(|t| t < graph.states.len()));
        if let Some(entry) = &chain.entry {
          assert!(printable(entry), "{label}: {entry:?}");
        }
      }
      if let Some(sub) = state.sub_machine {
        classes.insert("sub-machine".into());
        let inner = read_dispatcher(ctx, sub).unwrap_or_else(|| panic!("{label}: {}", state.name));
        check(ctx, &inner, &format!("{label}/{}", state.name), classes);
        // Transitions into the sub-machine name states it has.
        for chain in graph.states.iter().flat_map(|s| &s.chains) {
          if chain.target.map(|t| graph.states[t].address) == Some(state.address)
            && let Some(entry) = &chain.entry
          {
            assert!(
              inner.states.iter().any(|s| &s.name == entry),
              "{label}: {} has no {entry:?}",
              state.name
            );
          }
        }
      }
    }
  }

  #[test]
  fn echoes_ai_graphs_read_from_dumps_are_coherent() {
    let version = GameVersion::EchoesNtscU;
    let structs = load_defs_for(version);
    let mut classes = BTreeSet::new();
    let mut dumps = 0;
    for room in ROOMS {
      let Some(mem) = load_mem1_echoes_room(room) else {
        continue;
      };
      dumps += 1;
      let ctx = Ctx::new(&structs, &mem, version);
      for entity in get_all_objects(&ctx).values() {
        let Some(dispatcher) = entity.get_member(&ctx, "stateMachine") else {
          continue;
        };
        let label = format!("{room}: {}", entity.type_name);
        let Some(graph) = read_dispatcher(&ctx, dispatcher.address) else {
          // Never set up, so it can't be in a state either.
          assert!(echoes_state(&ctx, entity).is_none(), "{label}");
          continue;
        };
        classes.extend(class_at(&ctx, dispatcher.address).map(str::to_string));
        assert!(graph.states.iter().any(|s| s.name == "Start"), "{label}");
        check(&ctx, &graph, &label, &mut classes);

        let Some(state) = echoes_state(&ctx, entity) else {
          continue;
        };
        // The path leads down the graphs to a state with the reported name.
        let mut graph = graph;
        for (depth, &address) in state.path.iter().enumerate() {
          let current = graph.current.unwrap_or_else(|| panic!("{label}"));
          let node = graph.states[current].clone();
          assert_eq!(node.address, address, "{label}");
          if depth + 1 == state.path.len() {
            assert_eq!(node.name, state.name, "{label}");
            assert!(node.sub_machine.is_none(), "{label}");
          } else {
            graph = read_dispatcher(&ctx, node.sub_machine.unwrap()).unwrap();
          }
        }
        assert!((0.0..1e5).contains(&state.time), "{label}: {}", state.time);
      }
    }
    if dumps > 0 {
      assert_eq!(
        classes.into_iter().collect::<Vec<_>>(),
        ["CGenericFSM2State", "CStateMachineState", "sub-machine"]
      );
    }
  }
}
