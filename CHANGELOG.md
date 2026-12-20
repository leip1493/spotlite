# Changelog

Todos los cambios notables de Spotlite se documentan en este archivo. El formato sigue [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/) y el versionado usa [SemVer](https://semver.org/lang/es/).

## [0.1.0] - 2026-12-19

Primera versión pública para Windows x64.

### Añadido

- Overlay nativo estilo Spotlight en Rust puro (eframe/egui 0.38 con renderer wgpu), ventana 680×400 frameless, always-on-top y sin taskbar.
- Hotkey global `Alt+Space` con fallback automático a `Ctrl+Shift+Space`; bandeja del sistema e instancia única por mutex con nombre.
- Índice en memoria sobre snapshot binario v2 con checksum FNV-1a 64 y escritura atómica; walker NTFS paralelo sin administrador y exclusiones configurables (`build`, `deps`, `temp`, `bins` + reglas propias).
- Modos **Buscar** y **Carpetas** con breadcrumb, ruta directa, filtro local e historial de navegación con flechas.
- Búsqueda con ranking por tiers de nombre/path, fuzzy (`nucleo-matcher`), frecency y afinidad query→resultado; worker único con debounce de 90 ms, cancelación cooperativa y paginación virtualizada.
- Sintaxis de query: texto libre, `'subcadena`, `^prefijo`, `!excluir`, `ext:`, `dir:`, `kind:`, `size:` y `fecha:`.
- Lenguaje natural determinista en modo Buscar (`facturas pdf de itti de este año` → filtros reales), sin LLM.
- Vista previa de texto, miniaturas de imagen, PDF/app/binario e hijos de carpeta; recientes, calculadora inline y panel Ajustes.
- Palette **Acciones** sobre la fila seleccionada: abrir, revelar en Explorador, copiar ruta/nombre, abrir terminal, mover a papelera con confirmación y recetas de usuario desde `commands.txt`.
- Apps de Windows: accesos `.lnk` de Start Menu/Escritorio y apps UWP (`shell:AppsFolder`).
- CLI `spotlite-cli` con `index`, `search`, `watch` y `exclusions list|set`.
- Instalador sin Rust para releases (`Instalar Spotlite.cmd` / `install-release.ps1`) y scripts de desarrollo (`install.ps1` / `uninstall.ps1`).
- **Actualizador integrado**: consulta `latest.json` del último release en GitHub, compara SemVer, descarga y verifica SHA-256, reemplaza los binarios y muestra una ventana con el changelog/novedades al actualizar.
- CI (`fmt`, `clippy -D warnings`, tests) y workflow de release automática por tag `v*` con ZIP, binarios sueltos, `latest.json`, checksums SHA-256 y changelog.

### Seguridad

- Recetas con placeholders `{path}`, `{parent}`, `{name}`, `{stem}`, `{ext}` expandidos en una sola pasada, entrecomillados y validados; se rechazan valores con comillas, `%` o caracteres de control.
- Límites de recetas: 64 recetas, 80 caracteres de nombre, 1024 de comando y 256 KiB de archivo; líneas inválidas reportadas en el log.
- Ejecución de recetas con `cmd /D /V:OFF /S /C`; fallback de terminal con `current_dir` sin interpolar la ruta.
- Backups únicos de `exclusions.json` corrupto antes de volver a defaults; límites de extras (512 entradas / 256 caracteres).
- Límites estrictos de preview de imágenes: 32 MiB de archivo, 12000 px por lado, 50 MP y 64 MiB de allocación.

### Cambiado

- Log a archivo `%LOCALAPPDATA%\spotlite\spotlite.log` (rotación >1 MiB) además de stderr, con panic hook.
- Snapshot faltante o corrupto deja aviso visible en la UI y permite indexado inicial desde **Ajustes → Reindexar ahora** usando `%USERPROFILE%\Documents`.
- Estado de frecency podado a 2000 claves × 16 afinidades por clave.
- UI, mensajes y documentación en español neutro; `AGENTS.md`, `references/` y skills portables incluidas en el repo.
- Release con LTO, `strip = true` y `panic = "abort"`; `dist/` y logs fuera de Git.

### Rendimiento

- `Index::Slot` reducido de 64 a 56 bytes (`Box<str>`), preasignación en `from_entries` y `estimated_bytes()`; en lote sintético de 20 000 entradas la estimación bajó ~30 %.
- `write_atomic_parts` evita clonar `entries` al reindexar.
- Búsqueda release sobre 200 000 entradas: p50 4.94 ms, p95 14.69 ms.
- App con `C.bin` (1 704 023 entradas): arranque 2.62 s, WS 639.6 MB; selftest dev-opt y release OK.
- Release `spotlite.exe` 10.8 MiB / `spotlite-cli.exe` 0.71 MiB con actualizador incluido.

### Corregido

- Desalojo de todos los slots vivos con el mismo path tras colisiones de rename en `Index::upsert`.
- Aviso de exclusiones corruptas y de recetas inválidas en lugar de ignorarlas en silencio.
- Contradicciones de documentación sobre `hide()`/ventana aparcada y estado del mock HTML.

### Pruebas

- `cargo test --workspace`: **467 passed, 0 failed, 6 ignored** (1 perf de índice + 2 de red del actualizador + 3 de USN que requieren administrador); **53 tests Pester 3.4** en `scripts/tests/Scripts.Tests.ps1`.
- `cargo fmt --all -- --check` y `cargo clippy --workspace --all-targets -- -D warnings` limpios.
- Property test del índice (`PROPTEST_CASES=1500`) verde; selftest del overlay verde en dev-opt y release.

### Notas conocidas

- Windows 10+ x64; se recomienda una GPU con wgpu/DX12 funcional.
- El binario no está firmado con Authenticode: Windows SmartScreen puede mostrar una advertencia al ejecutarlo por primera vez.
- El watcher en vivo todavía no está conectado dentro de la app; los cambios en disco se reflejan reindexando o reiniciando. `spotlite-cli watch` sí lo aplica en consola.
- Un solo root por snapshot; sin iconos nativos por archivo; multi-monitor/DPI por monitor y hotkey configurable pendientes.
- USN/MFT: capa pura testeada; tests elevados no ejecutados y helper elevado pendiente.
