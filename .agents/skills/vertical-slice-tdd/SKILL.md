---
name: vertical-slice-tdd
description: Use when implementing a Spotlite behavior change or bugfix; run a TDD slice per crate, then verify workspace gates and update PLAN.
---

# Vertical slice TDD (Spotlite)

Use this when adding or fixing behavior in this repo. Read `AGENTS.md` and `references/testing.md` first.

1. **Pick the narrowest slice**: one observable behavior from the pure crate (`spotlite-core`), through engine/CLI/app as needed. If a public contract changes, update `spotlite-core` tests first.
2. **RED**: add a failing test at the right level (inline `#[cfg(test)]` unit test, `tests/` integration, or app state/args test). Run only it:
   `cargo test -p <crate> <filter>`
   Confirm it fails for the expected reason, not a compile error you did not intend.
3. **GREEN**: minimal implementation in the same crate; do not refactor other code yet. Re-run the focused test.
4. **REFACTOR**: clean names/small helpers while green; avoid new dependencies unless clearly needed.
5. **Gates**:
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace`
6. **Evidence**: if the slice touches UI or CLI end-to-end, run the matching `--selftest` with a small snapshot or a CLI e2e and quote the real output.
7. **Ledger**: append/update the slice row in `PLAN.md` with concrete numbers (tests, timings, measured memory) and update the header test count. Update `README.md` if user-facing behavior changed. Do not commit without explicit user approval.

Never edit another agent's crate during a delegated slice; report contract changes to the orchestrator instead.
