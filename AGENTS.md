# AGENTS.md

## Scope
Rust 2021, Windows-oriented workspace. Preserve the six existing components. This initial scaffold is explicitly approved; it is not permission to create further files.

## Mandatory rules
- Do not create, move, rename or delete files without explicit approval.
- Do not change architecture, public interfaces or dependencies without justification and approval.
- Read existing code and reuse existing types before implementing anything.
- Make the smallest complete change; avoid unrelated refactors, duplicate logic and speculative abstractions.
- No new placeholders in implementation tasks. Existing scaffold files are intentionally empty.
- Keep unsafe code isolated; do not weaken safety restrictions without review.
- Avoid allocations in hot paths, unnecessary clones, locks and threads. Measure before optimizing.
- Maintain explicit ownership and a single authoritative state. Rendering must not mutate simulation state.
- Never invent API details or claim unverified runtime success.

## Investigation budget
- Reproduce the issue and establish a measurable success criterion first.
- Search the repository, official documentation and relevant public references before considering binary analysis.
- Do not spend large portions of the context budget on speculative reverse engineering.
- Extensive binary analysis requires explicit approval and a concrete hypothesis.
- After two unsuccessful attempts, stop and report evidence and blockers.
- Keep tool output targeted; do not repeatedly read unchanged files.

## Validation
Run cargo fmt --all -- --check, cargo check --workspace, cargo test --workspace and cargo clippy --workspace --all-targets when available. Inspect the diff. Report skipped checks and limitations. Compilation is not runtime verification.
