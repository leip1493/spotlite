# Spotlite — Spotlight para Windows en Rust

> Estado: **VS1–VS23 cerrados y corregidos — 494 tests verdes en workspace (+6 ignorados: 1 perf + 2 red del actualizador + 3 USN elevados) y 96 tests Pester en scripts; `cargo fmt` y `clippy -D warnings` limpios; auditoría adversarial pre-v0.1.0 corregida; release y selftest release verificados; workflow de release, instalador sin Rust y actualizador con ventana de novedades listos; `dist/` local actualizado**. Pendientes honestos en §10. Workspace: `spotlikes-windows/spotlite/`.
> Fecha: 2026-12-16 · Máquina objetivo: i5-9400F, 6 hilos, Windows 10 19045, 4 volúmenes NTFS (C 479 GB, D 2 TB, E 120 GB, F 1 TB).

## 1. Objetivo y métricas de éxito

Clon nativo de Spotlight: un hotkey global abre un overlay, se escribe y se abre/ejecuta en milisegundos.

| Métrica | Meta |
|---|---|
| Hotkey → ventana visible | < 100 ms |
| Tecla → resultados (p95, índice de 1 M entradas) | < 16 ms (1 frame) |
| RAM residente (1 M entradas) | 60–150 MB |
| CPU en reposo | ~0% (event-driven, sin polling) |
| Indexado inicial C: (sin admin, walker) | < 60 s |
| Indexado inicial C: (USN/MFT, elevado) | < 10 s |
| Actualización tras crear/renombrar/borrar | < 1 s |
| Arranque en caliente | < 300 ms (snapshot mapeado + catch-up de journal) |

No-goals: búsqueda de contenido (full-text), OCR, semántica. Solo nombres + apps + acciones.

## 2. Hallazgos de investigación (16-dic-2026)

- **`usn-journal-rs` 0.5.0** (docs.rs/crate/usn-journal-rs): API segura sobre `DeviceIoControl` para `FSCTL_ENUM_USN_DATA` (iterar MFT) y `FSCTL_READ_USN_JOURNAL` (deltas), con resolución de paths por FileId. Requiere **administrador**; NTFS y ReFS. Alternativas: `ntfs-reader` 0.6, `rgy-discovery-windows` (MFT+USN de zen-rs). Crate joven (~20k descargas) → validar en spike antes de comprometerse.
- Proyectos de referencia con la misma arquitectura (MFT + USN + índice en RAM + UI): `find-my-files` (Rust+WinUI, índice de nombres en RAM, milisegundos con 1 M de archivos), `WinSearch` (ws-index/ws-cli/ws-ui egui, tail de USN cada ~700 ms, cache en disco con catch-up), `TExplorer` (`texplorer-mft`, servicio read-only + named pipe), `FastSeek` (Rust core + Tauri). Confirman el diseño y que **el servicio elevado separado por named pipe** es el patrón para no correr la UI como admin.
- **`nucleo-matcher` 0.3.1**: matcher fuzzy estilo fzf (Smith-Waterman, mismo scoring que fzf), del orden de 1–3 ms sobre ~1 M de candidatos en un core; recomendado como matcher de la capa 2 tras un pre-filtro barato.
- **UI**: `eframe`/`egui` 0.38 con renderer **glow** (wgpu **no** hace transparencia en Windows) + Win32 para la ventana (frameless, always-on-top, `WS_EX_TOOLWINDOW`, sin taskbar/Alt-Tab). `global-hotkey` 0.11 (`RegisterHotKey` en el hilo del event loop) y `tray-icon` 0.28. Referencias: `wintheon` (launcher egui de ejemplo), `nudge` y `starview` (overlay egui en Windows).
  - Pitfall conocido: **ocultar** la ventana egui en Windows puede matar el loop de eventos → dejarla "visible" aparcada fuera de pantalla y despertar con `request_repaint()`.
  - Pitfall: `#![windows_subsystem = "windows"]` en release para no mostrar consola.
- **Ranking estilo Lume / PowerToys Run**: (1) elección aprendida por query gana siempre; (2) lo ya lanzado desempata; (3) si no, score de match × frecency. Atajos: Enter abrir, Ctrl+Enter admin, Ctrl+Shift+Enter carpeta contenedora, Ctrl+C copiar path, Tab acciones, Alt+1..9, Esc limpiar/ocultar.
- **Apps**: accesos directos `.lnk` de Start Menu (usuario + común) y Desktop, más apps UWP/Store vía `shell:AppsFolder`. Parseo con `mslnk`/`lnk` o `IShellLinkW`.
- **Estado de esta PC**: el shell actual **no es administrador**; los journals USN existen en C: y D: (`fsutil usn queryjournal` responde). C, D, E y F son NTFS. No hay Everything ni PowerToys instalados → no se depende de nada externo.
- **Rust**: `rustc/cargo 1.100.1`, target `x86_64-pc-windows-msvc`, Tauri CLI 1.4 presente (no se usa: WebView2 = más peso y arranque lento). Linker MSVC disponible.

## 3. Arquitectura

Cargo workspace con separación estricta *core puro* (testeable en cualquier OS) / *adaptadores Windows*:

```
spotlite/
├─ Cargo.toml                 # workspace
├─ crates/
│  ├─ spotlite-core/          # dominio SIN Win32: Query (parser), score/ranking, Entry, Delta, Frecency, traits (Clock, IndexSource)
│  ├─ spotlite-index/         # motor: arena compacta, hash FileId→idx, pre-filtro + nucleo, top-K, deltas
│  ├─ spotlite-store/         # snapshot binario en disco: round-trip, checksum, escritura atómica, versión
│  ├─ spotlite-walk/          # walker NTFS sin privilegios: exclusión de sistema, FileId, unicode, rutas >260
│  ├─ spotlite-watch/         # ReadDirectoryChangesW: cambios en vivo, overflow → re-scan acotado
│  ├─ spotlite-win/           # (F6+) USN/MFT elevado, named pipe, ShellExecute, iconos, hotkey, DPI
│  ├─ spotlite-app/           # (VS4) bin `spotlite`: overlay egui + tray + hotkey
│  └─ spotlite-cli/           # bin `spotlite-cli`: index/search/watch/bench (fachada e2e de cada slice)
└─ docs/                      # ARCHITECTURE.md, research.md, BENCHMARKS.md
```

