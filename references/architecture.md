# Arquitectura y mapa del código

## Crates

| Crate | Responsabilidad | Notas |
|---|---|---|
| `spotlite-core` | Dominio puro sin Win32: `query` (parser de tokens), `nlu::rewrite_query`, `score` (tiers 5..0, path tiers), `entry`, `delta` | Sin dependencias de ventana; `nucleo-matcher` |
| `spotlite-index` | Motor en memoria: arena de nombres, slots con free-list, `path_slots`, `upsert/remove_file_id/find_by_path/remove_by_path`, `children_of`, `search_with_total(_cancellable)`, `SearchCancel`, cache de path padre | Test clave `tests/proptest_model.rs`; `Hit` lleva `size`/`mtime` |
| `spotlite-store` | Snapshot binario v2 (`SPOTLITE`, varints, paths front-coded, checksum FNV-1a 64, escritura atómica) | v1 → `UnsupportedVersion`; fuzz de corrupción |
| `spotlite-walk` | Walker NTFS paralelo sin admin, exclusiones de sistema + reglas de config, FileId, unicode, rutas >260 con `\\?\` | No sigue reparse points |
| `spotlite-watch` | `ReadDirectoryChangesW` con I/O solapado → `WatchMessage::{Event, Overflow}` | `Drop` limpio; probado en CLI, aún no conectado como hilo de la app |
| `spotlite-apps` | Accesos `.lnk` (Start Menu usuario/todos, Escritorios, target COM) y apps UWP (`shell:AppsFolder`) | |
| `spotlite-frecency` | Ranking aprendido con reloj inyectado: `boost`, `affinity_bonus`, `composite`, `recent_keys` | Persistencia binaria best-effort |
| `spotlite-usn` | Capa NTFS privilegiada: `enumerate_mft`, `read_journal`, parseo puro V2/V3, `resolve_paths` | `AccessDenied` limpio sin admin; tests elevados `#[ignore]` |
| `spotlite-config` | `Category` (`build`/`deps`/`temp`/`bins`), `ExclusionSettings` + `exclusions.json` atómico, `ExclusionRules` | `exclusions.json` editable a mano |
| `spotlite-app` | Bin `spotlite`: overlay eframe/egui 0.38 (wgpu), hotkey, tray, search worker, modos Buscar/Carpetas, preview, acciones, recetas, ajustes, `--selftest` | Módulos: `app`, `args`, `state`, `filters`, `highlight`, `platform`, `preview`, `ranking`, `view`, `actions` |
| `spotlite-calc` | Evaluador aritmético seguro (`+ - * / ^`, paréntesis, unario) | Sin deps |
| `spotlite-preview` | Extracto acotado de texto (`preview_file`), tope bytes/líneas, NUL→Binary, UTF-8 lossy | Sin deps |
| `spotlite-cli` | Bin `spotlite-cli`: `index`/`search`/`watch`/`exclusions` | Ejemplos en `crates/spotlite-cli/examples/` |

## Flujo de búsqueda y datos

- Snapshot cargado en `Index` en memoria; la app lanza un **worker único** (`spotlite-search`) con `Condvar`, debounce de 90 ms y coalescing: una query nueva reemplaza la pendiente y cancela la activa vía `SearchCancel` (chequeo cada 256 slots, top-K por chunks de 4096).
- Resultados paginados: página inicial 100; siguiente = doble (mínimo `shown + 50`) hasta el total real; la UI virtualiza con `ScrollArea::show_rows` y descarta páginas viejas por generación.
- Ranking: tiers de nombre/path (5..0) → score fuzzy → frecency (≤2^38, no cruza tiers) → afinidad query→resultado (≤2^44, manda sobre el tier). El path del padre se cachea por directorio dentro de cada job.
- Metadata (`kind:`, `size:`, `fecha:`) se evalúa sobre `Hit`/`Entry` ya en memoria; sin syscalls extra. `fecha` acepta `YYYY`, `YYYY-MM`, `YYYY-MM-DD` y operadores; fechas NL en UTC.

## Query y NL determinista

