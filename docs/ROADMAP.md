# Port roadmap: `reference` (C++) -> `yandere-core` (Rust)

Reference root: `<local-path> Desktop\reference\reference`.
Target: CS2 build **14202** (updated 2026-12-18).
Earlier offline/community test reports are historical. The latest user-reported
environment is an **HvH public server, approximately 30 ms ping**; this is not a
controlled server-side acceptance test.

## Current scope (updated 2026-12-19)

- The user explicitly authorized a fundamental menu reorganization, superseding
  the earlier menu freeze and six-tab requirement. Current tabs are **Combat,
  Visuals, Movement, Inventory, Settings**. No Lua is requested.
- Loader visual redesign and replacing the existing ESP remain outside this task.
- Preserve existing configuration and feature controls when regrouping them.
  Earlier frozen-menu notes below describe historical constraints only.

## Current status (honest)

### 2026-12-20: nightmode port delivered, loader injection blocked

This subsection supersedes conflicting status, test counts and deployment notes
above and below. Source changes for the nightmode port are complete and pass
local checks; **none of the new visuals have been verified in CS2**, because the
loader cannot inject the payload at the moment.

**Implemented in the working tree (not runtime-verified):**

- Amphs nightmode port in `feature/src/world/scene.rs`: strength-scaled world /
  sky / cloud multipliers (`NIGHT_WORLD_BASE`, `NIGHT_SKY_BASE`,
  `NIGHT_CLOUD_BASE`, sun factor `1 - s`), `tint_rgba` / `surface_rgb`,
  sun-only dimming in the frame-stage sun path, aggregate light-record tinting
  (`LIGHT_QUEUE_PATTERN` + `apply_aggregate_colors`), per-primitive `prop_color`
  classification (`SCENE_PAINT/SKIP/CLOUD/SUN`), rewritten skybox hook
  (replacement base `[1,1,1]`; manual sky color multiply; otherwise night-sky
  multiply), no forced night fog or skybox index.
- New exposure lock module `feature/src/world/exposure.rs`: factor `2^-0.5`
  while night is active, up to 8 remembered originals restored on off / out of
  map, cleared on level unload and `scene::shutdown()`; scene kind cache is
  cleared out of map to avoid stale engine pointers.
- Scene material classification in `feature/src/world/materials/native.rs`.

**Build and local validation:** `build.bat` rebuilt payload and loader
(25,948,672 bytes, 2026-12-20 13:49:01 +02:00, SHA-256
`54A50726209504240F45CD36CC37A023128529AA567EAC95F9CE7B4788F37C5F`). A later
rebuild at 14:11:33 added loader diagnostics (see next steps): `dist\yandere.exe`
is **25,955,328 bytes**, SHA-256
`EA3BEAD44ED1837B5265D5E4C038DA2C87781F76B8FDCB3E71FB9FB58066370E`; copied
manually to `C:\Users\dmitr\OneDrive\Desktop\yandere.exe` with matching hash
(the build does not auto-copy to Desktop unless `YANDERE_DESKTOP` is set).
`cargo fmt --all -- --check`, `cargo check --workspace --offline`,
`cargo test --workspace --offline` (**376 passed, 0 failed, 4 ignored**; the
loader package alone re-ran 12 passed after the diagnostics patch) and
`cargo clippy --workspace --all-targets --offline` completed; existing
compiler/clippy warnings remain.

**Injection blocker (live, open):** launching the Desktop loader and injecting
into CS2 fails with

`unresolved import std-389636fd4dca543a.dll!_RNvXsh_NtCs4mxzSKgHcRc_4core3fmteNtB5_5Debug3fmt at IAT RVA 0x3343B8; Win32=126; module=...`

- Old exe: failures at unix 1797767517 / 542 / 543 / 544, `module=0x15780B60000`.
  The same exe (`DE0948A0`, 13:00 build) had injected successfully earlier that
  day (payload log `yandere_log.txt` last written 13:16:23), so the payload
  binary did not change between working and failing attempts.
- New exe (13:49 build): failure at unix 1797768178 and later attempts
  13:55-14:02, `module=0x25785F20000`; a full CS2 restart did **not** help.
- The `[trace]` lines (`dx11`, `model`, `deep_snow`) in
  `yandere-loader.log` around the failure are loader renderer traces, not
  payload initialization. No payload log exists for the failed attempts.
- Module bases differ per process and look like `VirtualAlloc` regions, not
  normal image ASLR ranges.

**Verified facts about the failure:**

- The symbol is exported by the toolchain std DLL (ordinal 1332, RVA `0x6EA30`);
  all 182 std imports of the payload exist in the DLL export table.
- Local `LoadLibraryExW` + `GetProcAddress` on the extracted
  `yandere-std-389636fd4dca543a.dll` succeeds (returns `0x...E30`, Win32=0).
- Remote-vs-file header identity matches (e_lfanew 264, timestamp 1794263909,
  SizeOfImage `0xD8000`).
- `Win32=126` is likely stale from `LoadLibraryExW`'s internal failed attempt;
  the code path reaches the error only after a header-identity check fails and
  `GetProcAddress` returns 0.
- Local reproduction `manualmap_smoke` with the real release payload and the
  real extracted runtime in an isolated child process passed (`PASS ... fixture
  base=0x10A43090000`; a temp payload copy had the duplicate non-descriptor
  `kernel32.dll` string patched so the example's missing-dependency case hit the
  real import descriptor). So the loader code path is sound outside CS2; the
  failure is specific to the CS2 process environment.

**Hypotheses (unproven):** a foreign same-basename module already present in
the CS2 process shadowing the bundled runtime; interference or module-state
change inside CS2 after 13:16; or a loader state difference caused by the
manual Desktop copy / launch context.

**Next steps, in order:**

1. ~~Extend the unresolved-import error with diagnostics~~ Done (working tree):
   the error now includes per-attempt strategy/flags/Win32 (`load=[...]`), the
   DLL path, remote-vs-file PE header identity (e_lfanew, timestamp,
   SizeOfImage, match flag), all target modules with the same base name and
   the owner module of the returned handle. Rebuilt into the 14:11 exe;
   **live retest not yet run**.
2. If identity mismatch is confirmed, force-load the runtime under a unique
   per-run name (`yandere-std-<hash>-<uniq>.dll`) and verify IAT target bytes
   before patching.
3. After successful injection, verify in CS2: dark horizon (no white-blue haze),
   sky and clouds, sun vs point lights, `exposure:` diagnostic line, and that
   disabling night restores the original look. Note the active `123.yd`
   profile has `night_shader_strength=0.38863635`, `skybox_color=true` with a
   black `sky_color`, which by amphs precedence overrides the night sky.
4. The 2026-12-19 acceptance items below remain open and are blocked by the same
   injection failure.
5. GitHub push and `gh release create` for the new exe, and the gxeq retest,
   are still not done.

### Latest delivery and remaining acceptance (2026-12-19)

