//! Names the class of an entity from its vtable, including classes in Echoes' REL modules.
//!
//! A REL is loaded wherever there's room, so its vtables are only known as an offset into
//! one of its sections. `OSLink` keeps a list of the linked modules, whose section tables
//! it has already rewritten from file offsets to addresses.

use crate::ctx::Ctx;
use crate::mem::game_version::Game;
use crate::mem::symbols::{ModuleSymbols, SymbolTable};
use crate::structs::prime_structs::GameInstance;

/// `__OSModuleInfoList.head`.
const MODULE_LIST_HEAD: u32 = 0x8000_30C8;
/// Well above the 86 modules Echoes ships; bounds a cyclic or garbage list.
const MAX_MODULES: usize = 256;
const MAX_SECTIONS: u32 = 64;

struct LoadedSection<'a> {
  start: u32,
  size: u32,
  index: u32,
  module: &'a ModuleSymbols,
}

/// Built from one frame's memory: modules come and go as rooms load.
pub struct ClassResolver<'a> {
  symbols: Option<&'a SymbolTable>,
  sections: Vec<LoadedSection<'a>>,
}

impl<'a> ClassResolver<'a> {
  pub fn new(ctx: &Ctx<'a>) -> Self {
    let symbols = ctx.symbols();
    let sections = match (ctx.version.game(), symbols) {
      (Game::Echoes, Some(symbols)) => loaded_sections(ctx, symbols),
      _ => Vec::new(),
    };
    Self { symbols, sections }
  }

  /// The class whose vtable is at `vtable`.
  pub fn class(&self, vtable: u32) -> Option<&'a str> {
    if let Some(class) = self.symbols?.vtable_class(vtable) {
      return Some(class);
    }
    let section = self.section(vtable)?;
    section
      .module
      .vtable_class(section.index, vtable - section.start)
  }

  /// The module `address` is in. The decomp hasn't named every module's vtables, so this
  /// can be all that's known about an entity's class.
  pub fn module(&self, address: u32) -> Option<&'a str> {
    self.section(address).map(|s| s.module.name.as_str())
  }

  fn section(&self, address: u32) -> Option<&LoadedSection<'a>> {
    self
      .sections
      .iter()
      .find(|s| address.checked_sub(s.start).is_some_and(|o| o < s.size))
  }
}

fn loaded_sections<'a>(ctx: &Ctx<'a>, symbols: &'a SymbolTable) -> Vec<LoadedSection<'a>> {
  let mut sections = Vec::new();
  let mut next = ctx.mem.read_u32(MODULE_LIST_HEAD);
  for _ in 0..MAX_MODULES {
    let Some(address) = next.filter(|&m| m >= 0x8000_0000) else {
      break;
    };
    let info = GameInstance::new(address, "OSModuleInfo");
    read_sections(ctx, symbols, &info, &mut sections);
    next = info
      .get_member(ctx, "link")
      .and_then(|link| link.get_member(ctx, "next"))
      .map(|module| module.address);
  }
  sections
}

