# yandere coding guidelines

For coding tasks, read and apply `.agents/skills/karpathy-guidelines/SKILL.md`.
Keep implementations simple, make focused changes, state material assumptions,
and verify the requested behavior. Explicit user instructions take precedence.

## Current project constraints

- Always copy each successful build to `%USERPROFILE%\OneDrive\Desktop\yandere.exe`, per His explicit request on 05.12.2026.
- Compilation, builds and automated tests are authorized by His explicit request on 05.12.2026.
- Do not launch CS2 or control its UI/input autonomously. He launches the game and performs gameplay tests Himself; tell Him when the build is ready and give concrete test steps. This supersedes the earlier general runtime authorization.
- Current menu reference: `previews/yandere-minimal.html`, supplied by Him.
- Keep existing game behavior unchanged during design-only tasks.
- Per His explicit request on 02.12.2026, there is no global Allow game changes toggle.
  Gate writes by the supported-build check and individual feature opt-in; keep features off by default.
- Distinguish source changes, HTML preview checks, compilation and game runtime checks.
- His current combat request follows crash/offset work. Engine-accurate prediction remains unverified.
- Write Russian responses. First line: `Leek`; last line: `@Leek_Channel`.
- Maintain only `docs/ROADMAP.md` as the current roadmap; do not package roadmap history.