- Sintaxis en `spotlite-core::query`: texto libre fuzzy (nombre y carpetas del path relativo a la raíz), `'subcadena`, `^prefijo`, `!excluir`, `ext:rs;toml`, `dir:`, `kind:`, `size:>1mb` (operadores y rango `1mb..5mb`), `fecha:2025-05`.
- `kind:` alias: `pdf`, `imagen`/`image`, `texto`, `documento`/`doc`, `video`, `audio`, `carpeta`, `app`, `otros`.
- `spotlite_core::nlu::rewrite_query(raw, today_yyyymmdd)` reescribe frases naturales (`pdf`, `facturas`, `de este año`, `del año pasado`, `este mes`, `ayer`, `últimos N días`, `grandes`, verbo inicial y palabras vacías) a la sintaxis anterior. Solo descarta palabras si hubo reescritura; `carta de poder` queda literal. La app muestra `Interpretado como: …` en el footer cuando cambia la query.

## UI y acciones

- Overlay opaco 680×400 (ventana frameless always-on-top; wgpu porque glow daba ventana blanca en la GPU del equipo objetivo). Hotkey `Alt+Space`, fallback `Ctrl+Shift+Space`; se aparca fuera de pantalla en vez de `hide()`.
- Modos `Buscar` ⇄ `Carpetas` (pills/Tab). En Carpetas: breadcrumb clickeable, ruta directa pegada, filtro local de hijos, `→` entra / `←` vuelve con historial (pila 64), `↑↓` seleccionan. En Buscar: resultados de carpeta navegables con Enter/clic (pasan a modo Carpetas conservando la query).
- Panel derecho de preview (240 px, toggle `Vista previa`): texto con `spotlite-preview`, miniaturas con `image`, PDF/App/binario clasificados sin leer, hijos de carpeta. Recientes al abrir con query vacía (`Frecency::recent_keys(8)`), tarjeta de calculadora (`spotlite-calc`).
- Footer: `Filtros`, `Vista previa`, `Ajustes`, `Acciones`, contador de resultados y atajo. Constantes de ancho en `app.rs` (`FOOTER_*_W`); si agregas un botón, ajusta los rects y verifica que no se solapen en el PNG del selftest.
- `Acciones` abre una palette filtrable sobre la fila seleccionada: abrir/abrir carpeta, revelar en Explorador, copiar ruta/nombre, abrir terminal aquí (`wt.exe`, fallback `cmd`), mover a papelera (`SHFileOperationW` con `FOF_ALLOWUNDO`) y recetas de `commands.txt`. La confirmación es una tarjeta con `Enter`/`Esc` o clic; las recetas muestran el comando expandido (`cmd /C`).
- `commands.txt` (junto a `exclusions.json`; formado `Nombre | comando`, `#` comentarios): placeholders `{path}`, `{parent}`, `{name}`, `{stem}`, `{ext}`; se carga al iniciar.
- El índice vivo dentro de la app no está conectado: tras mover a papelera u otros cambios en disco hay que reindexar (status lo recuerda) o reiniciar. La papelera no borra del snapshot en caliente.

## Plataforma y rutas

- `platform.rs` concentra Win32: abrir, revelar en Explorador, portapapeles, posición inicial, papelera, terminal (fallback `cmd /K` con `current_dir`, sin interpolar la ruta), `spawn_command` (`cmd /D /V:OFF /S /C`), instancia única por mutex con nombre; stubs `#[cfg(not(windows))]` para el resto.
- `log.rs` escribe stderr + `%LOCALAPPDATA%\spotlite\spotlite.log` (rota a `.log.old` >1 MiB) y instala el panic hook; la app usa `crate::app_log!` en lugar de `eprintln!`.
- Preview de imágenes: límites estrictos antes de decodificar (archivo 32 MiB, 12000 px/lado, 50 MP, alloc 64 MiB); el texto sigue acotado por `PREVIEW_MAX_BYTES`.
- `exclusions.json` corrupto se respalda (`*.corrupt.<nanos>.bak`) y se avisa en log/status; `commands.txt` reporta líneas inválidas y aplica límites; frecency se poda (2000 claves × 16 afinidades) al registrar aperturas.
- Persistencia: `%LOCALAPPDATA%\spotlite\index\default.bin`, `frecency.bin`, `exclusions.json`, `commands.txt`, `spotlite.log`; `--snapshot/--frecency/--exclusions` overridean. `install.ps1` copia binarios a `%LOCALAPPDATA%\spotlite\bin` y registra tarea `Spotlite`.
- UI en español neutro, sin i18n. Multi-root/multi-volumen aún pendiente: `index` usa un solo root (el snapshot guarda `meta.roots`).