### Modelo de datos (la clave de la velocidad)

- **Arena plana**: `names: String` contiguo + `Vec<EntryMeta { name_off: u32, name_len: u16, parent: u32, size: u64, mtime: u32, flags: u8 }>` + `String` de paths solo materializado para mostrar. Cero `String` por entrada en el hot path → cache-friendly, ~40–60 bytes/entrada.
- `FxHashMap<u64 /*FileId*/, u32 /*slot*/>` para aplicar deltas (rename/update/delete de USN por FileId) en O(1); tombstones y compactación.
- **Búsqueda en 2 capas**: (1) pre-filtro case-insensitive sin allocar sobre el `name` (subsequence ASCII + `memchr` para substring; bitset/char-mask por entrada si hace falta) → (2) `nucleo-matcher` solo sobre los que pasan, en paralelo con `rayon` por chunks, top-K con heap parcial (k≈200), luego re-rank con señales (prefijo > substring > fuzzy, extensión, profundidad, frecency, afinidad query→resultado).
- **Query language** (parser propio, tabla de casos + proptest): texto libre fuzzy; `'sub` substring exacto; `^pre` prefijo; `ext:rs;toml`; `size:>10mb`; `dir:`; `path:`; `!excluir`; `>` comandos.
- **Cancelación**: cada tecla incrementa una generación; el worker de búsqueda descarta resultados de generaciones viejas (canal → UI).

### Fuentes de indexado (dos niveles, fallback automático)

1. **Nivel 1 — sin privilegios (default, ya funciona aquí)**: walker paralelo por volumen/raíz (threads por directorio de primer nivel, sin seguir junctions/symlinks, exclusiones: `$Recycle.Bin`, `System Volume Information`, `Windows\WinSxS`, `pagefile.sys`, `hiberfil.sys`, etc. configurables). Obtiene FileId + atributos con `FindFirstFileExW`/`GetFileInformationByHandleEx`. Cambios en vivo con `ReadDirectoryChangesW` recursivo (buffer 64 KB, un hilo por volumen, overflow → re-scan del subárbol afectado; se evalúa `notify` 9 como wrapper).
2. **Nivel 2 — USN/MFT (elevado, F6)**: helper aparte `spotlite-svc` (servicio o tarea programada) que enumera con `FSCTL_ENUM_USN_DATA` y sigue `FSCTL_READ_USN_JOURNAL`, y entrega por **named pipe** al proceso UI sin privilegios. Si el pipe no está, no hay elevación o el volumen no es NTFS → nivel 1. La UI nunca corre como admin.

### Persistencia

- Snapshot binario propio (`magic + versión + header + arena + checksum xxhash`) en `%LOCALAPPDATA%\spotlite\index\<volumen>.bin`, escritura atómica (tmp + rename), generaciones para compactar.
- Se guarda `journal_id` + último USN; al arrancar se hace catch-up del journal (solo lo nuevo) y si el diario fue truncado o el snapshot es inválido → rebuild en background de ese volumen.
- Config y frecency en `%LOCALAPPDATA%\spotlite\{config.json,frecency.db}`.

### UI overlay

- `eframe`/`egui` + glow, ventana frameless always-on-top, sin taskbar/Alt-Tab, esquinas redondeadas/sombra, ~680×420 centrada al 20% superior del **monitor del cursor**, DPI per-monitor v2.
- Se pre-crea aparcada fuera de pantalla; hotkey → mover al monitor activo + `request_repaint()` + foco; Esc limpia y oculta; robar foco correctamente (click fuera oculta).
- Hotkey por defecto `Alt+Space` (configurable; fallback `Ctrl+Shift+Space` si está tomado). Tray con icono, abrir, reconstruir índice, salir. Single-instance por named mutex.
- Resultados: icono (caché LRU, `SHGetFileInfoW`/`IShellItemImageFactory` async), nombre resaltado, path padre, badge (app/archivo/carpeta). Teclado completo (ver §2), acciones en `Tab`.

Acciones v1: abrir (ShellExecute default), abrir como admin, abrir carpeta contenedora, copiar path, abrir URL si el query es URL, calculadora inline; `>` comandos mínimos (lock, sleep, settings, rebuild).

## 4. Estrategia de pruebas (TDD estricto)

Regla: **ningún código de producción sin un test que haya fallado primero**, ciclo RED→GREEN→REFACTOR por *vertical slice* (un test → código mínimo → refactor), nunca "todos los tests y después todo el código". Se usa la skill `test-driven-development`.

| Capa | Cómo se testea |
|---|---|
| core (puro) | unit tests por comportamiento: parser de query (tabla de casos + proptest), matcher/scoring con orden esperado, ranker, frecency con `Clock` inyectado (determinista), aplicación de deltas (add/rename/delete/overflow), reglas de exclusión, armado de paths |
| index (motor) | **property test clave**: aplicar secuencia aleatoria de deltas al índice == modelo de referencia `BTreeMap` (insert/rename/delete/overflow/catch-up); snapshot round-trip, snapshot corrupto/truncado → error tipado, compatibilidad de versión; bench `criterion` + test con umbral (p95 < 16 ms sobre corpus sintético de 500k entradas; falla si regresiona > 20%) |
| win (adaptadores) | integration tests sobre directorios temporales reales: walker indexa fixture y coincide con `walkdir` de referencia; watcher aplica cambios con polling hasta timeout; junctions/symlinks no se siguen; nombres Unicode/emoji/ruta >260 con `\\?\`; permisos denegados no abortan. MFT/USN: tests `#[ignore]` + feature `privileged`, script `scripts/test-elevated.ps1` (pide UAC al usuario) |
| app/CLI | golden tests de `spotlite-cli search` contra fixtures; e2e `index` + `search`; smoke manual del overlay con checklist (hotkey, foco, multi-monitor, DPI, Esc, acciones) |
| cobertura | `cargo llvm-cov` si se instala (opcional, informativo) |

Todo corre con `cargo test --workspace` (sin admin). `cargo fmt --check` + `cargo clippy -- -D warnings` en verde en cada fase. Cada commit solo con aprobación explícita del usuario (regla del perfil).

## 5. Ejecución por vertical slices (TDD) y orquestación

