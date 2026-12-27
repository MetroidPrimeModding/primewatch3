//! Per-revision symbol addresses, generated from the decomps' `symbols.txt` by
//! `tools/gen_decomp_data.sh` into
//! `prime_defs/symbols/<VERSION>.txt`, and loaded with the `.bs` files. Echoes also has
//! `<VERSION>.modules.txt`, for its REL modules.
//!
//! Only the matching decomp's addresses are used: a `-g` build moves code and data.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::mem::game_version::GameVersion;

#[derive(Debug)]
pub struct SymbolTable {
  /// `None` for names the decomp gives to several objects (statics in different units).
  by_name: HashMap<String, Option<u32>>,
  /// `__vt__<mangled class>` symbols, keyed by address, as demangled class names.
  vtable_classes: HashMap<u32, String>,
  /// Keyed by module ID.
  modules: HashMap<u32, ModuleSymbols>,
}

#[derive(Debug)]
pub struct ModuleSymbols {
  pub name: String,
  /// Class names keyed by section index and offset within that section.
  vtable_classes: HashMap<(u32, u32), String>,
}

impl ModuleSymbols {
  pub fn vtable_class(&self, section: u32, offset: u32) -> Option<&str> {
    self
      .vtable_classes
      .get(&(section, offset))
      .map(String::as_str)
  }
}

impl SymbolTable {
  /// `defs_dir/symbols/<VERSION>.txt`, or `None` if the revision has no symbol file.
  pub fn load(defs_dir: &Path, version: GameVersion) -> Result<Option<SymbolTable>, String> {
    let path = symbols_path(defs_dir, version);
    if !path.is_file() {
      return Ok(None);
    }
    let read =
      |path: &Path| std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
    let mut table = Self::parse(&read(&path)?).map_err(|e| format!("{}: {e}", path.display()))?;
    let path = path.with_extension("modules.txt");
    if path.is_file() {
      table
        .parse_modules(&read(&path)?)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(Some(table))
  }

  pub fn parse(text: &str) -> Result<SymbolTable, String> {
    let mut by_name = HashMap::new();
    let mut vtable_classes = HashMap::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
      let bad_line = || format!("bad line `{line}`, expected `0x<address> <name>`");
      let (addr, name) = line.split_once(' ').ok_or_else(bad_line)?;
      let addr = u32::from_str_radix(addr.trim_start_matches("0x"), 16).map_err(|_| bad_line())?;
      by_name
        .entry(name.to_string())
        .and_modify(|a| *a = None)
        .or_insert(Some(addr));
      if let Some(class) = name.strip_prefix("__vt__").and_then(demangle_class) {
        vtable_classes.insert(addr, class);
      }
    }
    Ok(SymbolTable {
      by_name,
      vtable_classes,
      modules: HashMap::new(),
    })
  }

  /// Lines of `<module ID> <module name> [<section index> 0x<offset> <symbol>]`.
  pub fn parse_modules(&mut self, text: &str) -> Result<(), String> {
    for line in text.lines().filter(|l| !l.starts_with('#')) {
      let bad_line = || format!("bad line `{line}`");
      let mut fields = line.split(' ');
      let id = fields
        .next()
        .and_then(|f| f.parse().ok())
        .ok_or_else(bad_line)?;
      let name = fields.next().ok_or_else(bad_line)?;
      let module = self.modules.entry(id).or_insert_with(|| ModuleSymbols {
        name: name.to_string(),
        vtable_classes: HashMap::new(),
      });
      let Some(section) = fields.next() else {
        continue;
      };
      let section = section.parse().map_err(|_| bad_line())?;
      let offset = fields
        .next()
        .and_then(|f| u32::from_str_radix(f.trim_start_matches("0x"), 16).ok())
        .ok_or_else(bad_line)?;
      let symbol = fields.next().ok_or_else(bad_line)?;
      if let Some(class) = symbol.strip_prefix("__vt__").and_then(demangle_class) {
        module.vtable_classes.insert((section, offset), class);
      }
    }
    Ok(())
  }

  pub fn module(&self, id: u32) -> Option<&ModuleSymbols> {
    self.modules.get(&id)
  }

  pub fn address(&self, name: &str) -> Option<u32> {
    self.by_name.get(name).copied().flatten()
  }

  /// The class whose vtable starts at `address`. Nested classes are `Outer::Inner`.
  pub fn vtable_class(&self, address: u32) -> Option<&str> {
    self.vtable_classes.get(&address).map(String::as_str)
  }
}

