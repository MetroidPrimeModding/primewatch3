# CLAUDE.md

Guidance for Claude Code when working in this repo.

## What this is

PrimeWatch is a live memory-inspection and 3D-visualization tool for Metroid Prime 1 and
Metroid Prime 2: Echoes (GameCube) running in the Dolphin emulator. It attaches
to a running Dolphin process (or loads a raw memory dump), interprets Dolphin's emulated RAM through a hand-maintained schema of the game's C++ structs
(`.bs` files under `prime_defs/`), and renders an egui inspector plus a wgpu 3D world view built from
that live memory.

## Layout

| Area | Location | Notes |
|---|---|---|
| Struct schema | `prime_defs/{common,prime1,prime2}/` | **Authoritative.** Add or edit a `.bs` file rather than hardcoding struct offsets in Rust. See "Two games". |
| Generated decomp data | `prime_defs/{layouts,symbols}/` | Per revision; regenerate with `tools/gen_decomp_data.sh`, don't edit. |
| Schema compiler | `bstruct/` submodule | Consumed via `bstruct::build_directory(dir)` — no JSON round-trip. |
| Memory pipeline | `src/mem/` | `game_memory.rs` (snapshot + endianness), `dolphin_memory.rs` (live attach), `globals.rs`, utils. |
| Struct runtime | `src/structs/` | `GameStruct` schema model and lookup. |
| Live handles | `src/ctx.rs`, `GameInstance` | `Ctx<'a>` bundles `&GameStructs` / `&GameMemory`; `GameInstance` is the (address, type_name) accessor. |
| Inspector / UI | `src/inspector.rs`, `src/app/`, `src/ui_state.rs` | egui windows, input, scripting (`src/app/scripting/`, rhai). |
| 3D world view | `src/world/`, `src/gl/` | wgpu renderer, BVH, cameras. |
| Reference decomp | `../prime-decomp`, `../echoes-decomp`, `../metaforce` | See "Reference decomps" below. |

## Reference decomps

If either is not available, and you need to use them, prompt the user to clone them for reference.

- `../prime-decomp` is a **matching** decomp (compiles to byte-identical game code).
  Its struct layouts and offsets are authoritative — prefer it as the reference
  whenever it has what's needed.
- `../echoes-decomp` is the same for Echoes. Many of its member names are marked as guesses.
- `../metaforce` is a **non-matching** decomp (readable reimplementation, layout not
  guaranteed to match). Use it only when `prime-decomp` doesn't cover the code or
  behavior in question.

## Two games

`GameVersion` is a revision; `GameVersion::game()` says which game it's a revision of.

- A game loads `prime_defs/common/` plus its own `prime1/` or `prime2/`, which reuse struct names.
  Only put a type in `common/` if it's the same in both decomps. `rstl::rc_ptr` isn't, for one.
- Give the same concept the same `.bs` member name in both games, whatever each decomp calls it, so
  shared Rust needs no branches. Echoes' `*CPlayer player = mPlayers[0]` is an example.
- Either schema may lack a member, so read with `get_member` and handle `None`. List members that
  shared code depends on in `layout_check.rs`'s `every_game_has_the_members_shared_code_reads`.
- `Game::features()` gates what only works for one game.
- Echoes loads most enemies from REL modules at varying addresses, so name classes through
  `ClassResolver` (`src/mem/modules.rs`), never by comparing vtable addresses.
- Material bits differ: `Solid` is bit 19 in Prime 1 and 59 in Echoes. `CMaterialList`'s constants
  are Prime 1's; shared code uses `CMaterialList::solid(game)` and `flipped_tri(game)`.
- Each game has its own table of how entities are drawn (`src/world/renderer/entities/mod.rs`).
  `docs/echoes-entities.md` lists the Echoes ones that still need work.
- Trigger flags differ too: `trigger_flags` translates Echoes' to Prime 1's.

## Build & check

```sh
cargo build
cargo clippy --all-targets
cargo test
cargo fmt
```

`.rustfmt.toml` sets 2-space indent — match it.

No live Dolphin is available in this environment for most work. Use the `.raw` dump path
(`mem1.raw` and friends, 0x1800000 bytes of big-endian emulated RAM) for offline testing;
`mem1_echoes_sanc_temple.raw`, `mem1_main_gyro_chamber.raw` and `mem1_hive_gyro_chamber.raw`
are Echoes.
Memory-access code that needs a live process must be manually verified by the user.

## Conventions (keep consistent across every layer)

- **Big-endian conversion happens once**, in `GameMemory` (`src/mem/game_memory.rs`), via
  `from_be_bytes`. Nothing above that layer re-swaps bytes.
- **Address masking**: game pointers are `0x8...`-prefixed effective addresses. Always mask with
  `& 0x7FFFFFFF` before indexing the snapshot — `GameMemory::address_to_offset` already does this;
  route every read through it.
- **Explicit context, no globals.** Thread `&GameStructs` / `&GameMemory` explicitly, bundled into
  the small `Ctx<'a>` struct passed by reference. Don't reintroduce mutable statics.
- **`GameInstance` is the live handle**: an (address, type_name) pair with member traversal that
  auto-derefs pointer members and resolves inherited members. Its read/index contract (bitfield
  offset/length masking, auto-deref on pointer members) is assumed by every `.bs` file and call site
  downstream — change it carefully.
- Add or edit a `.bs` file rather than hardcoding struct offsets in Rust. Give members the decomp
  field they read (`f32 speed = mSpeed`, `bool flag = mFlags:3:1`) rather than a literal offset, so
  they resolve per game revision; literal offsets are only right for GM8E01_00 (or G2ME01).
  `cargo test layout` checks both kinds against the decomp.
- Prefer `Rc<str>` / `Rc<GameStruct>` over cloning `String` / struct maps on hot paths.