Cada slice es un corte vertical: de la API pública/core hasta un entregable que se puede correr (`cargo test` + comando CLI). Dentro de cada slice, ciclos RED→GREEN→REFACTOR pequeños: se escribe el test, se ve fallar, se implementa lo mínimo, se ve pasar, recién ahí se refactoriza. Nada de "todos los tests primero".

| # | Slice (end-to-end) | Entregable verificable | Quién | Estado |
|---|---|---|---|---|
| VS0 | Workspace + crates esqueleto + `.gitignore` | `cargo test --workspace` verde | orquestador | ✅ |
| VS1 | `spotlite-core`: `parse` de query + `score`/tiers de ranking + `spotlite-cli search --demo` | tests unitarios de parser/ranking + e2e del binario | orquestador | ✅ |
| VS2a | `spotlite-index`: arena, deltas (add/rm/rename), búsqueda con pre-filtro + top-K | property test vs modelo `BTreeMap` + tests de orden/límite | subagente A | ✅ (18 tests; perf 200k p50 4ms / p95 32ms) |
| VS2b | `spotlite-walk`: walker NTFS sin admin (exclusiones, FileId, unicode, >260, junctions) | integration tests sobre fixtures reales | subagente B | ✅ (13 tests, FileId real vía `FileIdBothDirectoryInfo`) |
| VS2c | `spotlite-store`: snapshot binario (magic/versión/checksum, atómico, corrupción) | round-trip + fuzz de bytes + atomicidad | subagente C | ✅ (17 tests, FNV-1a 64) |
| VS2 | Integración `spotlite-cli index <dir>` + `search` sobre snapshot | e2e: indexar fixture, buscar, recargar snapshot | orquestador | ✅ (7 tests CLI; default `%LOCALAPPDATA%\spotlite\index\default.bin`) |
| VS2d-walk | Walker paralelo (work-stealing con `thread::scope`) + buffer por hilo | 279k entradas en 1.4 s (antes 31.8 s, 7.2x); orden determinista intacto | subagente (wave 3) | ✅ (15 tests) |
| VS2d-store | Snapshot v2 compacto (paths front-coded + varints, `FORMAT_VERSION` 2; v1 → `UnsupportedVersion`) | 48.9 MB → 9.9 MB (35.5 B/entrada, -80%) | subagente (wave 3) | ✅ (26 tests) |
| VS2d-fix | Regresión O(n²) en `Index::upsert` (fallback de path con scan lineal): mapa hash path→slot O(1) con `contested_paths` y flag `dup_paths` | `from_entries` 15k: 1.33 s → <0.3 s; carga de snapshot 279k: 137 s → 0.39 s | orquestador | ✅ (test de regresión + proptest 1500 casos) |
| VS3a | `spotlite-watch`: ReadDirectoryChangesW (overlapped) + overflow | integration test con cambios reales en temp dir | subagente D | ✅ (18 tests) |
| VS3 | `spotlite-cli watch <root> [--snapshot] [--seconds]` con deltas en vivo + persistencia | e2e: crear/renombrar/borrar, luego `search` ve los cambios | orquestador | ✅ (8 unit + 1 e2e; `Index::find_by_path`/`remove_by_path` + unicidad por path) |
| VS4 | `spotlite-app`: overlay egui + hotkey + tray + búsqueda async cancelable | 40 tests de estado/args/highlight + `--selftest` real | subagente E | ✅ (selftest ok: Alt+Space registrado, 30 resultados; smoke visual humano pendiente) |
| VS5 | Apps `.lnk` Start Menu/Escritorio + UWP (`shell:AppsFolder`) → `spotlite-apps`; CLI `index --with-apps` | 13 tests crate + e2e CLI; 240 accesos + 287 UWP reales = 527 apps | subagente + orquestador | ✅ |
| VS6 | Frecency + afinidad query→resultado → `spotlite-frecency` (reloj inyectado) + integración en app (`ranking::rerank`, `--frecency`, persistencia) | 26 tests crate + 9 tests app nuevos | subagente (waves 3-4) | ✅ (app: 49 tests) |
| VS7 | `spotlite-usn`: MFT (`FSCTL_ENUM_USN_DATA`) + journal (`FSCTL_READ_USN_JOURNAL`), parseo puro V2/V3 + `resolve_paths`, `AccessDenied` sin admin | 39 tests verdes sin admin + 3 elevados `#[ignore]` + script UAC | subagente (wave 4) | ✅ crate; ⏳ tests elevados sin correr + helper/pipe pendiente |
| VS8 | Release: `windows_subsystem` (release), scripts `install.ps1`/`uninstall.ps1`, `README.md`, selftest con captura interna del framebuffer, renderer wgpu + ventana opaca | binario release 12.4 MB; selftest release: `screenshot 680x400 avg=(31,35,44) dark_px=85.5%`, exit 0 | orquestador | ✅ (AGENTS.md bloqueado por aprobación de escritura) |
| VS9a | `spotlite-config`: categorías tildables (`build`, `deps`, `temp`, `bins`) con catálogos de dirs/sufijos, extras del usuario, `ExclusionRules` y `exclusions.json` atómico | 16 tests (JSON, toggle, extras, paths, corrupción) | orquestador | ✅ |
| VS9b | Walker con `exclusion_rules` + contador `WalkOutcome.excluded` | 4 tests nuevos (`exclusion_rules.rs`) | orquestador | ✅ |
| VS9c | CLI: `exclusions list|set`, `--exclusions <file>` en `index`/`watch`, eventos excluidos ignorados, salida `(A apps, E excluded)` | 5 tests e2e nuevos (`exclusions_e2e.rs`) | orquestador | ✅ |
| VS9d | Panel de filtros en la app (checkboxes + Reindexar ahora en caliente) | 16 tests nuevos en app (`filters` 10 + `args` 6) + selftest: 65 tests app, selftest ok | subagente (wave 5) | ✅ |
| VS10a | `spotlite-core`: scoring con path del padre (`score_in`, `path_tier`, tiers 5..1 + fuzzy 0); `score()` delega en `score_in(.., None)` | 7 tests nuevos (`score_path.rs`), 31 en core | orquestador | ✅ |
| VS10b | `spotlite-index`: `set_roots`/`with_roots`, tiers de carpeta relativa a la raíz, scratch por hilo con reset por slot; bug de `rel_ready` pegado entre slots cazado con test determinista | 9 tests (`search_path.rs`) + 1 unitario de scratch; 34 en index (+1 perf `#[ignore]`) | orquestador | ✅ |
| VS10c | Wiring: CLI `search`/`watch`, app (carga y reindexado), ejemplo `snapshot_stats`; e2e de path en CLI; micro-opt (bajar solo el padre, sin memmove) | 1 e2e nuevo (`index_search_e2e` 7); workspace **310 verdes**; bench real `ext:pdf itti` encuentra los PDF de `Pagos ITTI` | orquestador | ✅ |
| VS11 | DX / feedback rápido: `.cargo/config.toml` (`cargo ui`, `cargo cli`) + flujo `cargo watch` documentado en README | medido: rebuild debug app **5.1 s** tras tocar `app.rs`; selftest debug **4.1 s** (138k); tests app **8.2 s** (5.3 s tras tocar `filters.rs`); CLI search debug **1.4 s**; release ~**2m20s** | orquestador | ✅ |
| VS12 | Sin tope fijo de resultados en la app: `Index::search_with_total` (hits + total reales), paginación progresiva 100 → doble al llegar al final (scroll o ↓), lista virtualizada `ScrollArea::show_rows`, `AppState` con `Arc<Vec<Hit>>` + `total` y `apply_more_results` sin mover la selección; footer «N de M resultados» | 5 tests nuevos (index 35, app 69); workspace **315 verdes**; selftest debug con fixture de 150 archivos: `renderizó 10 frames con 100 resultado(s)` + screenshot ok exit 0 | orquestador | ✅ |
| VS13 | Crates puros para las features nuevas: `spotlite-calc` (evaluador aritmético seguro) y `spotlite-preview` (extracto de texto acotado) | calc 13 tests, preview 9 tests (ambos verdes, clippy limpio, sin deps) | subagentes | ✅ |
| VS14 | Performance de tecleo con índice completo: `SearchCancel` + `search_with_total_cancellable` (aborta cada 256 slots), top-K por chunks de 4096 slots, cache de path del padre por directorio, worker único + debounce 90 ms + coalescing en la app | 4 tests nuevos en index (39); workspace **341 verdes**; prueba real `C.bin` (1.70M entradas) en debug: carga 17.0 s, búsqueda solo-índice `pago itti` 2.5 s / `pagos luis` 2.1 s (antes 9 búsquedas apiladas por tecleo; ahora 1 tras pausa de 90 ms y las viejas se abortan) | orquestador | ✅ |
| VS15 | Perfil `dev-opt` (release sin LTO, opt-level 2, codegen-units 16, incremental) + aliases `cargo ui-opt` / `cargo cli-opt` para pruebas reales ágiles sin release | con `C.bin` (1.67M): carga índice **1.23 s**, búsqueda `pago itti` **116 ms** / `pagos luis` **111 ms**; app arranca en **3.63 s**, WS 661 MB; primera compilación 4m24s | orquestador | ✅ |
| VS16 | Integración en egui del mock aprobado: modos Buscar ⇄ Carpetas (pills + Tab, breadcrumb, ruta directa, filtro local), vista previa real (texto con `spotlite-preview`, miniaturas con `image`, PDF/app/binario, hijos de carpeta) con toggle, filas con metadata real (`padre · tipo · tamaño · fecha`), filtros `kind:`/`size:`/`fecha:` en core+index, recientes con frecency, calculadora con `spotlite-calc`, panel Ajustes mínimo (toggle de vista previa, raíces, atajo) | core 37, index 41, app 79; workspace **362 verdes**; `cargo test`/clippy limpios; selftest dev-opt (fixture 100) `100 resultado(s)`, screenshot `680x400 dark_px=89.3%` exit 0; app real `C.bin` PID 23220 lista en **3.27 s**, WS **638.4 MB** | orquestador | ✅ |
| VS17 | Navegación de carpetas con flechas: → entra al folder seleccionado (o ruta directa), ← vuelve al anterior con historial (path+filtro+selección, pila 64), ↑↓ seleccionan; con filtro escrito ←/→ quedan para el caret. Optimización de `children_of`: comparación de padre sin alocar strings | `children_of` sobre 1.7M en dev-opt: **68–73 ms** (antes 600–890 ms, ~9×); rebuild incremental dev-opt **12.7 s**; app `C.bin` PID 41724 en **3.52 s**, WS **648.1 MB**; búsqueda dev-opt `pago itti` 164.6 ms / `pagos luis` 115.9 ms / `kind:pdf size:>1mb` 34.4 ms (75 hits); workspace **362 verdes** | orquestador | ✅ |
| VS18 | Resultados carpeta en modo Buscar navegables: Enter/clic (y → en Recientes) pasan a modo Carpetas dentro de esa carpeta conservando la query (Tab vuelve a Buscar); Tab con carpeta seleccionada entra a ella. Aclaraciones del filtro local de Carpetas: placeholder, mensajes «Sin resultados en esta carpeta» + sugerencia de Tab, footer «Filtro local (solo hijos de esta carpeta) · N de M» y de ruta directa/no encontrada | workspace **362 verdes**, clippy/fmt limpios; rebuild incremental dev-opt **9.9 s**; app `C.bin` PID 34532 en **3.28 s**, WS **648.1 MB** | orquestador | ✅ |
| VS19 | MVP determinista: palette **Acciones** sobre la fila seleccionada (abrir/carpeta, revelar, copiar ruta/nombre, terminal aquí, papelera con confirmación), recetas de usuario `commands.txt` (`Nombre \| comando`, placeholders `{path}/{parent}/{name}/{stem}/{ext}`, confirmación mostrando comando expandido), y **NL determinista** en Buscar (`pdf`, `fotos`, `de este año`, `del año pasado`, `este mes`, `ayer`, `últimos N días`, `grandes`, verbo inicial; footer `Interpretado como: …`) | core 42, app 83; workspace **371 verdes**; clippy/fmt limpios; selftest dev-opt fixture 100 exit 0; `commands.example.txt` en la raíz | orquestador | ✅ |
| VS20 | Hardening de producción y performance: recetas con placeholders auto-entrecomillados + rechazo de comillas/%/controles + límites (64/80/1024/256 KiB) y reporte de líneas inválidas; `cmd /D /V:OFF /S /C`; terminal fallback con `current_dir`; instancia única por mutex; log a archivo + panic hook + aviso visible de snapshot faltante; indexado inicial desde Ajustes con raíz por defecto; `exclusions.json` corrupto con backup; `Frecency::prune` (2000×16); preview límites (32 MiB/12000 px/50 MP/64 MiB alloc); `spotlite_store::write_atomic_parts` sin clonar entradas; `Index` con `Slot` 64→56 B (`Box<str>`) y preasignación; release `panic="abort"`; CI (`fmt`+`clippy -D warnings`+`test`), `LICENSE`, `.gitignore` con `dist/`; docs/UI neutros | core 42, index 45, store 31, config 23, frecency 33, app 91, cli 25; workspace **401 verdes**, 0 failed, 4 ignored; fmt/clippy limpios; selftest dev-opt y release exit 0; app `C.bin` lista en **2.62 s**, WS **639.6 MB**; segunda instancia sale en **0.07 s**; perf 200k p50 **4.94 ms** / p95 **14.69 ms**; release `spotlite.exe` **10.6 MiB** (antes 12.4 MB) / cli 0.71 MB; `dist/` actualizado | orquestador + 4 subagentes | ✅ |

