# Yandere

Internal CS2 cheat: a manual-mapped payload plus a standalone loader, with a
Yandere-style D3D11 menu and HUD.

- Architecture: `docs/ARCHITECTURE.md`
- Plan and current status: `docs/ROADMAP.md`

## Build

```
cargo rustc --release -p yandere -- -C prefer-dynamic -C link-arg=/NODEFAULTLIB:LIBCMT
cargo build --release -p yandere_loader --bin yandere_loader
```

The payload must be built first: `loader/build.rs` embeds `target/release/yandere.dll`
and its matching `std-*.dll`. The default follows Cargo's target directory,
including an explicit target triple. Set `YANDERE_PAYLOAD_PATH` to an absolute DLL
path to use another artifact or profile. A clean workspace check still requires
building the payload first because the loader embeds it at compile time.
Then copy `target\release\yandere_loader.exe` to
`dist\yandere.exe` and to the desktop.

## Diagnostics

- Loader errors: `yandere-loader.log` next to the loader.
- Payload log: `Desktop\yandere_log.txt` (VEH exceptions, init stages, per-frame stats).

## Notes

- Offline / community servers (`-insecure`) only. Never VAC-protected matchmaking.
- Menu and loader are kept 1:1 with the reference; features are written from scratch.
