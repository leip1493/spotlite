# Testing y flujo de trabajo

## Regla TDD por vertical slice

1. Primero escribe un test que falle (RED) para el comportamiento nuevo; ejecuta solo el filtro relevante (`cargo test -p <crate> <nombre>`).
2. Implementa lo mínimo para pasarlo (GREEN); después refactoriza sin cambiar comportamiento.
3. Cierra con `cargo test --workspace`, `cargo fmt --all -- --check` y `cargo clippy --workspace --all-targets -- -D warnings` limpios.
4. Actualiza `PLAN.md` (fila del slice con números reales, header de tests) y `README.md` si cambió el uso.

El contrato `spotlite-core` (query/score/Entry/Delta) se cambia primero y se deja verde antes de tocar index/app/CLI. Los slices se cortan de punta a punta (core → motor → CLI/app), no por capas horizontales.

## Dónde va cada test

- **Unit tests**: `#[cfg(test)] mod tests` en el mismo archivo fuente, con nombres descriptivos en inglés o español (`children_of_returns_children_sorted`, `...`). Los helpers viven en el crate puro cuando es posible.
- **Integración**: `crates/<crate>/tests/*.rs` sobre directorios temporales reales para walker/watcher/store; los tests de CLI son e2e sobre snapshot real (`index` + `search`).
- **Property test**: `spotlite-index` compara secuencias aleatorias de `Delta` contra un `BTreeMap`; ejecútalo con `PROPTEST_CASES=1500 cargo test -p spotlite-index --test proptest_model` si tocas el motor.
- **Ignorados**: 1 test de perf de índice en release (`cargo test -p spotlite-index --release -- --ignored --nocapture`) y 3 de `spotlite-usn` que requieren administrador (script `crates/spotlite-usn/scripts/run-elevated-tests.ps1`). No los des por verdes si no los ejecutaste.
- **App**: tests de estado/args/highlight/filters/actions/preview + `--selftest` del overlay. El selftest renderiza 10 frames, verifica el framebuffer y sale con 0; con `SPOTLITE_SELFTEST_PNG` deja un PNG para inspección visual.

## Fixtures y datos

- En el repo no hay fixtures binarios grandes; los snapshots reales se generan con `spotlite-cli index` o viven en `%TEMP%` de la máquina (por ejemplo `%TEMP%\spotlite-dev-full\C.bin` con 1.70M entradas, `%TEMP%\big.bin` con 150 archivos, `%TEMP%\spotlite-dev.bin` con 100). No se debe asumir que existen en otra máquina.
- El snapshot v2 se genera con `cargo cli index "C:\Users\User\Documents" --with-apps`; para pruebas de UI usa un fixture chico con `--snapshot`.

## Subagentes / orquestación

- Un subagente = un crate = archivos disjuntos. No toca `Cargo.toml` de la raíz, otros crates ni `PLAN.md`.
- Cada hijo debe devolver: tests añadidos, salida real de `cargo test -p <crate>`, decisiones y riesgos.
- El orquestador integra, ejecuta el workspace + selftest, actualiza el ledger y hace los commits (solo con aprobación explícita del usuario).
- No simular mouse/teclado ni lanzar automatización de escritorio para probar sin permiso del usuario; usar tests, selftest, logs y capturas pasivas.

## Verificación de UI sin tocar el escritorio

- `cargo ui-opt -- --selftest --snapshot <fixture.bin>` con `SPOTLITE_SELFTEST_PNG=<ruta>` y luego inspeccionar el PNG (visión o lectura de píxeles) es el camino preferido.
- `SPOTLITE_SELFTEST_FILTERS=1` para ver el panel de filtros. Para otras pantallas, el mock `ui-preview/spotlite.html` o un toggle/flag de selftest explícito; no inyectar input al escritorio real.
- El selftest también sirve para detectar regresiones de layout (footer con 4 botones, preview de 240 px, texto truncado) y para medir `dark_px`/`avg` del framebuffer.

## Commits

Los commits requieren confirmación explícita del usuario: mostrar el diff/mensaje propuesto y esperar aprobación; nunca commitear automáticamente.
