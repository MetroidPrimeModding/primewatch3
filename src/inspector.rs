//! Generic egui tree view over any [`GameInstance`].
//!
//! The recursive primitive / enum / array / nested-struct / `rstl::vector` walk
//! plus the pure string-formatting helpers, and the special-type table
//! (`CVector3f` / `CQuaternion` / `CTransform` / `CMatrix4f` / `SObjectTag`)
//! dispatched behind the [`SPECIAL_TYPES`] guard.
//!
//! ## Deviations from the C++
//! - TODO: Click-to-copy copies the rendered label text. C++ sometimes copied a
//!   slightly different `clip` string (e.g. decimal-only for integers, raw hex
//!   bits for floats); that nicety is not reproduced.
//! - `CollapsingHeader` ids are salted with `(name, address)` rather than
//!   address alone, so sibling `extends` bases (same address, different name)
//!   don't collide. C++ keyed its `###` id on `name + offset`.

use crate::ctx::Ctx;
use crate::mem::game_object_utils::object_tag_to_string;
use crate::structs::prime_structs::GameInstance;

/// Primitive leaf types — `specialRenderers` maps each of these to `primitiveRenderer`.
const PRIMITIVE_TYPES: &[&str] = &[
  "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "f32", "f64", "bool",
];

/// Types with a bespoke renderer, dispatched from
/// [`Inspector::render`] to the `render_*` methods below. Kept as an explicit
/// guard so the unknown-type UI can still tell "handled specially" from
/// "generic struct".
pub const SPECIAL_TYPES: &[&str] = &[
  "CVector3f",
  "CQuaternion",
  "CTransform",
  "CMatrix4f",
  "SObjectTag",
];

/// Upper bound on rendered array elements per frame.
const ARRAY_CAP: u32 = 4096;

pub struct Inspector {
  pub exact_values: bool,
}

impl Inspector {
  pub fn new() -> Self {
    Self {
      exact_values: false,
    }
  }
}

impl Default for Inspector {
  fn default() -> Self {
    Self::new()
  }
}

// ---------------------------------------------------------------------------
// Pure formatting helpers (no egui — unit-testable against the C++ fmt strings)
// ---------------------------------------------------------------------------

/// `{:#x}` of a negative integer the way C++ `fmt`/`std::format` does it:
/// sign-magnitude (`-0x8000`), not Rust's two's-complement (`0xffff…8000`).
fn c_hex_i64(v: i64) -> String {
  if v < 0 {
    format!("-{:#x}", v.unsigned_abs())
  } else {
    format!("{v:#x}")
  }
}

/// Renders a primitive leaf. `name` already includes any `*` pointer prefix. A
/// failed read substitutes the C++ total-read default here (`0` / `0.0` / `""` /
/// `false`).
pub fn format_primitive(ctx: &Ctx, name: &str, inst: &GameInstance, exact: bool) -> String {
  let typ = inst.type_name.as_ref();
  match typ {
    // `u8` + pointer -> NUL-terminated C string.
    "u8" if inst.pointer => {
      let val = inst.read_string(ctx).unwrap_or_default();
      format!("{name} \"{val}\"")
    }
    "bool" => {
      let v = inst.read_bool(ctx).unwrap_or(false);
      format!("{name} {v}")
    }
    // Signed: no `GameInstance::read_i*` exists — read unsigned through the
    // bitfield path, then sign-extend. `i64` / unknown widths fall to the
    // `read_u64` branch.
    "i8" => {
      let v = inst.read_u8(ctx).unwrap_or(0) as i8 as i64;
      format!("{name} {v}/{}", c_hex_i64(v))
    }
    "i16" => {
      let v = inst.read_u16(ctx).unwrap_or(0) as i16 as i64;
      format!("{name} {v}/{}", c_hex_i64(v))
    }
    "i32" => {
      let v = inst.read_u32(ctx).unwrap_or(0) as i32 as i64;
      format!("{name} {v}/{}", c_hex_i64(v))
    }
    "i64" => {
      let v = inst.read_u64(ctx).unwrap_or(0) as i64;
      format!("{name} {v}/{}", c_hex_i64(v))
    }
    "u8" => {
      let v = inst.read_u8(ctx).unwrap_or(0) as u64;
      format!("{name} {v}/{v:#x}")
    }
    "u16" => {
      let v = inst.read_u16(ctx).unwrap_or(0) as u64;
      format!("{name} {v}/{v:#x}")
    }
    "u32" => {
      let v = inst.read_u32(ctx).unwrap_or(0) as u64;
      format!("{name} {v}/{v:#x}")
    }
    "u64" => {
      let v = inst.read_u64(ctx).unwrap_or(0);
      format!("{name} {v}/{v:#x}")
    }
    "f32" => {
      let f = inst.read_f32(ctx).unwrap_or(0.0);
      if exact {
        format!("{name} {f:.8}")
      } else {
        format!("{name} {f:.3}")
      }
    }
    "f64" => {
      let d = inst.read_f64(ctx).unwrap_or(0.0);
      if exact {
        format!("{name} {d:.16}")
      } else {
        format!("{name} {d:.3}")
      }
    }
    _ => format!("{name} Unknown number type {typ}"),
  }
}

