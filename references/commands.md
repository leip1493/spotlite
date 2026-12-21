# Comandos exactos

Todos se ejecutan desde la raíz del workspace (`spotlite/`). En Windows, las invocaciones de ejemplo de PowerShell usan `powershell -ExecutionPolicy Bypass -File ...`; en git-bash usa `/` y `$HOME`.

## Verificación diaria

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p spotlite-app
cargo test -p spotlite-core
cargo test -p spotlite-index
```

Estado esperado al escribir esto: **494 tests verdes, 6 ignorados** (1 perf de índice + 2 de red del actualizador + 3 de USN elevados) y **96 tests Pester** en scripts. El clippy se corre con `-D warnings`; los warnings de código muerto rompen el gate. CI en `.github/workflows/ci.yml` corre fmt, clippy, tests Rust, parser de scripts y Pester en `windows-latest`.

## Empaquetado release

```powershell
cargo build --release -p spotlite-app -p spotlite-cli
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\build-setup-exe.ps1 -OutPath target\release\SpotliteSetup.exe
```

`build-setup-exe.ps1` lee la versión de `[workspace.package]` en `Cargo.toml` (o `-Version`), genera `AssemblyInfo.cs` y `app.manifest` temporales (DPI PerMonitorV2/SystemAware, `asInvoker`), compila `scripts/SpotliteSetup.cs` con csc de .NET Framework y verifica los 6 recursos embebidos (`wizard.ps1`, `release.ps1`, `uninstall.ps1`, `uninstall.cmd`, `uninstaller-wizard.ps1`, `spotlite.png`), el icono real y `ProductVersion`; también incorpora `/win32icon:assets\spotlite.ico`.

## Tests de scripts (PowerShell 5.1 con Pester 3.4, sin tocar la tarea programada real)

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$global:LASTEXITCODE = 0; $res = Invoke-Pester -Script scripts/tests/Scripts.Tests.ps1 -PassThru; if ($null -eq $res -or $res.TotalCount -eq 0 -or $res.FailedCount -gt 0) { exit 1 }; $global:LASTEXITCODE = 0"
```

Helpers de release: `scripts/validate-tag.ps1 -Tag v0.1.0 -CargoToml Cargo.toml` y `scripts/extract-changelog.ps1 -Version 0.1.0 -ChangelogPath CHANGELOG.md -OutNotesPath release-notes.md -OutBodyPath release-body.md`.

Property test del índice contra el modelo `BTreeMap`:

```bash
PROPTEST_CASES=1500 cargo test -p spotlite-index --test proptest_model
```

Perf de índice (lento, release, `#[ignore]`):

```bash
cargo test -p spotlite-index --release -- --ignored --nocapture
```

Tests elevados de USN (pide UAC y corre `cargo test -p spotlite-usn -- --ignored --nocapture` en una ventana elevada):

```powershell
powershell -ExecutionPolicy Bypass -File .\crates\spotlite-usn\scripts\run-elevated-tests.ps1
```

## Desarrollo rápido

Alias en `.cargo/config.toml` (no admiten espacios en el alias):

| Alias | Expande a |
|---|---|
| `cargo ui` | `cargo run -p spotlite-app` |
| `cargo ui-opt` | `cargo run --profile dev-opt -p spotlite-app` |
| `cargo cli` | `cargo run -p spotlite-cli --` |
| `cargo cli-opt` | `cargo run --profile dev-opt -p spotlite-cli --` |

Ejemplos:

```bash
cargo ui
cargo ui-opt
cargo cli search --limit 5 "pagos luis"
cargo cli index "C:\Users\User\Documents" --with-apps
cargo build --profile dev-opt -p spotlite-app
cargo watch -x "run -p spotlite-app"
cargo watch -x "test -p spotlite-app"
cargo watch -x "test -p spotlite-index"
cargo watch -x "test -p spotlite-core"
```

Perfil `dev-opt` (en `Cargo.toml` raíz): `inherits = "release"`, `opt-level = 2`, `lto = false`, `codegen-units = 16`, `debug = 1`, `incremental = true`. Primer build ~4m24s; rebuild incremental de la app ~10–20 s. Release con `lto = true`, `codegen-units = 1`, `strip = true`, `panic = "abort"` tarda ~3–6 min (5m44s recompilando deps; 3m24s incremental de app): no usarlo para iterar.

Tiempos medidos de referencia: rebuild debug de la app ~5 s; `cargo ui -- --selftest` ~4 s con snapshot chico. Con `C.bin` (1.70M entradas, fixture local `%TEMP%\spotlite-dev-full\C.bin`, no versionado): arranque dev-opt ~2.6–3.6 s, WS ~639–648 MB, carga de índice ~1.2–1.5 s; búsqueda release 200k p50 4.94 ms / p95 14.69 ms; `children_of` ~68–73 ms.

## Selftest del overlay

```bash
cargo ui -- --selftest
cargo ui-opt -- --selftest --snapshot <fixture.bin> --frecency <f.bin> --exclusions <e.json>
```

- `--selftest` abre la ventana real, renderiza 10 frames, verifica el framebuffer y sale con 0. Sin `--snapshot` carga el default (`%LOCALAPPDATA%\spotlite\index\default.bin`), que puede ser enorme.
- `SPOTLITE_SELFTEST_PNG=<archivo.png>` guarda el framebuffer interno de egui (`image::RgbaImage`); usar ruta nativa/Windows en git-bash si el binario no la resuelve.
- `SPOTLITE_SELFTEST_FILTERS=1` abre el panel de filtros durante el selftest (se ve en el log como `panel_filtros=true`).
- Salida esperada en log: `spotlite: selftest renderizó 10 frames con N resultado(s)`, `screenshot 680x400 avg=... dark_px=...`, `selftest ok`.
- Fixtures locales que se usaron en esta máquina (no están en el repo): `%TEMP%\spotlite-dev-full\{C.bin,dev-frecency.bin,dev-exclusions.json}`, `%TEMP%\spotlite-dev.bin` (100 entradas), `%TEMP%\big.bin` (150 archivos), `%TEMP%\mockfiles\`.

## Instalación y CLI

```powershell
.\scripts\install.ps1 -Roots "C:\Users\User\Documents"   # -NoAutostart / -NoIndex opcionales
.\scripts\uninstall.ps1 -PurgeData
```

`install.ps1` compila release (`cargo build --release -p spotlite-app -p spotlite-cli`), copia los dos `.exe` a `%LOCALAPPDATA%\spotlite\bin`, indexa el root con `--with-apps` y registra la tarea programada `Spotlite` (`schtasks /Create /TN "Spotlite" /SC ONLOGON`).

CLI:

```
spotlite-cli index <root> [--out <snapshot>] [--with-apps] [--exclusions <file>]
spotlite-cli search [--snapshot <snapshot>] [--limit <n>] <query...>
spotlite-cli search --demo <query>
spotlite-cli watch <root> [--snapshot <snapshot>] [--seconds <n>] [--exclusions <file>]
spotlite-cli exclusions list [--exclusions <file>]
spotlite-cli exclusions set <cat>=on|off ... [--exclusions <file>]
```

Overlay: `spotlite.exe [--snapshot <path>] [--frecency <path>] [--exclusions <path>] [--selftest]`.

## Release y `dist/`

```bash
cargo build --release -p spotlite-app -p spotlite-cli
cp -f target/release/spotlite.exe target/release/spotlite-cli.exe dist/
```

El release solo se arma al cerrar un cambio/entregar. El selftest de release se corre con `.\dist\spotlite.exe --selftest --snapshot <fixture.bin>`; el binario release no muestra consola (`windows_subsystem = "windows"`).
