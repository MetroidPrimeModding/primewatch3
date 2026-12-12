//! SVG icons drawn over the world view.

use std::sync::{Arc, OnceLock};

use egui::{Color32, Image, Rect, Ui, Vec2};

use crate::world::renderer::trail::MovementState;

const ICON_SIZE: f32 = 20.0;

struct Icon {
  uri: &'static str,
  svg: &'static str,
}

fn icon(state: MovementState) -> Icon {
  // icons from https://coolicons.cool/
  // because they're MIT and cool
  match state {
    MovementState::OnGround => Icon {
      uri: "bytes://icon/on-ground.svg",
      svg: include_str!("../icons/arrow-down-to-line-line-regular.svg"),
    },
    MovementState::Leaping => Icon {
      uri: "bytes://icon/leaping.svg",
      svg: include_str!("../icons/arrow-turn-right-up-line-regular.svg"),
    },
    MovementState::Falling => Icon {
      uri: "bytes://icon/falling.svg",
      svg: include_str!("../icons/arrow-down-line-regular.svg"),
    },
    MovementState::OffLedge => Icon {
      uri: "bytes://icon/off-ledge.svg",
      svg: include_str!("../icons/arrow-down-from-line-line-regular.svg"),
    },
    // Same glyph as leaping, told apart by tint.
    MovementState::Bouncing => Icon {
      uri: "bytes://icon/bouncing.svg",
      svg: include_str!("../icons/arrow-u-turn-right-up-line-regular.svg"),
    },
  }
}

/// The sources use `currentColor`, which resolves to black; white lets the
/// tint colour them. Built once: egui caches the rasterised image by URI.
fn svg_bytes(state: MovementState) -> Arc<[u8]> {
  static CACHE: OnceLock<[Arc<[u8]>; 5]> = OnceLock::new();
  let cache = CACHE.get_or_init(|| {
    use MovementState::*;
    [OnGround, Leaping, Falling, OffLedge, Bouncing]
      .map(|st| Arc::from(icon(st).svg.replace("currentColor", "white").into_bytes()))
  });
  Arc::clone(&cache[state as usize])
}

/// Paints `state`'s icon centred on `center`, skipping it if it falls outside
/// `clip`.
pub fn paint(ui: &Ui, clip: Rect, state: MovementState, center: egui::Pos2) {
  if !clip.contains(center) {
    return;
  }
  let icon = icon(state);
  let [r, g, b] = state.rgb();
  let rect = Rect::from_center_size(center, Vec2::splat(ICON_SIZE));
  ui.painter()
    .circle_filled(center, ICON_SIZE * 0.6, Color32::from_black_alpha(160));
  Image::from_bytes(icon.uri, svg_bytes(state))
    .tint(Color32::from_rgb(r, g, b))
    .paint_at(ui, rect);
}

/// One row per state: the icon as drawn in the world, then what it means.
pub fn legend(ui: &mut Ui) {
  use MovementState::*;
  for (state, label) in [
    (OnGround, "Landed / on ground"),
    (Leaping, "Jumped"),
    (Falling, "Falling"),
    (OffLedge, "Walked off a ledge"),
    (Bouncing, "Bounced"),
  ] {
    ui.horizontal(|ui| {
      let (rect, _) = ui.allocate_exact_size(Vec2::splat(ICON_SIZE * 1.2), egui::Sense::hover());
      paint(ui, rect, state, rect.center());
      ui.label(label);
    });
  }
}