This section supersedes conflicting status, menu layout, test counts and deployment
notes in the dated snapshots below. Source changes and local checks are complete
for this delivery; **the latest executable was not launched in CS2**. Reported
gameplay failures remain open until the corresponding live retest passes.

| Area | Implemented in this delivery | Remaining acceptance |
|---|---|---|
| Menu | Five top-level tabs; Weather inside World; dedicated Movement; nested Camera pages; two settings-lock deadlocks removed; scroll/preview routing corrected | Exercise every route, binds and configuration persistence in game |
| Movement / Pixel Surf / edges | Opposite movement bits cleared; one-unit surf scan; pure A/D plus command-yaw output matching the supplied reference; bounded hull forecast; exclusive movement ownership; edge posture and scan ordering corrected | Sustained wall hold, corners, landing/takeoff and camera stability; no unexpected stops |
| Camera | Physical view separated from command angles; third-person settings cached through lock contention; collision recovery and optional visual angle smoothing | Open/close menu in third person, collide with walls, then surf; no first-person flashes or camera kicks |
| Air pickup / autostop | Between-shot braking requires readiness previously observed for the same pawn and weapon handle; deployment/reload excluded | Pick up weapons in air with Rage enabled; verify horizontal speed and subsequent shot behavior |
| AA / hide shots / lag records | Optional spin and manual controls; grounded/airborne movement synchronization; shot-angle preservation; duplicate forecast curvature removed | Runtime regression; hide shots remains experimental angle separation, with no verified server concealment or authoritative rewind |
| Quick Peek / hotkeys | Legacy-bind migration, latch retention and return-state fixes; exclusive movement takes priority; HUD uses live toggle activity | Hold/toggle/release, shot return, skipped ticks and surf/edge interaction |
| World effects / audio | Five tracer styles, native particle bursts with bounded lifetime, revised impacts/hit feedback, head-centered hat, plume wings and cached hit audio | Visual/audio review, map changes, effect cleanup and custom WAV playback |
| Motion | Optional visual camera easing; shutter/pixel controls; 17-tap blur shader; Cinematic preset | Gameplay image quality, HUD protection, GPU cost and behavior across frame rates |
| 3D ground snow | Hook installation follows the active/restored D3D11 context; pending-upload diagnostics; context-swap regression check | Actual CS2 scene drawing, depth/occlusion, map transitions and performance |

**Menu map:**

- **Combat:** Rage, Legit, Anti-aim.
- **Visuals:** Enemies, Teammates, World, Effects, Camera.
  World contains **Environment / Weather / Grenades**; precipitation and ground
  snow belong to Weather. Effects groups bullet trails/impacts and hit feedback/audio.
  Camera contains **View & cosmetics / Image & motion / Removals & scope**;
  color grading, smoothing, motion blur and Cinematic preset belong to Image & motion.
- **Movement:** Assists & binds, Recorder; Quick Peek stays with movement assists.
- **Inventory:** Guns, Knives, Gloves, Agents.
- **Settings:** Interface, Configs.

**Release evidence:** `build.bat` rebuilt the payload and loader. The release loader,
`dist\yandere.exe` and `C:\Users\dmitr\OneDrive\Desktop\yandere.exe` matched by
SHA-256 at delivery. The dist and Desktop copies were rechecked for this roadmap
update: **25,728,000 bytes**, timestamp **2026-12-19 11:20:52 +02:00**, SHA-256
`87EB6700266111CD10B2460C7696EF30187B41F3F29A34509FF7E2A67201D141`.
The previous locked-Desktop-copy blocker is resolved. No new build was needed for
this documentation update.

**Local validation at delivery:** fmt, locked/offline workspace check, workspace
tests and all-target clippy completed; **348 tests passed, 4 ignored**. Existing
compiler/clippy warnings remain. `git diff --check` passed. The updated blur HLSL
was compiled to the checked-in shader blob. An offline World-menu preview was
inspected. The D3D11 WARP test observes hook callbacks across context swaps and
restoration; it does **not** establish that snow geometry is drawn in CS2.

**Next acceptance pass, in order:**

1. Retest third-person/menu transitions and physical camera isolation with surf
   enabled; capture camera and movement diagnostics around any remaining kick.
2. Retest sustained surf and edges, ordinary landing/AA movement, airborne weapon
   pickup and Quick Peek conflicts; compare speed and publication outcomes.
3. Check ground-snow upload/draw/pass counters and actual ground coverage/depth.
   CPU-built tiles or successful hook callbacks alone do not pass this check.
4. Review tracer styles, particles, hat/wings, impacts, hit sounds and Cinematic
   preset in motion, including cleanup and frame-time impact.
5. Complete menu/configuration regression and the controlled combat timing/pose
   checks already tracked under R1. Local forecasts are not server rewind.

The wider M2–M9 port inventory remains open where its requested functionality or
runtime evidence is absent; this delivery does not mark those phases complete.

### Deep audit (2026-12-18, pre-fix snapshot; source + local artifacts)

Read-only audit of the tree at that point. It records source wiring, local checks and
the local runtime log; it is **not** an in-game acceptance result. No binary
analysis was performed in that audit session and no game session was run then
(the later offline DLL scan is described in the provenance update below).

Evidence boundary:

- Source audited across `config`, `core`, `feature`, `render`, `resources`, `app`.
- Checks re-run locally: `cargo fmt --all -- --check`,
  `cargo check --workspace --offline`, `cargo test --workspace --offline`,
  `cargo clippy --workspace --all-targets --offline`. All four passed with warnings
  (dead code, missing `# Safety` docs, clippy style). Tests at that pre-fix
  snapshot: **304 passed, 4 ignored** (see validation after the fixes below for
  the current count). Three ignored tests need a local CS2 VPK, one needs an
  installed CS2 VPK.
- The payload log is at `C:\Users\dmitr\OneDrive\Desktop\yandere_log.txt`
  (14,314 lines). There is no payload log at plain `C:\Users\dmitr\Desktop`.
- `dist\yandere.exe`, `target\release\yandere_loader.exe` and
  `C:\Users\dmitr\OneDrive\Desktop\yandere.exe` are byte-identical (25,536,512 bytes)
  with the recorded SHA-256 `266153489AFCFCA848CD4BD0A1D9D969EBB0420D7B17FA31F1095ADAC8F0188B`.
  A separate older build remains at `C:\Users\dmitr\Desktop\yandere.exe`
  (24,768,000 bytes, SHA-256 `25EC5D319B1C454A2A086DF7BC45BB9B3A83DFAAE842C25D23DCE1544B0AEE89`,
  2026-12-13); it is not the deployed build.

Runtime log findings:

- `movement: analog publication failed; native axes restored if seed missing` occurs
  2467 times at 28 timestamps. The emitter (`app/src/lib.rs:399-402`) logs that prefix
  for every `applied.movement == false`; `UserCmd::publish_movement`
  (`core/src/systems/usercmd.rs:1706-1727`) has separate refusals for non-finite axes,
  missing protobuf metadata, existing move subticks and a missing base-owner seed.
  The single line cannot identify the failing stage.