pub fn format_enum(ctx: &Ctx, name: &str, inst: &GameInstance) -> String {
  let Some(game_enum) = ctx.structs.get_enum_by_name(&inst.type_name) else {
    return format!("Unknown enum {}", inst.type_name);
  };
  let value = inst.read_u32(ctx).unwrap_or(0);
  let ename = game_enum
    .get_name_by_value(value as i64)
    .unwrap_or_else(|| "unknown".to_string());
  format!("{name} {ename} ({value}/{value:#x}/{value:#b})")
}

pub fn format_vec3(ctx: &Ctx, name: &str, inst: &GameInstance, exact: bool) -> String {
  let a = inst.address;
  let x = ctx.mem.read_f32(a).unwrap_or(0.0);
  let y = ctx.mem.read_f32(a.wrapping_add(4)).unwrap_or(0.0);
  let z = ctx.mem.read_f32(a.wrapping_add(8)).unwrap_or(0.0);
  if exact {
    format!("{name} [{x:.8}, {y:.8}, {z:.8}]")
  } else {
    format!("{name} [{x:.3}, {y:.3}, {z:.3}]")
  }
}

pub fn format_quat(ctx: &Ctx, name: &str, inst: &GameInstance, exact: bool) -> String {
  // In-memory CQuaternion is w-first (`{ f32 w; CVector3f v; }`); shown in memory
  // order with an explicit `w`. See prime_defs/prime1/math/CQuaternion.bs.
  let a = inst.address;
  let w = ctx.mem.read_f32(a).unwrap_or(0.0);
  let x = ctx.mem.read_f32(a.wrapping_add(4)).unwrap_or(0.0);
  let y = ctx.mem.read_f32(a.wrapping_add(8)).unwrap_or(0.0);
  let z = ctx.mem.read_f32(a.wrapping_add(12)).unwrap_or(0.0);
  if exact {
    format!("{name} [w {w:.8}, {x:.8}, {y:.8}, {z:.8}]")
  } else {
    format!("{name} [w {w:.3}, {x:.3}, {y:.3}, {z:.3}]")
  }
}

/// The inner cell loop shared by the `CTransform` renderer (`cols = 3`) and the
/// `CMatrix4f` renderer (`cols = 4`): for row `r`, reads a `f32` per column at
/// `base + (c * 4 + r) * 4` and appends `"{v}, "` — 8dp when `exact` else 2dp.
/// The **trailing `", "`** is emitted on every cell verbatim.
///
/// The offset arithmetic `(c * 4 + r) * 4` is ported literally: for `CTransform`
/// (`c in 0..3`, `r in 0..4`) it reaches byte 44 (`posZ`), so the header column
/// reads the translation components.
pub fn format_matrix_row(ctx: &Ctx, base: u32, cols: u32, r: u32, exact: bool) -> String {
  use std::fmt::Write as _;
  let mut row = String::new();
  for c in 0..cols {
    let off = (c * 4 + r) * 4;
    let v = ctx.mem.read_f32(base.wrapping_add(off)).unwrap_or(0.0);
    if exact {
      let _ = write!(row, "{v:.8}, ");
    } else {
      let _ = write!(row, "{v:.2}, ");
    }
  }
  row
}

