# Architecture

Internal CS2 cheat: a manual-mapped payload plus a standalone loader, with the
Yandere D3D11 menu and HUD on top.

## Crates

| crate | role | origin |
|---|---|---|
| `config` | typed settings + storage, skin catalog/registry, signatures (patterns, offsets), hotkeys, UI state | reference engine |
| `core` | game systems + engine utilities (`core::systems`, `core::utilities`) | reference engine |
| `resources` | weapon finishes, skin icons, VTEX/VPK decoders, weather particles, font data | reference engine |
| `render` | D3D11 backend (`DrawList`/`Dx11`), menu, HUD, widgets, item preview | reference engine — the menu is the product surface |
| `feature` | cheat behaviours: `combat/`, `esp/`, `movement/`, `world/` (materials), `misc/`, `changer/` | to be rewritten from scratch |
| `app` | payload composition root, `yd_entry`, exported init status | to be rewritten from scratch |
| `loader` | frameless D3D11 GUI, process discovery, manual map, readiness wait | reference engine |

`core` layout:

- `systems/` — game-facing systems: `state`, `entity`, `pawn`, `weapons`, `trace`,
  `prediction`, `tick`, `usercmd` (+ `usercmd_crc`, `usercmd_directional`), `bone`,
  `engine`, `input`, `panorama`, `skin_status`.
- `utilities/` — engine utilities: `math`, `memory`, `modules`, `hooks`, `pattern`,
  `threading`, `mutation`, `event_log`.

`render` layout: `backend/` (draw, dx11, font, pixel_font, hooks, shaders, postprocess,
srv_capture), `menu/` (core, camera, config_io, weather), `widgets/` (hud, ui, music,
tracers, esp_draw, control_icons), `inspect/`, `model/`, `movement_ui`.

## Menu

Top tab bar, six tabs: **Legitbot, Players, Visuals, Skins, Misc, Config**. `Players`
(tab 1) is the ESP preview page. `Legitbot` has settings controls; `Skins` has catalog
browsing, an applied-skin draft and an inspect-preview integration. Their presence
in the menu does not establish working gameplay behavior; see the regression reports
and runtime acceptance rules in `ROADMAP.md`. No Ragebot tab, no Extensions tab, no Lua.

## Dependencies

`app -> feature, render, config, core`; `render -> config, core, resources`;
`feature -> config, core`; `config` / `core` / `resources` independent;
`loader -> config, render`. No cycles.

The reference engine crates exist because the 1:1 menu and the manual-map loader read
their types (`Settings`, `GameState`, `skin_catalog`, `CursorController`, ...). Their
public surface is frozen by the menu; only `feature` / `app` carry cheat behaviour we
write ourselves.

## Payload / loader model

- The payload (`yandere.dll`) is built with dynamic Rust std
  (`-C prefer-dynamic -C link-arg=/NODEFAULTLIB:LIBCMT`) so it has no static TLS/CRT and
  can be manual-mapped.
- `loader/build.rs` embeds `target/release/yandere.dll` and its matching `std-*.dll`, and
  asserts the payload imports exactly one dynamic std runtime. It also embeds the std
  runtime's non-system dependencies (the MSVC runtime family) and the loader extracts
  them next to the std DLL, so the produced loader stays self-contained regardless of
  which Rust toolchain built it.
- At runtime the loader extracts the std runtime (and its bundled dependencies) to
  `%LOCALAPPDATA%\yandere\runtime\<std>\`, then manual-maps the payload: resolves imports,
  registers unwind data, runs TLS callbacks and `yd_entry`, and waits until
  `YANDERE_INIT_STATUS == 2` (ready). Loader errors are written to `yandere-loader.log`
  next to the executable.

## Boundaries

- Rendering never mutates simulation state; UI edits are explicit configuration requests.
- Feature logic lives in `feature`, never in `core` / `render`.
- State flows owner -> immutable snapshot -> processing -> presentation.

## Runtime scope

Offline / community servers (`-insecure`) only. Never VAC-protected matchmaking.
