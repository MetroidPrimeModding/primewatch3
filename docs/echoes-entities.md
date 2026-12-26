# Echoes entities still to do

One row is one task. Statuses: `todo`, `done`, `blocked: <what's needed>`, `unused` (no room on the disc places it, so it
can't be checked against a dump). `tools/find_echoes_rooms.py` lists which rooms place each class.

Already drawn: triggers (box, orientated, ellipsoid, cylinder, water, safe zones), docks, doors,
platforms and script actors (box or collision hull), pickups, projectiles, bombs, power bombs,
collision actors, swarms. Enemies get a box and their health, other `CPhysicsActor`s and `CActor`s a box.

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

Dumps (all G2ME01) are in `captures/echoes/G2ME01/`, named `mem1_<room>.raw`. Tests open them with
`load_mem1_echoes_room`.

## Collision that isn't the default box

`draw_overridden_collision` draws these from `ECHOES_OVERRIDDEN_PRIMITIVES`.
`echoes_overridden_collision_matches_the_games_sorted_lists` compares them with the game's own bounds.
The touch bounds of `CWallCrawler`, `CMetroid` and `CDarkSamus` don't come from these shapes, so less
is checked for them.

| Class | Member | Shape | Status |
|---|---|---|---|
| `CWallCrawler` (and subclasses) | `mColSphere` | sphere | done |
| `CMetroid` (and `CBabyMetroid`) | `mCollisionPrimitive` | sphere | done |
| `CElitePirate` | `mCollisionAabb` | box | done |
| `CGunTurretBase` | `mCollisionPrimitive` | box | done |
| `CSporbTop` | `mSphere` | sphere | done |
| `CSporbProjectile` | `mSphere` | sphere | done |
| `CDarkSamus` | `mDiveAttack.mCollisionBox` | box, only during the dive attack | done |
| `CSporbNeedle` | `mSphere` | sphere; not a `CAi`, so needs the `PhysicsActor` kind to look too | done |
| `CBoostBallGuardian` | `mSphere` | sphere; not a `CAi` either | done |
| `CScriptDestructibleBarrier` | `mCollision` | hull in an `auto_ptr`, placed by `mRenderXf` | unused |
| `CMinorIng` | the default box, placed at a bone of its model | box | blocked: needs the animation's bone positions (`base_access` has the class) |

## Actors whose box isn't the useful shape

`src/world/renderer/entities/volume.rs` draws these under "Render actors".
`echoes_volumes_match_the_games_sorted_lists` compares them with the game's own bounds, except for
a repulsor's radius, which it doesn't store.

| Class | What to draw | In a dump | Status |
|---|---|---|---|
| `CScriptDamageableTrigger` | `bounds`, relative to its position | main, hive | done |
| `CScriptDamageableTriggerOrientated` | `mExtents` rotated by `transform` | no | unused |
| `CScriptSafeZoneCrystal` | `mBounds`, already in world space | hive | done |
| `CScriptSafeZone` | a colour of its own and an outline, at `mActivation` times its scale, orange or red when `mZoneType` is `Hurtful` or `Echo` | hive, portal site | done |
| `CScriptSpecialFunction` | `mTouchBounds` (an optional), HUDTarget only | all | unused |
| `CScriptSpiderBallWaypoint` | `mAabox` | all | done |
| `CScriptSpiderBallAttractionSurface` | `mAabb`, relative to its position | watch station | done |
| `CScriptGrapplePoint` | a 1-unit cube at its position | sanc | done |
| `CScriptRepulsor` | a sphere of `mRadius` | sanc | done |
| `CScriptPlayerTurret` | `mBounds` | sanc entrance | done |

## Swarms

`src/world/renderer/entities/swarm.rs` draws each body as a small box under "Render swarms".
`echoes_swarm_bodies_are_inside_the_games_bounds` checks them.

| Class | What to draw | In a dump | Status |
|---|---|---|---|
| `CSwarmBasics` (and subclasses) | active `mBoids`, `mBoidRadius` across | flyer, ing blob, metaree | done |
| `CBacteriaSwarm` | active `mBoids`, `mBoidRadius` across | reliquary access | done |
| `CSnakeWeedSwarm` | a post at each weed, sunk by its `mDepth` | torvus lagoon | done |
| `CFishCloud` | active `mBoids` | torvus lagoon | done |
| `CIngSnatchingSwarm` | `mTouchBounds` (an optional) | no | blocked: dump with the swarm on screen |

## Classes in REL modules

Every entity class in a REL module now has a named vtable, so none should show up as `CEntity`.
If one does, look for its vtable in `../echoes-decomp/config/<version>/rels/<module>/symbols.txt`;
name it there and run `tools/gen_decomp_data.sh`. Changes to `../echoes-decomp` need the user's OK.

`IngSwarm` and `WallCrawlerSwarm` define no vtables of their own.

## Needs the user

- AI state names over enemies. Echoes has no `CAiState`, so `patterned_state_name` finds nothing.
- Bosses made of several entities, beyond the collision actors that are already drawn.
