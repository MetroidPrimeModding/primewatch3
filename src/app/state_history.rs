//! Remembers the last states each enemy was seen in, by the addresses of the states
//! (names repeat within a machine).
//!
//! The game keeps only the current state, so history is built from what the UI
//! observes: a state that lasts less than one UI frame is never seen and will be
//! missing from the history.

use std::collections::{BTreeMap, HashMap};

use crate::ctx::Ctx;
use crate::mem::game_object_utils::{TUniqueID, has_state_machine, patterned_state_path};
use crate::structs::prime_structs::GameInstance;

/// How many past states are highlighted.
pub const HISTORY_LEN: usize = 2;
/// More are kept than shown, as several in a row can be inside one sub-machine.
const KEPT: usize = 8;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StateHistory {
  /// See `patterned_state_path`.
  current: Option<Vec<u32>>,
  /// Most recent first.
  previous: Vec<Vec<u32>>,
}

impl StateHistory {
  /// `None` (no state yet) leaves the history untouched.
  pub fn observe(&mut self, state: Option<Vec<u32>>) {
    let Some(state) = state else { return };
    if self.current.as_ref() == Some(&state) {
      return;
    }
    if let Some(old) = self.current.replace(state) {
      self.previous.insert(0, old);
      self.previous.truncate(KEPT);
    }
  }

  /// Most recent first.
  pub fn previous(&self) -> &[Vec<u32>] {
    &self.previous
  }
}

pub type HistoryMap = HashMap<TUniqueID, StateHistory>;

/// Records this frame's state for every enemy with a state machine and drops objects that are
/// gone.
pub fn observe_all(ctx: &Ctx, objects: &BTreeMap<TUniqueID, GameInstance>, map: &mut HistoryMap) {
  map.retain(|uid, _| objects.contains_key(uid));
  for (uid, entity) in objects {
    if has_state_machine(ctx, entity) {
      map
        .entry(*uid)
        .or_default()
        .observe(patterned_state_path(ctx, entity));
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn seen(h: &mut StateHistory, states: &[u32]) {
    for &s in states {
      h.observe(Some(vec![s]));
    }
  }

  #[test]
  fn keeps_previous_states_most_recent_first() {
    let mut h = StateHistory::default();
    seen(&mut h, &[1, 2, 3, 4]);
    assert_eq!(h.previous(), [[3], [2], [1]]);
  }

  #[test]
  fn repeats_and_missing_states_do_not_add_entries() {
    let mut h = StateHistory::default();
    seen(&mut h, &[1, 1, 2, 2]);
    h.observe(None);
    assert_eq!(h.previous(), [[1]]);
  }

  #[test]
  fn returning_to_an_earlier_state_is_recorded() {
    let mut h = StateHistory::default();
    seen(&mut h, &[10, 20, 10]);
    assert_eq!(h.previous(), [[20], [10]]);
  }
}
