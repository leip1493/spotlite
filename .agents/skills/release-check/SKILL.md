---
name: release-check
description: Use before delivering or updating Spotlite dist/ or install; verify gates, release selftest and binary copy without rebuilding release during iteration.
---

# Release check (Spotlite)

Read `AGENTS.md` and `references/commands.md`. Release is only for delivering to `dist/` or installing, never for iteration.

1. **Kill running instances** (including `dist\spotlite.exe`) so the build can overwrite binaries:
   `powershell -NoProfile -Command "Get-Process spotlite -ErrorAction SilentlyContinue | Stop-Process -Force"`
2. **Gates**: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (expect 0 failed; 4 ignored are perf/USN-elevated).
3. **Release build** (~2m20s LTO): `cargo build --release -p spotlite-app -p spotlite-cli`
4. **Selftest release** with a small fixture:
   `.\target\release\spotlite.exe --selftest --snapshot <fixture.bin> --frecency <f.bin> --exclusions <e.json>`
   Require exit 0 and `selftest ok`; optionally run `spotlite-cli.exe search --snapshot <fixture.bin> --limit 5 "ext:pdf"`.
5. **Update dist**:
   `cp -f target/release/spotlite.exe target/release/spotlite-cli.exe dist/`
   Verify timestamps/sizes and record the actual paths/sizes in the final report.
6. **Install only if asked**: `powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -Roots "C:\Users\User\Documents"`.
7. Report concrete numbers (tests, build time, selftest output, binary sizes). Never fabricate output; if release or elevated tests were skipped, say so.