- 526 `movement_consumption` samples are logged; all have `server_ack=unavailable`,
  none has `crc_bytes_match=false`. No server-side acceptance is present in the log.
- `hop_write_failures>0` never occurs; `hop_subtick_lands>0` occurs in 282 samples.
  Sampled frames report `pixel_surf=[ticks:0 found:0 wrote:0 fail:0 silent:0]`, so no
  pixelsurf activation is recorded.
- 1120 `trigger:` samples: 34 with `enabled=true`, 23 with `checked>0`, none with
  `published>0`. No successful triggerbot shot is recorded.
- No `rewind`, `lagcomp`, `backtrack`, `shootpos`, `spread` or timing/pose diagnostic
  lines exist in the log; the reported Scout symptoms remain unmeasured.

Source findings that change or sharpen the status text:

- **M1:** the cumulative-yaw endpoints including `when=1.0`
  (`core/src/systems/usercmd.rs:621-695`), `STRAFE_LANDING_GUARDS`
  (`feature/src/movement/impls.rs:836,898,906`), AA-after-capture ordering
  (`feature/src/combat/cmd.rs:253-303`) and ground-jump recovery
  (`feature/src/movement/bhop.rs:68-74`) are present. `landing_jump_written`
  (`bhop.rs:22`) and `clear_subtick_list` (`core/src/systems/usercmd.rs:2056`) are
  dead code; `feature/src/movement/telemetry.rs` has no call sites. The 2026-12-13
  pixelsurf description is stale (now 8 directions, `SCAN_STEP=4.0`, 3-tick
  lookahead at `pixelsurf.rs:330-372,514-540`), but `forecast_contact` is test-only
  (`pixelsurf.rs:102,724,739`) and the requested swept-hull / lip-corner-gap scoring /
  forecast-validity diagnostics remain absent.
- **R1:** `rewind=unavailable` is a literal diagnostic string
  (`feature/src/combat/scan.rs:90-105`, `lagcomp.rs:559-578`), not an availability
  flag. `LagRecord` stores only `flags, tick, simulation_time, observed_at, origin,
  velocity, bounds_min, bounds_max` (`lagcomp.rs:30-40`); no historical bone or
  hitbox poses exist. `backtrack` only sets `BACKTRACK_REQUESTED` telemetry
  (`rage.rs:282-288`, `scan.rs:57,100,226-229`) and has no combat effect.
  Extrapolation is a forward kinematic pose delta (`scan.rs:392-415`) with
  `div_ceil(ping_ms * 64, 2000)` one-way lead (`rage.rs:196-212`). No shoot-position
  mismatch detector exists. `core/src/systems/prediction.rs` is local
  `ClientSidePrediction` only and effectively unwired.
- **Build surface:** `EXPECTED_BUILD_NUMBER=14202` and the write gate check the engine
  build number plus 12 non-zero DW globals (`config/src/signatures/offsets.rs:170-176,245-294`,
  `app/src/lib.rs:617-629`). At that snapshot many registry comments still cited
  14201 or web sources and `patterns::missing()` returned an empty slice
  (`patterns.rs:249-252`); the later provenance update adds the 79-entry registry
  report and six review-required names. The
  historical usercmd layout in this document no longer matches the current constants
  (`offsets.rs:182-233`). CreateMove validates signature plus vtable slot, while
  CommandReady trusts a hardcoded RVA (`app/src/lib.rs:472-537`).
- **M1.5:** the skins apply path is wired (`feature/src/changer/inventory.rs`, called
  from `app/src/lib.rs:164,669-673,892`), but `changer/econ.rs` is a parallel path not
  exported as `feature::skins`; neither path can be declared visually working from
  source. The nade suite is wired (`feature/src/combat/cmd.rs:249-250`), but
  `nade_helper::apply_aim` ignores grenade-type filters and `release/run/delay/jump`
  fields that the drawing path honors (`nade_helper.rs:213-227,315-361`).
- **World phases:** M2 has only rain/snow/stars/tracer blobs and CP0-CP3, not the full
  effect list. M3 has Plastic/Metallic KV3 variants but no snow-cover tiers or full
  wet-floor parameter set. M4 has no glove/charm/item-group chams, dissolve, history
  or glow subsystem; `DRAW_ORDER`, `DRAW_FLAGS`, `DRAW_LAST`, `generate` and
  `finish_layer` in `feature/src/world/materials/chams.rs` are unused. M5/M6/M8/M9
  requested tables, assets and modules remain absent. **M7 correction:** unlike the
  M7 ledger note below, `render/src/backend/deep_snow.rs` already hooks the scene
  RTV/depth, resolves MSAA, binds the scene DSV and draws tiled snow mesh;
  `feature/src/world/deep_snow.rs` builds the bounded tiles
  (`app/src/lib.rs:176`, `render/src/backend/hooks.rs:545-563`).

Immediate diagnostic work implied by the audit: emit reason-specific publication
refusals and per-stage cost, record timing/pose evidence for the R1 retest, resolve
and record per-entry 14202 signature/offset provenance, reconcile the usercmd layout
table, and complete the three pixelsurf layers before any runtime claim.

Fixes started after the audit (2026-12-18, local source validation only; no in-game
verification):

- **M1 publication diagnostics:** `PublishOutcome` / `publish_movement_outcome`
  distinguish non-finite axes, unreadable metadata, existing move subticks,
  owner axes, unchanged/restored seedless fallback and each sync/append/write/sort
  refusal. `InputSystem` records per-outcome counters and `last_publication()`,
  the runtime failure line now names the stage, and `strafe_diagnostics()` prints
  non-zero `analog_publish=[...]` counts. Unit test
  `publication_outcomes_name_the_refusing_stage` added.
- **M1 per-stage `CreateMove` timing:** `app/src/lib.rs` records `original`,
  `resolve`, `desubtick`, `features`, `apply`, `total` and logs
  `movement_timing: original[avg=... max=... n=...] ...` on the throttled
  sample-consumption cadence (sub-microsecond values print as `ns`). Per-command
  stage timings are buffered and committed once under one mutex, so snapshots are
  consistent; logging is excluded from timed spans (deferred resolver/retention
  lines are flushed after the timer stops) and `total` excludes tail bookkeeping.
  Each stage's `n` counts only commands reaching that stage because early exits
  skip later stages. Unit tests cover formatting, accumulation/reset, and
  `TotalTimer` stop/drop single-commit behavior. Timing instrumentation is
  local-source only.
- **M1.5 nade aim parity:** `nade_helper::apply_aim` now skips filtered grenade
  types the same way drawing does. Lineup `release/run/delay/jump` fields remain
  unused by the aim path.
