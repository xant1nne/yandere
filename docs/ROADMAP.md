# Port roadmap: `reference` (C++) -> `yandere-core` (Rust)

Reference root: `<local-path> Desktop\reference\reference`.
Target: CS2 build **14201**, tested **offline / `-insecure` community servers only**.

## Frozen surface (do not touch)

- **Menu + loader**: stay visually 1:1 with the reference. No new tabs, no Lua.
- **ESP**: keep ours as-is. Not part of the port.
- Six tabs: Legitbot, Players, Visuals, Skins, Misc, Config.
- Existing controls may be bound to settings and their persistence corrected without
  changing the layout, labels, tabs or visual style. Any new control or visual change
  is outside this frozen surface and requires explicit approval.

## Current status (honest)

Previously reported working: menu, loader/inject end-to-end, config/persistence,
HUD/watermark, ESP (ours), and a couple of basic world functions. These are historical
reports, not fresh runtime verification of the current working tree.

**Reported non-working features requiring investigation** (menu toggles exist,
but no verified engine effect):
movement, weather particles, 3D snow, chams, world material, snow cover / wet floors,
custom skybox, atmosphere / time of day, frost, post-fx passes.

Implementation exists in `feature/src/world/*` and `feature/src/movement/*`.
Source presence and compilation do not establish runtime wiring or explain a reported
failure. Determine that separately for each module; do not classify every implementation
as a stub without evidence.

Status vocabulary used below:

- **implemented / unverified**: logic is present in source; runtime acceptance is open.
- **reported broken**: a test report describes failure; the current cause is unconfirmed.
- **verified**: a dated runtime result identifies the tested build and acceptance result.

The appendix is an implementation map, not a runtime completion checklist. No feature
may be promoted to verified solely because its row says reuse or extend.

### Nade suite (implemented / unverified, 2026-12-12)

Added outside the `reference` port, all menus/controls new and therefore awaiting approval
against the frozen surface:

- **Grenade trajectory (prediction + tracer)** - `feature/src/misc/projectile.rs`.
  Prefires the held grenade in `CreateMove` with the reference `projectile.trajectory`
  integrator (gravity x0.4, hull 2u, elasticity 0.45, velocity inherit 1.25, per-family
  detonation rules) and draws the cached path on the overlay. Uses
  `trace::hull_trace_checked` with the grenade collision mask `0x201CF003` and reads
  `CCSWeaponBaseVData.m_flThrowVelocity` / `C_BaseCSGrenade.m_flThrowStrength` by schema
  name. Needs an in-game look: bounce/landing accuracy and per-command trace cost.
- **Nade helper (lineups)** - `feature/src/misc/nade_helper.rs` +
  `resources/src/nade_lineups.rs`. Loads reference/reference-format JSON from
  `<configs>/nades/*.json` at runtime, draws stored trajectories, "stand here" and
  "aim here" guides, and snaps view angles to the nearest lineup while its bind is held.
  Never tested against a live map; path/label projection unverified.
- **Binds** - `core/src/systems/input.rs` gains `BindLatch` (Always/Hold/Toggle latch) and
  `KeyCapture` (arbitrary VK capture). The menu bind editor (`render/src/menu/core.rs`)
  now captures any key instead of the fixed 10-key combo, and the hotkeys overlay names
  arbitrary keys. No `config/src/bind.rs` was added: the existing serialized
  `MovementBind { key, mode }` already covers persistence, so a second bind type would
  duplicate it.

### Reported in the 2026-12-12 test build (must fix)

- **Skins 3D item preview** - looks bad / unusable. The native `MapItemPreviewPanel`
  driver (`render/src/inspect/item_preview.rs`) is wired to the menu but has never been
  confirmed in game; the capture marker, per-build item id (`GetFauxItemIDFromDefAndPaintIndex`)
  and camera all need an in-game look before it counts as done.
- **Skins changer** - applying a skin does nothing in game. The menu writes the typed
  `settings.skins` block (`applied` / `knife` / `gloves` / `agent_*` + `apply_revision`),
  but the apply path in `feature/src/changer/*` produces no visible change.
- **Movement** - every movement feature is dead in game.
- **Triggerbot** - does not fire.

## Rules for the port

1. One module at a time; each ships only when verified in game. No new placeholders.
2. Build shared **engine primitives** first (P-series), then features on top.
3. `reference` signatures are **build-specific** (pinned to 14172 / 10-22). Every pattern,
   RVA and struct offset must be re-found and validated against the local modules
   (`client.dll`, `scenesystem.dll`, `materialsystem2.dll`, `tier0.dll`,
   `soundsystem.dll`, `resourcesystem.dll`) before use.