/// Builds the hover tooltip: optional `*`, the type name, optional
/// `[{array_length}]`, ` {address:#08x}`, and an optional
/// `[bit {bit}; len {bit_length}]` when either is set.
pub fn hover_text(inst: &GameInstance) -> String {
  use std::fmt::Write as _;
  let mut msg = String::new();
  if inst.pointer {
    msg.push('*');
  }
  msg.push_str(&inst.type_name);
  if let Some(len) = inst.array_length {
    let _ = write!(msg, "[{len}]");
  }
  let _ = write!(msg, " {:#08x}", inst.address);
  if inst.bit.is_some() || inst.bit_length.is_some() {
    let bit = inst.bit.unwrap_or(0).max(0);
    let length = inst.bit_length.unwrap_or(0).max(0);
    let _ = write!(msg, "[bit {bit}; len {length}]");
  }
  msg
}

// ---------------------------------------------------------------------------
// egui walk
// ---------------------------------------------------------------------------

/// A clickable label that copies its own text to the clipboard on click
fn copyable_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
  let resp = ui.add(egui::Label::new(text).sense(egui::Sense::click()));
  if resp.clicked() {
    ui.ctx().copy_text(text.to_owned());
  }
  resp
}

impl Inspector {
  /// The recursive entry point, minus the top-level pointer-deref branch (done
  /// upstream in [`GameInstance::get_member`]). Dispatch order: array ->
  /// primitive/special -> `rstl::vector` -> enum/struct.
  pub fn render(
    &self,
    ui: &mut egui::Ui,
    ctx: &Ctx,
    name: &str,
    inst: &GameInstance,
    add_tree: bool,
  ) {
    if inst.array_length.is_some() {
      self.render_array(ui, ctx, name, inst);
      return;
    }

    let typ = inst.type_name.as_ref();

    if PRIMITIVE_TYPES.contains(&typ) {
      let text = format_primitive(ctx, name, inst, self.exact_values);
      copyable_label(ui, &text).on_hover_text(hover_text(inst));
      return;
    }

    if SPECIAL_TYPES.contains(&typ) {
      match typ {
        "CVector3f" => self.render_vec3(ui, ctx, name, inst),
        "CQuaternion" => self.render_quat(ui, ctx, name, inst),
        "CTransform" => self.render_transform(ui, ctx, name, inst),
        "CMatrix4f" => self.render_matrix4f(ui, ctx, name, inst),
        "SObjectTag" => self.render_object_tag(ui, ctx, name, inst),
        // Unreachable (every `SPECIAL_TYPES` entry has an arm) — fall through to
        // the generic walk rather than panic if the const gains an entry.
        _ => self.render_enum_or_struct(ui, ctx, name, inst, add_tree),
      }
      return;
    }

    if typ.starts_with("rstl::vector<") || typ.starts_with("rstl::vector2<") {
      self.render_vector(ui, ctx, name, inst);
      return;
    }

    self.render_enum_or_struct(ui, ctx, name, inst, add_tree);
  }

  fn render_enum_or_struct(
    &self,
    ui: &mut egui::Ui,
    ctx: &Ctx,
    name: &str,
    inst: &GameInstance,
    add_tree: bool,
  ) {
    if ctx.structs.get_enum_by_name(&inst.type_name).is_some() {
      let text = format_enum(ctx, name, inst);
      copyable_label(ui, &text).on_hover_text(hover_text(inst));
      return;
    }

    let Some(game_struct) = ctx.structs.get_struct_by_name(&inst.type_name) else {
      ui.label(format!("Unknown type {}", inst.type_name))
        .on_hover_text(hover_text(inst));
      return;
    };

    if add_tree {
      let resp = egui::CollapsingHeader::new(name)
        .id_salt((name, inst.address))
        .show(ui, |ui| {
          self.render_struct_body(ui, ctx, inst, &game_struct);
        });
      resp.header_response.on_hover_text(hover_text(inst));
    } else {
      self.render_struct_body(ui, ctx, inst, &game_struct);
    }
  }

  /// The body of a struct subtree: "null" for a zero address, otherwise each
  /// `extends` base as its own subtree followed by every member in declaration
  /// order (`members_by_order`), matching C++ and keeping every bitfield that
  /// shares an offset.
  fn render_struct_body(
    &self,
    ui: &mut egui::Ui,
    ctx: &Ctx,
    inst: &GameInstance,
    game_struct: &crate::structs::prime_structs::GameStruct,
  ) {
    if inst.address == 0 {
      ui.label("null");
      return;
    }

    for parent in &game_struct.extends {
      let base = GameInstance::new(inst.address, parent.clone());
      self.render(ui, ctx, parent, &base, true);
    }

    for member in &game_struct.members_by_order {
      let Some(child) = inst.get_member(ctx, &member.name) else {
        continue;
      };
      let child_name: std::borrow::Cow<str> = if member.pointer {
        std::borrow::Cow::Owned(format!("*{}", member.name))
      } else {
        std::borrow::Cow::Borrowed(member.name.as_ref())
      };
      self.render(ui, ctx, &child_name, &child, true);
    }
  }