/// CodeWarrior class-name mangling: `<len><name>`, or `Q<count>` followed by that many
/// `<len><name>` parts for a nested name. Template arguments stay mangled.
fn demangle_class(mangled: &str) -> Option<String> {
  fn part(s: &str) -> Option<(&str, &str)> {
    let digits = s.find(|c: char| !c.is_ascii_digit())?;
    let len: usize = s[..digits].parse().ok()?;
    let rest = &s[digits..];
    rest.get(..len).map(|name| (name, &rest[len..]))
  }

  let (count, mut rest) = match mangled.strip_prefix('Q') {
    Some(q) => (q.get(..1)?.parse().ok()?, &q[1..]),
    None => (1, mangled),
  };
  let mut parts = Vec::with_capacity(count);
  for _ in 0..count {
    let (name, tail) = part(rest)?;
    parts.push(name);
    rest = tail;
  }
  rest.is_empty().then(|| parts.join("::"))
}

pub fn symbols_path(defs_dir: &Path, version: GameVersion) -> PathBuf {
  defs_dir
    .join("symbols")
    .join(format!("{}.txt", version.id()))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::mem::game_version::Game;

  fn load(version: GameVersion) -> Option<SymbolTable> {
    let defs_dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/prime_defs"));
    SymbolTable::load(defs_dir, version).unwrap()
  }

  #[test]
  fn demangles_class_names() {
    assert_eq!(demangle_class("7CPlayer").as_deref(), Some("CPlayer"));
    assert_eq!(
      demangle_class("Q213CMetroidPrime14CMissileTarget").as_deref(),
      Some("CMetroidPrime::CMissileTarget")
    );
    assert_eq!(
      demangle_class("39TObjOwnerDerivedFromIObj<11CRasterFont>").as_deref(),
      Some("TObjOwnerDerivedFromIObj<11CRasterFont>")
    );
    assert_eq!(demangle_class("7CPlaye"), None);
    assert_eq!(demangle_class("7CPlayerX"), None);
  }

  #[test]
  fn every_gamecube_revision_has_the_roots() {
    for v in GameVersion::ALL {
      let Some(symbols) = load(v) else {
        continue;
      };
      for name in [
        "sMainSpace",
        "sAllocSpace$CStateManager",
        "gpMemoryCard",
        "gpGameState",
      ] {
        assert!(symbols.address(name).is_some(), "{v}: {name}");
      }
      let has_tweaks = symbols.address("gpTweakPlayer").is_some();
      assert_eq!(has_tweaks, v.game() == Game::Prime1, "{v}");
    }
    for game in Game::ALL {
      assert!(load(game.default_version()).is_some());
    }
  }

  #[cfg(any(target_os = "linux", windows))]
  #[test]
  fn frame_sync_uses_each_revisions_frame_counter() {
    use dolphin_capture::versions::VERSIONS;
    for v in GameVersion::ALL {
      let Some(symbols) = load(v) else {
        continue;
      };
      let synced = VERSIONS.iter().find(|s| s.id == v.id());
      let synced = synced.unwrap_or_else(|| panic!("no frame sync for {v}"));
      assert_eq!(
        Some(synced.frame_counter),
        symbols.address("mFrameCounter__9CGraphics"),
        "{v}"
      );
    }
  }

  /// Addresses PrimeWatch hardcoded before it read them from the decomp.
  #[test]
  fn gm8e01_00_matches_the_old_hardcoded_addresses() {
    let s = load(GameVersion::NtscU0_00).unwrap();
    assert_eq!(s.address("sMainSpace"), Some(0x80457560));
    assert_eq!(s.address("sAllocSpace$CStateManager"), Some(0x8045A1A8));
    assert_eq!(s.address("gpMemoryCard"), Some(0x805A8C44));
    assert_eq!(s.address("gpTweakPlayer"), Some(0x805A8CD8));
    assert_eq!(s.vtable_class(0x803D96E8), Some("CPlayer"));
    assert_eq!(s.vtable_class(0x803DF890), Some("CBeetle"));
    assert_eq!(s.vtable_class(0x803D9E30), Some("CEntity"));
    assert_eq!(s.vtable_class(0x803D96E9), None);
    assert_eq!(s.address("kGunLocator"), None, "ambiguous");
  }
}