- **R1 decision/pose telemetry:** `combat::scan` wraps `scan_inner` and exposes
  `last_scan reason= eval= pose=live|forecast|none extr= bt_req= hc= dmg= dist=`
  through `trace_diagnostics()`; `last_scan reason` follows the final reported
  post-gate reason, pose/HC/damage tag only the candidate that can be returned,
  and the provisional FOV-only target no longer fabricates `pose=live`.
  `app/src/lib.rs` now logs `combat::cmd::profile_summary()`, but without
  double-logging destructive `strafe_diagnostics`/camera counters. Knifebot and
  other non-scan reports use `report_non_scan` so they also report missing
  reasons and clear stale firearm geometry. No rewind is claimed
  (`rewind=unavailable`); this is diagnostic evidence only.
- **Usercmd layout checklist:** the M1 layout table below was reconciled to the
  current `config/src/signatures/offsets.rs` message-relative constants
  (`CBasePB` 0x10 header, 0x38-byte subtick step). Adjacent comments still mix
  14201/14202 provenance, so runtime layout validation remains open.
- **3D ground snow:** `feature/src/world/deep_snow.rs` traced with only
  `CONTENTS_BLOCKLOS` (`0x40`), which is an interaction-layer bit and misses
  ordinary solid world brushes, so no tile produced hits or meshes. It now traces
  world-visible layers `SOLID | WINDOW | MOVEABLE` (`0x4003`), excluding the
  `PLAYERCLIP`/`MONSTER` layers that full `MASK_SOLID` would hit, and the
  periodic log prints both feature and render tile counters
  (`deep_snow: on= tiles= done= hit= built= traced= | render: hooks= tiles= drawn=
  passes=`) to verify in-game. The menu now has a `Snow strength` selector
  (`Dusting`, `Light`, `Medium`, `Ankle-deep`) that sets drift height/ground
  depth/drift mounds, with the existing sliders kept for fine tuning. Runtime
  appearance on a live map remains unverified.
- **Pixel Surf three layers:** pure geometry (`sweep_hull_boxes`,
  unit-normal classification, plane-offset `same_surface`, nearest candidate),
  bounded two-tick forecast (`forecast_ok`: signed approach-side plane check on
  every tick plus 3D wall-tangent speed including gravity loss; applied to the
  current scan candidate, future forecast samples and ground fallback),
  world-wish key encoding (`command_wish` always within 22.5 degrees of the
  view, falling back from over-wide sticky keys), checked command writes with
  deferred state/silent-view commit and best-effort rollback, and expanded
  `pixel_surf=[ticks probes candidate found forecast_ok forecast_reject wrote
  fail silent handback]` diagnostics (candidate counts scanned surf hits, found
  counts forecast-accepted candidates). `reset_for_skipped_tick` clears stale
  active/lock state on pipeline early returns. `write_base_view_angles_only`
  now sets protobuf has-bits only after the guarded value write succeeds.
  Local source/test validation only; live surf behavior remains unverified.
- **Audit follow-up (Pixel Surf / timing / R1 telemetry):** `forecast_contact`'s
  signed plane distance now uses the live outward-normal convention
  `(predicted - point) · unit` with live-normal tests; the ground fallback now
  requires a floor-normal ground trace, persistent same-surface future samples
  and the forecast gate (including tangential speed). Every post-gate
  `CreateMove` early return and the gate-disabled branch (any slot) call
  `pixelsurf::reset_for_skipped_tick()`, `reset_bhop_cycle()` and
  `autopeek::reset()`, and the Pixel Surf reset also cancels a pending camera silent-view request
  (`camera::cancel_silent_view`) so a skipped tick cannot leave
  `PRESERVE_REQUESTED` set or a stale bhop/air state; `slot != 0` overwrite
  calls and the pre-hook `original == 0` branch are deliberately left alone.
  Knifebot requests silent view only after the full write chain succeeds and
  attempts best-effort rollback of the attack button/subtick and base angles on
  partial failure; movement axes/rotated events and a pre-held button's changed
  edges are not fully restored (documented limitation).
  `write_base_view_angles_only`, `write_view_angles_ex`,
  `set_primary_shot`/`set_trigger_shot`, button helpers and move/mouse/tick
  setters write values before has-bits and use checked `try_set_bits`; shot
  writers and `write_view_angles_ex` capture a stack-only `CommandStateBackup`
  (history entries/values/bits, buttons, base angles/axes and subtick state) and
  restore it through guarded writes best-effort on failure.
  `SubtickStateBackup::restore` rejects any count outside
  `0..=MAX_SUBTICK_STEPS`, and `write_view_angles_ex` rejects history counts
  outside `0..=MAX_HISTORY_ENTRIES` before mutating anything, so capture and
  rollback cover the whole writable range. Rollback is
  best-effort: if a restore write itself is refused, or for sort-failure pointer
  order and void `clear_button_events` failures, the original state may remain
  partially modified. Tests cover rollback of a failed primary shot without a
  history entry, restoring subtick count/step bytes including count `0`,
  rejecting out-of-range subtick counts without panicking, and rejecting an
  out-of-range history count without mutating the command. The Pixel Surf ground fallback reuses the current airborne velocity/gravity forecast and prior hold
  lock for continuity; its write-failure rollback restores axes/base angles
  best-effort and does not restore directional button bits/subtick events.
  Non-scan reports reset scan duration/extrap/backtrack
  and trace fields; rage/knifebot early returns report a reason (including
  trace unavailable distinct from no target); legit trigger and hide-on-shot
  statuses update `last_scan reason`. Tests added for live-normal
  forecast geometry, horizontal tie-break, skipped-tick reset/handback (also
  asserting the reset clears `PRESERVE_REQUESTED` and bhop
  ground/last-pass state), and base-angle final value/has-bits state (not a
  mid-write failure injection).
- **Windows / custom-build compatibility (static source changes, 2026-12-18):**
  loader startup no longer exits silently on window/swapchain/D3D11
  initialization failure: it appends timestamped lines plus render `[trace]`
  output to `yandere-loader.log` (next to the loader, TEMP fallback); the
  startup message box reports the path actually written (or that neither
  location could be written), and the injection status reports the written
  path when available. It captures hardware/WARP `HRESULT` details from
  `D3D11CreateDeviceAndSwapChain`. `Dx11::new` keeps its `Option` signature but
  traces each failing stage and installs the deep-snow hook only after all
  fallible steps succeed; `recreate` also detects backbuffer format changes and
  logs rate-limited `GetDesc`, `GetBuffer`, `CreateRenderTargetView`, and
  `GetDeviceRemovedReason` details. The loader unbinds the render target before
  `ResizeBuffers`, logs resize errors, and retries RTV recreation each frame
  (cheap early-return when current) so a transient failure does not leave a
  blank window. Font atlas creation degrades to empty glyph tables instead of
  panicking when `CreateDIBSection`/`CreateCompatibleDC` fail (including
  deleting a partially created DIB). Payload diagnostics no longer fall back to
  a relative `yandere_log.txt`, prefer `OneDrive\Desktop` when that directory
  exists and otherwise `Desktop`, then fall back through
  `%LOCALAPPDATA%\yandere`/TEMP if Desktop is unwritable, record the eventually
  opened path (including after an earlier failed attempt), log VEH registration
  state, and include `rendersystemdx11.dll`, `SDL3.dll` and common overlay
  modules in crash dumps. The VEH path tries the opened log then every written
  candidate if `LOG_PATH` is unset, while the handler remains best-effort: it
  allocates/symbolizes before opening the file, so a fault under a
  heap/loader lock or a concurrent second fault can still deadlock or drop the
  crash record. Runtime extraction errors include the directory/file path; the
  loader requires `rendersystemdx11.dll` after `client.dll` and waits up to 10
  seconds for optional `SDL3.dll` (menu-cursor shortcuts only), continuing with
  a warning log only on timeout while other wait errors (for example CS2 exit)
  abort; `remote_function` path matching normalizes extended-length
  prefixes/case and reports both paths on mismatch; `loader/build.rs` accepts
  `combase.dll`/WinRT storage system modules; the README notes
  `LAUNCH_INSECURE = false` (the loader does not pass `-insecure`). The payload
  logs an explicit `degraded: build gate closed` line and `degraded=` flag when
  build/offset checks disable mutations, though the exported status remains
  ready so menu/render diagnostics still load. All of these are
  compile/test-checked only; no target-machine runtime verification, and known
  limits remain (hand-written remote stubs without unwind metadata, direct
  code/vtable patches, EDR/anti-cheat hardening, unsupported-build behavior,
  and the VEH logging limitation above).