4. Behaviour only in `feature` / `app`. Rendering must not mutate simulation state.
5. New files / interface changes require explicit approval (see `AGENTS.md`).
6. Every phase runs: `cargo fmt --all -- --check`, `cargo check/test/clippy`, then a live
   in-game check, then deploy to `dist\yandere.exe` and `OneDrive\Desktop\yandere.exe`.

## Shared engine primitives (build once, reuse everywhere)

| id | primitive | what it gives us | `reference` anchor |
|---|---|---|---|
| P1 | Hook infra (vtable/call detour, near stub) | inject/restore detours | `hooking::manager` (already have Rust equivalent) |
| P2 | Pattern/signature + RVA registry | resolve engine symbols per build | `protection\patterns.cpp` |
| P3 | Particle API | snow/rain/stars/lightning effects | `particle_create_effect` / `set_control_point` / `set_transform` / `destroy_effect` / `resource_system_load`, `init_particle_path_buffer_alt` |
| P4 | Scene material override | chams, world material, snow cover/wet | `GeneratePrimitives` hook + KV3 load + `CreateMaterial` + clone cache |
| P5 | Scene render handoff | own GPU passes into the scene | HDR RTV + scene DSV, "insert before first translucent" |
| P6 | D3D11 helper layer | fullscreen-tri, HLSL compile, SRV/RTV, MSAA | postfx / flashlight passes |
| P7 | Schema resolver + owner lookup | entity class hash, fields by name | `SCHEMA(...)`, `owner_handle @ scene_object+0xC0` |
| P8 | Custom scene objects | backtrack / on-shot / ghost models | `MeshSystem001` vfunc 20 / `SceneSystem_002` vfunc 16 |
| P9 | Console/cvar layer | force cvars, read movement params | engine console |
| P10 | Audio | rain loops + thunder | VPK read + Media Foundation + XAudio2 + `play_sound` |

## Phases

Execution order: M1 -> R1 -> M1.5 dependency gate -> M1.5 -> M2..M10.
The dependency gate completes P4/P5/P6 before M1.5 consumers need them; M3/M7
then add their own features on those shared primitives rather than rebuilding them.
All phases below remain open until their acceptance evidence is recorded.

### Acceptance ledger (2026-12-12 source audit)

| phase | evidence available now | outstanding acceptance |
|---|---|---|
| M1 | movement source and unit tests exist; reported broken | offline movement measurements |
| R1 | existing combat source and unit tests exist; reported broken | successful reproduction/retest |
| M1.5 | changer and native inspect integration exist; both reported broken | dependency gate, night/sky results, changer and preview retests |
| M2 | weather/lightning modules and particle resources exist | visible effects, toggle cleanup |
| M3 | material modules exist; app calls settings synchronization | material behavior and restoration |
| M4 | chams modules exist | requested categories/layers and optional glow results |
| M5 | built-in sky selection and basic material variants exist; requested shader packs and night-light tables not found | full sky/theme/night-light implementation and results |
| M6 | eight postprocess presets exist; requested 18 atmosphere presets and time-of-day publisher not found | atmosphere implementation, atomic application and restoration |
| M7 | backbuffer postprocess exists; requested scene passes not found | scene handoff, requested passes and MSAA results |
| M8 | shader exposure and motion blur exist; frost and exposure-volume implementation not found | remaining implementation and runtime results |
| M9 | thunder playback uses WinMM/MCI; requested rain-loop / Media Foundation / XAudio2 path not found | rain-loop implementation, playback and resource cleanup |
| M10 | static checks below passed on the current working tree | full runtime regression and deployment |

No live game check or deployment was performed in this audit. Source existence is
recorded only to prevent already-written code from being mistaken for missing code.

Evidence for the remaining-phase inventory:
- `config/src/settings.rs::PostProcessSettings::apply_preset` selects eight image
  grading presets. It does not supply the M6 atmosphere snapshot/restore contract.
- `render/src/backend/postprocess.rs::apply` copies the supplied backbuffer and draws
  a fullscreen triangle with no depth target. Its shader in
  `render/src/shaders/postprocess_ps.hlsl` performs grading and camera blur. That
  establishes existing postprocess work, not the M7 scene-depth handoff or snow mesh.
- `feature/src/world/lightning.rs::ThunderAudio` plays the embedded MP3 through MCI;
  its `close` path closes playback and removes the temporary file. This is an
  existing thunder path, not evidence of the requested M9 rain-loop backend.
- The target checkout has no top-level `assets/` or `tools/` directory. The M5 shader
  pack and generation-tool deliverables listed below have not been found in the
  current source inventory. This statement does not cover the reference checkout.

These are source observations, not proof that the corresponding effects work in game.

### M1 - Movement  ← *starting point*

Goal: real, verifiable movement. `reference` sources: `project/core/features/movement/*`,
orchestrated in `project/core/hooks/impl/cheat.cpp` (create_move ~1220-1568).
Our files: `feature/src/movement/*`, `core/src/systems/usercmd*.rs`.