### Reglas de orquestación (subagentes)

- **Contrato congelado primero**: `spotlite-core` (parse/score/`Entry`/`Delta`) se implementa y queda verde antes de delegar. Los subagentes consumen ese contrato; si necesitan cambiarlo, lo reportan al orquestador (no lo editan).
- **Un subagente = un crate = archivos disjuntos**: cada uno trabaja solo dentro de `crates/<su-crate>/`; no tocan `Cargo.toml` raíz ni crates ajenos. Así no hay conflictos de escritura.
- **TDD obligatorio en cada subagente**: test primero, verlo fallar, implementación mínima, verde, refactor; `cargo fmt` + `cargo clippy -- -D warnings` limpios. Prohibido commitear (los commits requieren aprobación explícita del usuario).
- **Reporte de retorno**: lista de tests añadidos, salida real de `cargo test -p <crate>` / clippy, decisiones y riesgos.
- **Target dir compartido**: cargo serializa builds por lock; la caché de dependencias se comparte.
- **Integración**: el orquestador conecta los crates en `spotlite-cli` y corre el e2e de cada VS antes de pasar al siguiente.

### Mediciones reales (release, i5-9400F)

| Medición | Inicial (VS2) | Actual |
|---|---|---|
| `index C:/Users/User/Documents` | 269 158 entradas / 31.8 s / 48.9 MB | **279 420 entradas / 1.40 s / 9.9 MB** (35.5 B/entrada) |
| `search "spot"` (arranque + carga snapshot + búsqueda) | 0.337 s (snapshot 49 MB) | **0.394 s** (snapshot 9.9 MB); intermediamente 137 s por la regresión O(n²) ya corregida |
| `index spotlikes-windows --with-apps` | — | 15 753 entradas (527 apps: 240 accesos + 287 UWP) en 806 ms → `default.bin` |
| Perf `spotlite-index` 200k (solo búsqueda, release) | — | p50 4.1 ms / p95 31.9 ms (la cola es la query vacía) |
| `index C:/Users/User/Documents` **con exclusiones default (VS9)** | — | **137 896 entradas / 850 ms / 508 excluidos** (antes 291 003 / 11.2 s / 0 excluidos): -53% entradas, ~13× más rápido |
| Búsqueda sobre 138 327 entradas con match por path (VS10, release, 10 iters) | 3–5 ms (solo nombre) | **2.1–13.0 ms mediana**: `ext:pdf luis` 2.12 / `ext:pdf itti` 2.07 / `recibos de itti` 10.95 / `calc` 11.01 / `pagos luis` 12.23 / `spotify` 12.44 / `carta poder` 12.59 / `pagos itti` 13.00 ms; carga 84.7 ms |
| Loop de desarrollo en debug (VS11) | — | rebuild app incremental **5.1 s**; `--selftest` completo **4.1 s** (snapshot 138k); `cargo test -p spotlite-app` **8.2 s** (5.3 s tras tocar `filters.rs`); CLI search debug **1.4 s**; release ~**2m20s** (LTO) |
| Resultados en la app (VS12) | 30 fijos | página inicial **100** (antes 30), carga progresiva al doble (100→200→400…) al hacer scroll o ↓; footer «100 de N resultados»; filas virtualizadas; selftest debug con 150 archivos: 100 iniciales renderizadas ok |

