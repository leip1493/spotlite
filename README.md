# Spotlite — Spotlight para Windows en Rust

Overlay de búsqueda instantánea estilo Spotlight (macOS) escrito en Rust puro, sin WebView ni dependencias de terceros como Everything/PowerToys/Windows Search. Índice en memoria muy liviano, walker NTFS paralelo, snapshot binario compacto, ranking aprendido (frecency + afinidad query→resultado), apps de Windows (accesos `.lnk` + UWP) y capa privilegiada USN/MFT en preparación.

- **Descargas**: [`Releases`](https://github.com/leip1493/spotlite/releases/latest) · **Cambios**: [`CHANGELOG.md`](CHANGELOG.md)
- **Workspace**: `spotlite/` (Cargo workspace, edition 2024, target `x86_64-pc-windows-msvc`).
- **Estado y ledger de slices**: ver [`PLAN.md`](PLAN.md) (fuente de verdad de qué está cerrado, mediciones y pendientes).

## Descargar e instalar (Windows, sin Rust)

Requisitos: **Windows 10+ x64**. No hace falta Rust ni Visual Studio para usar los binarios publicados en Releases.

### Opción A — instalador recomendado (asistente visual)

1. Descarga `spotlite-windows-x64.zip` desde [`Releases`](https://github.com/leip1493/spotlite/releases/latest) y descomprímelo en una carpeta.
2. Ejecuta **`SpotliteSetup.exe`** (doble clic; es el instalador, no hace falta abrir scripts `.ps1`). Se abre un asistente visual en español:
   - **Carpetas**: elige una o varias carpetas para indexar (por defecto `Documentos`; botón **Agregar otra carpeta…** con el selector de Windows).
   - **Qué omitir**: perfil **Equilibrado** (recomendado), **Incluir todo** o **Personalizado** con categorías y carpetas/extensiones extra.
   - **Opciones**: carpeta de programas, carpeta de datos/preferencias, inicio automático, abrir al terminar y accesos directos en Inicio/Escritorio.
   - **Resumen** y progreso; al terminar muestra el atajo **`Alt + Space`** (o `Ctrl + Shift + Space` si está ocupado).
3. La instalación copia `spotlite.exe` y `spotlite-cli.exe` en `%LOCALAPPDATA%\spotlite\bin`, guarda índice y preferencias en `%LOCALAPPDATA%\spotlite` (o en la carpeta elegida; se enlaza con `data-dir.txt`) y crea el snapshot con todas las carpetas elegidas + apps del sistema (`.lnk` y UWP). `SpotliteSetup.exe` embebe los scripts del asistente, el desinstalador y el logo real (`assets/spotlite.png`), tiene icono propio y muestra la versión de `Cargo.toml`; no necesita que ejecutes `.ps1` a mano. El instalador y el overlay usan el icono/logo reales de Spotlite, y el progreso de indexado muestra la carpeta actual, carpetas/archivos contados y porcentaje fluido en la barra.
4. **Desinstalación visual**: doble clic en `Desinstalar Spotlite.cmd` o ejecuta `SpotliteSetup.exe --uninstall` (funciona incluso si el `.exe` está solo, sin binarios junto a él). El asistente detecta `InstallDir`, `DataDir` (respetando `data-dir.txt` con BOM), procesos activos y accesos directos; permite conservar los datos por defecto o borrarlos marcando la casilla, muestra progreso real por etapas y avisa si hay procesos de Spotlite abiertos. `Desinstalar Spotlite.cmd -SkipTask`/`SPOTLITE_UNINSTALL_NO_GUI=1` mantiene el flujo CLI para automatización.
5. **Instalación desatendida/avanzada** (sin asistente): `Instalar Spotlite.cmd -NoLaunch` o `SpotliteSetup.exe` no acepta flags de instalación (es el asistente); para automatizar usa:
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\install-release.ps1 `
     -Roots "C:\Users\User\Documents|D:\Proyectos" -DataDir "D:\SpotliteData" `
     -ExclusionsPreset custom -DisabledCategories "deps,bins" -ExtraSuffixes ".git,.zip" `
     -StartMenuShortcut -DesktopShortcut
   # opciones: -NoIndex  -NoAutostart  -NoLaunch  -InstallDir "C:\ruta"
   ```
6. Desinstalación por scripts: `powershell -NoProfile -ExecutionPolicy Bypass -File .\uninstall.ps1 -PurgeData` (este último borra solo datos conocidos de Spotlite: snapshot/índice, updates, frecency, exclusiones, recetas, log, novedades/errores y backups de exclusiones; elimina cada carpeta únicamente si queda vacía y conserva archivos ajenos).
   `uninstall.ps1` elimina **solo** los archivos propios de Spotlite (`spotlite.exe`, `spotlite-cli.exe`, `uninstall.ps1`, `uninstaller-wizard.ps1`, `spotlite.png`, `Desinstalar Spotlite.cmd`, backups/temporales `.bak`/`.new`), emite `[STAGE]` UTF-8 con `-StageLogPath`, cierra procesos con `taskkill /T /F` y conserva la carpeta si hay archivos ajenos; la carpeta solo se borra si queda completamente vacía (si hay archivos ajenos los conserva y avisa). Si no puede detener procesos o borrar archivos/tarea, termina con código distinto de 0.

> **SmartScreen**: los binarios no están firmados con Authenticode; Windows puede mostrar “Windows protegió tu PC” la primera vez. Si prefieres, compila desde fuente con la sección siguiente. Verifica el ZIP con `SHA256SUMS.txt`: `Get-FileHash .\spotlite-windows-x64.zip -Algorithm SHA256`.

### Opción B — ejecutable portable

Descarga `spotlite.exe` directo desde Releases y ejecútalo: no requiere instalación ni consola. En el primer arranque abre **Ajustes → Reindexar ahora** para crear el índice inicial con `%USERPROFILE%\Documents` (o usa `spotlite-cli.exe index <carpeta> --with-apps`). La configuración, el snapshot, el log y las recetas viven en `%LOCALAPPDATA%\spotlite`.

### Opción C — compilar desde fuente

Requisitos: Rust estable con toolchain MSVC (`rustc 1.100` probado), Windows 10+ x64.

```powershell
# 1) Compilar
cargo build --release -p spotlite-cli -p spotlite-app

# 2) Indexar una carpeta + apps del sistema (accesos directos + UWP)
.\target\release\spotlite-cli.exe index "C:\Users\User\Documents" --with-apps
# -> genera %LOCALAPPDATA%\spotlite\index\default.bin
# (aplica las exclusiones de %LOCALAPPDATA%\spotlite\exclusions.json; ver "Exclusiones")

# 3) Abrir el overlay (queda en bandeja; Alt+Space lo muestra/oculta)
.\target\release\spotlite.exe
```

Instalación para desarrollo (compila release, copia binarios a `%LOCALAPPDATA%\spotlite\bin`, indexa y registra autostart):

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -Roots "C:\Users\User\Documents"   # -NoAutostart / -NoIndex opcionales
powershell -ExecutionPolicy Bypass -File .\scripts\uninstall.ps1 -PurgeData
```

## Uso

### Overlay (`spotlite`)

- Hotkey global: **Alt+Space** (si está tomado, cae a **Ctrl+Shift+Space**; se informa en el footer y en `spotlite.log`).
- Teclado:
  - `↑` `↓` navegar · `Enter` abrir (en una carpeta entra a modo Carpetas) · `Esc` limpiar query / cerrar panel / esconder.
  - `Tab` alterna **Buscar ⇄ Carpetas**; con una carpeta seleccionada en Buscar, entra a esa carpeta.
  - En modo **Carpetas**: `→` entra al folder seleccionado o va a la ruta pegada, `←` vuelve atrás con historial, `↑↓` seleccionan; con filtro escrito `←/→` mueven el caret.
  - `Ctrl+Shift+Enter` revelar en Explorer · `Ctrl+C` copiar path · clic en una fila abre.
  - **Acciones**: botón `Acciones` en el footer (palette filtrable sobre la fila seleccionada; `↑↓` elige, `Enter` ejecuta, `Esc` cierra).
- Bandeja (tray): Mostrar/ocultar, Salir. Instancia única: una segunda instancia sale sin abrir ventana.
- Argumentos: `--snapshot <path>` (default `%LOCALAPPDATA%\spotlite\index\default.bin`; respeta `data-dir.txt` si existe), `--frecency <path>` (default `%LOCALAPPDATA%\spotlite\frecency.bin`), `--exclusions <path>` (default `%LOCALAPPDATA%\spotlite\exclusions.json`), `--selftest` (abre la ventana real, renderiza, verifica el framebuffer y sale con 0).
- Paneles del footer: **Filtros** (checkboxes `build`/`deps`/`temp`/`bins` + **Reindexar ahora**), **Vista previa** (toggle), **Ajustes** (vista previa, atajo global actual, carpetas indexadas, versión, **Buscar actualizaciones** y **Reindexar ahora** para crear el índice inicial), **Acciones**.
- Las categorías con cambios sin reindexar muestran `•`; `Esc` cierra el panel. Al abrir un resultado se registra lanzamiento + afinidad query→resultado y se persiste `frecency.bin` (escritura atómica best-effort, podada a 2000 claves × 16 afinidades).

### CLI (`spotlite-cli`)

```
spotlite-cli index <root>... [--out <snapshot>] [--with-apps] [--exclusions <file>]
spotlite-cli search [--snapshot <snapshot>] [--limit <n>] <query...>
spotlite-cli search --demo <query>
spotlite-cli watch <root> [--snapshot <snapshot>] [--seconds <n>] [--exclusions <file>]
spotlite-cli exclusions list [--exclusions <file>]
spotlite-cli exclusions set <cat>=on|off ... [--exclusions <file>]
```

- `index`: recorre una o varias carpetas `root` (walker NTFS paralelo, sin admin; deduplica rutas), aplica las exclusiones configuradas, opcionalmente agrega apps del sistema (`--with-apps`) y escribe el snapshot atómico con todas las raíces en `meta.roots`. Salida: `indexed N entries (A apps, E excluded, X errors) in T ms -> path`.
- `search`: carga el snapshot y devuelve hasta `limit` (default 20) líneas `score<TAB>path`, ordenadas por score desc.
- `watch`: observa `root` con `ReadDirectoryChangesW`, aplica altas/modificaciones/borrados/renombres al índice cargado del snapshot (reindexa el subárbol si se agrega/renombra un directorio; re-walk completo ante overflow), ignora eventos dentro de rutas excluidas e imprime `added|updated|removed<TAB>path`; al salir persiste el snapshot.
- `exclusions list|set`: muestra o cambia las categorías de exclusión (ver abajo).

### Progreso de indexado

`spotlite-cli index <carpeta>... --progress` escribe líneas `[PROGRESS] phase=scan|apps|write|done ...` con `flush()` inmediato (pensadas para el instalador y automatización; no cambian la salida normal si se omite el flag). El instalador traduce esas líneas a `[STAGE]` legibles y el asistente muestra la carpeta actual, el conteo de carpetas/archivos y un porcentaje que avanza sin retroceder.

### Sintaxis de query

| Token | Significado |
|---|---|
| `palabra` | match literal o fuzzy sobre el **nombre** y, si no está en el nombre, sobre las **carpetas del path** relativo a la raíz indexada (todos los términos deben matchear) |
| `'texto` | subcadena contigua exacta |
| `^texto` | prefijo del nombre |
| `!texto` | excluye nombres que lo contengan |
| `ext:rs;toml` | filtra por extensión final (lista con `;` o `,`) |
| `dir:` | solo directorios |

Búsqueda por path (VS10): cada término libre puntúa, de mayor a menor: nombre exacto (5) > prefijo del nombre (4) > subcadena del nombre (3) > **prefijo de carpeta padre** (2, p. ej. `pagos` en `Pagos ITTI\...`) > **subcadena en carpeta padre** (1, p. ej. `itti` en `Pagos ITTI\...`) > fuzzy de nombre (0). Un literal de path gana a un fuzzy de nombre y cualquier match de nombre gana a uno de path. Solo se miran las carpetas **relativas a la raíz indexada**: `C:\Users\User\Documents` (y sus ancestros) no matchea todo. Los operadores `'literal`, `^prefijo`, `!excluir`, `ext:` y `dir:` siguen mirando solo el nombre. Ejemplos: `pagos luis` → `Pagos ACID\luis_izquierdo_enero_2023.pdf` arriba; `ext:pdf itti` → todos los PDF de `Pagos ITTI` y `Demanda Itti`; `pagos itti` → la carpeta y su contenido.

Dentro del tier desempata el score fuzzy y luego el nombre más corto. En la app se suma frecency (≤ 2^38, no cruza tiers) y afinidad query→resultado (≤ 2^44, manda sobre el tier).

Resultados sin tope fijo: la app pide de a 100, muestra el footer como «100 de N resultados» y va cargando la página siguiente (el doble de límite) al llegar al final con la rueda/scroll o con ↓; la lista está virtualizada (`ScrollArea::show_rows`), así que puede scrollear miles de filas sin costo por frame.

Latencia de tecleo: el input tiene **debounce de 90 ms**, un **worker único** de búsqueda toma siempre el pedido más reciente y la búsqueda en curso se **cancela cooperativamente** (`SearchCancel`, chequeo cada 256 slots) y se reparte en chunks de 4096 slots con top-K por chunk (no se junta un Vec global con todos los matches); el path del padre en minúsculas se cachea por directorio dentro de cada job.

### Exclusiones (qué no indexar)

Cuatro categorías tildables/destildables, **activas por defecto** (el sistema siempre excluye además `$Recycle.Bin`, `System Volume Information`, etc.):

| id | Categoría | Excluye |
|---|---|---|
| `build` | Artefactos de build | dirs `dist` `build` `out` `target` `.next` `.nuxt` `.svelte-kit` `.output` `coverage` `.parcel-cache` `.turbo` `.vercel` `__pycache__` `.pytest_cache` `.mypy_cache` `.ruff_cache` `cmake-build-*`; archivos `.tsbuildinfo` |
| `deps` | Árboles de dependencias | dirs `node_modules` `.venv` `venv` `.virtualenv` `vendor` `.gradle` `.pnpm-store` `bower_components` `Pods` `site-packages` `.yarn` `.npm` |
| `temp` | Temporales y cachés | dirs `tmp` `temp` `.tmp` `.cache` `tempfiles`; archivos `.tmp` `.temp` `.log` `.bak` `.old` `.orig` `.crdownload` `.part` `.download` `.swp` `.swo` `~` |
| `bins` | Binarios de librerías | archivos `.dll` `.lib` `.pdb` `.rlib` `.rmeta` `.a` `.so` `.dylib` `.d` `.exp` `.ilk` `.idb` `.obj` `.o` `.pyc` `.pyo` `.class` `.wasm` |

- **En la app**: botón **Filtros** en el pie del overlay → panel con las 4 checkboxes (marca `•` si hay cambios sin reindexar) → botón **Reindexar ahora** (lanza el walk + apps en segundo plano y reemplaza el índice en caliente sin cerrar la ventana). `Esc` cierra el panel.
- **Por consola**: `spotlite-cli exclusions list`, `spotlite-cli exclusions set deps=off temp=off` (los cambios se persisten atómicamente).
- **Archivo** `%LOCALAPPDATA%\spotlite\exclusions.json` (o en la carpeta indicada por `data-dir.txt`; editable a mano; `--exclusions <file>` usa otra ruta):

```json
{
  "version": 1,
  "disabled": ["temp"],
  "extra_dirs": ["micache"],
  "extra_suffixes": [".zip"]
}
```

`disabled` lista las categorías destildadas (vacío = todas activas); `extra_dirs` y `extra_suffixes` agregan reglas propias. El `watch` descarta eventos dentro de rutas excluidas. Medido en `Documents`: 137 896 entradas en 850 ms con exclusiones vs. 291 003 en 11.2 s sin exclusiones (-53% de entradas, ~13× más rápido).

**Contrato del instalador (`-ConfigFile` del asistente):** `exclusions.extraDirs` (string[]) va siempre a `extra_dirs` y `exclusions.extraSuffixes` (string[]) a `extra_suffixes` (con punto inicial). Por compatibilidad, `exclusions.extraExcludes` acepta `dir:...`, `ext:...`, valores terminados en `/` o `\`, nombres de carpeta oculta conocidos (`.git`, `.svn`, `.hg`, `.vscode`, `.idea`, `.cache`, `.cargo`, `.github`, `.vs`, `.next`, `.nuxt`, `.venv`, `.gradle`, `.yarn`, `.npm`, `.parcel-cache`, `.turbo`, `.vercel`, `.pytest_cache`, `.mypy_cache`, `.ruff_cache`, `.svelte-kit`, `.output`, `.pnpm-store`) que van a `extra_dirs`; el resto con punto inicial va a `extra_suffixes` y el resto a `extra_dirs`. Los arrays del JSON (`roots`, `extraDirs`, `extraSuffixes`, `extraExcludes`) se conservan como arrays, por lo que una ruta con coma no se parte. `DataDir` no puede ser una raíz de unidad ni `USERPROFILE`, `LOCALAPPDATA`, `APPDATA`, `WINDIR`, `ProgramFiles`, `ProgramFiles(x86)`, `Documents`, `Desktop`, `ProgramData` o `SystemRoot`, ni igual a `InstallDir`.

## Desarrollo con feedback rápido

No hace falta compilar release para iterar: el perfil `dev` es incremental y solo recompila el crate que tocaste (hay atajos en `.cargo/config.toml`: `cargo ui` = `cargo run -p spotlite-app`, `cargo cli` = `cargo run -p spotlite-cli --`). Tiempos medidos en esta máquina (i5-9400F):

| Loop | Comando | Tiempo medido |
|---|---|---|
| Recompilar la app tras tocar `crates/spotlite-app/src/app.rs` | `cargo build -p spotlite-app` | **5.1 s** |
| Overlay completo (arranque + 10 frames + captura interna) con snapshot de 138k | `cargo ui -- --selftest` | **4.1 s** |
| Búsqueda CLI con carga del snapshot de 138k | `cargo cli search --limit 5 "ext:pdf itti"` | **1.4 s** (4.1 s si además compila) |
| Tests de la app (91) | `cargo test -p spotlite-app` | ~1–3 s; clippy/fmt ~1–10 s incremental |
| Rebuild release (LTO + codegen-units=1 + wgpu + `panic=abort`) | `cargo build --release -p spotlite-app -p spotlite-cli` | **~3–6 min** (5m44s compilando deps; 3m24s incremental de app) → solo para `dist\` y entrega |
| Prueba real optimizada sin LTO (primera vez compila deps) | `cargo ui-opt` / `cargo build --profile dev-opt -p spotlite-app` | **4 min 24 s** la primera vez; ejemplo `snapshot_stats` **26.8 s**; con `C.bin` (1.7M): arranque **3.63 s**, búsqueda `pago itti` **116 ms** (vs 2.5 s en debug) |

Flujo recomendado:

- **UI**: `cargo ui` (debug) o `cargo watch -x "run -p spotlite-app"` (cargo-watch 8.4 ya está instalado): al guardar un `.rs`, recompila (~5 s) y reinicia el overlay. egui no tiene hot-swap de código: lo que se recarga es build + reinicio automático.
- **Tests (TDD)**: `cargo watch -x "test -p spotlite-app"`, `cargo watch -x "test -p spotlite-index"` o `cargo watch -x "test -p spotlite-core"`.
- **CLI/index**: `cargo cli search --limit 5 "pagos luis"` o `cargo cli index <fixture>` (el alias ya incluye el `--`).
- **Snapshot chico para la UI**: `cargo ui -- --snapshot C:\ruta\fixture.bin --frecency C:\ruta\f.bin --exclusions C:\ruta\e.json` evita cargar 138k entradas en cada reinicio.
- **Hotkey**: si `dist\spotlite.exe` está corriendo, la instancia de desarrollo no registra Alt+Space y cae a Ctrl+Shift+Space (se ve en el log/footer). Cierra la de dist o usa el fallback.
- **Release solo al cerrar el cambio**: `cargo build --release -p spotlite-app -p spotlite-cli` y `cp -f target/release/spotlite.exe target/release/spotlite-cli.exe dist/`. Casi todo el tiempo de release es LTO/codegen-units del perfil, no el código de la app.
- **Prueba real sin LTO (`dev-opt`)**: `[profile.dev-opt]` en el `Cargo.toml` raíz (`inherits = "release"`, `opt-level = 2`, `lto = false`, `codegen-units = 16`, incremental). Atajos `cargo ui-opt` y `cargo cli-opt` en `.cargo/config.toml`. La primera compilación compila todas las dependencias (4m24s; tras cambios de perfil puede requerir recompilarlas); después el binario queda en `target/dev-opt/` y un rebuild incremental de la app tarda ~10–20 s. Medido con `C.bin` (1.70M) tras VS20: arranque **2.62 s**, WS **639.6 MB**, carga de índice ~1.2–1.5 s; búsqueda release 200k p50 **4.94 ms** / p95 **14.69 ms**; release `spotlite.exe` **10.8 MiB** (`panic="abort"` + LTO), `spotlite-cli.exe` **0.71 MB**.

## Acciones deterministas (MVP agéntico, sin LLM)

- **Botón `Acciones` en el footer**: actúa sobre la fila seleccionada (en Buscar, Carpetas o Recientes). Incluye Abrir / Abrir carpeta, Revelar en Explorador, Copiar ruta, Copiar nombre, Abrir terminal aquí (`wt` o `cmd`), Mover a papelera (confirmación obligatoria con tarjeta y `Enter`/`Esc`) y las **recetas** definidas por el usuario.
- **Recetas**: crear `commands.txt` junto a `exclusions.json` (por defecto `%LOCALAPPDATA%\spotlite\commands.txt`) con líneas `Nombre | comando`; ver `commands.example.txt`. Placeholders: `{path}`, `{parent}`, `{name}`, `{stem}`, `{ext}`. Se expanden **ya entrecomillados y validados** (no agregues comillas en la plantilla; valores con comillas, `%` o caracteres de control se rechazan) y se ejecutan con `cmd /D /V:OFF /S /C` **solo tras confirmar** (se muestra el comando expandido). Límites: 64 recetas, 80/1024 caracteres, archivo 256 KiB; las líneas inválidas se avisan en el log.
- **Arranque y diagnóstico**: si falta el snapshot o está corrupto, la UI muestra `Sin índice válido · abre Ajustes → Reindexar ahora`; el botón **Reindexar ahora** de Ajustes crea el snapshot usando `%USERPROFILE%\Documents` si no había raíz previa. El log queda en `%LOCALAPPDATA%\spotlite\spotlite.log` (rota >1 MiB) además de stderr; hay panic hook. `exclusions.json` corrupto se respalda como `exclusions.json.corrupt.<nanos>.bak` antes de usar el default. Hay instancia única por mutex con nombre.
- **Lenguaje natural determinista** en modo Buscar: `facturas pdf de itti de este año` → `kind:pdf fecha:2026 facturas itti`; `fotos y videos de ayer`, `recibos del año pasado`, `archivos grandes de hoy`, `últimos 7 días`, verbo inicial (`buscar`/`mostrame`/`dame`…) y palabras vacías se descartan solo si hubo reescritura. El footer muestra `Interpretado como: …` cuando cambia la query. Las queries literales sin disparadores (`carta de poder`) quedan intactas.

Mock HTML de UI (referencia visual, ya portada a egui en VS16): `ui-preview/spotlite.html` — overlay 680×400 interactivo con modo **Buscar ⇄ Carpetas** (pestañas en la fila de búsqueda + `Tab`), breadcrumb clickeable, navegación con `Enter`/`Backspace`, ruta directa escrita/pegada, filtro local, panel de filtros, arrastre y atajos; datos de ejemplo (fixture).

## Actualizaciones

- La app consulta `https://github.com/leip1493/spotlite/releases/latest/download/latest.json` (asset `latest.json` del último release) y compara SemVer contra la versión compilada. En release se comprueba una vez al arrancar; en **Ajustes → Buscar actualizaciones** se puede consultar manualmente.
- Si hay una versión nueva, se abre una ventana modal con el changelog (**“Qué cambió y mejoras”**) y los botones **Actualizar ahora** / **Más tarde** / **Ver en GitHub**. Las notas se truncan de forma determinista si superan 400 líneas o 16 384 caracteres, con aviso al pie.
- **Actualizar ahora** descarga `spotlite.exe` y `spotlite-cli.exe` **en streaming** desde el release (sin acumular los binarios en RAM), verifica el **SHA-256** contra `latest.json`, escribe staging + `pending_update.json` y lanza el binario nuevo en modo `--apply-update`. El helper espera al proceso anterior, **re-verifica ambos SHA-256** (anti-TOCTOU), reemplaza los binarios con backups `.bak` y **rollback transaccional** si falla el reemplazo o el relanzamiento, y solo entonces reinicia. Si falla la descarga/checksum se borra el staging; si falla la aplicación se escribe `update_error.txt` y se muestra al arrancar.
- Al volver a abrir, la versión nueva muestra una vez la ventana con las novedades (`whats_new.txt` en `%LOCALAPPDATA%\spotlite`); el archivo se consume al arrancar para no repetirlo por cierre con Alt+F4/tray.
- La descarga usa **WinHTTP** (TLS del sistema, sin dependencias HTTP extra), con proxy automático, timeouts por fase y deadline total (30 s manifiesto, 180 s por binario), **redirecciones manuales** (máx. 5) y allowlist estricta de hosts HTTPS: `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`. Conserva snapshot, frecency, exclusiones, recetas y log; además reenvía explícitamente `--snapshot`, `--frecency` y `--exclusions` si se pasaron por CLI.
- Variables: `SPOTLITE_NO_UPDATE_CHECK=1` desactiva el chequeo de arranque; `SPOTLITE_SELFTEST_UPDATE=1` muestra el diálogo de ejemplo en `--selftest`; ambas exigen exactamente `=1`. `SPOTLITE_UPDATE_URL` **solo funciona en builds debug** (`cfg(debug_assertions)`) para apuntar a otro manifiesto; en release siempre se usa la URL oficial.
- **Firma (honestidad técnica)**: los binarios no tienen Authenticode ni el manifiesto tiene firma asimétrica Ed25519/minisign todavía. La frontera de confianza actual es el repositorio/CI de GitHub + TLS; el SHA-256 protege integridad de transporte y TOCTOU, **no** contra un compromiso del repositorio o del CI. La firma Authenticode/Ed25519 con clave offline queda como paso manual pendiente del mantenedor.

## Solución de problemas

- **No aparece la ventana**: verifica que `Alt+Space` no lo esté usando otra app; el fallback es `Ctrl+Shift+Space`. Si ya hay otra instancia de Spotlite corriendo, la nueva sale sin abrir ventana.
- **No encuentro archivos**: puede que no haya índice o que la carpeta no sea la correcta. Abre **Ajustes → Reindexar ahora** (si no hay snapshot usa `%USERPROFILE%\Documents`) o ejecuta `spotlite-cli.exe index <carpeta> --with-apps`.
- **Logs**: revisa `%LOCALAPPDATA%\spotlite\spotlite.log` (rota a `.log.old` al superar 1 MiB). Ahí quedan errores de snapshot, exclusión inválida, recetas rechazadas, hotkey y pánicos.
- **`exclusions.json` dañado**: Spotlite crea un backup `exclusions.json.corrupt.<nanos>.bak`, usa los valores por defecto y lo avisa en el log/footer.
- **Receta rechazada**: los placeholders se expanden ya entrecomillados; no pongas comillas alrededor en la plantilla y evita valores con `%`, comillas o caracteres de control. Revisa el límite de 64 recetas / 256 KiB.
- **La instalación de `install.ps1` falla por ExecutionPolicy**: usa `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 ...` o el instalador de release `SpotliteSetup.exe` (o `Instalar Spotlite.cmd`).
- **Desinstalar**: `Desinstalar Spotlite.cmd` quita la tarea programada y los binarios; `uninstall.ps1 -PurgeData` borra solo datos conocidos de Spotlite (índice/updates, frecency, exclusiones, recetas, log, novedades/errores y backups de exclusiones) y elimina cada carpeta únicamente si queda vacía, preservando archivos ajenos. `uninstall.ps1` solo borra archivos propios y devuelve error si no puede detener los procesos o eliminar archivos/tarea.
- **Actualizador**: si “Buscar actualizaciones” falla, revisa conectividad a GitHub y `%LOCALAPPDATA%\spotlite\spotlite.log`; si se corta la descarga o el SHA-256 no coincide, se borra el staging y no se modifica nada. Si falla el reemplazo/relanzamiento, se restaura la versión anterior y el error se muestra al arrancar (`update_error.txt`); las notas de la última actualización se muestran una sola vez al abrir la versión nueva.

## Arquitectura

| Crate | Rol | Tests |
|---|---|---|
| `spotlite-core` | Dominio puro sin Win32: `query::parse` (términos, `ext:`, `dir:`, `kind:`, `size:`, `fecha:`), `nlu::rewrite_query` (frases naturales → query), `score::score`/`score_in`/`literal_tier`/`path_tier`, `Entry`, `Delta` | 42 |
| `spotlite-index` | Motor en memoria: arena de nombres, slots con free-list y `Box<str>` (56 B/slot), `upsert`/`remove_file_id`/`find_by_path`/`remove_by_path`, unicidad por path (`path_slots` O(1)), `set_roots`/`with_roots`, filtros de metadatos (`kind:`, `size:`, `fecha:`), `children_of` para navegación por carpetas, búsqueda con pre-filtro + path tiers (carpetas relativas a la raíz) + `nucleo-matcher` + rayon + top-K por chunks, `search_with_total`/`search_with_total_cancellable` (`SearchCancel`) y cache de path del padre por directorio; `Hit` lleva `size`/`mtime`; `estimated_bytes` | 45 (+1 perf `#[ignore]`) |
| `spotlite-store` | Snapshot binario v2 (`SPOTLITE`, varints, paths front-coded, checksum FNV-1a 64, escritura atómica, decoder sin pánicos), `write_atomic_parts` sin clonar entradas | 31 |
| `spotlite-walk` | Walker NTFS paralelo (`thread::scope` + cola con condvar, buffer por hilo), `FileIdBothDirectoryInfo` (FileId real), exclusiones de sistema + reglas de `spotlite-config`, unicode, rutas >260 con `\\?\`, no sigue reparse points, contador `excluded` | 19 |
| `spotlite-watch` | `ReadDirectoryChangesW` con I/O solapado → `WatchMessage::{Event, Overflow}`, `Drop` limpio | 18 |
| `spotlite-frecency` | Ranking aprendido con reloj inyectado: `boost`/`affinity_bonus`/`composite`, poda acotada (`prune`), persistencia binaria robusta | 33 |
| `spotlite-apps` | Enumeración de accesos `.lnk` (Start Menu usuario+todos, Escritorios, target vía COM) y apps UWP (`shell:AppsFolder`) | 13 |
| `spotlite-usn` | Capa privilegiada NTFS: `enumerate_mft`, `read_journal`, parseo puro de `USN_RECORD` V2/V3 y `resolve_paths`; `AccessDenied` limpio sin admin | 39 (+3 elevados `#[ignore]`) |
| `spotlite-config` | Exclusiones tildables: `Category` (`build`/`deps`/`temp`/`bins`), `ExclusionSettings` + `exclusions.json` atómico con backup de corruptos y límites (`load_or_default_checked`), `ExclusionRules` para walker/watcher, `data_dir_from` (pointer `data-dir.txt`, tolera BOM UTF-8) | 26 |
| `spotlite-app` | Bin `spotlite`: overlay eframe/egui 0.38 (renderer wgpu, ventana opaca frameless always-on-top 680×400, arrastrable desde banda superior/lupa/márgenes), hotkey global, tray, instancia única por mutex, log a archivo + panic hook, búsqueda async con worker único + debounce 90 ms + cancelación cooperativa, resultados paginados en lista virtualizada, acciones, frecency podada, panel de filtros con reindexado en caliente e indexado inicial desde Ajustes, **modos Buscar ⇄ Carpetas** (pills/Tab, breadcrumb clickeable, ruta directa, filtro local con operadores), **vista previa** con límites de imagen (texto, miniaturas, PDF/app/binario, hijos de carpeta) con toggle en footer, metadata real en filas, recientes al abrir vacío, calculadora, panel Ajustes, **Acciones deterministas** (palette con confirmación, papelera, terminal, copiar, recetas `commands.txt` seguras con límites), **NL determinista**, **actualizador** (WinHTTP streaming + validación de redirects + helper `--apply-update` transaccional con rollback + ventana modal de changelog/novedades), `--selftest` con verificación de framebuffer | 122 (+2 red `#[ignore]`) |
| `spotlite-update` | Dominio puro del actualizador: allowlist estricta de hosts HTTPS, `validate_update_url`, `parse_manifest`, SemVer, `Sha256` incremental sin `Vec`, límites/truncado seguro de `notes`; sin Win32 ni red | 36 |
| `spotlite-calc` | Evaluador aritmético puro seguro (`evaluate(&str) -> Option<CalcResult>`): + - * / ^, paréntesis, unario, formato 6 decimales; sin deps | 13 |
| `spotlite-preview` | Lectura acotada para vista previa de texto (`preview_file(&Path, max_bytes) -> FilePreview`): tope bytes/líneas, NUL→Binary, CRLF, UTF-8 lossy; sin deps | 9 |
| `spotlite-cli` | Bin `spotlite-cli`: fachada e2e de index/search/watch/exclusions (index multi-root) | 26 |

Total workspace: **494 tests verdes, 6 ignorados** (1 perf de índice + 2 de red del actualizador + 3 de USN que requieren administrador). Tests de scripts: **96 Pester** en `scripts/tests/Scripts.Tests.ps1`.

## Rendimiento medido

Release, i5-9400F (6 hilos), Windows 10 19045, índice real de `C:/Users/User/Documents`:

| Medición | Valor |
|---|---|
| `index` 279 420 entradas (walker paralelo) | **1.40 s** (0 errores) |
| Snapshot v2 en disco | **9.9 MB** (35.5 B/entrada; v1: 48.9 MB) |
| `search "spot"` (arranque + carga snapshot + búsqueda) | **0.39 s** |
| `index spotlikes-windows --with-apps` | 15 753 entradas (527 apps: 240 `.lnk` + 287 UWP) en 806 ms | con exclusiones default: 633 entradas (527 apps incluidas; `target`/`node_modules` fuera) en 754 ms |
| `index C:/Users/User/Documents` con exclusiones default | — | **137 896 entradas / 850 ms / 508 excluidos** vs. sin exclusiones 291 003 / 11.2 s |
| Búsqueda sobre 138k entradas (release, 10 iters) | — | **2–13 ms mediana** con match por path (`ext:pdf luis` 2.1 ms; `spotify` 12.4 ms; antes, solo nombre: 3–5 ms) |
| Búsqueda pura sobre 200k entradas (release, `#[ignore]`) | p50 4.94 ms, p95 14.69 ms (p99 42.9 ms, max 82.2 ms) | 360 muestras |
| App real con 1.70M entradas (`C.bin`, dev-opt) | arranque **2.62 s**, WS **639.6 MB** (base con 150 entradas: 166.6 MB) | medido en i5-9400F |
| Release `spotlite.exe` / `spotlite-cli.exe` | **10.8 MiB** / 0.71 MiB | LTO + `strip` + `panic="abort"` |

Reproducir perf de índice:

```bash
cargo test -p spotlite-index --release -- --ignored --nocapture
```

## Tests

```bash
cargo test --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

- Property test clave: `spotlite-index` aplica secuencias aleatorias de `Delta` y compara contra un modelo `BTreeMap` (`PROPTEST_CASES=1500 cargo test -p spotlite-index --test proptest_model`).
- Robustez de snapshots: flip de cada byte, truncado en cada longitud, fuzz de 1000 blobs sin pánico.
- Tests elevados de USN (requieren administrador, no corren en shell normal):

```powershell
powershell -ExecutionPolicy Bypass -File .\crates\spotlite-usn\scripts\run-elevated-tests.ps1
```

- `--selftest` del overlay verifica en el framebuffer interno que la UI se pintó (p. ej. `screenshot 680x400 avg=(31,34,44) dark_px=85.8%`) y sale con 0.

## Limitaciones conocidas / próximos pasos

- **Smoke real del overlay**: pendiente de prueba humana en escritorio real (`dist\spotlite.exe` + Alt+Space/foco/ocultar/mostrar/tray/papelera/recetas); el selftest interno y los tests cubren render, lógica y CLI, pero no el flujo de hotkey/tray en un escritorio real.
- **Firma**: los binarios de release no tienen firma Authenticode ni VersionInfo embebida; SmartScreen puede advertir.
- **RAM**: la app con 1.70M entradas ronda 640 MB de working set (base wgpu/egui ~167 MB); bajar el índice requiere refactorizar paths/mapas (arena de paths/streaming de decode).
- **Índice vivo dentro del overlay**: la app carga el snapshot al arrancar; `watch` existe y está testeado en el CLI pero todavía no está conectado como hilo de fondo de la app (los cambios en disco se reflejan re-indexando o reiniciando la app).
- **Sin iconos nativos por archivo** (se muestra un tile con inicial y color; el icono/logo de la app y los instaladores sí es real) y **sin Ctrl+Enter como admin** todavía.
- **USN/MFT (VS7)**: el crate `spotlite-usn` está implementado y testeado en su parte pura; los tests elevados reales no se corrieron (falta admin) y falta el helper elevado (tarea programada/servicio + named pipe) que alimente al proceso sin privilegios. Hoy el camino sin admin (walker paralelo, 1.4 s para 279k) cumple de sobra para carpetas de usuario.
- **Multi-monitor / DPI por monitor**: la ventana se posiciona en el monitor primario (DPI del sistema).
- La interfaz de la app está en español; no hay i18n.
