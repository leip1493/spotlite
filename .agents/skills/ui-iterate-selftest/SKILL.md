---
name: ui-iterate-selftest
description: Use when changing Spotlite overlay visuals or interaction; validate with HTML mock or egui selftest PNG, never synthetic desktop input.
---

# UI iteration with selftest (Spotlite)

Read `AGENTS.md` and `references/ui.md` before touching `spotlite-app`.

1. **Clarify the screen**: identify mode (Buscar/Carpetas), panels (Filtros/Ajustes/Acciones), preview state and footer layout. Check constants in `crates/spotlite-app/src/app.rs` (`PREVIEW_W`, `FOOTER_*_W`, `PREVIEW_MAX_BYTES`).
2. **Fast mock** (layout changes): edit `ui-preview/spotlite.html` and open it with the desktop preview; iterate until the user approves, then port 1:1 to egui. Do not assume the mock reflects real ranking/frecency.
3. **Build fast**: `cargo build -p spotlite-app` or `cargo build --profile dev-opt -p spotlite-app` (~10–20 s incremental after the first 4m24s build). Do not use release for iteration.
4. **Selftest** with a small fixture:
   - `cargo ui-opt -- --selftest --snapshot <fixture.bin> --frecency <f.bin> --exclusions <e.json>`
   - `SPOTLITE_SELFTEST_PNG=<path.png> cargo ui-opt -- --selftest --snapshot <fixture.bin>`
   - `SPOTLITE_SELFTEST_FILTERS=1 cargo ui -- --selftest --snapshot <fixture.bin>` to capture the filters panel.
   Verify exit 0, log lines `renderizó 10 frames`, `screenshot 680x400`, and inspect the PNG (vision or pixel stats).
5. **Kill stale app before building**: `powershell -NoProfile -Command "Get-Process spotlite -ErrorAction SilentlyContinue | Stop-Process -Force"` or the build fails with `Acceso denegado. (os error 5)`.
6. **Never** drive the user's mouse/keyboard or automate desktop input without explicit permission. Prefer tests, selftest flags, logs and passive captures. If the user must verify a hotkey/focus flow, ask them to try it.
7. **Gates before finishing**: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`; update `PLAN.md` with measured numbers if behavior changed.