- Exclusiones default (VS9): dirs `dist`, `build`, `out`, `target`, `.next`, `__pycache__`, `node_modules`, `.venv`, `vendor`, `.gradle`, `tmp`, `temp`, `.cache`… + sufijos `.tmp .log .bak .old .part .crdownload .dll .pdb .lib .rlib .pyc .class .wasm`…; archivo `%LOCALAPPDATA%\spotlite\exclusions.json` editable + `spotlite-cli exclusions list|set`. El `watch` descarta eventos dentro de rutas excluidas (evaluado relativo al root: ojo con ancestros tipo `...\AppData\Local\Temp`).

- Fix de regresión: el fallback de unicidad por path en `Index::upsert` hacía un scan lineal por entrada (O(n²) al cargar snapshots: 137 s para 279k). Ahora hay un `HashMap<u64 /*FNV del path*/, u32>` (`path_slots`) con verificación, `contested_paths` para colisiones de hash y flag `dup_paths` cuando un rename colisiona; test de regresión `from_entries_is_linear_not_quadratic_on_large_inputs` (15k entradas < 300 ms) y property test de 1500 casos.

### Olas de paralelización

- **Wave 1** ✅: A=`spotlite-index`, B=`spotlite-walk`, C=`spotlite-store` (3 subagentes en paralelo, 62 tests nuevos, verificados por el orquestador con `cargo test --workspace` + fmt + clippy).
- **Wave 2** ✅: D=`spotlite-watch` (18 tests), E=`spotlite-app` (40 tests + selftest real ok). Verificados por el orquestador: workspace 137 tests verdes + selftest.
- **Wave 3** ✅ (4 subagentes en paralelo): walker paralelo (1.4 s), snapshot v2 (9.9 MB), `spotlite-apps` (13 tests), `spotlite-frecency` (26 tests). Orquestador: integración `index --with-apps` + fix O(n²) en index (path_slots).
- **Wave 4** ✅ (2 subagentes): frecency integrado en `spotlite-app` (49 tests, rerank + registro + `frecency.bin`) y `spotlite-usn` (39 tests + 3 elevados `#[ignore]`). Orquestador: scripts install/uninstall, README.md, `windows_subsystem`, diagnóstico de render (glow y wgpu daban ventana blanca en capturas del SO; captura interna de egui confirma UI correcta: `avg=(31,35,44) dark_px=85.5%`; se pasó a wgpu + ventana opaca), `AGENTS.md` bloqueado por aprobación de escritura.
- **Wave 5** ✅ (1 subagente): panel de filtros de exclusiones en `spotlite-app` (checkboxes build/deps/temp/bins + Reindexar ahora en caliente; 65 tests en app). Orquestador: `spotlite-config` (16 tests), walker rules (4), CLI `exclusions` + watcher (5 e2e), medición real -53% entradas / 13× más rápido, verificación workspace 292 verdes, `dist\` actualizado y `default.bin` reindexado con exclusiones (633 entradas: 527 apps + 106 archivos; `target`/`node_modules` fuera).
- **Wave 6** ✅ (orquestador, TDD): búsqueda por path (VS10): `pagos luis`, `ext:pdf itti`, `pagos itti` ahora traen los archivos de `Pagos ITTI`/`Pagos ACID` (antes solo matcheaban nombres); latencia 2–13 ms (antes 3–5 ms solo-nombre) sobre 138k entradas; workspace 310 verdes; `dist\` actualizado y app reiniciada (PID final verificado con Alt+Space y snapshot de 138 424 entradas).
- **Smoke manual pendiente por el usuario**: abrir el overlay con `cargo run --release -p spotlite-app` y probar Alt+Space/foco/teclado en escritorio real (el subagente no pudo capturar píxeles por GPU en su sesión).

## 6. Fases (roadmap — referencia inicial)

- **F0 — Spike (½ día, throwaway, sin TDD)**: validar `usn-journal-rs` (enumerar MFT de C: elevado), `nucleo-matcher`, transparencia+frameless de egui/glow, `global-hotkey`+`tray-icon`, `ReadDirectoryChangesW` en un árbol grande; medir walker real en C:/D:. Salida: `docs/research.md` con decisión y versiones fijadas en `Cargo.toml`.
- **F1 — Esqueleto + core TDD (1 día)**: workspace, `spotlite-core` con Entry/Query/Ranker/Frecency/Delta test-first, `spotlite-cli` mínimo (`--help`). Checklist TDD completo.
- **F2 — Motor de índice + persistencia (1–2 días)**: arena, hash FileId, búsqueda en 2 capas + top-K, snapshot + journal metadata, property tests, benchmarks y umbral de performance.
- **F3 — Indexado Windows sin admin (1–2 días)**: walker paralelo + exclusiones, watcher RDCW, `spotlite-cli index|search|watch`, cache a disco, medir index real y arranque en caliente (objetivo: usable por CLI).
- **F4 — Overlay UI + hotkey + tray (1–2 días)**: ventana Spotlight egui, búsqueda async cancelable, navegación/acciones, iconos, multi-monitor/DPI, tray, single-instance, autostart, checklist de smoke + dogfooding.
- **F5 — Apps y ranking aprendido (1 día)**: `.lnk` Start Menu/Desktop + `shell:AppsFolder`, frecency + afinidad query→resultado, calculadora, `>` comandos, config.
- **F6 — USN/MFT con helper elevado (1–2 días)**: `spotlite-svc` (tarea programada) + named pipe, catch-up de journal, rebuild seguro si se trunca, fallback automático; tests elevados + medir cold index C: (< 10 s) y RAM.
- **F7 — Pulido/release (½ día)**: `windows_subsystem`, LTO/codegen-units=1/strip, instalador o script de instalación de tarea programada, docs finales, `AGENTS.md`.

Total estimado: ~7–10 días efectivos. Entregable usable desde F3 (CLI) y F4 (overlay).

## 7. Riesgos y decisiones

- **Permisos**: MFT/USN exige admin; se resuelve con helper elevado opcional, nunca elevando la UI. El nivel 1 garantiza funcionalidad completa sin admin (algo más lento en el cold start).
- **`usn-journal-rs` joven**: si el spike muestra que no cubre deltas/resolución de paths, se implementa directo con `windows` crate (FSCTL) manteniendo la misma interfaz.
- **Escala**: 4 volúmenes NTFS (~3.7 TB). Default indexar C: y roots de usuario; D/E/F opt-in por tamaño/RAM (estimado ~50–60 MB por millón de entradas). Medir en F3.
- **Hotkey**: `Alt+Space` por defecto (Lume/PowerToys); si alguna app lo captura, `global-hotkey` avisa al registrar y se cae a `Ctrl+Shift+Space`.
- **egui vs nativo vs Tauri**: se elige egui por arranque/consumo y transparencia; Tauri descartado por WebView2.
- **Watcher**: RDCW por volumen puede perder eventos ante buffer overflow → re-scan acotado; además reconciliación periódica opcional cada N minutos (configurable, default off).

## 8. Preguntas abiertas para el usuario

1. ¿Arranco con F0+F1 ya, o querés ajustar alcance (volúmenes a indexar, hotkey, estética del overlay)?
2. ¿El helper elevado (F6) va como tarea programada al inicio de sesión o servicio Windows? (recomiendo tarea programada: instalación simple, sin instalador).

## 9. Estado final y pendientes (cierre VS20)

Verificado por el orquestador: `cargo test --workspace` → **401 passed, 0 failed, 4 ignored**; `cargo fmt --all -- --check` OK; `cargo clippy --workspace --all-targets -- -D warnings` OK; selftest dev-opt (fixture 150 archivos, `100 resultado(s)`, screenshot 680x400 `dark_px=89.3%`, exit 0); selftest release exit 0; app real `C.bin` (1 704 023 entradas) lista en **2.62 s**, WS **639.6 MB**; segunda instancia rechazada en 0.07 s; perf release 200k p50 4.94 ms / p95 14.69 ms. Binarios: `target/release/spotlite.exe` **11 118 592 B (10.6 MiB)**, `spotlite-cli.exe` **743 936 B (0.71 MB)**; copiados a `dist/`.

Pendientes honestos (no hechos / no verificados):

- **Commit / repo Git**: el árbol completo sigue sin commitear (solo `README.md` está en el commit inicial); requiere aprobación explícita del usuario para el commit y verificación en clon limpio.
- **Smoke visual real del overlay por el usuario**: probar `dist\spotlite.exe` + Alt+Space/foco/ocultar/mostrar/tray/papelera/recetas en escritorio real; el selftest no cubre hotkey real, tray ni hide/show.
- **Instalación**: `scripts/install.ps1`/`uninstall.ps1` tienen sintaxis validada pero no se ejecutaron; no hay tarea programada registrada.
- **Watcher dentro de la app**: `watch` vive en el CLI (`spotlite-cli watch`); la app carga el snapshot al arrancar y no aplica cambios en vivo todavía; tras papelera/borrado hace falta reindexar.
- **Multi-root por snapshot**, iconos nativos por archivo, `Ctrl+Enter` como administrador, multi-monitor/DPI por monitor y hotkey configurable siguen pendientes.
- **USN/MFT**: los 3 tests elevados no se corrieron (requieren UAC); falta helper elevado (tarea programada/servicio + named pipe) y `index --elevated`.
- **Rendimiento**: RAM ~640 MB con 1.7M entradas sigue lejos de la meta 60–150 MB/1M (se mejoró `Slot` 64→56 B y carga sin clonar entradas, y p95 de búsqueda quedó <16 ms en 200k, pero falta arena de paths/streaming de decode para bajar el pico).
- **Entrega**: sin firma Authenticode ni VersionInfo embebida; release con `panic="abort"` y LTO tarda ~5m44s la primera vez tras cambiar el perfil.

## 10. VS21 — Release, instalador y actualizador (cierre)

Implementado con TDD y verificado por el orquestador:

- **Release pipeline**: `.github/workflows/release.yml` (tags `v*`): valida que el tag coincida con la versión del workspace, corre `fmt`, `clippy -D warnings`, `tests`, build release, empaqueta `spotlite-windows-x64.zip` (binarios + instaladores + README/CHANGELOG/LICENSE/`commands.example.txt`), binarios sueltos, `latest.json` (versión/tag/notas/SHA-256 de assets), `SHA256SUMS.txt` y publica el GitHub Release con las notas extraídas de `CHANGELOG.md`.
- **Instalador sin Rust**: `scripts/install-release.ps1` + `Instalar Spotlite.cmd` / `Desinstalar Spotlite.cmd`; copia binarios a `%LOCALAPPDATA%\spotlite\bin`, indexa root + apps, registra tarea `Spotlite` opcional. Probado en sandbox (`LOCALAPPDATA` temporal): 285 entradas (284 apps + 1 archivo) indexadas en 1.43 s, búsqueda OK.
- **Instalador visual (VS22)**: `scripts/SpotliteSetup.exe` (lanzador WinExe compilado por `scripts/build-setup-exe.ps1` desde `scripts/SpotliteSetup.cs`, DPI-aware, versión desde `Cargo.toml` y scripts embebidos) inicia `scripts/installer-wizard.ps1` (WPF oscuro, 5 pasos, selector nativo de carpeta, chips removibles con selector Carpeta/Extensión, progreso real `[STAGE]`, cierre seguro y error completo); `Instalar Spotlite.cmd` sigue funcionando como alternativa y avisa si el wizard falla. Permite multi-root, perfil de exclusiones y extras separados (`extraDirs`/`extraSuffixes` explícitos; `extraExcludes` legado con `.git` clasificado como carpeta), rutas de instalación/datos configurables (pointer `data-dir.txt` con BOM tolerado), inicio automático y accesos directos (lista en `shortcuts.txt` con borrado seguro por destino). Núcleo `install-release.ps1` con `-ConfigFile`/flags, validación de `DataDir`/`InstallDir` y escrituras atómicas; reindexado de la app y CLI soportan varias raíces.
- **Actualizador**: crate puro `spotlite-update` (36 tests: allowlist/URLs, parseo `latest.json`, SemVer, `Sha256` incremental, límites de notas) + `crates/spotlite-app/src/updater.rs` (WinHTTP streaming, redirects manuales revalidados, helper `--apply-update` transaccional con rollback y re-hash, `whats_new.txt`/`update_error.txt`). UI en Ajustes + ventana modal de actualización con changelog + ventana de novedades una vez al arrancar; variables `=1` estrictas y `SPOTLITE_UPDATE_URL` solo debug.
- **Verificación**: `cargo test --workspace` **477 passed / 0 failed / 6 ignored** y **85 tests Pester**; `fmt` y `clippy --workspace --all-targets -- -D warnings` limpios; smokes de red (`#[ignore]`) ejecutados OK; selftest dev-opt y release OK con fixture chico aislado (PNG inspeccionados); `install-release.ps1`/`uninstall.ps1`/`SpotliteSetup.exe` probados en sandbox (exclusión real de `.git`, rutas con comas, desinstaladores embebidos, puntero conservado al fallar purga, accesos directos seguros, `DataDir` protegido, junctions bloqueadas, `[STAGE]` UTF-8, reinstalación conserva DataDir y limpia `.lnk` obsoletos, `-Version` propagada, resumen/pantalla final refrescados); `latest.json` UTF-8 sin BOM y `SHA256SUMS.txt` locales verificados.
- **Artefactos locales (VS23)**: `dist/spotlite-windows-x64.zip` (5.84 MiB, **14 archivos**), `dist/SpotliteSetup.exe` (408 064 B, 6 recursos + icono), `dist/spotlite.exe` (11 453 440 B), `dist/spotlite-cli.exe` (771 072 B), `dist/latest.json` (9 821 B, `notes_len=8647`), `dist/SHA256SUMS.txt`.
- **Pendientes**: publicar la release real (requiere commit/push + tag `v0.1.0`, aprobación explícita); firma Authenticode/VersionInfo; smoke manual del updater contra una release v0.2.0 real; watcher en vivo, multi-root, iconos, etc. de §9.

