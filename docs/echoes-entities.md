# Echoes entities still to do

One row is one task. Statuses: `todo`, `done`, `blocked: <what's needed>`.

Already drawn: triggers (box, orientated, ellipsoid, cylinder, water, safe zones), docks, doors,
platforms and script actors (box or collision hull), pickups, projectiles, bombs, power bombs,
collision actors. Enemies get a box and their health, other `CPhysicsActor`s and `CActor`s a box.

## Working on a row

1. Read the class in `../echoes-decomp`, mainly `GetCollisionPrimitive`, `GetPrimitiveTransform` and
   `GetTouchBounds`. Its member names can be guesses, so check what the code does with them.
2. Give the class its own file in `prime_defs/prime2/entities/`, removing its line from
   `classes.bs`. Use Prime 1's member names for the same concepts, and `= mField`, never an offset.
3. Hook it up in `src/world/renderer/entities/`: a different collision shape goes in
   `overridden_collision_primitives` (add an Echoes table), a different kind of drawing in
   `ECHOES_KINDS`.
4. If a dump has the class, add a test that compares what's read with something the game worked out
   itself, as `echoes_trigger_shapes_fill_the_games_world_bounds` does. If none has it, finish the
   code and set the row to `blocked: dump with <class>`.
5. Run `cargo test`, and clippy as `CLAUDE.md` says. Prime 1's tests must still pass. Format only
   the files you changed, as a bare `cargo fmt` also reformats the `bstruct` submodule.

Dumps (all G2ME01): `mem1_echoes_sanc_temple.raw`, `mem1_main_gyro_chamber.raw`,
`mem1_hive_gyro_chamber.raw`.

## Collision that isn't the default box

`draw_ai_collision` draws these once they're in the table. All are inline members.

| Class | Member | Shape | Status |
|---|---|---|---|
| `CWallCrawler` (and subclasses) | `mColSphere` | sphere | todo |
| `CMetroid` (and `CBabyMetroid`) | `mCollisionPrimitive` | sphere | todo |
| `CElitePirate` | `mCollisionAabb` | box | todo |
| `CGunTurretBase` | `mCollisionPrimitive` | box | todo |
| `CSporbTop` | `mSphere` | sphere | todo |
| `CSporbProjectile` | `mSphere` | sphere | todo |
| `CDarkSamus` | `mDiveAttack.mCollisionBox` | box, only during the dive attack | todo |
| `CSporbNeedle` | `mSphere` | sphere; not a `CAi`, so needs the `PhysicsActor` kind to look too | todo |
| `CBoostBallGuardian` | `mSphere` | sphere; not a `CAi` either | todo |
| `CScriptDestructibleBarrier` | `mCollision` | hull in an `auto_ptr`, placed by `mRenderXf` | todo |

## Actors whose box isn't the useful shape

Drawn as `renderBounds`, or not at all without "Render all actors" if they have no model.

| Class | What to draw | In a dump | Status |
|---|---|---|---|
| `CScriptDamageableTrigger` | `bounds`, relative to its position | main, hive | todo |
| `CScriptDamageableTriggerOrientated` | `mExtents` rotated by `transform` | no | todo |
| `CScriptSafeZoneCrystal` | `mBounds`, already in world space | hive | todo |
| `CScriptSafeZone` | a colour of its own; it's drawn as a plain trigger | hive | todo |
| `CScriptSpecialFunction` | `mTouchBounds` (an optional) | all | todo |
| `CScriptSpiderBallWaypoint` | `mAabox` | all | todo |
| `CScriptSpiderBallAttractionSurface` | `mAabb`, relative to its position | no | todo |
| `CScriptGrapplePoint` | a 1-unit cube at its position | sanc | todo |
| `CScriptRepulsor` | a sphere of `mRadius` | sanc | todo |
| `CScriptPlayerTurret` | `mBounds` | no | todo |

## Classes the decomp doesn't name yet

Listed as `CEntity`, with the module name shown in the objects window, and never drawn. The fix is a
named vtable in `../echoes-decomp`, then `tools/gen_decomp_data.sh`. Don't guess a class from the
module's name alone: `Splitter` has several. Changes to `../echoes-decomp` need the user's OK.

| Module | In a dump | Status |
|---|---|---|
| `Splitter` (vtable `lbl_75_data_448`, 2 entities; probably `CSplitterCommandModule`) | sanc | todo |
| `RubiksPuzzle` | main | todo |
| `Ing` | hive | todo |
| `ScriptPlayerProxy` | hive | todo |
| `WispTentacle` | hive | todo |

No vtable is named in these either, but no dump has them:
`AIMannedTurret`, `DarkCommando`, `BacteriaSwarm`, `Blogg`, `CommandoPirate`, `DarkTrooper`,
`EmperorIngStage1`, `EmperorIngStage3`, `IngBoostBallGuardian`, `IngBlobSwarm`, `IngPuddle`,
`IngSnatchingSwarm`, `IngSpaceJumpGuardian`, `IngSpiderballGuardian`, `IngSwarm`, `MediumIng`,
`MetareeSwarm`, `MinorIng`, `MysteryFlyer`, `OctapedeSegment`, `PillBug`, `PlantScarabSwarm`,
`Rezbit`, `SandBoss`, `ScriptPlayerTurret`, `Shredder`, `Shrieker`, `SkyRipple`, `SnakeWeedSwarm`,
`SpacePirate`, `SpankWeed`, `Splinter`, `StoneToad`, `SwampBossStage1`, `SwampBossStage2`,
`WallCrawler`, `WallCrawlerSwarm`.

## Needs the user

- AI state names over enemies. Echoes has no `CAiState`, so `patterned_state_name` finds nothing.
- Swarms (`CSwarmBasics` and similar), which are one entity with many bodies.
- Bosses made of several entities, beyond the collision actors that are already drawn.