Layout to confirm for 14201 (`usercmd` layout in `systems.hpp:136`):
- `base_usercmd_pb` impl: `has_bits@0x00`, `subtick_moves@0x08` (arena/size/rep),
  `m_move_crc@0x20`, `m_buttons_pb@0x28`, `m_viewangles@0x30` (x/y/z at +0x08/0x0C/0x10),
  `forwardmove@0x48`, `leftmove@0x4C`, `upmove@0x50`, `impulse@0x54`,
  `random_seed@0x5C`, `m_consumed_server_angle_changes@0x6C`, `cmd_flags@0x70`.
- `subtick_move_step` = **0x28**: `button@0x08`, `pressed@0x10`, `when@0x14`,
  `analog_forward@0x18`, `analog_left@0x1C`, `pitch@0x20`, **`yaw@0x24`**.
- Engine subtick cap **32**; `reference` self-budget **28**. `message_impl_offset = 0x10`.
- Button state `{vtable, value, value_changed, value_scroll}` -> pb buttonstate1/2/3.

Sub-tasks (order = priority):
1. Verify command layout + CRC + subtick allocator/rollback; wire diagnostics.
2. **Bunnyhop**: predicted-landing hull trace (`m_Collision` mins/maxs, duck-adjusted
   origin, `maxs.z=72`, end `z-2`, `round(f*64)/64`); emit **release@(when-1/64) +
   press@when**; strip `in_jump` every airborne tick; ground **recovery tap**; optional
   miss chance (15%, held 2-5 ticks).
3. **Auto strafe**: NL `nl_strafe_step` (gain `asin((wish_cap-accel)/speed)`, turn
   `asin(-min(wish_cap*2,accel)/(speed*2))`, blend by turn-speed, side flip);
   stamina `(1-stamina/100)^2`; **re-express `last_movement_impulses` from previous
   applied yaw into current command yaw**; step budget 28 + rollback.
4. **Jumpbug**: 4-step duck/jump pulse; hard gate `normal.z >= 0.985`, active on
   `normal.z>=0.98 || horiz*normal>=0`.
5. **Edgejump**: 1-tick/2-tick column trace + lateral stair scan
   (`0,±7,±14,±22,±34`, step 0.12-48u) -> synthetic `in_jump` press edge.
6. **Edgestop**: same probes + friction-predicted approach; counter-move at
   `atan2(vel)+180°`, magnitude `min(speed,accel_speed)/max_weapon_speed`.
7. **Quickstop** + **Slowwalk**: solve pulse duration from real ground physics
   (friction-first, `dt=1/64`); under `sv_quantize_movement_input` encode direction as
   nearest of **8 W/A/S/D combos** (never subtick yaw).
8. **Fast ladder**: force `forwardmove=-1`, `leftmove=±1`, set nav bits, view yaw ±90.
9. **Movement fix / free yaw**: final `when=0` analog sync step + **sort steps by
   `when`**; free yaw = `+d@0 / 0@1 / -d@1` then restore command angle.
10. **Recorder** playback/capture on the corrected layout.

Test: offline map; measure bhop speed gain, strafe gain in air, jumpbug no-damage
landing, edgejump cadence.

Pixel-surf audit (2026-12-13): `feature/src/movement/pixelsurf.rs` had a move-type
filter that only rejected the bitwise result `7|8|9`, so ladder, noclip and observer
could pass through. It also retained the previous wall lock when origin, velocity,
camera or tracing became unavailable, and ignored `pixel_surf_silent`. Those defects
are fixed and covered by unit tests. The controller is still only a four-direction,
one-unit nearest-wall probe with a tangent heading; it has no finite-surface sweep,
lip/ledge candidate scoring, multi-tick forecast or contact confirmation like the
reference `pixel_surf_prediction` / `pixel_surf_spots` path. Therefore it remains
implemented / unverified, and the next redesign should be staged as:

1. pure geometry layer: swept hull contact, normal classification and candidate
   scoring, with deterministic tests against finite walls, lips, corners and gaps;
2. forecast layer: bounded two-tick movement prediction that can reject a wall which
   is reachable only for one frame or would lose tangential speed;
3. command layer: encode the chosen world wish while preserving user input edges,
   then add runtime diagnostics for probe count, candidate, forecast validity and
   hand-back.

Do not call the feature working until the three layers have tests and an offline
runtime retest records sustained contact, preserved tangential speed and clean exit.

### R1 - Reported triggerbot regression

This is a repair of our existing combat implementation, not a port of
`reference/features/combat/**`. Keep its configuration and existing UI surface.
Record a reproducible offline test, its expected and observed firing behavior,
the tested build and the result after a fix. Acceptance remains open while the
2026-12-12 failure report has no successful retest.

### M1.5 - Extra port targets (requested next, right after movement)

Beyond the main `reference` port. Appended here (not renumbered) so M2..M10 keep their ids.