- **Signature / offset provenance (local binary scan, 2026-12-18):**
  `config/src/signatures/patterns.rs` now records all 79 signature pattern
  entries in `SIGNATURES` (seven other `SIG_*` constants are non-pattern integer
  helpers/displacements) with intended module, local module-relative RVA, status
  (`Unique`/`Shared`/`Multiple`/`StaleTarget`/`Conflict`), review flag and note,
  and emits a one-line `signature registry: entries=79 unique=35 shared=37
  multiple=3 stale=2 conflict=2 review=[...]` log line plus issue details from
  `initialize()`. Six entries require review: `SIG_CREATE_MOVE_PROLOGUE` (5
  unrelated client matches), `SIG_ENTITY_LIST` and `SIG_LOCAL_PLAYER_PAWN`
  (legacy RIP targets `0x23B46C8`/`0x2239E70` differ from the current
  `DW_ENTITY_LIST`/`DW_LOCAL_PLAYER_PAWN` globals `0x2714590`/`0x255EAB8`),
  `SIG_CACHE_PARTICLE` and `SIG_PARTICLE_CREATE_EFFECT` (both match client
  `0x7C8210`), and `SIG_PREPARE_SCENE_MATERIAL` (2 client matches).
  `SIG_RS_GET_RESOURCE_VIEW` intentionally has two matches and is marked
  `Multiple` without review. `config/src/signatures/offsets.rs` now carries
  per-entry `OFFSET_PROVENANCE` for the 12 guarded `DW_OFFSETS` globals plus
  `ENGINE_BUILD_NUMBER`, logging `offset provenance: entries=13
  local_binary=3 review=[...]` (`DW_VIEW_MATRIX`, `DW_CSGO_INPUT`,
  `DW_INPUT_SYSTEM` local-binary verified; `DW_ENTITY_LIST`,
  `DW_LOCAL_PLAYER_PAWN`, `ENGINE_BUILD_NUMBER` need review). Important
  limitation: this scan proves only pattern/target presence in the scanned
  on-disk DLL bytes; it does not prove runtime behavior or certify build 14202
  without a runtime build-number reading (`engine2.dll+0x6B2D18` on disk is
  `0xFFFFFFFF`, not a runtime value). Local `steam.inf` reports
  `ClientVersion=2000955`, `PatchVersion=1.42.0.2`, `VersionDate=Dec 16 2026`,
  `SourceRevision=11349698`.

#### Release verification (2026-12-18, 20:58)

After the rollback assertions, autostop/air-pickup floor, bhop diagnostics,
Quick Peek wiring (including audit fixes: skipped-tick state reset, shot-read
baseline preservation) and autonomous lagcomp ping horizon changes, the release
was rebuilt with `build.bat`. `dist\yandere.exe` and
`target\release\yandere_loader.exe` are byte-identical (25,665,024 bytes,
SHA-256
`ADC882E5048F41B76573D19CE3872D335E4865227802D7404BF480A353EAE91C`,
dist mtime 2026-12-18 20:58:31). The `C:\Users\dmitr\OneDrive\Desktop\yandere.exe`
copy is still the earlier 20:47 build (`C91E2518...B849B6`) because that file
was locked by the running `yandere.exe` (PID 3732, YANDERE window, started
20:48:43; CS2 was running at the first attempt and has since exited, but the
loader process still holds the file) and the copy step failed with "file is in
use by another process" and was not forced by killing the user's process.
Re-run the copy after closing the loader. Validation after these changes: fmt/check/test/clippy
pass with existing warnings; **330 passed, 4 ignored**. No in-game acceptance is
claimed.

### Log-driven diagnostics and fixes (2026-12-18 evening, working tree)

The 20:48 log session (lines 16576–20444) was analyzed end to end. No errors,
panics or `analog publication failed` lines. Findings and the resulting
source-only fixes (not rebuilt, not runtime-verified):

- **Deep snow never rendered in any of the 23 sessions** (`render: hooks=true
  tiles=0 drawn=0 passes=0`) while the feature side builds tiles normally
  (`on=true tiles=103 done=103 hit=81 built=103 traced=105472`). `tiles=0`
  proves `draw_snow_pass` was never reached, so either the OM/UAV/VP detours
  never fired on the game's context or the scene-DSV transition never
  triggered. `render/src/backend/deep_snow.rs` now records reason counters
  (`om= uav= vp= trans= tskip= binds= trig= dcalls= dbusy= fskip= nodev=
  gpufail= notiles= norte= upfail= drained=`) that separate hook reached,
  scene bind, trigger, draw attempt and every early-out reason; upload
  failures and drained tile uploads are counted; `DRAWN_THIS_FRAME` is set
  only after a pass actually rendered instead of before the draw. Hooks now
  patch every distinct context vtable reachable through
  `ID3D11DeviceContext1..4` casts of the immediate context, with a per-vtable
  original dispatch (`HookOriginals`) so a derived vtable still calls the
  correct original. The next log run will show which link in the chain is
  broken.
- **Retention `changed_after` was dominated by an expected engine wipe.** The
  subtick list of the published command is reset to empty by the engine
  between our publication and the next CreateMove call's `original` (bracketed
  by before/after observations where only `original` ran; buttons and analog
  axes stay identical). Our pipeline re-publishes inside the same call, so
  this is not lost movement. `observe_command_retention` now classifies that
  exact pattern (equal buttons/axes, sub `>0 -> 0`) as `sub_wipe=` in the
  totals line and keeps `changed_before=/changed_after=` for real
  modifications; the misleading `overwrite_skipped=` label (nothing was
  skipped) is now `overwrite_calls=`.
