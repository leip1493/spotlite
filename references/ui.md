# UI del overlay (egui)

## Constantes y layout

- Ventana **680×400** lógica, opaca, frameless, always-on-top, sin taskbar ni Alt-Tab; renderer **wgpu** (glow daba ventana blanca en RX 580/Win10). Posición inicial centrada arriba (`initial_window_position`, 1920×1080 → `(620, 216)`).
- Filas de resultado: nombre + metadata real `padre · tipo · tamaño · fecha` (`view::row_secondary`, truncada a 72 chars); lista virtualizada (`ScrollArea::show_rows`) con paginación 100 → doble.
- Preview a la derecha: `PREVIEW_W = 240.0`, `PREVIEW_GAP = 12.0`, `PREVIEW_MAX_BYTES = 8 KiB`; toggle en footer. Contenido: texto (monospace, wrap con `wrap_chars`), miniatura (`image` ≤420×260 px), ficha de PDF/App/binario/carpeta con hijos (`children_of`).
- Footer: `FOOTER_FILTROS_W = 54`, `FOOTER_PREVIEW_W = 78`, `FOOTER_SETTINGS_W = 52`, `FOOTER_ACTIONS_W = 58` (más gaps de 2 px); a la izquierda van los botones, al medio el contador/recientes y a la derecha el hotkey/estado. Si agregas botones, recalcula `left_x` y verifica el PNG del selftest.
- Arrastre de ventana habilitado solo en 5 zonas no interactivas (banda superior, lupa, márgenes); no agregar `drag` sobre filas o inputs.
- Colores y estilos son constantes en `app.rs` (`COL_*`); tema oscuro. `egui::Id` se scopetea con `ui.scope_id().with(...)` (no usar `Id::new`, está deprecado y clippy falla con `-D warnings`).

## Modos y atajos

- `Mode::Search` ⇄ `Mode::Folder` con pills `Buscar`/`Carpetas` o `Tab` (Tab con carpeta seleccionada en Buscar entra a esa carpeta).
- Buscar: query con NL determinista; resultados/recientes/calculadora; Enter/clic abre; en carpetas entra a modo Carpetas conservando la query.
- Carpetas: breadcrumb clickeable, ruta directa (`C:\...`) pegada en el input, filtro local de hijos; `→` entra (o va a la ruta), `←` vuelve con historial (pila 64 de path+filtro+selección), `↑↓` seleccionan; con filtro escrito `←/→` editan el caret. `FolderNote`: `NotFound`, `Empty`, `NoResults`.
- `Espacio`/`Tab` están reservados según contexto; no agregar atajos que pisen el caret del input cuando el foco está en texto.
- Acciones: `open_actions` guarda `query_input` en `actions_prev_query` y lo restaura al cerrar; `Acciones` pide una fila seleccionada (`selected_row`). Confirmaciones (`PendingConfirm`) se resuelven con `Enter`/`Esc` o botones; `pendiente_confirm` cancelado vuelve a la lista sin cerrar la palette.
- Hotkey global `Alt+Space`, fallback `Ctrl+Shift+Space` si está tomado (lo informa el log `hotkey global registrado: ...`). Tray: mostrar/ocultar, salir.

## Ventana y eventos (pitfall)

- La app oculta la ventana con `ViewportCommand::Visible(false)` y la vuelve a mostrar con `Visible(true)` + `Focus` (`show_window`/`hide_window` en `app.rs`). El selftest no cubre ocultar/mostrar real ni bandeja; si cambias ese mecanismo, pide al usuario verificar `Alt+Space`/foco/ocultar en el escritorio real.
- La ventana es `WS_EX_TOOLWINDOW`/sin taskbar; robar foco y `Esc` (limpia query o esconde) están resueltos en `app.rs`; `--selftest` usa el mismo camino de render y captura interna.
- Capturas del SO (`PrintWindow`, `CopyFromScreen`) pueden salir blancas con ventanas GPU; usar la captura interna de egui (`SPOTLITE_SELFTEST_PNG`) y no automatizar mouse/teclado del usuario sin permiso.
- Errores de arranque (snapshot ausente/corrupto, `exclusions.json` inválido, recetas rechazadas) quedan en `%LOCALAPPDATA%\spotlite\spotlite.log` y los críticos en el footer; `Ajustes → Reindexar ahora` permite el indexado inicial usando `%USERPROFILE%\Documents`.

## Iteración visual

- Para cambios visuales grandes, iterar primero en el mock `ui-preview/spotlite.html` (HTML estático, abrible con `desktop_preview`); cuando el usuario lo aprueba, portar 1:1 a egui.
- Validación rápida en egui: `cargo ui-opt -- --selftest --snapshot <fixture.bin>` + `SPOTLITE_SELFTEST_PNG=<ruta>` e inspeccionar el PNG (o `vision_analyze`). Usar fixtures chicos, no el snapshot real de 1.7M.
- En el log, el selftest reporta `renderizó 10 frames con N resultado(s)`, `panel_filtros`, `screenshot 680x400 avg=... dark_px=...`; el exit code debe ser 0.
