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
| `spotlite-config` | `Category` (`build`/`deps`/`temp`/`bins`), `ExclusionSettings` + `exclusions.json` atómico, `ExclusionRules`, `data_dir_from` (tolera BOM UTF-8 en `data-dir.txt`) | `exclusions.json` editable a mano |
| `spotlite-app` | Bin `spotlite`: overlay eframe/egui 0.38 (wgpu), hotkey, tray, search worker, modos Buscar/Carpetas, preview, acciones, recetas, ajustes, actualizador, `--selftest` | Módulos: `app`, `args`, `state`, `filters`, `highlight`, `platform`, `preview`, `ranking`, `updater`, `view`, `actions` |
| `spotlite-update` | Dominio puro del actualizador: `parse_manifest`, SemVer, SHA-256, URL por defecto | Sin Win32 ni red |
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

- Overlay opaco 680×400 (ventana frameless always-on-top; wgpu porque glow daba ventana blanca en la GPU del equipo objetivo). Hotkey `Alt+Space`, fallback `Ctrl+Shift+Space`; se oculta con `ViewportCommand::Visible(false)` (sin quedar en la taskbar).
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
- Persistencia: `%LOCALAPPDATA%\spotlite\index\default.bin`, `frecency.bin`, `exclusions.json`, `commands.txt`, `spotlite.log`; `--snapshot/--frecency/--exclusions` overridean. Si existe `%LOCALAPPDATA%\spotlite\data-dir.txt` con una ruta absoluta (se ignora un BOM UTF-8 inicial), app/CLI/updater/desinstalador usan esa carpeta como directorio de datos. `install.ps1` copia binarios a `%LOCALAPPDATA%\spotlite\bin` y registra tarea `Spotlite`. El instalador de release (`scripts/install-release.ps1`, invocado por el asistente WPF `scripts/installer-wizard.ps1` o el lanzador WinExe DPI-aware `SpotliteSetup.exe` con scripts embebidos) soporta multi-root, exclusiones (`exclusions.extraDirs`/`extraSuffixes` explícitos; `extraExcludes` legado clasificado por elemento, con `.git` como carpeta), rutas configurables validadas, escrituras atómicas UTF-8 sin BOM y accesos directos. `uninstall.ps1` valida `DataDir`/`InstallDir` con la misma lista de carpetas protegidas, rechaza junctions/`ReparsePoint` en toda la ruta (también en `.lnk` y sus ancestros hasta la raíz permitida), solo borra `.lnk` permitidos cuyo `TargetPath` sea el `spotlite.exe` instalado, conserva `data-dir.txt` si la purga falla y deja `uninstall.ps1` al final para reintentos. `install-release.ps1 -StageLogPath` escribe `[STAGE]` en UTF-8 sin BOM para el progreso del wizard; al reinstalar sin `-DataDir` conserva un `data-dir.txt` personalizado válido y limpia `.lnk` propios ya desmarcados. `uninstall.ps1` solo acepta rutas absolutas reales en `data-dir.txt` (rechaza `C:datos` y `\datos`).

## Actualizador

- El empaquetado VS23 incluye 14 archivos en el ZIP (añade `uninstaller-wizard.ps1` y `spotlite.png`), `SpotliteSetup.exe` embebe 6 recursos y compila con `/win32icon:assets\spotlite.ico`; `crates/spotlite-app/build.rs` embute `assets/spotlite.ico` en `spotlite.exe` con `rc.exe` y `spotlite-cli index --progress` alimenta de progreso al instalador y a la app. `uninstaller-wizard.ps1` usa el mismo contrato `-StageLogPath` UTF-8 sin BOM de `uninstall.ps1` y programa limpieza diferida segura en `%TEMP%` solo cuando se ejecutó desde `InstallDir`.
- El workflow de release (tag `v*`) valida el tag contra la versión del workspace con `scripts/validate-tag.ps1`, corre gates (fmt, clippy, tests Rust/Pester, smoke CLI/ZIP/instalador/latest.json), empaqueta ZIP + binarios + `latest.json` (UTF-8 sin BOM, body sin cabecera ni CRLF inicial) + `SHA256SUMS.txt` y publica el GitHub Release en un job `publish` aislado con acciones pineadas por SHA.
- `spotlite-update` es dominio puro: allowlist estricta de hosts HTTPS (`github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`), `validate_update_url`, SemVer, `Sha256` incremental sin `Vec`, límites de `notes` (`MAX_NOTES_BYTES` 64 KiB; visual 400 líneas / 16 384 caracteres) y `truncate_notes_for_display`.
- `spotlite-app/src/updater.rs` consulta `latest.json` con WinHTTP (`platform::http_get_stream`, TLS del sistema, proxy automático, timeouts + deadline total, redirecciones manuales máx. 5 revalidadas contra la allowlist). En release usa siempre `DEFAULT_MANIFEST_URL`; `SPOTLITE_UPDATE_URL` solo aplica en debug. `SPOTLITE_NO_UPDATE_CHECK=1` y `SPOTLITE_SELFTEST_UPDATE=1` exigen exactamente `=1`.
- Descarga en streaming (`*.tmp` + SHA-256 incremental + `sync_all` + rename); si falla cualquier asset/checksum se borra el staging completo. Deja `pending_update.json` con versión, notas, hashes y `forward_args` filtrados (`--snapshot`, `--frecency`, `--exclusions`).
- Diálogo modal egui (backdrop `Order::Middle`, ventana `Order::Foreground`, bloqueo de teclado/foco de fondo) con changelog renderizado y notas truncadas con aviso. **Actualizar ahora** fija el estado “Descargando actualización…” en el footer, llama a `launch_apply_update` (sin escribir `whats_new.txt` aún) y cierra la app con `ViewportCommand::Close` para que corran los `Drop` (tray, hotkey, mutex, log).
- Helper `--apply-update <pid> <install_dir> <staged_exe> <staged_cli>`: valida rutas canónicas dentro de `updates/`, lee `pending_update.json`, re-verifica SHA-256 de ambos binarios, espera al padre (si vence, aborta sin tocar targets) y hace swap transaccional con `.bak`: si falla el CLI restaura el exe; si falla el relanzamiento restaura ambos; escribe `whats_new.txt` solo tras ambos swaps y `update_error.txt` ante cualquier fallo. Al arrancar, `whats_new.txt` se lee y borra una sola vez, `update_error.txt` se muestra como estado y `cleanup_stale_updates()` limpia `updates/`. `--selftest` queda aislado de todos esos archivos y de `updates/`.
- Firma: sin Authenticode ni Ed25519/minisign todavía; la confianza raíz es GitHub + TLS y el SHA-256 cubre integridad/TOCTOU, no un compromiso de repo/CI.
- UI en español neutro, sin i18n. Multi-root soportado: `spotlite-cli index <root>...` guarda todas las raíces en `meta.roots`, la app reindexa todas las existentes y el instalador permite agregar varias carpetas. Multi-volumen simultáneo con USN/MFT en vivo y montajes dinámicos pendiente.
