# Spotlite — guía para agentes

Overlay nativo estilo Spotlight para Windows escrito en Rust puro (Cargo workspace, edition 2024, `x86_64-pc-windows-msvc`). Índice en memoria sobre snapshot binario, ranking con frecency y tiers de path, overlay egui/wgpu con modos Buscar/Carpetas, vista previa, acciones deterministas y NL sin LLM. La UI, los mensajes y la documentación están en español.

## Empieza por aquí

- `PLAN.md` — ledger de estado, mediciones y pendientes honestos; fuente de verdad de qué slice está cerrado. Al cerrar un slice, agrega la fila y actualiza el header de tests.
- `README.md` — documentación de usuario (CLI, sintaxis de query, exclusiones, acciones, dev-opt).
- `references/commands.md` — invocaciones exactas de build, test, lint, selftest, release e instalación, con fixtures y tiempos.
- `references/architecture.md` — mapa de crates, flujo de búsqueda/NLU, UI, acciones, recetas y rutas de datos.
- `references/testing.md` — TDD por slice, patrones de test, tests ignorados/elevados y orquestación.
- `references/ui.md` — layout egui 680×400, atajos, preview, selftest visual y reglas de iteración.
- Skills genéricas portables (sin harness, frontmatter `name` + `description`):
  - `.agents/skills/vertical-slice-tdd/SKILL.md` — ciclo RED→GREEN→REFACTOR por crate.
  - `.agents/skills/ui-iterate-selftest/SKILL.md` — iterar UI con mock/selftest sin input sintético.
  - `.agents/skills/release-check/SKILL.md` — verificación y armado de release/`dist/`.

## Entorno

- Windows 10+ x64, Rust estable con toolchain MSVC (`rustc/cargo 1.100.1` probados). No requiere administrador salvo los 3 tests `#[ignore]` de `spotlite-usn`.
- CI configurado en `.github/workflows/ci.yml` (`windows-latest`): `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` y `cargo test --workspace`. Localmente se corre lo mismo.
- Sin dependencias de sistema externas (nada de Everything, PowerToys, Windows Search ni WebView).
- Datos en runtime: `%LOCALAPPDATA%\spotlite\index\default.bin` (snapshot), `frecency.bin`, `exclusions.json`, `commands.txt` (recetas), `spotlite.log` (log a archivo, rota a `.old` >1 MiB). Los args `--snapshot`, `--frecency`, `--exclusions` cambian las rutas; `commands.txt` se busca junto a `exclusions.json`.
- Alias de Cargo en `.cargo/config.toml`: `cargo ui`, `cargo ui-opt`, `cargo cli`, `cargo cli-opt`. Perfil `dev-opt` en `Cargo.toml` raíz (release sin LTO, incremental). Release usa LTO, `strip = true` y `panic = "abort"`.
- Instancia única: `spotlite` toma un mutex con nombre (`Local\Spotlite.SingleInstance`); una segunda instancia sale sin abrir ventana. `--selftest` no toma el mutex.

## Comandos (raíz del workspace)

```bash
# Verificación estándar
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p spotlite-app          # reemplaza por el crate que tocaste

# Property test del índice (modelo BTreeMap vs deltas)
PROPTEST_CASES=1500 cargo test -p spotlite-index --test proptest_model

# Perf de índice (lento, release) y tests USN elevados (UAC)
cargo test -p spotlite-index --release -- --ignored --nocapture
powershell -ExecutionPolicy Bypass -File .\crates\spotlite-usn\scripts\run-elevated-tests.ps1

# Overlay y CLI en dev (rápido); dev-opt para pruebas reales sin LTO
cargo ui
cargo ui-opt
cargo cli search --limit 5 "pagos luis"
cargo build --profile dev-opt -p spotlite-app

# Selftest del overlay (con fixture chico; PNG opcional del framebuffer interno)
cargo ui-opt -- --selftest --snapshot <fixture.bin> --frecency <f.bin> --exclusions <e.json>
SPOTLITE_SELFTEST_PNG=<archivo.png> cargo ui-opt -- --selftest --snapshot <fixture.bin>
SPOTLITE_SELFTEST_FILTERS=1 cargo ui -- --selftest --snapshot <fixture.bin>

# Release solo para entregar/instalar (LTO ~2m20s)
cargo build --release -p spotlite-app -p spotlite-cli
cp -f target/release/spotlite.exe target/release/spotlite-cli.exe dist/
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -Roots "C:\Users\User\Documents"
powershell -ExecutionPolicy Bypass -File .\scripts\uninstall.ps1 -PurgeData
```