/// Appends the sections of the `OSModuleInfo` at `info`.
fn read_sections<'a>(
  ctx: &Ctx,
  symbols: &'a SymbolTable,
  info: &GameInstance,
  sections: &mut Vec<LoadedSection<'a>>,
) -> Option<()> {
  let word = |of: &GameInstance, name: &str| of.get_member(ctx, name)?.read_u32(ctx);
  let module = symbols.module(word(info, "id")?)?;
  let count = word(info, "numSections")?.min(MAX_SECTIONS);
  let table = GameInstance::new(word(info, "sectionInfoOffset")?, "OSSectionInfo");
  for index in 0..count {
    let section = table.element(ctx, index);
    // Bit 0 flags an executable section.
    let start = word(&section, "offset")? & !1;
    let size = word(&section, "size")?;
    if start >= 0x8000_0000 && size != 0 {
      sections.push(LoadedSection {
        start,
        size,
        index,
        module,
      });
    }
  }
  Some(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mem::game_memory::GameMemory;
  use crate::mem::game_version::GameVersion;
  use crate::structs::prime_structs::GameStructs;
  use std::rc::Rc;

  const MODULE_A: u32 = 0x8100_0000;
  const MODULE_B: u32 = 0x8120_0000;

  fn structs() -> GameStructs {
    let mut symbols = SymbolTable::parse("0x803B1B40 __vt__7CEntity\n").unwrap();
    symbols
      .parse_modules(
        "7 First 5 0x00000020 __vt__4CFoo\n\
         9 Second 5 0x00000020 __vt__4CBar\n\
         11 Nameless\n",
      )
      .unwrap();
    let mut structs = GameStructs::new_empty();
    structs
      .load_from_dir(
        concat!(env!("CARGO_MANIFEST_DIR"), "/prime_defs"),
        GameVersion::EchoesNtscU,
      )
      .unwrap();
    structs.symbols = Some(Rc::new(symbols));
    structs
  }

  fn write(mem: &mut GameMemory, addr: u32, words: &[u32]) {
    for (i, w) in words.iter().enumerate() {
      let at = (addr & 0x7FFF_FFFF) as usize + i * 4;
      mem.data[at..at + 4].copy_from_slice(&w.to_be_bytes());
    }
  }

  /// A module with code in section 1 and 0x100 bytes of data in section 5.
  fn write_module(mem: &mut GameMemory, info: u32, id: u32, next: u32) {
    let table = info + 0x40;
    write(mem, info, &[id, next, 0, 6, table]);
    write(mem, table + 8, &[(info + 0x1000) | 1, 0x200]);
    write(mem, table + 5 * 8, &[info + 0x2000, 0x100]);
  }

  #[test]
  fn names_classes_in_the_dol_and_in_each_loaded_module() {
    let mut mem = GameMemory::new();
    write(&mut mem, MODULE_LIST_HEAD, &[MODULE_A]);
    write_module(&mut mem, MODULE_A, 7, MODULE_B);
    write_module(&mut mem, MODULE_B, 9, 0);
    let structs = structs();
    let ctx = Ctx::new(&structs, &mem, GameVersion::EchoesNtscU);
    let resolver = ClassResolver::new(&ctx);

    assert_eq!(resolver.class(0x803B_1B40), Some("CEntity"));
    assert_eq!(resolver.class(MODULE_A + 0x2020), Some("CFoo"));
    assert_eq!(resolver.class(MODULE_B + 0x2020), Some("CBar"));
    // Same offset, wrong section.
    assert_eq!(resolver.class(MODULE_A + 0x1020), None);
    assert_eq!(resolver.module(MODULE_A + 0x1000), Some("First"));
    assert_eq!(resolver.module(MODULE_A + 0x2100), None, "past the end");
  }

  #[test]
  fn an_unnamed_vtable_still_has_a_module() {
    let mut mem = GameMemory::new();
    write(&mut mem, MODULE_LIST_HEAD, &[MODULE_A]);
    write_module(&mut mem, MODULE_A, 11, 0);
    let structs = structs();
    let ctx = Ctx::new(&structs, &mem, GameVersion::EchoesNtscU);
    let resolver = ClassResolver::new(&ctx);
    assert_eq!(resolver.class(MODULE_A + 0x2020), None);
    assert_eq!(resolver.module(MODULE_A + 0x2020), Some("Nameless"));
  }

  #[test]
  fn bad_lists_end_without_panicking() {
    let structs = structs();
    let mut mem = GameMemory::new();
    write(&mut mem, MODULE_LIST_HEAD, &[MODULE_A]);
    write_module(&mut mem, MODULE_A, 7, MODULE_A);
    let ctx = Ctx::new(&structs, &mem, GameVersion::EchoesNtscU);
    let resolver = ClassResolver::new(&ctx);
    assert_eq!(resolver.class(MODULE_A + 0x2020), Some("CFoo"));

    for garbage in [0xFFFF_FFFF, 0x8180_0000, 0x1234, 0x817F_FFFE] {
      let mut mem = GameMemory::new();
      write(&mut mem, MODULE_LIST_HEAD, &[garbage]);
      let ctx = Ctx::new(&structs, &mem, GameVersion::EchoesNtscU);
      assert_eq!(ClassResolver::new(&ctx).module(garbage), None);
    }

    let mut mem = GameMemory::new();
    write(&mut mem, MODULE_LIST_HEAD, &[MODULE_A]);
    write(&mut mem, MODULE_A, &[7, 0, 0, u32::MAX, 0xFFFF_FFF0]);
    let ctx = Ctx::new(&structs, &mem, GameVersion::EchoesNtscU);
    assert_eq!(ClassResolver::new(&ctx).module(MODULE_A), None);
  }
}