### Cierre de auditoría adversarial pre-v0.1.0 (VS21.1)

Tres revisores adversariales bloquearon la release; se corrigieron todos los hallazgos con TDD y subagentes paralelos:

- **Dominio (`spotlite-update`)**: allowlist estricta de hosts HTTPS + validación de URL/redirects (sin userinfo, puerto, backslash, IPs, dominios parecidos), `Sha256` incremental sin `Vec` en heap, límites/truncado UTF-8 seguro de `notes`, validación estricta de `tag` (`v` + SemVer exacto) y tests hostiles/streaming.
- **Scripts**: `uninstall.ps1` con `ErrorActionPreference=Stop`, validación canónica de `InstallDir`/`LOCALAPPDATA`, espera real de procesos, borrado solo de archivos propios (conserva ajenos y la carpeta si no queda vacía), fallo no silencioso si archivo/tarea bloqueados, `-TaskName`/`-SkipTask`; `install-release.ps1`/`install.ps1` con `-LiteralPath`, reintentos, copia de `uninstall.ps1`/`Desinstalar Spotlite.cmd`, tarea programada con `New-ScheduledTask*` (batería y sin límite de 72 h) y `Start-Process` sin `-WindowStyle Hidden`; `validate-tag.ps1` y `extract-changelog.ps1` UTF-8 sin BOM; suite Pester 3.4 `scripts/tests/Scripts.Tests.ps1` (55 tests).
- **CI/Release**: acciones pineadas a SHAs reales, `persist-credentials: false`, permisos `contents: read` globales y `contents: write` solo en `publish`, jobs `build`/`publish` separados sin checkout en publish, validación de tag, Pester/parser, smokes reales de CLI/ZIP+instalador/desinstalador/`latest.json` y checksums; `latest.json` UTF-8 sin BOM.
- **App**: `system_exe`/`cmd_exe_from` con rutas absolutas de Windows (anti PATH hijack, wt.exe por ruta explícita), WinHTTP con proxy automático, timeouts/deadline total, redirecciones manuales revalidadas, descarga en streaming con SHA-256 incremental y limpieza de staging, helper transaccional con `.bak`/rollback, re-hash anti-TOCTOU, `pending_update.json`, `whats_new.txt` consumido una vez, `update_error.txt` visible al arrancar, `SPOTLITE_UPDATE_URL` solo debug, flags `=1` estrictos, `--selftest` aislado de estado real, modal con backdrop/consumo de teclado/notas truncadas, cierre limpio sin `std::process::exit(0)`, toast sin polling cada 100 ms y reenvío de `--snapshot`/`--frecency`/`--exclusions`.
- **Pendiente manual del mantenedor**: firma Authenticode y firma asimétrica Ed25519/minisign del manifiesto con clave offline en GitHub Secrets. Documentado con honestidad: sin eso, la confianza raíz es GitHub + TLS (SHA-256 cubre integridad/TOCTOU, no compromiso de repo/CI).


