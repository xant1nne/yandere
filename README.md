# yandere

Rust / Windows x64 / Direct3D 11 / LuaJIT. Source fork of `xant1nne/wallbang-rust`.

## Build

On Windows with Rust and the MSVC C++ build tools:

```bat
build.bat
```

The output is **one executable**: `dist/yandere.exe`, with the payload and matching
Rust runtime embedded. The payload is manually mapped. Its imports are resolved
in the target process; the matching dynamic Rust std and CRT use Windows loading
so their static TLS is initialized by the OS. The payload itself has no static TLS.
No launch-mode flag is forced or automatically added.
After a successful build, the script copies `yandere.exe` to
`%USERPROFILE%\OneDrive\Desktop\yandere.exe`.

## Interface

- Current design reference: His `previews/yandere-minimal.html`.
- Black surfaces, pink emblem, three Misc columns and square checkboxes.
- `Sidebar` and `Top tabs` selector in the right Misc column. The choice is saved
  in the profile; new profiles default to Top tabs.
- Shared rounded HUD surfaces for the watermark, hotkeys, spectators and indicators.
- Camera, aspect ratio, viewmodel offsets/FOV and weapon/arm materials are in
  `Visuals → Camera / viewmodel`. Player materials remain in `Players`.
- Weather has separate precipitation and thunderstorm panels in `Visuals → Weather`.
  HUD, media and menu layout remain in `Misc → Interface`.
- Existing HUD visibility and dragging remain available; no new gameplay feature
  is introduced by this redesign.
- The selected logo source is `src/render/src/assets/brand/yandere-minimal.png`.
- Recorder rows call the existing backend. Step back, hold scrub and autosave
  remain disabled; the mockup's F6/F7 labels are not implemented bindings.

The loader and payload have been compiled on Windows. The manual mapper has an
isolated host smoke test; this does not constitute testing inside CS2.
This source distribution includes `AGENTS.md`, its referenced local skill and
only the current [roadmap](docs/ROADMAP.md). No build artifacts are included.

Profiles live under `%LOCALAPPDATA%\yandere\configs` and use `.yd` filenames.
Individual features default to off. His requested automatic write policy is gated
by the supported build; the global Allow game changes checkbox has been removed.
Old profiles cannot disable this policy through the obsolete permission field.

## Lifecycle and scripts

The loader waits for the exported initialization status; a timeout is an error,
not a readiness signal. The mapper resolves target imports, registers unwind
tables and runs CRT attach before the owner-thread entry. Static TLS and delay
imports in arbitrary payloads are rejected. Published executable stubs and the DLL have process lifetime. Explicit shutdown
stops feature activity; loading again after shutdown requires restarting the host.
The bundled runtime is extracted to `%LOCALAPPDATA%\yandere\runtime`; no neighboring
DLL files are required. A target-owned named guard prevents mapping twice from
different loader instances. A failed attempt after target mutation requires restart.

Lua scripts are read from `%LOCALAPPDATA%\yandere\lua\scripts`. Execution has a
memory and instruction/time budget; binary chunks, JIT, FFI, file-loading APIs,
coroutines and protected-call APIs (`pcall`/`xpcall`) are unavailable. Protected
calls are omitted so scripts cannot swallow the budget error indefinitely.

The old hitchance calculation fabricated 100% confidence. The estimator now
requires a known spread input; automatic firing stays off when that input is
unknown. The current native spread/inaccuracy entry points are scoped to build 14201;
hitchance still uses proxy geometry rather than native hitbox capsules.

The current bhop and jumpbug are Rust ports of His local Celerity source:
bhop preserves grounded input and clears jump in air; jumpbug uses a one-tick
world ray plus a 2-unit floor probe, ducks before contact and jumps on ground.
Their new in-game behavior remains unverified. Pixelsurf retains its existing implementation;
no Pixelsurf implementation was found in the supplied Celerity tree.
Movement routes now use version 2 with full movement subtick events and separate
camera/command angles; version 1 routes must be recorded again.
Requested backtrack blocks scanning with an explicit unavailable status until
historical poses and server rewind are verified. Unknown native hitgroups use a
conservative damage floor, never the selected bone's headshot multiplier.
Enemy simulation history now retains first-seen sample timestamps independently
of rebuilt local commands. Extrapolation uses a majority-validated tick interval,
decaying observed acceleration, live gravity and bounded swept-hull collisions.
All forecast traces share the scanner's trace/time budget; live poses are scanned first.

## Verification

Portable logic checks:

```sh
cargo test -p yandere_config -p yandere_lua -p yandere_resources -p yandere_loader --lib
node tools/test_skin_inspect.mjs
```

Windows-specific code and examples:

```sh
cargo check --workspace --all-targets
cargo test --workspace --lib
```

Three resource integration tests require local CS2 assets and are explicitly ignored
by default. Run them with `cargo test -p yandere_resources --lib -- --ignored`.
Do not treat successful cross-compilation as an in-game or GPU test.

See [the audit remediation record](docs/AUDIT-FIXES.txt) for the mapping from
the original findings to changes and the remaining runtime verification limits.