Dependency gate: P4 (scene materials), P5 (scene render handoff) and P6 (D3D11
helpers) must have their own verified results before night mode and sky rendering
can be accepted. This gate does not imply completion of the later M3/M7 features.

- **Night mode (ночной режим)** - source `reference`. `features\world\impl\night_lights.cpp`,
  `night_lights_table.hpp`, `postfx\postfx_ps_night_lights.hlsl`; reuses primitives
  P4/P5/P6 and the client dynamic-light manager (see M5 "Night lights"). Its own shaders
  live in `assets\` (`assets\shader_markers\*` + night sky packs).
- **Custom skybox loading** - source `reference`. `features\world\impl\sky_shader.cpp`,
  `sky_shader_packs.cpp`, `sky_dome.cpp`, `sky_objects.cpp` (see M5 sky path). Assets:
  `assets\sky_shaders\*.hlsl` + `*.json` (`sky_pack_1`, `sky_pack_2`, `space_pack`,
  `cloud_pack`, `reference_skies`, `reference_materials`), plus `assets\galaxy\*`,
  `assets\prism_vortex\*`.
- **Skins changer** - source `reference` `features\changer\**` -> `feature\src\changer\*`
  (extend; we already own a changer).
- **Skins: 3D weapon inspect preview (inside the changer)** - source `velocity-cs2`:
  `<local-path> Desktop\velocity-linux\velocity-linux\velocity-cs2`
  - the in-menu 3D weapon/skin model preview (the "inspect"), *not* code inspection.
  Port it.

Note (request wording): night mode, custom skyboxes and the skin changer come from
`reference`; from `velocity-linux\velocity-cs2` only the 3D weapon inspect preview.

### M2 - Particles + Weather + Lightning

`reference`: `world\impl\weather.cpp`, `lightning`, `rain_audio` (audio in M9).
Primitive P3. Effects: snow/rain/stars (ours) plus sakura/ash/butterflies/fireflies/
autumn leaves/shooting stars/hearts; rain control-point map (CP3-CP10), splash/ripple/
mist children; wet-surface shader params. Lightning: natural bolt + classic v3, interval
+ intensity ramp. Test: precipitation visible around the camera, no leak on toggle.

### M3 - Scene material override + World material + Snow cover / wet

`reference`: `world\impl\surface_weather.cpp`, `material_clone.hpp`.
Primitive P4. Hook the scene draw batch (primitive record 0x70: material@0x20,
copy@0x28, color@0x50; scene-object@0x18). Material classification on the game thread;
signature-keyed clone cache; snow-cover tiers + "tops" per-face; wet floors
(darken albedo/roughness, flat-gloss normals, `F_SPECULAR_INDIRECT`). Engine pak01
textures. Verify the existing settings-to-feature path for `world_material` /
`world_color`; the current `app` calls material settings synchronization, so a
forced-off override must not be assumed without reproducing it.

### M4 - Chams + Glow

`reference`: `esp\player\player.chams.cpp`, `item.chams.cpp`, `*.glow.cpp`,
`glow_outline.cpp`, `aura.cpp`, `primitive_buffer.hpp`, `glove/viewmodel/history`.
**Salvage the logic, write our own render.** Categorization (enemy/team/local/ragdolls,
weapon, arms, gloves, charm, item groups), 3 layers (secondary/ignorez, primary/visible,
overlay/draw-last), `draw_last@0x62 bit 3`, `draw_order@0x58`, prepass bit
`scene_object+0x78 bit 3`, material variants (`cham_ids` enum + ignorez twins),
per-primitive tint @0x50, dissolve, backtrack/onshot history. Glow = separate subsystem
(`is_glowing`/`get_glow_color` + PS swap) - optional, own outline render.

### M5 - Custom skybox + World themes + Night lights

`reference`: `sky_shader.cpp`, `sky_shader_packs.cpp`, `sky_dome.cpp`, `sky_objects.cpp`,
`world_theme.cpp`, `world_theme_table.hpp`, `scene_layers.cpp`, `night_lights.cpp`,
`night_lights_table.hpp`, `shader_materials_table.hpp`.

**Custom skybox** - two paths chosen at Present, on top of primitives P4/P5:
- Preferred: inject a sky-layer window via `scene_batch_begin` (CRenderBatchList::Begin)
  + `IRenderContext` **vfunc 142** queue callback (`rendersystemdx11`), views
  `"Player 0"` / `"Csgo3DSkyboxView"`; swap every draw's pixel shader to the procedural
  sky PS between layer begin/end (VS/depth/MSAA stay engine's). Lands in HDR RT behind
  the 3D skybox, through engine exposure/tonemap.
- Fallback: Present draws the sky where `postfx_depth` is sky and no HUD, own tonemap.
- Static skybox material: build a `sky.vfx` KV3 (`SkyTexture`/`g_tSkyTexture`,
  `g_flBrightnessExposureBias`) and load via CreateMaterial.
- Sky shader packs (Starline `.json`+`.hlsl`, `EvaluateSky(dir,time)`), compile with
  `D3DCompile` (`d3dcompiler_47`, no `LoadLibrary`), `ps_5_0`/`ps_4_0`, cubemap cache
  256..2048, RT `R16G16B16A16_FLOAT`, `SampleDesc.Count==1`.
- Shader markers: `PSSetShaderResources` hook remaps a marker `vtex` SRV (by size) to a
  live 512x256 texture (~30 Hz). Marker table `sky_00..64`.

**World themes** - hook the `draw_scene_object` batch: overwrite material@+0x20/copy@+0x28
with a **clone keeping the original shader** (family `env/env_blend/lmg/complex/vlg`),
loaded via CreateMaterial. `floor_tier` (0 blacklist / 1-3 coverage / 4 world / 5 prop)
+ `material_scan` flags + `vetoed()` blacklist (characters/weapons/sky/effects/decals/
foliage/...). Data tables: **117 surfaces** + **73 themes** (`world_theme_table.hpp`,
append-only indices into config). Per-family `apply_theme` shader-param names as in
`world_theme.cpp`.

**Night lights** - reuse the client **dynamic-light manager** (32 entries, 0x50 each,
at `manager+0x18`); own key base `0x4E4C5400` (`'NLT'`), 24 slots, 6 reserved for game
flashes, 5 s lifetime. Placement on **frame stage 6** (radial traces, mask `0x1c3003`),
color written to light scene object **+0xE4**, GPU lamp pass in postfx (max 96 lights).
Table: 24 maps / 7858 lights.

Assets/tools: `assets\sky_shaders\*`, `assets\shader_markers\*`, `tools\world_themes\
gen_themes.py`, `tools\nightlights\extract.py`, `tools\skyshader\{embed,make_shader_
materials}.py` -> generated headers embedded via `include_str!`/`include_bytes!`.

### M6 - Atmosphere presets + Time of day

`reference`: `atmosphere.cpp` (18 presets applying a whole look atomically; snapshot/restore),
`time_of_day.cpp` (override layer: sky/world/sun color, fog, bloom; sun color at light
scene object +0xE4; frame stage 7 publisher + render-worker snapshot ring).
No own render - pure override layer over the settings both write.

### M7 - Own D3D11 passes (3D snow etc.)

`reference`: `deep_snow.cpp`, `deep_snow_level.cpp`, `postfx.cpp`, `postfx_depth.cpp`,
`flashlight.cpp`, `smoke_alpha.cpp`, `kill_wave.cpp`.
Primitives P5 + P6. **Volumetric 3D snow** (traced mesh over 8u/64x64 tiles, 512u, max
720 tiles; deep-snow presets; sky map 2048x2048 R32F), object snow, puddles post-fx,
flashlight, smoke alpha (per-sample MSAA), kill wave. Insert before first translucent.

### M8 - Frost, exposure, post-fx extras

`reference`: `frost.cpp` (WorldRendererMgr vtable set/is frost), `exposure.cpp`
(P move/measure volume lock), motion blur / postfx depth pieces.

### M9 - Rain audio + extras

`reference`: `rain_audio.cpp`. Primitive P10: read CS2 loops from pak01, decode via Media
Foundation, own XAudio2 voice; thunder via engine `play_sound`. Manual-map safe.

### M10 - Final verification + docs

Full offline regression across all modules; update `ARCHITECTURE.md`, `README.md`;
remove any temporary overrides confirmed to remain in `app`; deploy final build
only after runtime acceptance. Documentation updates alone do not complete M10.

## Appendix A - File-by-file port map (`reference` -> `yandere-core`)

What to port **from where -> to where**. Roots used below (short forms):

- **REF** = `<local-path> Desktop\reference\reference`
- **OURS** = `<local-path> Desktop\yandere-core\yandere`
- **REF\p** = `REF\project` (patterns, systems, hooks, features live under `REF\project`).

Status legend: **reuse** (exists; integration still needs verification) - **extend**
(existing file, add missing logic) - **implemented / unverified** (source exists,
runtime acceptance open) - **NEW** (file to create; needs explicit approval per
`AGENTS.md`). These labels describe source work, not successful runtime tests.

### A.0 - Infrastructure, registry, menu (frozen where noted)

| REF source | OURS destination | status |
|---|---|---|
| `project\protection\patterns.cpp`, `patterns.hpp` | `config\src\signatures\patterns.rs`, `config\src\signatures\offsets.rs` | extend (re-find per 14201) |
| `project\systems\systems.hpp` (usercmd/pawn layout) | `core\src\systems\usercmd.rs`, `config\src\signatures\offsets.rs` | extend |
| `project\core\hooks\impl\cheat.cpp` (install table + orchestrators) | `app\src\lib.rs`, `core\src\utilities\hooks.rs` | reuse/extend |
| `project\core\hooks\hooks.hpp`, `impl\utility.cpp` | `core\src\utilities\hooks.rs`, `threading.rs` | reuse |
| `SCHEMA(...)` field access | `core\src\systems\entity.rs`, `pawn.rs` | extend |
| `project\core\features\features.hpp` | `feature\src\lib.rs` + `feature\src\*\mod.rs` | reuse |
| pattern scanner / module cache | `core\src\utilities\pattern.rs`, `modules.rs` | reuse |
| memory read/write (`vmem`) | `core\src\utilities\memory.rs`, `mutation.rs` | reuse |
| menu / HUD frame + widgets | `render\src\menu\*`, `render\src\widgets\*` | **frozen 1:1** |
| settings/UI state | `config\src\settings.rs`, `ui_state.rs`, `storage.rs` | extend |
| D3D11 device/Present/Resize + SRV capture | `render\src\backend\dx11.rs`, `hooks.rs`, `srv_capture.rs` | extend |
| D3D11 post-fx passes + shader store | `render\src\backend\postprocess.rs`, `shaders.rs`, `shader_calls.rs` | extend/NEW |

### A.1 - M1 Movement

| REF source | OURS destination | status |
|---|---|---|
| `features\movement\impl\bunnyhop.cpp` | `feature\src\movement\bhop.rs` | extend |
| `features\movement\impl\airstrafe.cpp` | `feature\src\movement\impls.rs` (+ `forecast.rs`) | extend |
| `features\movement\impl\airstrafe.cpp` (`avoid_collisions`, neverwin `0x1801F95C0`) | `feature\src\movement\impls.rs` (`avoid_collisions`, gated by `movement.obstacle_avoidance`) | implemented / unverified |
| `features\movement\impl\jumpbug.cpp` | `feature\src\movement\jumpbug.rs` | extend |
| `features\movement\impl\edgejump.cpp` | `feature\src\movement\impls.rs` (`run_edge_jump`) | extend |
| `features\movement\impl\edgestop.cpp` | `feature\src\movement\impls.rs` (`run_edge_stop`) | extend |
| `features\movement\impl\quickstop.cpp`, `quickstop_control.hpp` | `feature\src\movement\impls.rs` | extend |
| `features\movement\impl\slowwalk.cpp`, `slowwalk_control.hpp` | `feature\src\movement\impls.rs` | extend |
| `features\movement\impl\fastladder.cpp` | `feature\src\movement\impls.rs` | extend |
| `features\movement\impl\slidewalk.cpp` | `feature\src\movement\impls.rs` | NEW (optional) |
| `features\movement\impl\pixel_surf.cpp`, `pixel_surf_spots.cpp`, `pixel_surf_*.hpp`, `pixel_*.hpp` | `feature\src\movement\pixelsurf.rs` | extend |
| `features\movement\pixel_surf_entry.hpp` (`pixel_hold` heading) | `feature\src\movement\pixelsurf.rs` (`hold_heading`, gated by `movement.pixel_surf`) | implemented / unverified |
| `features\movement\movement_wish_keys.hpp` (`encode_world_wish`/`encode_world_direction`/`encode_coast`, `encoding_control`) | `feature\src\movement\forecast.rs` (`WishEncoding`; edge-guide keyed steering, gated by `movement.edgebug`) | implemented / unverified |
| `features\movement\impl\mesh_spots.cpp`, `mesh_spots.hpp`, `mesh_spot_classify.hpp` | `feature\src\movement\pixelsurf.rs` | NEW |
| `features\movement\impl\rn_mesh.cpp`, `rn_mesh.hpp` | `feature\src\movement\pixelsurf.rs` | NEW |
| `features\movement\impl\head_surf.cpp` | `feature\src\movement\` | NEW (optional) |
| `features\movement\impl\blockbot.cpp`, `blockbot_prediction.cpp` | `feature\src\movement\` | NEW (optional) |
| `features\movement\impl\fireman.cpp`, `fireman_control.hpp`, `fireman_diagnostics.hpp` | `feature\src\movement\` | NEW (optional) |
| `features\movement\impl\ghost_keys.cpp`, `ghost_keys.hpp` | `feature\src\misc\` | NEW (optional) |
| `features\movement\impl\texture_bug*.cpp/.hpp`, `texture_seam.cpp/.hpp` | `feature\src\movement\` | NEW (optional) |
| `features\movement\impl\recorder.cpp`, `recorder_*.cpp`, `recorder*.hpp` | `feature\src\movement\recorder.rs` | extend |
| `features\movement\impl\autotest.cpp`, `autotest.hpp` | `feature\src\movement\telemetry.rs` | extend |
| `features\movement\impl\test_strafer.cpp` | `feature\src\movement\impls.rs` (tests) | extend |
| `features\movement\impl\player_particles.cpp`, `player_trail.cpp` | `feature\src\misc\` | NEW (optional) |
| `features\movement\movement.hpp`, `movement_events.hpp`, `movement_wish_keys.hpp`, `subtick_schedule.hpp` | `core\src\systems\usercmd.rs`, `usercmd_directional.rs` | extend |
| `features\movement\view_keep.hpp` | `feature\src\movement\impls.rs` (movement fix) | extend |
| `features\movement\edgebug*.hpp`, `edge_contact.hpp`, `surf_*.hpp`, `contact_probe.hpp`, `corner_seek.hpp`, `climb_probe.hpp` | `feature\src\movement\forecast.rs` | extend |
| `features\movement\world_edge_indicator.hpp` | `render\src\widgets\hud.rs` | extend |
| create-move orchestrator in `hooks\impl\cheat.cpp` (~1220-1568) | `app\src\lib.rs` (`hk_command_ready`), `feature\src\combat\cmd.rs` | reuse/extend |

### A.2 - M2 Particles + Weather + Lightning

| REF source | OURS destination | status |
|---|---|---|
| `features\world\impl\weather.cpp` | `feature\src\world\weather.rs` | extend |
| `features\world\weather_types.hpp`, `weather_controls.hpp` | `feature\src\world\weather.rs`, `config\src\settings.rs` | extend |
| `features\world\sky_lightning.hpp` | `feature\src\world\lightning.rs` | extend |
| `features\world\impl\scene.cpp` (shader params) | `feature\src\world\scene.rs`, `shader_calls.rs` | extend |
| `tools\worldfx\content\particles\**` (embedded) | `resources\src\weather_particles.rs` | extend |
| weather menu UI | `render\src\menu\weather.rs` | existing-control settings/persistence only; visual surface frozen |

### A.3 - M3 Scene material override + World material + Snow cover / wet

| REF source | OURS destination | status |
|---|---|---|
| `features\world\impl\surface_weather.cpp`, `surface_weather.hpp` | `feature\src\world\materials\native.rs` | extend |
| `features\world\impl\material_clone.hpp` | `feature\src\world\materials\kv3.rs` | extend |
| `features\world\primitive_scope.hpp` | `feature\src\world\materials\mod.rs` | extend |
| `features\world\impl\scene.cpp` (draw batch) | `feature\src\world\scene.rs` | extend |
| `features\world\impl\blood_color.cpp`, `flash_color.cpp`, `grenade_colors.cpp`, `bomb_led.cpp` | `feature\src\world\` | NEW (extras) |

### A.4 - M4 Chams + Glow (salvage logic, own render)

| REF source | OURS destination | status |
|---|---|---|
| `features\esp\player\player.chams.cpp` | `feature\src\world\materials\chams.rs`, `chams_materials.rs` | extend |
| `features\esp\item\item.chams.cpp`, `item.overlay.cpp`, `item_geometry.hpp` | `feature\src\world\materials\chams.rs` | extend |
| `features\esp\player\player.overlay.cpp`, `other\other.overlay.cpp` | `feature\src\world\materials\chams.rs` | extend |
| `features\esp\primitive_buffer.hpp` | `feature\src\world\materials\mod.rs` | extend |
| `features\esp\history_material.hpp` | `feature\src\world\materials\chams.rs` | extend |
| `features\esp\glove_passes.hpp`, `viewmodel_passes.hpp`, `world_geometry.hpp` | `feature\src\world\materials\chams.rs` | extend |
| `features\esp\aura.hpp`, `player\aura.cpp` | `feature\src\world\materials\` | NEW |
| `features\esp\glow_outline.hpp`, `player\glow_outline.cpp`, `player\player.glow.cpp`, `item\item.glow.cpp` | `feature\src\world\materials\` | NEW (glow) |

Not ported (we keep our ESP): `features\esp\player\player.oof.cpp`, `player.sound.cpp`,
`sound_esp.hpp`, `oof_shapes.hpp`, `projectile\*`, `ammo_bar.hpp`, `readiness_bar.hpp`,
`player_label.hpp`, `player_flags.hpp`, `player_bounds.hpp`, `indicator_layout.hpp`.

### A.5 - M5 Custom skybox + World themes + Night lights

| REF source | OURS destination | status |
|---|---|---|
| `features\world\impl\sky_shader.cpp`, `sky_shader_packs.cpp`, `sky_shader.hpp`, `sky_camera.hpp` | `feature\src\world\scene.rs` + NEW `feature\src\world\sky.rs` | NEW |
| `features\world\impl\sky_dome.cpp`, `sky_objects.cpp`, `sky_objects.hpp`, `sky_objects_types.hpp` | `feature\src\world\` | NEW |
| `features\world\impl\scene_layers.cpp`, `scene_layers_walk.hpp`, `scene_layers.hpp` | `feature\src\world\scene.rs` | NEW |
| `features\world\impl\world_theme.cpp`, `world_theme.hpp`, `world_theme_table.hpp` | `feature\src\world\materials\native.rs`, `kv3.rs` | NEW |
| `features\world\impl\night_lights.cpp`, `night_lights.hpp`, `night_lights_table.hpp` | NEW `feature\src\world\night_lights.rs` | NEW |
| `features\world\shader_materials_table.hpp` | NEW `feature\src\world\shader_materials.rs` | NEW |
| `assets\sky_shaders\*`, `assets\shader_markers\*` | `assets\` (via `include_str!`/`include_bytes!`) | NEW |
| `tools\world_themes\gen_themes.py`, `tools\nightlights\extract.py`, `tools\skyshader\*.py` | `tools\` | NEW |
| `features\world\impl\postfx\sky_embedded.inc`, `sky_prelude.hlsli` | `render\src\backend\shaders.rs` | NEW |

### A.6 - M6 Atmosphere presets + Time of day

| REF source | OURS destination | status |
|---|---|---|
| `features\world\impl\atmosphere.cpp`, `atmosphere.hpp` | `feature\src\world\scene.rs` | NEW |
| `features\world\impl\time_of_day.cpp`, `time_of_day.hpp` | `feature\src\world\scene.rs` | NEW |

### A.7 - M7 Own D3D11 passes

| REF source | OURS destination | status |
|---|---|---|
| `features\world\impl\deep_snow.cpp`, `deep_snow_level.cpp`, `deep_snow.hpp` | NEW `feature\src\world\deep_snow.rs` + `render\src\backend\postprocess.rs` | NEW |
| `features\world\impl\postfx.cpp`, `postfx_depth.cpp`, `postfx\*.inc`, `postfx\postfx_depth.hpp` | `render\src\backend\postprocess.rs`, `shaders.rs` | extend/NEW |
| `features\world\impl\flashlight.cpp`, `flashlight.hpp` | `render\src\backend\` | NEW |
| `features\world\impl\smoke_alpha.cpp`, `smoke_alpha.hpp`, `smoke.cpp` | `render\src\backend\` | NEW |
| `features\world\impl\kill_wave.cpp`, `features\misc\kill_effects.hpp` | `render\src\backend\` | NEW |
| `features\world\impl\screen_fx.cpp`, `nade_trail.cpp`, `nade_trail.hpp` | `feature\src\misc\` | NEW |

### A.8 - M8 Frost, exposure, post-fx extras

| REF source | OURS destination | status |
|---|---|---|
| `features\world\impl\frost.cpp`, `frost.hpp` | NEW `feature\src\world\frost.rs` | NEW |
| `features\world\impl\exposure.cpp`, `exposure.hpp` | `render\src\backend\postprocess.rs` | NEW |

### A.9 - M9 Rain audio + extras

| REF source | OURS destination | status |
|---|---|---|
| `features\world\impl\rain_audio.cpp`, `rain_audio.hpp` | NEW `feature\src\world\rain_audio.rs` + `resources\src\` | NEW |

### A.10 - Not ported (out of scope)

`features\combat\**` (we keep ours), `features\preview\**`, `features\esp\**` (ours),
`features\misc\**` beyond what is listed, `sky_objects.cpp` particle layers (retired in
`reference`), Lua/Extensions (dropped).

Exception to earlier changer exclusions: `reference/features/changer/**` is explicitly
in scope for M1.5, extending our existing `feature/src/changer/*`. The 3D inspect
preview comes only from `velocity-cs2`, as specified in M1.5. R1 repairs our own
combat code and does not expand the combat port scope.

## Risks / notes

- **Multiple render worker threads** call `GeneratePrimitives`; all material caches must
  be `Send + Sync` safe, no lazy statics.
- Struct offsets (`scene_object+0x78/0xC0/0x110/0x9A/0xD0/0xD8`) and magic constants are
  engine-internal and move between builds; schema fields must be resolved at runtime.
- GPU passes need the scene RTV/DSV handoff; verify MSAA sample awareness.
- Ownership/lifetime of created materials and scene objects must be leak-guarded.

## Checks (2026-12-12 working tree)

- `cargo fmt --all -- --check`: pass.
- `cargo check --workspace --offline`: pass (warnings only).
- `cargo test --workspace --offline`: pass; three local-VPK resource tests ignored
  by their existing annotations, not exercised by this run.
- `cargo clippy --workspace --all-targets --offline`: no errors (warnings only).

These checks include pre-existing uncommitted code changes. The loader check uses
the existing release payload required by its build script; it does not prove that
payload matches the currently checked source. No new release payload was built.

Compilation is not runtime verification. A feature is "done" only when verified in game.