## Convenciones

- **Capas**: dominio puro sin Win32 en `spotlite-core` (query, NLU, score, Entry, Delta); motor en `spotlite-index`; persistencia en `spotlite-store`; adaptadores Windows aislados (walker, watch, apps, usn, config, app/platform). El bin `spotlite` vive en `spotlite-app`; `spotlite-cli` es la fachada e2e.
- **TDD**: no se escribe código de producción sin un test que falle primero; un slice = test → implementación mínima → refactor → `cargo test -p <crate>` → workspace + fmt + clippy. Detalle en `references/testing.md`.
- **Código y UI en español**: comentarios, docs y strings visibles en español; nombres de tipos/funciones en inglés cuando es natural.
- **Sin shell implícito**: acciones destructivas (`Mover a papelera`) y recetas (`commands.txt`) siempre piden confirmación en la UI mostrando el comando/path exacto. NL es determinista (`spotlite_core::nlu`), sin LLM. En recetas, los placeholders se expanden ya entrecomillados y se rechazan valores con comillas, `%` o caracteres de control; no hace falta entrecomillarlos en la plantilla. Límites: 64 recetas, 80 chars de nombre, 1024 de comando, archivo 256 KiB.
- **Errores visibles**: la app escribe `spotlite.log` (además de stderr) y tiene panic hook. Un snapshot ausente/corrupto deja el índice vacío en la UI con aviso `Sin índice válido · abre Ajustes → Reindexar ahora`; el reindexado sin snapshot usa `%USERPROFILE%\Documents` como raíz inicial. `exclusions.json` corrupto se respalda (`*.corrupt.<nanos>.bak`) antes de usar el default.
- **Sin tocar lo ajeno**: cada subagente trabaja solo en su crate; no edita `Cargo.toml` raíz, crates ajenos ni `PLAN.md` (el orquestador integra y actualiza el ledger).
- **Commits**: requieren aprobación explícita del usuario; mostrar diff/mensaje antes. No commitear automáticamente.
- **UI**: cambios visuales se validan con `--selftest` + PNG (o el mock `ui-preview/spotlite.html` para layout); no usar input sintético de mouse/teclado sobre el escritorio del usuario sin permiso.

## Pitfalls

- Compilar con el `spotlite.exe` vivo falla con `Acceso denegado. (os error 5)`: matar primero (`Get-Process spotlite | Stop-Process -Force` en PowerShell).
- Si la instancia de `dist\` está corriendo, `Alt+Space` queda tomado y dev cae a `Ctrl+Shift+Space` (se ve en el log/footer).
- No uses `--release` para iterar: usa `cargo ui` (debug, rebuild ~5 s) o `dev-opt` (primer build ~4m24s, incremental ~10–20 s). Release solo para `dist/`/instalación.
- El snapshot es v2 (`FORMAT_VERSION = 2`); uno v1 falla con `UnsupportedVersion`. No se deben editar a mano `target/` ni el mock `ui-preview/spotlite.html` como si fuera código compilado.
- `--selftest` sin fixture carga el snapshot default (puede ser enorme); usa un fixture chico con `--snapshot`. `SPOTLITE_SELFTEST_PNG` guarda el framebuffer interno de egui; capturas del SO (`PrintWindow`/`CopyFromScreen`) pueden salir blancas con ventanas GPU.
- La app oculta la ventana con `ViewportCommand::Visible(false)` y la muestra con `Visible(true)` + `Focus`; el selftest no cubre ocultar/mostrar real en el escritorio. Si cambias ese mecanismo, verifica el flujo real con el usuario.
- `commands.txt` y `exclusions.json` se leen al arrancar la app: editarlos requiere reiniciar para ver cambios. Las fechas NL usan UTC. El estado de frecency se poda a 2000 claves × 16 afinidades por clave al registrar aperturas.
- La preview de imágenes rechaza archivos >32 MiB, dimensiones >12000 px por lado o >50 MP y aplica `image::Limits` (64 MiB de alloc) antes de decodificar; no quites esos límites.
- `Cargo.lock` y los binarios de `target/` no se versionan a mano; `dist/` es salida de release y está en `.gitignore`. CI en `.github/workflows/ci.yml` corre fmt, clippy `-D warnings` y `cargo test --workspace` en `windows-latest`.