## 11. VS23 — Iconos, progreso y desinstalación visual (cierre)

Implementado con TDD y subagentes paralelos (A: walker/CLI; B: CLI `--progress`; C: app/build.rs; D: scripts, asistentes, CI, docs y `dist/`):

- **Iconos y logo reales**: `crates/spotlite-app/build.rs` compila el recurso Win32 desde `assets/spotlite.ico` con `rc.exe` (fallo claro si faltan icono o `rc.exe`); `spotlite.exe` tiene icono asociado real y la app usa `assets/spotlite-32.png`/`spotlite-64.png` para bandeja y ventana con fallback; el instalador y desinstalador muestran `assets/spotlite.png` o un fallback geométrico limpio.
- **Progreso de indexado**: `spotlite_walk::WalkProgress` + `walk_with_progress` con emisión inicial, throttle ~120 ms y evento final garantizado; `spotlite-cli index --progress` emite `phase=scan|apps|write|done` con `flush()`; `install-release.ps1` los traduce a `[STAGE]` con throttle ~150 ms y conserva el último conteo; el asistente muestra `ProgressDetail` (carpetas · archivos), ruta actual truncada UTF-8 y porcentaje 35→76 % durante el escaneo (apps 78 %, guardar índice 84 %, índice listo 86 %, inicio automático 88 %, acceso directo 90 %, abrir 94 %, completado 100 %). La app muestra spinner/fase/contadores/tiempo/ruta truncada en Filtros, Ajustes y footer.
- **Lanzador y desinstalación**: `SpotliteSetup.exe` acepta `--uninstall` sin exigir binarios, embebe 6 recursos (`wizard.ps1`, `release.ps1`, `uninstall.ps1`, `uninstall.cmd`, `uninstaller-wizard.ps1`, `spotlite.png`) y usa icono real; si falta cualquiera de los 6 los extrae todos a una carpeta temporal limpia. `uninstaller-wizard.ps1` (WPF, XAML validado, `-SmokeSummaryProbe`, `-SelfCleanup`) detecta `InstallDir`/`DataDir` (pointer con BOM), procesos activos (`PID`), accesos directos, casilla de borrar datos desmarcada por defecto, progreso real por etapas, reintento/cierre y confirmación al cerrar con `taskkill /T /F`; `Desinstalar Spotlite.cmd` abre el wizard salvo `SPOTLITE_UNINSTALL_NO_GUI=1` o argumentos. `install-release.ps1` copia `uninstaller-wizard.ps1`/`spotlite.png` y ambos scripts cierran procesos con `taskkill /T /F` y mensaje accionable; `uninstall.ps1` acepta `-StageLogPath`, emite etapas UTF-8 sin BOM y elimina `uninstaller-wizard.ps1`/`spotlite.png`.
- **Release**: `.github/workflows/release.yml` valida assets/iconos y empaqueta 14 archivos (incluye `uninstaller-wizard.ps1` y `spotlite.png`); `dist/` se regenera al final.
- **Verificación**: `cargo test --workspace` **494 passed / 0 failed / 6 ignored**; Pester **96 passed / 0 failed**; `fmt` y `clippy -D warnings` limpios; probes deterministas del lanzador `--uninstall`, wizard de desinstalación, progreso del instalador, copia/UTF-8 y traducción de `[PROGRESS]` con CLI stub; smoke real de `install-release.ps1` con `--progress` y verificación de icono real (`ExtractAssociatedIcon`); `SpotliteSetup.exe` aislado instala y extrae 6 recursos; `latest.json`/`SHA256SUMS.txt` recalculados.