  /// Renders a fixed-length array. `element` already strides by `element_size`
  /// and clears `array_length` on the child.
  fn render_array(&self, ui: &mut egui::Ui, ctx: &Ctx, name: &str, inst: &GameInstance) {
    let count = inst.array_length.unwrap_or(0).max(0) as u32;
    let resp = egui::CollapsingHeader::new(name)
      .id_salt((name, inst.address))
      .show(ui, |ui| {
        for i in 0..count.min(ARRAY_CAP) {
          let element = inst.element(ctx, i);
          self.render(ui, ctx, &i.to_string(), &element, true);
        }
      });
    resp.header_response.on_hover_text(hover_text(inst));
  }

  /// Renders an `rstl::vector`. `count` is the live element count, `capacity`
  /// the allocation. A per-vector `InputInt` index selects the one element rendered.
  fn render_vector(&self, ui: &mut egui::Ui, ctx: &Ctx, name: &str, inst: &GameInstance) {
    let resp = egui::CollapsingHeader::new(name)
      .id_salt((name, inst.address))
      .show(ui, |ui| self.render_vector_body(ui, ctx, inst));
    resp.header_response.on_hover_text(hover_text(inst));
  }

  fn render_vector_body(&self, ui: &mut egui::Ui, ctx: &Ctx, inst: &GameInstance) {
    let read = |member| {
      inst
        .get_member(ctx, member)
        .and_then(|m| m.read_u32(ctx))
        .unwrap_or(0)
    };
    let count = read("count");
    let capacity = read("capacity");
    ui.label(format!("size: {count} max size: {capacity}"));

    let id = ui.make_persistent_id((inst.address, "vec_index"));
    let mut index: i32 = ui.ctx().data_mut(|d| d.get_temp(id).unwrap_or(0));
    // Clamp to a sane i32; a garbage `count` must not make `min > max` (panics).
    let max_index = count.saturating_sub(1).min(i32::MAX as u32) as i32;
    ui.add(egui::DragValue::new(&mut index).range(0..=max_index));
    index = index.clamp(0, max_index);
    ui.ctx().data_mut(|d| d.insert_temp(id, index));

    // `first` auto-derefs to element 0; stride by the element type's size.
    let Some(first) = inst.get_member(ctx, "first") else {
      ui.label("unreadable");
      return;
    };
    let element = first.element(ctx, index as u32);
    self.render(ui, ctx, &index.to_string(), &element, false);
  }

  fn render_vec3(&self, ui: &mut egui::Ui, ctx: &Ctx, name: &str, inst: &GameInstance) {
    let text = format_vec3(ctx, name, inst, self.exact_values);
    copyable_label(ui, &text).on_hover_text(hover_text(inst));
  }

  fn render_quat(&self, ui: &mut egui::Ui, ctx: &Ctx, name: &str, inst: &GameInstance) {
    let text = format_quat(ctx, name, inst, self.exact_values);
    copyable_label(ui, &text).on_hover_text(hover_text(inst));
  }

  fn render_transform(&self, ui: &mut egui::Ui, ctx: &Ctx, name: &str, inst: &GameInstance) {
    self.render_matrix_rows(ui, ctx, name, inst, 3);
  }

  fn render_matrix4f(&self, ui: &mut egui::Ui, ctx: &Ctx, name: &str, inst: &GameInstance) {
    self.render_matrix_rows(ui, ctx, name, inst, 4);
  }

  /// Shared body of the transform / matrix renderers: a `CollapsingHeader` whose
  /// body is 4 clickable rows built by [`format_matrix_row`].
  fn render_matrix_rows(
    &self,
    ui: &mut egui::Ui,
    ctx: &Ctx,
    name: &str,
    inst: &GameInstance,
    cols: u32,
  ) {
    let resp = egui::CollapsingHeader::new(name)
      .id_salt((name, inst.address))
      .show(ui, |ui| {
        for r in 0..4 {
          let row = format_matrix_row(ctx, inst.address, cols, r, self.exact_values);
          copyable_label(ui, &row);
        }
      });
    resp.header_response.on_hover_text(hover_text(inst));
  }

