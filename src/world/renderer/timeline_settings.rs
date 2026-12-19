//! The view settings the camera timeline can change.

use serde::{Deserialize, Serialize};

use super::types::{ActorRenderConfig, CullType, TriggerRenderConfig};

/// The renderer's values of everything a [`Change`] can touch.
#[derive(Clone, Copy, Debug)]
pub struct ViewSettings {
  pub culling: CullType,
  pub hide_in_front: bool,
  pub triggers: TriggerRenderConfig,
  pub actors: ActorRenderConfig,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
  Culling,
  Triggers,
  Actors,
}

// Variant names are what the timeline files store.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Toggle {
  HideInFront,
  DetectPlayer,
  DetectAi,
  DetectProjectiles,
  DetectBombs,
  DetectPowerBombs,
  KillOnEnter,
  DetectMorphedPlayer,
  UseCollisionImpulses,
  DetectCamera,
  UseBooleanIntersection,
  DetectUnmorphedPlayer,
  BlockEnvironmentalEffects,
  Water,
  Docks,
  Projectiles,
  Ai,
  Pickups,
  PhysicsActors,
  PhysicsCollision,
  Actors,
  AllActors,
}

type Slot = fn(&mut ViewSettings) -> &mut bool;

impl Toggle {
  /// In menu order.
  pub const ALL: [Toggle; 22] = {
    use Toggle::*;
    [
      HideInFront,
      DetectPlayer,
      DetectAi,
      DetectProjectiles,
      DetectBombs,
      DetectPowerBombs,
      KillOnEnter,
      DetectMorphedPlayer,
      UseCollisionImpulses,
      DetectCamera,
      UseBooleanIntersection,
      DetectUnmorphedPlayer,
      BlockEnvironmentalEffects,
      Water,
      Docks,
      Projectiles,
      Ai,
      Pickups,
      PhysicsActors,
      PhysicsCollision,
      Actors,
      AllActors,
    ]
  };

  fn info(self) -> (Group, &'static str, Slot) {
    use Group::{Actors, Culling, Triggers};
    match self {
      Toggle::HideInFront => (Culling, "Hide geometry in front of player", |s| {
        &mut s.hide_in_front
      }),
      Toggle::DetectPlayer => (Triggers, "detectPlayer", |s| &mut s.triggers.detect_player),
      Toggle::DetectAi => (Triggers, "detectAi", |s| &mut s.triggers.detect_ai),
      Toggle::DetectProjectiles => (Triggers, "detectProjectiles", |s| {
        &mut s.triggers.detect_projectiles
      }),
      Toggle::DetectBombs => (Triggers, "detectBombs", |s| &mut s.triggers.detect_bombs),
      Toggle::DetectPowerBombs => (Triggers, "detectPowerBombs", |s| {
        &mut s.triggers.detect_power_bombs
      }),
      Toggle::KillOnEnter => (Triggers, "killOnEnter", |s| &mut s.triggers.kill_on_enter),
      Toggle::DetectMorphedPlayer => (Triggers, "detectMorphedPlayer", |s| {
        &mut s.triggers.detect_morphed_player
      }),
      Toggle::UseCollisionImpulses => (Triggers, "useCollisionImpulses", |s| {
        &mut s.triggers.use_collision_impulses
      }),
      Toggle::DetectCamera => (Triggers, "detectCamera", |s| &mut s.triggers.detect_camera),
      Toggle::UseBooleanIntersection => (Triggers, "useBooleanIntersection", |s| {
        &mut s.triggers.use_boolean_intersection
      }),
      Toggle::DetectUnmorphedPlayer => (Triggers, "detectUnmorphedPlayer", |s| {
        &mut s.triggers.detect_unmorphed_player
      }),
      Toggle::BlockEnvironmentalEffects => (Triggers, "blockEnvironmentalEffects", |s| {
        &mut s.triggers.block_environmental_effects
      }),
      Toggle::Water => (Triggers, "Water", |s| &mut s.triggers.water),
      Toggle::Docks => (Triggers, "Docks", |s| &mut s.triggers.docks),
      Toggle::Projectiles => (Actors, "Render projectiles", |s| {
        &mut s.actors.render_projectiles
      }),
      Toggle::Ai => (Actors, "Render AI", |s| &mut s.actors.render_ai),
      Toggle::Pickups => (Actors, "Render Pickups", |s| &mut s.actors.render_pickups),
      Toggle::PhysicsActors => (Actors, "Render physics actors", |s| {
        &mut s.actors.render_physics_actors
      }),
      Toggle::PhysicsCollision => (Actors, "Render physics collision", |s| {
        &mut s.actors.render_physics_collision
      }),
      Toggle::Actors => (Actors, "Render actors", |s| &mut s.actors.render_actors),
      Toggle::AllActors => (Actors, "Render all actors", |s| {
        &mut s.actors.render_all_actors
      }),
    }
  }

  pub fn group(self) -> Group {
    self.info().0
  }

  pub fn label(self) -> &'static str {
    self.info().1
  }

  pub fn get(self, settings: &ViewSettings) -> bool {
    *(self.info().2)(&mut { *settings })
  }
}

pub const CULL_TYPES: [CullType; 3] = [CullType::Back, CullType::Front, CullType::None];

pub fn cull_name(cull: CullType) -> &'static str {
  match cull {
    CullType::Back => "Show Front",
    CullType::Front => "Show Back",
    CullType::None => "Show All",
  }
}

/// One setting taking a value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Change {
  Culling(CullType),
  Toggle(Toggle, bool),
}

impl Change {
  /// Whether both are about the same setting, whatever the value.
  pub fn same_setting(self, other: Change) -> bool {
    match (self, other) {
      (Change::Culling(_), Change::Culling(_)) => true,
      (Change::Toggle(a, _), Change::Toggle(b, _)) => a == b,
      _ => false,
    }
  }

  pub fn apply(self, settings: &mut ViewSettings) {
    match self {
      Change::Culling(c) => settings.culling = c,
      Change::Toggle(t, on) => *(t.info().2)(settings) = on,
    }
  }

  /// This change's setting, with the value it has in `settings`.
  pub fn read(self, settings: &ViewSettings) -> Change {
    match self {
      Change::Culling(_) => Change::Culling(settings.culling),
      Change::Toggle(t, _) => Change::Toggle(t, t.get(settings)),
    }
  }

  /// The same setting with its next value.
  pub fn next_value(self) -> Change {
    match self {
      Change::Culling(c) => {
        let i = CULL_TYPES.iter().position(|&x| x == c).unwrap_or(0);
        Change::Culling(CULL_TYPES[(i + 1) % CULL_TYPES.len()])
      }
      Change::Toggle(t, on) => Change::Toggle(t, !on),
    }
  }

  pub fn describe(self) -> String {
    match self {
      Change::Culling(c) => format!("Culling: {}", cull_name(c)),
      Change::Toggle(t, on) => format!("{}: {}", t.label(), if on { "on" } else { "off" }),
    }
  }
}