- **Autosave wrote the profile every 20 s unconditionally** (24 saves + 23
  boot-pointer rewrites per session). `autosave_active_profile` now
  serializes the live settings once per interval and skips the disk write
  when the bytes match the last successful autosave; the boot pointer in
  `default.yd` is rewritten only when the stored pointer actually changes.
  `Storage::serialize` shares the exact save serialization.
- **Boot restore never worked**: all 23 sessions logged `config: loaded
  default.yd` because `Storage::load` names every profile after its own file,
  making the boot pointer unreadable; the user manually reloads their profile
  each session (first `saved 123.yd` ~25 s after launch). `load_startup_profile`
  now reads the boot file through the new `Storage::load_raw` (preserves the
  stored `active_profile`, still normalizes groups/binds) so a restart reopens
  the last active profile as the code comment always intended. Covered by a
  new `load_raw_preserves_the_stored_boot_pointer` unit test.
- **Chams `preset_miss` was pure normal filtering** (`preset_miss == skipped`
  == 4,489,070; `owner_miss=class_miss=0`): the only reached skip branch is
  `select(...).filter(wanted)`. It is now split into `preset_class_miss=`
  (no preset group for the entity class) and `preset_off=` (group exists but
  all layers disabled), so a healthy log no longer reads as millions of
  misses.
- **`hop_subtick_lands=0` was a setting, not a defect**: the active profile
  has `misc.movement.prediction_bhop=false` (new-config default `true` never
  touches existing `.yd` files), so the predictive landing branch is gated
  off. Bhop diagnostics now include `hop_predict=` mirroring the live
  argument so future logs are self-explanatory.
- **Bhop ground-pass semantics (from the same working tree, pinned by unit
  test, no runtime evidence yet):** the one-tick IN_JUMP strip for a
  consumed-but-unprocessed ground jump now requires
  `local_processed_command == Some(p)` with `p >= last_ground_pass && p < seq`
  (`consumed_ground_jump`); an unreadable or delayed `local_processed_command`
  no longer clears a pending ground jump, and a past pass can never re-strip
  on a later sequence. Requires controlled in-game confirmation (hold Space,
  watch `hop_air_clears`, landing friction and rise timing).