  fn render_object_tag(&self, ui: &mut egui::Ui, ctx: &Ctx, name: &str, inst: &GameInstance) {
    let text = format!("{name} {}", object_tag_to_string(ctx, inst));
    copyable_label(ui, &text).on_hover_text(hover_text(inst));
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mem::game_memory::GameMemory;
  use crate::mem::game_version::GameVersion;
  use crate::structs::prime_structs::{GameEnum, GameMember, GameStruct, GameStructs};
  use bimap::BiBTreeMap;
  use std::collections::BTreeMap;

  fn mem_with(writes: &[(usize, &[u8])]) -> GameMemory {
    let mut mem = GameMemory::new();
    for (offset, bytes) in writes {
      mem.data[*offset..*offset + bytes.len()].copy_from_slice(bytes);
    }
    mem
  }

  fn empty_struct(name: &str) -> GameStruct {
    GameStruct {
      name: name.into(),
      size: 0,
      decomp_name: name.into(),
      extends: vec![],
      members_by_offset: BTreeMap::new(),
      members_by_name: BTreeMap::new(),
      members_by_order: Vec::new(),
    }
  }

  #[test]
  fn format_primitive_u32() {
    let structs = GameStructs::new_empty();
    let mem = mem_with(&[(0, &0xDEAD_BEEFu32.to_be_bytes())]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let inst = GameInstance::new(0x8000_0000, "u32".to_string());
    assert_eq!(
      format_primitive(&ctx, "field", &inst, false),
      "field 3735928559/0xdeadbeef"
    );
  }

  #[test]
  fn format_primitive_f32_exact_and_not() {
    let structs = GameStructs::new_empty();
    let mem = mem_with(&[(0, &1.5f32.to_be_bytes())]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let inst = GameInstance::new(0x8000_0000, "f32".to_string());
    assert_eq!(format_primitive(&ctx, "x", &inst, false), "x 1.500");
    assert_eq!(format_primitive(&ctx, "x", &inst, true), "x 1.50000000");
  }

  #[test]
  fn format_primitive_bool() {
    let structs = GameStructs::new_empty();
    let mem = mem_with(&[(0, &[1]), (1, &[0])]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let t = GameInstance::new(0x8000_0000, "bool".to_string());
    let f = GameInstance::new(0x8000_0001, "bool".to_string());
    assert_eq!(format_primitive(&ctx, "b", &t, false), "b true");
    assert_eq!(format_primitive(&ctx, "b", &f, false), "b false");
  }

  #[test]
  fn format_primitive_i16_sign_extends() {
    let structs = GameStructs::new_empty();
    let mem = mem_with(&[(0, &0x8000u16.to_be_bytes())]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let inst = GameInstance::new(0x8000_0000, "i16".to_string());
    // exact flag is irrelevant for integers.
    assert_eq!(
      format_primitive(&ctx, "s", &inst, false),
      "s -32768/-0x8000"
    );
    assert_eq!(format_primitive(&ctx, "s", &inst, true), "s -32768/-0x8000");
  }

  #[test]
  fn format_primitive_u8_pointer_is_cstring() {
    let structs = GameStructs::new_empty();
    let mem = mem_with(&[(0x10, b"hi\0")]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let mut inst = GameInstance::new(0x8000_0010, "u8".to_string());
    inst.pointer = true;
    assert_eq!(
      format_primitive(&ctx, "*name", &inst, false),
      "*name \"hi\""
    );
  }

  fn direction_enum() -> GameEnum {
    let mut values = BiBTreeMap::new();
    values.insert("kNone".into(), 0i64);
    values.insert("kTwo".into(), 2i64);
    GameEnum {
      name: "EDir".into(),
      size: 4,
      values,
    }
  }

  #[test]
  fn format_enum_known_and_unknown_value() {
    let mut structs = GameStructs::new_empty();
    structs.insert_enum(&direction_enum());
    let mem = mem_with(&[(0, &2u32.to_be_bytes()), (4, &7u32.to_be_bytes())]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());

    let known = GameInstance::new(0x8000_0000, "EDir".to_string());
    assert_eq!(format_enum(&ctx, "dir", &known), "dir kTwo (2/0x2/0b10)");

    let unknown_val = GameInstance::new(0x8000_0004, "EDir".to_string());
    assert_eq!(
      format_enum(&ctx, "dir", &unknown_val),
      "dir unknown (7/0x7/0b111)"
    );

    let unknown_enum = GameInstance::new(0x8000_0000, "ENope".to_string());
    assert_eq!(
      format_enum(&ctx, "dir", &unknown_enum),
      "Unknown enum ENope"
    );
  }

  #[test]
  fn format_vec3_exact_and_not() {
    let structs = GameStructs::new_empty();
    let mem = mem_with(&[
      (0, &1.0f32.to_be_bytes()),
      (4, &(-2.5f32).to_be_bytes()),
      (8, &3.25f32.to_be_bytes()),
    ]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let inst = GameInstance::new(0x8000_0000, "CVector3f".to_string());
    assert_eq!(
      format_vec3(&ctx, "v", &inst, false),
      "v [1.000, -2.500, 3.250]"
    );
    assert_eq!(
      format_vec3(&ctx, "v", &inst, true),
      "v [1.00000000, -2.50000000, 3.25000000]"
    );
  }

  #[test]
  fn format_quat_non_exact() {
    let structs = GameStructs::new_empty();
    let mem = mem_with(&[
      (0, &1.0f32.to_be_bytes()), // w
      (4, &0.0f32.to_be_bytes()),
      (8, &0.0f32.to_be_bytes()),
      (12, &0.0f32.to_be_bytes()),
    ]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let inst = GameInstance::new(0x8000_0000, "CQuaternion".to_string());
    assert_eq!(
      format_quat(&ctx, "q", &inst, false),
      "q [w 1.000, 0.000, 0.000, 0.000]"
    );
  }

  #[test]
  fn format_matrix_row_cols3_and_cols4_keep_trailing_comma() {
    let structs = GameStructs::new_empty();
    // Column stride is 16 bytes (`(c*4 + r)*4`); row offset is `r*4`.
    let mem = mem_with(&[
      (0, &1.0f32.to_be_bytes()),
      (16, &2.0f32.to_be_bytes()),
      (32, &3.0f32.to_be_bytes()),
      (4, &4.0f32.to_be_bytes()),
      (20, &5.0f32.to_be_bytes()),
      (36, &6.0f32.to_be_bytes()),
      (52, &7.0f32.to_be_bytes()),
    ]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    assert_eq!(
      format_matrix_row(&ctx, 0x8000_0000, 3, 0, false),
      "1.00, 2.00, 3.00, "
    );
    assert_eq!(
      format_matrix_row(&ctx, 0x8000_0000, 4, 1, false),
      "4.00, 5.00, 6.00, 7.00, "
    );
    assert_eq!(
      format_matrix_row(&ctx, 0x8000_0000, 3, 0, true),
      "1.00000000, 2.00000000, 3.00000000, "
    );
  }

  #[test]
  fn hover_text_variants() {
    // Plain struct instance.
    let plain = GameInstance::new(0x8000_0010, "CFoo".to_string());
    assert_eq!(hover_text(&plain), "CFoo 0x80000010");

    // Bitfield.
    let bf = GameInstance::with_bitfield(0x8000_0020, "u32".to_string(), Some(3), Some(5));
    assert_eq!(hover_text(&bf), "u32 0x80000020[bit 3; len 5]");

    // Array + pointer, carried through a resolved member.
    let mut structs = GameStructs::new_empty();
    let arr = GameMember {
      type_name: "u8".into(),
      name: "buf".into(),
      offset: 0,
      bit: None,
      bit_length: None,
      array_length: Some(4),
      pointer: true,
    };
    let mut owner = empty_struct("Owner");
    owner.insert_member(&arr);
    structs.insert_struct(&owner);
    let mem = mem_with(&[(0, &0x8000_1000u32.to_be_bytes())]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let child = GameInstance::new(0x8000_0000, "Owner".to_string())
      .get_member(&ctx, "buf")
      .unwrap();
    assert_eq!(hover_text(&child), "*u8[4] 0x80001000");
  }

  #[test]
  fn vector_outside_the_snapshot_does_not_panic() {
    let mut structs = GameStructs::new_empty();
    structs
      .load_from_dir(
        concat!(env!("CARGO_MANIFEST_DIR"), "/prime_defs"),
        GameVersion::default(),
      )
      .expect("load prime_defs");
    let mem = GameMemory::new();
    let ctx = Ctx::new(&structs, &mem, GameVersion::default());
    let vector = GameInstance::new(0x9900_0000, "rstl::vector<CAABB>".to_string());
    egui::__run_test_ui(|ui| Inspector::new().render_vector_body(ui, &ctx, &vector));
  }
}