- **Audit follow-up (read-only review of this stage):** three medium findings
  were fixed — the D3D hook now publishes the original slot target *before*
  patching (a game thread entering the detour during the install window can no
  longer drop the game's bind), the scene-DSV cache is only written when the
  frame size was readable (a `sync_frame`-held FRAME lock can no longer poison
  the cache with a false "not scene" verdict, pre-existing), and
  `DRAWN_THIS_FRAME` is stored before releasing the reentrancy guard. Also:
  `Storage::load` now delegates to `load_raw` (no duplicated parse body), a
  unit test pins `serialize` byte-stability across clones/repeats (the
  autosave cache depends on it), and the bhop ground-pass semantics change
  above is documented. Remaining audit lows (one redundant first-save per
  session, sub_wipe merging before/after observations, boot-rewrite failure
  not re-armed in the cache) are accepted and noted.

Validation after these changes: `cargo fmt --all -- --check`, `cargo check
--workspace --offline` and `cargo clippy --workspace --all-targets --offline`
exit 0; `cargo test --workspace --offline`: **332 passed, 4 ignored**. No new
release was built by this stage; the desktop copy is still the 20:47 build.
Runtime evidence (new log with the new counters, then controlled in-game
checks) is still required.

### Movement, autostop, Quick Peek and autonomous ping adaptation (working tree)

Implemented after the earlier release snapshot; source, unit-test and last-log
analysis only. No controlled in-game acceptance is claimed.

- **Air weapon-pickup / autostop improvements:** `autostop::accurate_floor`
  returns a non-zero floor in air (`min(250 * 0.34, 85) = 85`) while the ground
  floor still scales with the live speed budget and is capped at 85. The
  between-shots pickup brake and the on-land brake now target that floor instead
  of `0.0`, so an airborne pickup without friction no longer counter-strafes to
  a full stop (and a hitchance-deficit air stop cannot go below the floor).
  `WAS_AIRBORNE` is only updated from readable pawn flags, so missing flags no
  longer fabricate a landing edge. If the one-tick timed ground stop write
  fails, the regular brake path is still attempted. Counters
  `autostop=[ground:.. air:.. between:.. on_land:..]` were added to movement
  diagnostics. Unit tests cover air floor, ground scaling, partial brake and
  momentum preservation at/below the floor. TimedStop and existing hitchance
  logic are otherwise retained.
- **Movement / bhop diagnostics from the latest log:** the latest log session
  (from line 14315) contains zero `movement: analog publication failed` lines;
  the 2467 occurrences are from an older session. Its
  `analog_publish=[existing_move_subtick:13129 sync_appended:30149]` records
  retained producer subtick steps, not publication refusals. The
  `hop_subtick_lands` diagnostic previously reused `GROUND_PASSES`, which was
  also incremented on every ground pass. It now has its own counter next to
  `hop_ground_passes`; failed `write_bhop_jump` attempts increment
  `hop_write_failures`. `prediction_bhop` defaults to `true` for new configs
  (existing `.yd` files keep their stored value). Controlled-server
  `movement_steps`, touchdown and analog-publication evidence is still required
  before claiming movement acceptance.
- **Quick Peek (autopick):** `QuickPeekSettings { enabled, color, retrack_color }`
  is wired end-to-end. UI: Misc -> Movement -> "Quick peek" next to Auto peek
  with peek/retrack color pickers. `requires_non_bhop_command` and
  `movement_enabled` include `quickpeek.enabled`. `movement::autopeek::on_create_move`
  drives it under the same MutationGuard/UserCmd path as Auto Peek (Auto Peek's
  bound hold takes priority; Quick Peek runs otherwise) and resets on menu, lost
  input focus, disabled writes, playback, dead/invalid pawn, or any skipped
  CreateMove tick (including gate-disabled/no-map/menu/post-original early
  returns in `app/src/lib.rs`). The anchor follows the player only while nearly
  stationary (`speed <= ARRIVE_SPEED`, 18 u/s) before leaving and freezes once
  the player moves beyond `MOVED_AWAY_DIST` (each tick is smaller than that
  distance, so the old helper would chase the player indefinitely); a missing
  `m_iShotsFired` read keeps the previous baseline and never fabricates a shot,
  while a confirmed shot switches to retracking and arrival clears the anchor so
  the next peek re-anchors in place. `autopeek::draw` shares the marker renderer
  and uses `retrack_color` while returning. This is a reasonable implementation
  layered on the existing module; the reference does not specify Quick Peek
  semantics. Tests cover steering/braking, anchor freeze, shot-triggered
  retrack, failed shot-read preservation, state reset and the command gate.
- **Ping adaptation as an autonomous lagcomp part:** the separate
  `WeaponGroup.ping_extrapolation` field, its defaults/`EMPTY_GROUP` value and
  the Rage menu `Ping adapt` entry were removed. Old `.yd` files stay readable
  because serde ignores the unknown field. The bounded RTT/2 forecast horizon is
  now `lagcomp::extrapolation_ticks(base, ping_ms)`, used by Rage whenever
  `Extrapolation` is enabled and always fed the live `snapshot().local_ping`;
  there is no separate ping toggle. `Extrapolation` and `Backtrack` controls
  remain, lag compensation is still not implemented (`rewind=unavailable`, no
  historical hitbox poses), and RTT lead is not a server rewind. Tests for this
  horizon now live in `lagcomp.rs` and cover bounds and ping scaling.

### Historical priorities and evidence (2026-12-18)

This dated update supersedes conflicting 2026-12-12 status statements below.
Those older reports and the remaining port inventory are retained as history.

1. **Movement / landing / AA — open.** After the amphs-based changes, the user
   reported that strafing was initially acceptable, then reported stops on landing
   and occasional stalls/stops with AA. This is partial user feedback, not full
   movement acceptance. The inspected `OneDrive\Desktop` log contains repeated
   `movement: analog publication failed`; the failing stage and its relationship
   to landing/AA have not been established. The audit above shows this is one shared
   log prefix for several refusal branches in `publish_movement`, so reason-specific
   counters are required. Next: identify publication refusals
   and measure command-stage cost and horizontal speed across touchdown, takeoff
   and repeated command processing on a controlled server.
2. **Rage / Scout — open.** Reported environment: Scout, about 30 ms ping,
   extrapolation set to two ticks, user reports the config is well tuned. Reported
   symptoms include misses, excessive extrapolation, slow decisions, occlusion
   concerns, poor stopping and backtrack concerns. `Spread`, `shootpos mismatch`
   and `lagcomp` are suspected causes, not confirmed server messages. In particular,
   the user clarified that shoot-position mismatch is felt, not logged. No video
   is available; investigation must not depend on receiving one. The audited log
   contains no timing, pose, backtrack, spread or shoot-position diagnostics, and
   `Backtrack` has no combat effect in source.
3. **Automatic lag compensation — requested, NOT implemented.** The user requires
   it as underlying timing infrastructure, without a menu switch. Current records
   contain origins, velocities and bounds, but no historical hitbox poses; the
   scanner reports `rewind=unavailable`. The separate `Ping adapt` control and
   `WeaponGroup.ping_extrapolation` field were removed: ping adaptation is now an
   autonomous `lagcomp::extrapolation_ticks(base, ping_ms)` part used whenever
   `Extrapolation` is enabled, with no extra toggle. Existing `Extrapolation`
   and `Backtrack` controls do not demonstrate a complete lag-compensation path.
   RTT-based lead must not be presented as
   lag compensation. Acceptance requires consistent timing/pose evidence and
   server-side validation in a controlled test; client miss impressions alone
   cannot establish which historical state the public server evaluated. The audit
   sharpens this: `rewind=unavailable` is a hard-coded diagnostic string, not a flag,
   and no historical hitbox poses are stored.

Implemented in the current working tree, with runtime acceptance still open:

- Build-14202 compatibility updates to the build guard, globals, signatures and
  native call sites. Source/dump checks are not proof that every feature works; the
  registry still mixes 14201/web-sourced entries, the runtime guard only checks the
  build number plus 12 globals, and the usercmd layout table below is stale.
- Strafe yaw serialization uses cumulative increments at interval endpoints,
  including `when=1.0`; finalization accepts that endpoint. Steering follows
  the amphs target-direction rule and preserves the selected movement pedals.
- Landing forecast yields the contact command to native movement/jump handling;
  a `landing_guards` counter was added. Ground-jump recovery now checks whether
  the previous command was locally processed. Strafe parity is derived from the
  command number to keep repeated processing deterministic.
- Forecasting rejects stale or mismatched target records instead of falling back
  to a default context. The bounded ping horizon lives inside lag compensation
  (`lagcomp::extrapolation_ticks`) and, when `Extrapolation` is enabled, always
  rounds the live local ping's RTT/2 estimate upward to a whole tick. This
  remains an approximate forecast, not a server rewind.

Pre-fix snapshot validation, re-confirmed by the deep audit above: fmt,
workspace check, workspace tests and all-target clippy passed (existing warnings);
**304 tests passed, 4 ignored**. See "Latest delivery and remaining acceptance"
above for the current count (**348 passed, 4 ignored**); earlier 304/320/327/330
snapshots are historical. At that earlier snapshot the release
was built and copied to `OneDrive\Desktop\yandere.exe`; its SHA-256 matched
`dist\yandere.exe` at the time:
`266153489AFCFCA848CD4BD0A1D9D969EBB0420D7B17FA31F1095ADAC8F0188B`
(historical artifact; the current hash is the newer one under "Release
verification"). These checks predate this documentation-only update. The latest
movement/Rage changes have no recorded controlled in-game acceptance result.

### Historical baseline (2026-12-12)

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
| M1 | build-14202 changes and tests; partial positive strafe feedback, landing/AA failures still reported; shared failure log cannot localize the refusing branch | reason-specific publication counters and controlled landing/AA measurements |
| R1 | build-14202 combat changes and tests; Scout misses reported at about 30 ms; no pose history, `rewind=unavailable` literal, `Backtrack` telemetry-only | controlled timing/pose evidence, decision-cost measurements and firing retest |
| M1.5 | changer and native inspect integration exist; both reported broken | dependency gate, night/sky results, changer and preview retests |
| M2 | weather/lightning modules and particle resources exist | visible effects, toggle cleanup |
| M3 | material modules exist; app calls settings synchronization | material behavior and restoration |
| M4 | chams modules exist | requested categories/layers and optional glow results |
| M5 | built-in sky selection and basic material variants exist; requested shader packs and night-light tables not found | full sky/theme/night-light implementation and results |
| M6 | eight postprocess presets exist; requested 18 atmosphere presets and time-of-day publisher not found | atmosphere implementation, atomic application and restoration |
| M7 | backbuffer postprocess plus deep-snow scene RTV/depth/MSAA pass exist | remaining requested scene passes and in-game results |
| M8 | shader exposure and motion blur exist; frost and exposure-volume implementation not found | remaining implementation and runtime results |
| M9 | thunder playback uses WinMM/MCI; requested rain-loop / Media Foundation / XAudio2 path not found | rain-loop implementation, playback and resource cleanup |
| M10 | 2026-12-19 local checks: 348 passed, 4 ignored; release and OneDrive Desktop copy match (see latest delivery) | full runtime regression; deployment alone is not acceptance |

No live game check or deployment was performed in the 2026-12-12 audit. Source existence is
recorded only to prevent already-written code from being mistaken for missing code.

Evidence for the remaining-phase inventory:
- `config/src/settings.rs::PostProcessSettings::apply_preset` selects eight image
  grading presets. It does not supply the M6 atmosphere snapshot/restore contract.
- `render/src/backend/postprocess.rs::apply` copies the supplied backbuffer and draws
  a fullscreen triangle with no depth target. Its shader in
  `render/src/shaders/postprocess_ps.hlsl` performs grading and camera blur. That is
  backbuffer work only; the M7 scene-depth handoff and snow mesh are in the separate
  `render/src/backend/deep_snow.rs` / `feature/src/world/deep_snow.rs` path
  (`app/src/lib.rs:176`, `render/src/backend/hooks.rs:545-563`). Acceptance is still
  open because no in-game result is recorded.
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

Layout checklist reconciled to the current source constants
(`config/src/signatures/offsets.rs`, 14202 target; several adjacent comments still
cite build-14201 include headers, so runtime layout validation remains open):
- `CUserCmd`: `pBaseCmd@0x40`, `command_number@0x08`, `m_nCommandType@0x94`,
  `m_nButtons@0x58` (`CInButtonState::nValue` at +0x08),
  `csgoUserCmd.nHasBits@0x20`, `inputHistoryField.nCurrentSize@0x30`,
  `pRep@0x38`, `attack1_history@0x4C`, `attack2_history@0x50`.
- `CBaseUserCmdPB` (message-relative): `CBasePB::nHasBits@0x10`,
  `pArenaMetadata@0x08`, `subtick_moves@0x18`, `m_move_crc@0x30`,
  `pInButtonState@0x38`, `pViewAngles@0x40` (`CMsgQAngle::angValue` at +0x18),
  `client_tick@0x54`, `forwardmove@0x58`, `leftmove@0x5C`, `upmove@0x60`,
  `random_seed@0x6C`, `mouse_dx@0x70`, `mouse_dy@0x74`. The current table defines
  no impulse or `cmd_flags` constant.
- `subtick_move_step` = **0x38** bytes: `button@0x18`, `pressed@0x20`, `when@0x24`,
  `analog_forward@0x28`, `analog_left@0x2C`, `pitch_delta@0x30`,
  **`yaw_delta@0x34`**.
- Repeated field: count at +0x08, rep at +0x10, elements at +0x08.
- Protobuf base: `nHasBits@0x10`, cached size@0x14, button/angle value@0x18,
  history view angles@0x18.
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
are fixed and covered by unit tests. Correction from the 2026-12-18 audit: the
older source used 8 directions, `SCAN_STEP=4.0` and a 3-tick lookahead; the older
"four-direction, one-unit" description is historical. The three-layer redesign was
implemented in `feature/src/movement/pixelsurf.rs` (2026-12-18):

1. pure geometry layer: swept hull contact, unit-normal classification, plane-offset
   surface identity and candidate scoring, with deterministic tests against finite
   walls, corners, gaps, boundary contacts, ledges/steps and invalid inputs;
2. forecast layer: bounded two-tick `forecast_contact`/`forecast_ok` prediction with
   signed approach-side plane checks and wall-tangent speed (including gravity loss),
   gating current-scan, future-sample and ground candidates; tests reject one-frame
   contacts even at the live tolerance and upward speed loss;
3. command layer: `command_wish` world-wish encoding within 22.5 degrees of the view
   (sticky 35-degree key fallback), checked movement writes, deferred state/silent
   commit with rollback, and runtime diagnostics for probe/candidate/found/forecast
   validity/write/fail/silent/hand-back. Live scanning still uses native traces;
   `sweep_hull_boxes` and `forecast_contact` remain deterministic fixtures.

This is implemented / unverified, not accepted: it still needs a controlled in-game
retest recording sustained contact, preserved tangential speed and clean exit, plus
comparison with the reference `pixel_surf_prediction` / `pixel_surf_spots` path.
Known limitation: command writes are not a true atomic transaction across the
usercmd API; failures are detected, state is not committed, and restorable fields
are rolled back on a best-effort basis.

### R1 - Reported triggerbot regression

Expanded 2026-12-18 priority: investigate our existing Rage/Scout timing, forecast
freshness, stopping and scan latency, and track the request for automatic lag
compensation separately from optional extrapolation. See the current evidence
section; no complete rewind/backtrack implementation or runtime success is claimed.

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
| `project\protection\patterns.cpp`, `patterns.hpp` | `config\src\signatures\patterns.rs`, `config\src\signatures\offsets.rs` | extend (re-find per 14202; runtime acceptance open) |
| `project\systems\systems.hpp` (usercmd/pawn layout) | `core\src\systems\usercmd.rs`, `config\src\signatures\offsets.rs` | extend |
| `project\core\hooks\impl\cheat.cpp` (install table + orchestrators) | `app\src\lib.rs`, `core\src\utilities\hooks.rs` | reuse/extend |
| `project\core\hooks\hooks.hpp`, `impl\utility.cpp` | `core\src\utilities\hooks.rs`, `threading.rs` | reuse |
| `SCHEMA(...)` field access | `core\src\systems\entity.rs`, `pawn.rs` | extend |
| `project\core\features\features.hpp` | `feature\src\lib.rs` + `feature\src\*\mod.rs` | reuse |
| pattern scanner / module cache | `core\src\utilities\pattern.rs`, `modules.rs` | reuse |
| memory read/write (`vmem`) | `core\src\utilities\memory.rs`, `mutation.rs` | reuse |
| menu / HUD frame + widgets | `render\src\menu\*`, `render\src\widgets\*` | authorized menu regrouping implemented 2026-12-19; runtime regression open |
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
| weather menu UI | `render\src\menu\weather.rs` | World -> Weather; authorized layout changes implemented, runtime acceptance open |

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

- **Two desktop payload paths:** `C:\Users\dmitr\Desktop\yandere.exe` is an older
  2026-12-13 build with a different SHA-256; the verified deployment is
  `C:\Users\dmitr\OneDrive\Desktop\yandere.exe`. Launching the stale copy invalidates
  any retest.
- **Signature provenance:** the 2026-12-18 offline scan added a 79-entry
  `SIGNATURES` registry report and offset provenance, but several entries still
  need review (see the provenance update above) and some schema comments still
  cite 14201 headers. The report proves only on-disk pattern presence, not
  runtime behavior, and the build guard cannot be certified on build 14202 until
  the runtime build number is read in game.
- **Multiple render worker threads** call `GeneratePrimitives`; all material caches must
  be `Send + Sync` safe, no lazy statics.
- Struct offsets (`scene_object+0x78/0xC0/0x110/0x9A/0xD0/0xD8`) and magic constants are
  engine-internal and move between builds; schema fields must be resolved at runtime.
- GPU passes need the scene RTV/DSV handoff; verify MSAA sample awareness.
- Ownership/lifetime of created materials and scene objects must be leak-guarded.

## Checks (2026-12-12 working tree)

- `cargo fmt --all -- --check`: pass.
- `cargo check --workspace --offline`: pass (warnings only).
- `cargo test --workspace --offline`: pass; four tests ignored by their existing
  annotations (three need a local VPK, one needs an installed CS2 VPK), not exercised
  by this run.
- `cargo clippy --workspace --all-targets --offline`: no errors (warnings only).

These checks include pre-existing uncommitted code changes. The loader check uses
the existing release payload required by its build script; it does not prove that
payload matches the currently checked source. No new release payload was built.

Compilation is not runtime verification. A feature is "done" only when verified in game.
