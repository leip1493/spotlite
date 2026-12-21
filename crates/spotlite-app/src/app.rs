//! Capa eframe/egui del overlay Spotlite (ventana frameless always-on-top).
//!
//! Toda la lógica testeable vive en `state`, `args`, `highlight` y los helpers
//! puros de `platform`; este módulo es la capa visual + integración Win32
//! (hotkey global, tray, búsqueda asíncrona, pintado y `--selftest`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Key, Modifiers, Rect, RichText, Sense,
    Stroke, StrokeKind, ViewportCommand,
};
use global_hotkey::hotkey::{Code, HotKey, Modifiers as GlobalModifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use spotlite_apps::{default_shortcut_roots, enumerate_shortcut_apps, enumerate_uwp_apps};
use spotlite_config::{Category, ExclusionRules, ExclusionSettings};
use spotlite_core::entry::Entry;
use spotlite_core::nlu;
use spotlite_core::query::{Kind, kind_of, unix_to_yyyymmdd};
use spotlite_frecency::Frecency;
use spotlite_index::{Hit, Index, SearchCancel};
use spotlite_store::SnapshotMeta;
use spotlite_update::UpdateManifest;
use spotlite_walk::WalkOptions;
use tray_icon::menu::{Menu, MenuEvent, MenuEventHandler, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::actions::{self, ActionTarget, CustomCommand};
use crate::args::{Args, default_exclusions_path, default_frecency_path, default_snapshot_path};
use crate::filters;
use crate::highlight::{match_indices, parent_dir};
use crate::log;
use crate::platform;
use crate::preview::{self, PreviewData};
use crate::ranking::rerank;
use crate::state::AppState;
use crate::updater::{self, UpdatePayload, WhatsNew};
use crate::view;

const WINDOW_W: f32 = 680.0;
const WINDOW_H: f32 = 400.0;
const MAX_WINDOW_RESULTS: usize = 100_000; // tope defensivo (nunca se pide más que `total`)
const INITIAL_RESULTS: usize = 100;
const ROW_HEIGHT: f32 = 46.0;
const ROW_SPACING: f32 = 2.0;
/// Espera tras la última tecla antes de lanzar la búsqueda (coalescing).
const SEARCH_DEBOUNCE_MS: u64 = 90;
const PREVIEW_W: f32 = 240.0;
const PREVIEW_GAP: f32 = 12.0;
const FOOTER_FILTROS_W: f32 = 54.0;
const FOOTER_PREVIEW_W: f32 = 78.0;
const FOOTER_SETTINGS_W: f32 = 52.0;
const FOOTER_ACTIONS_W: f32 = 58.0;
const RECENTS_LIMIT: usize = 8;
const PREVIEW_MAX_BYTES: usize = 8 * 1024;
/// Topes del estado aprendido para que frecency.bin no crezca sin límite.
const FRECENCY_MAX_KEYS: usize = 2000;
const FRECENCY_MAX_AFFINITIES: usize = 16;

const COL_PANEL: Color32 = Color32::from_rgb(24, 26, 32);
const COL_TEXT: Color32 = Color32::from_rgb(238, 240, 244);
const COL_TEXT_DIM: Color32 = Color32::from_rgb(140, 146, 158);
const COL_ACCENT: Color32 = Color32::from_rgb(110, 168, 254);
const COL_SELECTED: Color32 = Color32::from_rgb(44, 62, 104);
const COL_HOVER: Color32 = Color32::from_rgb(34, 38, 48);
const COL_MATCH: Color32 = Color32::from_rgb(255, 205, 100);
const COL_SEPARATOR: Color32 = Color32::from_rgb(42, 46, 56);

/// Logo real de Spotlite (única fuente de verdad en `assets/`).
/// `spotlite-32.png`: ícono de la bandeja del sistema.
const APP_TRAY_PNG: &[u8] = include_bytes!("../../../assets/spotlite-32.png");
/// `spotlite-64.png`: ícono de la ventana (barra de tareas / Alt+Tab).
const APP_WINDOW_PNG: &[u8] = include_bytes!("../../../assets/spotlite-64.png");
/// `spotlite.ico`: lo incrusta `build.rs` en `spotlite.exe`; aquí solo se
/// inspecciona en los tests para detectar regresiones del asset.
#[cfg(test)]
const APP_ICO: &[u8] = include_bytes!("../../../assets/spotlite.ico");

/// Tamaños (lado en px) declarados en el header de un `.ico` (0 significa 256
/// en el formato ICO). Devuelve `None` si el header no es válido.
#[cfg(test)]
fn ico_sizes(bytes: &[u8]) -> Option<Vec<u32>> {
    if bytes.len() < 6 || bytes[0] != 0 || bytes[1] != 0 || bytes[2] != 1 || bytes[3] != 0 {
        return None;
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if count == 0 || bytes.len() < 6 + count * 16 {
        return None;
    }
    let side = |value: u8| if value == 0 { 256u32 } else { u32::from(value) };
    let mut sizes = Vec::with_capacity(count);
    for index in 0..count {
        let entry = 6 + index * 16;
        let width = side(bytes[entry]);
        let height = side(bytes[entry + 1]);
        if width != height {
            return None;
        }
        sizes.push(width);
    }
    Some(sizes)
}

/// Punto de entrada de la UI: configura la ventana y corre el event loop.
pub fn run(args: Args) -> Result<(), String> {
    let _instance_guard = if args.selftest {
        None
    } else {
        match platform::acquire_single_instance() {
            Ok(Some(guard)) => Some(guard),
            Ok(None) => {
                log::line("spotlite: otra instancia ya está en ejecución; saliendo");
                return Ok(());
            }
            Err(e) => {
                log::line(&format!(
                    "spotlite: no se pudo verificar instancia única: {e}; continuando"
                ));
                None
            }
        }
    };
    let (x, y) = platform::initial_window_position(WINDOW_W, WINDOW_H);
    let viewport = egui::ViewportBuilder::default()
        .with_title("Spotlite")
        .with_inner_size([WINDOW_W, WINDOW_H])
        .with_position(egui::pos2(x, y))
        .with_decorations(false)
        .with_resizable(false)
        // Ventana opaca con renderer wgpu (DX12): con glow el contenido salía
        // en blanco en este escritorio (Radeon RX 580, Windows 10).
        .with_transparent(false)
        .with_taskbar(false)
        .with_icon(load_window_icon())
        .with_always_on_top();
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        centered: false,
        ..Default::default()
    };
    eframe::run_native(
        "Spotlite",
        options,
        Box::new(move |cc| Ok(Box::new(SpotliteApp::new(cc, args)))),
    )
    .map_err(|e| format!("eframe: {e}"))
}

struct SearchMsg {
    generation: u64,
    hits: Vec<Hit>,
    total: usize,
    /// `true` si es una página adicional (no mover la selección).
    more: bool,
}

struct SearchJob {
    generation: u64,
    query: String,
    limit: usize,
    more: bool,
    /// Índice vigente al pedir la búsqueda (los jobs viejos conservan el suyo,
    /// pero un resultado de generación vieja se descarta).
    index: Arc<Index>,
}

struct PendingSearch {
    job: SearchJob,
    due: Instant,
}

#[derive(Default)]
struct SearchControl {
    pending: Option<PendingSearch>,
    active_cancel: Option<Arc<SearchCancel>>,
}

/// Estado compartido entre la UI y el único worker de búsqueda. Las queries
/// nuevas reemplazan a la pendiente y cancelan la búsqueda en curso: nunca hay
/// más de una búsqueda corriendo ni colas de búsquedas viejas compitiendo.
struct SearchShared {
    control: Mutex<SearchControl>,
    cv: Condvar,
}

impl SearchShared {
    fn new() -> Self {
        Self {
            control: Mutex::new(SearchControl::default()),
            cv: Condvar::new(),
        }
    }
}

/// Único hilo de búsqueda: espera el debounce del pedido más reciente, ejecuta
/// la búsqueda cancelable y devuelve el resultado por `tx`.
fn search_worker(
    frecency: Arc<Mutex<Frecency>>,
    ctx: egui::Context,
    tx: mpsc::Sender<SearchMsg>,
    shared: Arc<SearchShared>,
) {
    loop {
        let (job, cancel) = {
            let mut ctrl = match shared.control.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            loop {
                match ctrl.pending.as_ref() {
                    None => {
                        ctrl = match shared.cv.wait(ctrl) {
                            Ok(guard) => guard,
                            Err(_) => return,
                        };
                    }
                    Some(pending) => {
                        let now = Instant::now();
                        if pending.due <= now {
                            let pending = ctrl.pending.take().expect("pending");
                            let cancel = Arc::new(SearchCancel::new());
                            ctrl.active_cancel = Some(Arc::clone(&cancel));
                            break (pending.job, cancel);
                        }
                        let wait = pending.due - now;
                        let (guard, _timeout) = match shared.cv.wait_timeout(ctrl, wait) {
                            Ok(result) => result,
                            Err(_) => return,
                        };
                        ctrl = guard;
                    }
                }
            }
        };

        let Some((hits, total)) = job
            .index
            .search_with_total_cancellable(&job.query, job.limit, &cancel)
        else {
            // Cancelada por una query más nueva: el loop toma la pendiente.
            continue;
        };
        let snapshot = frecency_snapshot(&frecency);
        let hits = rerank(hits, &job.query, &snapshot, unix_now());
        let _ = tx.send(SearchMsg {
            generation: job.generation,
            hits,
            total,
            more: job.more,
        });
        ctx.request_repaint();
    }
}

/// Mensajes que el hilo de reindexado envía a la UI.
enum ReindexMsg {
    /// Avance en vivo durante el escaneo, la enumeración de apps, la escritura
    /// del snapshot y la carga del índice en memoria.
    Progress {
        phase: String,
        dirs: u64,
        entries: u64,
        excluded: u64,
        current_dir: String,
    },
    Done {
        index: Arc<Index>,
        roots: Vec<String>,
        summary: String,
    },
    Failed(String),
}

/// Progreso del reindexado que la UI conserva para pintar el feedback.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ReindexProgress {
    phase: String,
    dirs: u64,
    entries: u64,
    excluded: u64,
    current_dir: String,
}

impl ReindexProgress {
    fn new(
        phase: impl Into<String>,
        dirs: u64,
        entries: u64,
        excluded: u64,
        current_dir: impl Into<String>,
    ) -> Self {
        Self {
            phase: phase.into(),
            dirs,
            entries,
            excluded,
            current_dir: current_dir.into(),
        }
    }
}

enum UpdateMsg {
    Checked(Result<Option<UpdateManifest>, String>),
    Downloaded(Result<UpdatePayload, String>),
}

#[derive(Debug, Clone)]
enum UpdatePhase {
    Idle,
    Checking,
    UpToDate(String),
    Available(UpdateManifest),
    Downloading,
    Error(String),
}

#[derive(Debug, Clone)]
enum UpdateDialog {
    Available(UpdateManifest),
    WhatsNew(WhatsNew),
}

struct TrayHandle {
    _tray: TrayIcon,
    show_id: MenuId,
    quit_id: MenuId,
}

struct SelftestState {
    started: Instant,
    frames: u32,
    shot_requested: bool,
    shot_stats: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Search,
    Folder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderNote {
    NotFound,
    Empty,
    NoResults,
}

/// Contenido ya cargado para el panel de vista previa.
enum PreviewPane {
    Empty,
    Text {
        text: String,
        truncated: bool,
    },
    Image {
        texture: egui::TextureHandle,
        width: u32,
        height: u32,
    },
    Pdf,
    App,
    Binary,
    Unreadable(String),
    Folder {
        children: Vec<Entry>,
        total: usize,
    },
}

/// Fila mostrada en la lista (resultado de búsqueda, reciente o hijo de carpeta).
#[derive(Debug, Clone)]
struct RowItem {
    path: String,
    name: String,
    is_dir: bool,
    size: u64,
    mtime: u64,
}

#[derive(Debug, Clone)]
enum ActionKind {
    Open,
    Reveal,
    CopyPath,
    CopyName,
    OpenTerminal,
    Trash,
    Custom(usize),
}

struct ActionEntry {
    title: String,
    description: String,
    kind: ActionKind,
}

#[derive(Debug, Clone)]
enum ConfirmKind {
    Trash { path: String, name: String },
    RunCommand { template: String, expanded: String },
}

#[derive(Debug, Clone)]
struct PendingConfirm {
    title: String,
    detail: String,
    warning: String,
    kind: ConfirmKind,
}

impl RowItem {
    fn from_hit(hit: &Hit) -> Self {
        Self {
            path: hit.path.clone(),
            name: hit.name.clone(),
            is_dir: hit.is_dir,
            size: hit.size,
            mtime: hit.mtime,
        }
    }
    fn from_entry(entry: &Entry) -> Self {
        Self {
            path: entry.path.clone(),
            name: entry.name.clone(),
            is_dir: entry.is_dir,
            size: entry.size,
            mtime: entry.mtime,
        }
    }
}

struct SpotliteApp {
    state: AppState,
    index: Arc<Index>,
    frecency: Arc<Mutex<Frecency>>,
    frecency_path: PathBuf,
    ctx: egui::Context,
    query_input: String,
    search_shared: Arc<SearchShared>,
    search_rx: mpsc::Receiver<SearchMsg>,
    snapshot_path: PathBuf,
    show_filters: bool,
    exclusions: ExclusionSettings,
    exclusions_path: PathBuf,
    filters_dirty: bool,
    reindex_tx: mpsc::Sender<ReindexMsg>,
    reindex_rx: mpsc::Receiver<ReindexMsg>,
    reindexing: bool,
    /// Último avance recibido del hilo de reindexado (se limpia al terminar).
    reindex_progress: Option<ReindexProgress>,
    /// Instante de inicio del reindexado en curso (para el tiempo transcurrido).
    reindex_started: Option<Instant>,
    update_phase: UpdatePhase,
    update_dialog: Option<UpdateDialog>,
    pending_update_dialog: Option<UpdateManifest>,
    forward_args: Vec<String>,
    update_tx: mpsc::Sender<UpdateMsg>,
    update_rx: mpsc::Receiver<UpdateMsg>,
    hotkey_manager: Option<GlobalHotKeyManager>,
    hotkey_ids: Vec<u32>,
    hotkey_label: Option<String>,
    pending_hotkeys: Arc<Mutex<Vec<u32>>>,
    tray: Option<TrayHandle>,
    pending_menu_ids: Arc<Mutex<Vec<MenuId>>>,
    visible: bool,
    focus_frames: u8,
    scroll_to_selected: bool,
    result_limit: usize,
    loading_more: bool,
    advance_after_more: bool,
    mode: Mode,
    roots: Vec<String>,
    search_query: String,
    folder_query: String,
    folder_path: String,
    folder_all: Vec<Entry>,
    folder_view: Vec<Entry>,
    folder_jump: bool,
    folder_note: Option<FolderNote>,
    folder_selected: usize,
    /// Pila para ← (volver): (path, query, índice seleccionado).
    folder_history: Vec<(String, String, usize)>,
    recents: Vec<Hit>,
    recents_selected: usize,
    show_settings: bool,
    show_preview: bool,
    show_actions: bool,
    actions_prev_query: String,
    action_target: Option<RowItem>,
    action_selected: usize,
    pending_confirm: Option<PendingConfirm>,
    custom_commands: Vec<CustomCommand>,
    preview_key: String,
    preview_pane: PreviewPane,
    status: Option<(String, Instant)>,
    selftest: Option<SelftestState>,
    selftest_shot: Arc<Mutex<Option<String>>>,
}

impl SpotliteApp {
    fn new(cc: &eframe::CreationContext<'_>, args: Args) -> Self {
        let ctx = cc.egui_ctx.clone();
        cc.egui_ctx.set_visuals(egui::Visuals::dark());

        let is_selftest = args.selftest;
        let forward_args = forward_args_from_args(&args);
        let snapshot_path = args.snapshot.clone().unwrap_or_else(default_snapshot_path);
        let loaded = load_index(&args);
        let index = loaded.index;
        let roots = loaded.roots;
        let selftest_query = loaded.selftest_query;
        let mut startup_error = loaded.startup_error;
        let initial_folder = roots.first().cloned().unwrap_or_else(|| "C:\\".to_string());
        let frecency_path = args.frecency.clone().unwrap_or_else(default_frecency_path);
        let frecency = load_frecency(&frecency_path);
        let exclusions_path = args
            .exclusions
            .clone()
            .unwrap_or_else(default_exclusions_path);
        let (exclusions, exclusions_warning) =
            ExclusionSettings::load_or_default_checked(&exclusions_path);
        if let Some(warning) = &exclusions_warning {
            log::line(&format!("spotlite: {warning}"));
            if startup_error.is_none() {
                startup_error = Some(
                    "exclusions.json inválido · se usó el default (backup guardado)".to_string(),
                );
            }
        }
        log::line(&format!(
            "spotlite: exclusiones cargadas desde {} ({} categorías desactivadas)",
            exclusions_path.display(),
            exclusions.disabled.len()
        ));
        let commands_path = exclusions_path.with_file_name("commands.txt");
        let commands_report = actions::load_commands_report(&commands_path);
        let custom_commands = commands_report.commands;
        let mut startup_warnings = commands_report.errors;
        for warning in startup_warnings.drain(..) {
            log::line(&format!("spotlite: receta ignorada: {warning}"));
        }
        if !custom_commands.is_empty() {
            crate::app_log!(
                "spotlite: {} receta(s) cargadas desde {}",
                custom_commands.len(),
                commands_path.display()
            );
        }

        let mut state = AppState::new();
        let mut query_input = String::new();
        if is_selftest {
            let q = selftest_query.unwrap_or_else(|| "a".to_string());
            query_input = q.clone();
            state.set_query(&q);
        }

        let (search_tx, search_rx) = mpsc::channel::<SearchMsg>();
        let search_shared = Arc::new(SearchShared::new());
        let (reindex_tx, reindex_rx) = mpsc::channel::<ReindexMsg>();
        let (update_tx, update_rx) = mpsc::channel::<UpdateMsg>();
        let (update_phase, update_dialog) = if is_selftest {
            // El selftest no lee ni borra whats_new/update_error ni limpia updates/.
            selftest_update_state(env_flag_enabled("SPOTLITE_SELFTEST_UPDATE"))
        } else {
            if let Some(message) = updater::read_and_clear_update_error() {
                crate::app_log!("spotlite: error de actualización previo: {message}");
                if startup_error.is_none() {
                    startup_error = Some(format!("Error al actualizar: {message}"));
                }
            }
            let mut dialog = None;
            if let Some(whats_new) = updater::read_pending_whats_new() {
                // Se consume una sola vez: cerrar con Alt+F4/tray no lo repite.
                updater::clear_pending_whats_new();
                if whats_new.version == updater::CURRENT_VERSION {
                    dialog = Some(UpdateDialog::WhatsNew(whats_new));
                }
            }
            let removed = updater::cleanup_stale_updates();
            if removed > 0 {
                crate::app_log!("spotlite: {removed} staging(s) viejo(s) de updates/ limpiados");
            }
            (UpdatePhase::Idle, dialog)
        };

        let pending_hotkeys: Arc<Mutex<Vec<u32>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let pending = Arc::clone(&pending_hotkeys);
            let repaint_ctx = ctx.clone();
            GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
                if event.state == HotKeyState::Pressed {
                    if let Ok(mut queue) = pending.lock() {
                        queue.push(event.id);
                    }
                    repaint_ctx.request_repaint();
                }
            }));
        }
        let (hotkey_manager, hotkey_ids, hotkey_label) = register_hotkey();

        let pending_menu_ids: Arc<Mutex<Vec<MenuId>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let pending = Arc::clone(&pending_menu_ids);
            let repaint_ctx = ctx.clone();
            let handler: MenuEventHandler = Arc::new(move |event: MenuEvent| {
                if let Ok(mut queue) = pending.lock() {
                    queue.push(event.id().clone());
                }
                repaint_ctx.request_repaint();
            });
            MenuEvent::set_event_handler(Some(handler));
        }
        let tray = if is_selftest { None } else { build_tray() };
        // Hook de diagnóstico: `SPOTLITE_SELFTEST_REINDEX=1` + `--selftest`
        // pinta el indicador de reindexado con un progreso de ejemplo (sin
        // lanzar el hilo real) para inspeccionar el layout en el PNG.
        let selftest_reindex = is_selftest && env_flag_enabled("SPOTLITE_SELFTEST_REINDEX");

        let mut app = Self {
            state,
            index,
            frecency,
            frecency_path,
            ctx,
            query_input,
            search_shared: Arc::clone(&search_shared),
            search_rx,
            snapshot_path,
            // Hook de diagnóstico: `SPOTLITE_SELFTEST_FILTERS=1` + `--selftest`
            // abre el panel de filtros antes de la captura interna para poder
            // verificar por píxeles que el panel se dibuja.
            show_filters: is_selftest && env_flag_enabled("SPOTLITE_SELFTEST_FILTERS"),
            exclusions,
            exclusions_path,
            filters_dirty: false,
            reindex_tx,
            reindex_rx,
            reindexing: selftest_reindex,
            reindex_progress: selftest_reindex.then(selftest_reindex_progress),
            reindex_started: selftest_reindex.then(|| Instant::now() - Duration::from_secs(7)),
            update_phase,
            update_dialog,
            pending_update_dialog: None,
            forward_args,
            update_tx,
            update_rx,
            hotkey_manager,
            hotkey_ids,
            hotkey_label,
            pending_hotkeys,
            tray,
            pending_menu_ids,
            visible: true,
            focus_frames: 3,
            scroll_to_selected: false,
            result_limit: INITIAL_RESULTS,
            loading_more: false,
            advance_after_more: false,
            mode: Mode::Search,
            roots,
            search_query: String::new(),
            folder_query: String::new(),
            folder_path: initial_folder,
            folder_all: Vec::new(),
            folder_view: Vec::new(),
            folder_jump: false,
            folder_note: None,
            folder_selected: 0,
            folder_history: Vec::new(),
            recents: Vec::new(),
            recents_selected: 0,
            show_settings: is_selftest && env_flag_enabled("SPOTLITE_SELFTEST_SETTINGS"),
            show_preview: true,
            show_actions: false,
            actions_prev_query: String::new(),
            action_target: None,
            action_selected: 0,
            pending_confirm: None,
            custom_commands,
            preview_key: String::new(),
            preview_pane: PreviewPane::Empty,
            status: None,
            selftest: is_selftest.then(|| SelftestState {
                started: Instant::now(),
                frames: 0,
                shot_requested: false,
                shot_stats: None,
            }),
            selftest_shot: Arc::new(Mutex::new(None)),
        };
        {
            let shared = Arc::clone(&app.search_shared);
            let frecency = Arc::clone(&app.frecency);
            let ctx = app.ctx.clone();
            let _ = std::thread::Builder::new()
                .name("spotlite-search".into())
                .spawn(move || search_worker(frecency, ctx, search_tx, shared));
        }
        app.refresh_recents();
        if let Some(message) = startup_error {
            app.set_status(message);
        }
        if is_selftest {
            let generation = app.state.generation();
            let query = app.query_input.clone();
            app.spawn_search(generation, query, INITIAL_RESULTS, false, false);
        } else if cfg!(not(debug_assertions)) && !env_flag_enabled("SPOTLITE_NO_UPDATE_CHECK") {
            app.spawn_update_check();
        }
        app
    }

    fn spawn_search(
        &self,
        generation: u64,
        query: String,
        limit: usize,
        more: bool,
        debounce: bool,
    ) {
        let due = if debounce {
            Instant::now() + Duration::from_millis(SEARCH_DEBOUNCE_MS)
        } else {
            Instant::now()
        };
        let job = SearchJob {
            generation,
            query,
            limit,
            more,
            index: Arc::clone(&self.index),
        };
        if let Ok(mut ctrl) = self.search_shared.control.lock() {
            if let Some(active) = ctrl.active_cancel.take() {
                active.cancel();
            }
            ctrl.pending = Some(PendingSearch { job, due });
        }
        self.search_shared.cv.notify_one();
    }

    /// Cancela la búsqueda en curso y descarta la pendiente (p. ej. al vaciar
    /// la query).
    fn cancel_search(&self) {
        if let Ok(mut ctrl) = self.search_shared.control.lock() {
            if let Some(active) = ctrl.active_cancel.take() {
                active.cancel();
            }
            ctrl.pending = None;
        }
    }

    /// Arma la lista de recientes (query vacía) a partir de frecency y el índice.
    fn refresh_recents(&mut self) {
        let keys = {
            let guard = match self.frecency.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.recent_keys(RECENTS_LIMIT)
        };
        let mut recents = Vec::new();
        for (path, _) in keys {
            if let Some(e) = self.index.find_by_path(&path) {
                recents.push(Hit {
                    score: 0,
                    path: e.path,
                    name: e.name,
                    is_dir: e.is_dir,
                    size: e.size,
                    mtime: e.mtime,
                    file_id: e.file_id,
                });
            }
        }
        self.recents = recents;
        if self.recents_selected >= self.recents.len() {
            self.recents_selected = 0;
        }
    }

    /// Busca una entrada de directorio indexada (prueba con y sin `\` final y
    /// acepta raíces de unidad).
    fn resolve_indexed_dir(&self, normalized: &str) -> Option<Entry> {
        if let Some(e) = self.index.find_by_path(normalized)
            && e.is_dir
        {
            return Some(e);
        }
        let with_sep = format!("{normalized}\\");
        if let Some(e) = self.index.find_by_path(&with_sep)
            && e.is_dir
        {
            return Some(e);
        }
        if normalized.len() == 2 && normalized.ends_with(':') {
            let sep = format!("{normalized}\\");
            return Some(Entry {
                path: sep.clone(),
                name: sep,
                is_dir: true,
                size: 0,
                mtime: 0,
                file_id: 0,
            });
        }
        None
    }

    /// Carga una carpeta: hijos desde el índice y filtro local.
    fn load_folder(&mut self, path: &str) {
        let norm = view::normalize_typed_path(path);
        let node = self.resolve_indexed_dir(&norm);
        let children = self.index.children_of(&norm);
        let exists = node.is_some() || !children.is_empty();
        self.folder_path = node
            .as_ref()
            .map(|e| view::normalize_typed_path(&e.path))
            .unwrap_or_else(|| norm.clone());
        self.folder_all = children;
        self.folder_selected = 0;
        self.folder_note = if exists {
            None
        } else {
            Some(FolderNote::NotFound)
        };
        self.refresh_folder_filter();
    }

    /// Recalcula la vista del modo Carpetas según el texto del input (ruta
    /// directa, filtro local o listado completo).
    fn refresh_folder_filter(&mut self) {
        self.folder_view.clear();
        self.folder_jump = false;
        self.folder_note = None;
        let raw = self.query_input.trim().to_string();
        if view::looks_like_path(&raw) {
            let norm = view::normalize_typed_path(&raw);
            if let Some(mut node) = self.resolve_indexed_dir(&norm) {
                node.name = node.path.clone();
                self.folder_view = vec![node];
                self.folder_jump = true;
                self.folder_selected = 0;
            } else {
                self.folder_note = Some(FolderNote::NotFound);
            }
            return;
        }
        self.folder_view = view::filter_children(&self.folder_all, &raw);
        if self.folder_selected >= self.folder_view.len() {
            self.folder_selected = 0;
        }
        if self.folder_view.is_empty() {
            self.folder_note = Some(if self.folder_all.is_empty() {
                FolderNote::Empty
            } else {
                FolderNote::NoResults
            });
        }
    }

    fn folder_push_history(&mut self) {
        if self.folder_path.is_empty() {
            return;
        }
        self.folder_history.push((
            self.folder_path.clone(),
            self.query_input.clone(),
            self.folder_selected,
        ));
        if self.folder_history.len() > 64 {
            self.folder_history.remove(0);
        }
    }

    fn folder_navigate(&mut self, path: &str) {
        let target = view::normalize_typed_path(path);
        let current = view::normalize_typed_path(&self.folder_path);
        if !target.is_empty() && target != current {
            self.folder_push_history();
        }
        self.query_input.clear();
        self.folder_query.clear();
        self.load_folder(&target);
        self.folder_selected = 0;
        self.preview_key.clear();
        self.scroll_to_selected = true;
    }

    /// ←: vuelve al folder anterior restaurando su filtro local y selección.
    fn folder_back(&mut self) {
        let Some((path, query, selected)) = self.folder_history.pop() else {
            return;
        };
        self.load_folder(&path);
        self.query_input = query.clone();
        self.folder_query = query;
        self.refresh_folder_filter();
        let max = self.folder_view.len().saturating_sub(1);
        self.folder_selected = selected.min(max);
        self.preview_key.clear();
        self.scroll_to_selected = true;
    }

    /// →: entra al folder seleccionado (o a la ruta directa sugerida).
    fn folder_enter_selected(&mut self) {
        if self.folder_view.is_empty() {
            return;
        }
        if let Some(entry) = self.folder_view.get(self.folder_selected).cloned()
            && (self.folder_jump || entry.is_dir)
        {
            self.folder_navigate(&entry.path);
        }
    }

    /// Entra a una carpeta elegida en modo Buscar: pasa a modo Carpetas en esa
    /// carpeta conservando la query de búsqueda para volver con Tab.
    fn enter_folder_from_search(&mut self, path: &str) {
        if self.mode == Mode::Search {
            self.search_query = self.query_input.clone();
        }
        self.mode = Mode::Folder;
        self.query_input.clear();
        self.folder_query.clear();
        self.cancel_search();
        self.show_filters = false;
        self.show_settings = false;
        self.folder_history.clear();
        let target = view::normalize_typed_path(path);
        self.folder_path = target.clone();
        self.load_folder(&target);
        self.folder_selected = 0;
        self.preview_key.clear();
        self.scroll_to_selected = true;
        self.focus_frames = 2;
    }

    fn folder_parent(&mut self) {
        if self.folder_path.is_empty() {
            return;
        }
        let parent = parent_dir(&self.folder_path);
        if parent.is_empty() {
            return;
        }
        let norm_parent = view::normalize_typed_path(parent);
        let norm_here = view::normalize_typed_path(&self.folder_path);
        if norm_parent == norm_here {
            return;
        }
        self.folder_navigate(&norm_parent);
    }

    /// Alterna Buscar ⇄ Carpetas recordando la query de cada modo.
    fn set_mode(&mut self, next: Mode) {
        if next == self.mode {
            return;
        }
        match self.mode {
            Mode::Search => self.search_query = self.query_input.clone(),
            Mode::Folder => self.folder_query = self.query_input.clone(),
        }
        match next {
            Mode::Folder => {
                if let Some(hit) = self.state.selected_hit() {
                    let target = if hit.is_dir {
                        hit.path.clone()
                    } else {
                        parent_dir(&hit.path).to_string()
                    };
                    if self
                        .resolve_indexed_dir(&view::normalize_typed_path(&target))
                        .is_some()
                        || !self.index.children_of(&target).is_empty()
                    {
                        self.folder_path = view::normalize_typed_path(&target);
                    }
                }
                self.mode = Mode::Folder;
                self.query_input = self.folder_query.clone();
                self.cancel_search();
                self.show_filters = false;
                self.show_settings = false;
                self.folder_history.clear();
                let path = self.folder_path.clone();
                self.load_folder(&path);
                self.scroll_to_selected = true;
            }
            Mode::Search => {
                self.mode = Mode::Search;
                self.query_input = self.search_query.clone();
                self.show_filters = false;
                self.show_settings = false;
                self.result_limit = INITIAL_RESULTS;
                self.loading_more = false;
                self.advance_after_more = false;
                let effective = effective_search_query(&self.query_input);
                if self.state.query() != effective {
                    self.state.set_query(&effective);
                }
                if effective.is_empty() {
                    self.cancel_search();
                    self.refresh_recents();
                } else {
                    let generation = self.state.generation();
                    self.spawn_search(generation, effective, INITIAL_RESULTS, false, true);
                }
                self.scroll_to_selected = true;
            }
        }
        self.preview_key.clear();
        self.focus_frames = 2;
    }

    /// Fila seleccionada actual (según modo/query).
    fn selected_row(&self) -> Option<RowItem> {
        match self.mode {
            Mode::Folder => self
                .folder_view
                .get(self.folder_selected)
                .map(RowItem::from_entry),
            Mode::Search => {
                if self.state.query().is_empty() {
                    self.recents
                        .get(self.recents_selected)
                        .map(RowItem::from_hit)
                } else {
                    self.state.selected_hit().map(RowItem::from_hit)
                }
            }
        }
    }

    /// Asegura el contenido de vista previa para la fila seleccionada.
    fn ensure_preview(&mut self, ctx: &egui::Context) {
        let Some(row) = self.selected_row() else {
            self.preview_key.clear();
            self.preview_pane = PreviewPane::Empty;
            return;
        };
        if self.preview_key == row.path {
            return;
        }
        self.preview_key = row.path.clone();
        if row.is_dir {
            let children = self.index.children_of(&row.path);
            let total = children.len();
            self.preview_pane = PreviewPane::Folder { children, total };
            return;
        }
        self.preview_pane =
            match preview::load_file_preview(Path::new(&row.path), &row.name, PREVIEW_MAX_BYTES) {
                PreviewData::Text { text, truncated } => PreviewPane::Text { text, truncated },
                PreviewData::Image {
                    width,
                    height,
                    rgba,
                } => {
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [width as usize, height as usize],
                        &rgba,
                    );
                    let texture = ctx.load_texture(
                        format!("spotlite-preview-{}", row.path),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    PreviewPane::Image {
                        texture,
                        width,
                        height,
                    }
                }
                PreviewData::Pdf => PreviewPane::Pdf,
                PreviewData::App => PreviewPane::App,
                PreviewData::Empty => PreviewPane::Empty,
                PreviewData::Binary => PreviewPane::Binary,
                PreviewData::Unreadable(msg) => PreviewPane::Unreadable(msg),
            };
    }

    fn copy_calc_result(&mut self, formatted: &str) {
        match platform::copy_to_clipboard(formatted) {
            Ok(()) => self.set_status(format!("Resultado copiado: {formatted}")),
            Err(e) => self.set_status(format!("Error al copiar: {e}")),
        }
    }

    fn open_actions(&mut self) {
        if self.show_actions {
            self.close_actions();
            return;
        }
        let Some(row) = self.selected_row() else {
            self.set_status("Selecciona un archivo o carpeta primero");
            return;
        };
        self.action_target = Some(row);
        self.actions_prev_query = std::mem::take(&mut self.query_input);
        self.action_selected = 0;
        self.pending_confirm = None;
        self.show_actions = true;
        self.show_filters = false;
        self.show_settings = false;
        self.focus_frames = 2;
    }

    fn close_actions(&mut self) {
        if !self.show_actions && self.pending_confirm.is_none() {
            return;
        }
        self.show_actions = false;
        self.pending_confirm = None;
        self.query_input = std::mem::take(&mut self.actions_prev_query);
        self.action_selected = 0;
        self.focus_frames = 2;
    }

    fn available_actions(&self) -> Vec<ActionEntry> {
        let Some(target) = &self.action_target else {
            return Vec::new();
        };
        let filter = self.query_input.trim().to_lowercase();
        let mut list: Vec<ActionEntry> = Vec::new();
        let mut push = |title: &str, description: &str, kind: ActionKind| {
            if filter.is_empty()
                || title.to_lowercase().contains(&filter)
                || description.to_lowercase().contains(&filter)
            {
                list.push(ActionEntry {
                    title: title.to_string(),
                    description: description.to_string(),
                    kind,
                });
            }
        };
        if target.is_dir {
            push(
                "Abrir carpeta",
                "Entrar a la carpeta en modo Carpetas",
                ActionKind::Open,
            );
        } else {
            push(
                "Abrir",
                "Abrir con la aplicación predeterminada",
                ActionKind::Open,
            );
        }
        push(
            "Revelar en Explorador",
            "Seleccionar el elemento en una ventana del Explorador",
            ActionKind::Reveal,
        );
        push(
            "Copiar ruta",
            "Copiar la ruta completa al portapapeles",
            ActionKind::CopyPath,
        );
        push(
            "Copiar nombre",
            "Copiar sólo el nombre del archivo o carpeta",
            ActionKind::CopyName,
        );
        let terminal_dir = if target.is_dir {
            target.path.clone()
        } else {
            parent_dir(&target.path).to_string()
        };
        push(
            "Abrir terminal aquí",
            &format!("Abrir Windows Terminal / cmd en {terminal_dir}"),
            ActionKind::OpenTerminal,
        );
        push(
            "Mover a papelera",
            "Mover a la Papelera de Reciclaje (pide confirmación)",
            ActionKind::Trash,
        );
        for (index, cmd) in self.custom_commands.iter().enumerate() {
            push(
                &cmd.name,
                &format!("Receta: {}", cmd.template),
                ActionKind::Custom(index),
            );
        }
        list
    }

    fn trigger_action(&mut self, kind: ActionKind, ctx: &egui::Context) {
        let Some(target) = self.action_target.clone() else {
            return;
        };
        match kind {
            ActionKind::Open => {
                self.close_actions();
                if target.is_dir {
                    self.enter_folder_from_search(&target.path);
                } else {
                    match platform::open_path(&target.path) {
                        Ok(()) => {
                            self.record_open(&target.path, "");
                            self.hide_window(ctx);
                        }
                        Err(e) => self.set_status(format!("Error al abrir: {e}")),
                    }
                }
            }
            ActionKind::Reveal => {
                self.close_actions();
                match platform::reveal_in_explorer(&target.path) {
                    Ok(()) => self.hide_window(ctx),
                    Err(e) => self.set_status(format!("Error al revelar: {e}")),
                }
            }
            ActionKind::CopyPath => {
                match platform::copy_to_clipboard(&target.path) {
                    Ok(()) => self.set_status("Path copiado al portapapeles"),
                    Err(e) => self.set_status(format!("Error al copiar: {e}")),
                }
                self.close_actions();
            }
            ActionKind::CopyName => {
                match platform::copy_to_clipboard(&target.name) {
                    Ok(()) => self.set_status("Nombre copiado al portapapeles"),
                    Err(e) => self.set_status(format!("Error al copiar: {e}")),
                }
                self.close_actions();
            }
            ActionKind::OpenTerminal => {
                let dir = if target.is_dir {
                    target.path.clone()
                } else {
                    parent_dir(&target.path).to_string()
                };
                match platform::open_terminal_at(&dir) {
                    Ok(()) => {
                        self.close_actions();
                        self.hide_window(ctx);
                    }
                    Err(e) => {
                        self.close_actions();
                        self.set_status(format!("Error al abrir terminal: {e}"));
                    }
                }
            }
            ActionKind::Trash => {
                self.pending_confirm = Some(PendingConfirm {
                    title: "Mover a la papelera".to_string(),
                    detail: target.path.clone(),
                    warning: "Va a la Papelera de Reciclaje (se puede restaurar). El índice se actualiza al reindexar.".to_string(),
                    kind: ConfirmKind::Trash {
                        path: target.path.clone(),
                        name: target.name.clone(),
                    },
                });
            }
            ActionKind::Custom(index) => {
                if let Some(cmd) = self.custom_commands.get(index).cloned() {
                    let expanded = match cmd.expand(&ActionTarget {
                        path: &target.path,
                        name: &target.name,
                        is_dir: target.is_dir,
                    }) {
                        Ok(expanded) => expanded,
                        Err(e) => {
                            self.set_status(format!("Receta no ejecutable: {e}"));
                            return;
                        }
                    };
                    self.pending_confirm = Some(PendingConfirm {
                        title: format!("Ejecutar receta: {}", cmd.name),
                        detail: expanded.clone(),
                        warning: "Se ejecutará con cmd /C. Revisa el comando antes de confirmar."
                            .to_string(),
                        kind: ConfirmKind::RunCommand {
                            template: cmd.template,
                            expanded,
                        },
                    });
                }
            }
        }
    }

    fn run_confirm(&mut self, ctx: &egui::Context, confirm: PendingConfirm) {
        self.pending_confirm = None;
        match confirm.kind {
            ConfirmKind::Trash { path, name } => match platform::move_to_trash(&path) {
                Ok(()) => {
                    self.close_actions();
                    self.set_status(format!(
                        "{name} movido a la papelera · reindexa para actualizar el índice"
                    ));
                }
                Err(e) => {
                    self.close_actions();
                    self.set_status(format!("Error al mover a papelera: {e}"));
                }
            },
            ConfirmKind::RunCommand { template, expanded } => {
                match platform::spawn_command(&expanded) {
                    Ok(()) => {
                        self.close_actions();
                        self.set_status(format!("Receta ejecutada: {template}"));
                        self.hide_window(ctx);
                    }
                    Err(e) => {
                        self.close_actions();
                        self.set_status(format!("Error al ejecutar receta: {e}"));
                    }
                }
            }
        }
    }

    fn handle_actions_keys(
        &mut self,
        ctx: &egui::Context,
        enter: bool,
        reveal_enter: bool,
        down: bool,
        up: bool,
        escape: bool,
    ) {
        if let Some(confirm) = self.pending_confirm.clone() {
            if escape {
                self.pending_confirm = None;
            } else if enter || reveal_enter {
                self.run_confirm(ctx, confirm);
            }
            return;
        }
        if escape {
            self.close_actions();
            return;
        }
        let entries = self.available_actions();
        let len = entries.len();
        if down && len > 0 {
            self.action_selected = (self.action_selected + 1) % len;
        }
        if up && len > 0 {
            self.action_selected = (self.action_selected + len - 1) % len;
        }
        if (enter || reveal_enter) && len > 0 {
            let index = self.action_selected.min(len - 1);
            let kind = entries[index].kind.clone();
            self.trigger_action(kind, ctx);
        }
    }

    /// Pide la siguiente página de resultados (el doble del límite actual) si
    /// el índice reportó más coincidencias que las que se muestran.
    fn request_more(&mut self) {
        if self.loading_more || self.state.loading() {
            return;
        }
        let shown = self.state.hits().len();
        let total = self.state.total().min(MAX_WINDOW_RESULTS);
        if shown >= total || total == 0 {
            return;
        }
        let next = self
            .result_limit
            .saturating_mul(2)
            .max(shown + 50)
            .min(total)
            .max(shown + 1);
        if next <= shown {
            return;
        }
        self.result_limit = next;
        self.loading_more = true;
        let generation = self.state.generation();
        let query = self.state.query().to_string();
        self.spawn_search(generation, query, next, true, false);
    }

    fn set_status(&mut self, message: impl Into<String>) {
        self.status = Some((message.into(), Instant::now()));
    }

    /// Lanza el reindexado completo en un hilo de fondo. El resultado llega por
    /// `reindex_rx` y se aplica en `logic`; el índice actual no se toca hasta
    /// que el snapshot nuevo quedó escrito.
    fn spawn_reindex(&mut self) {
        if self.reindexing {
            return;
        }
        self.reindexing = true;
        self.reindex_started = Some(Instant::now());
        self.reindex_progress = Some(ReindexProgress::new("Preparando reindexado…", 0, 0, 0, ""));
        let settings = self.exclusions.clone();
        let snapshot_path = self.snapshot_path.clone();
        let fallback_root = default_index_root();
        let tx = self.reindex_tx.clone();
        let ctx = self.ctx.clone();
        let progress_tx = tx.clone();
        let progress_ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("spotlite-reindex".into())
            .spawn(move || {
                let msg = run_reindex_with_progress(
                    &settings,
                    &snapshot_path,
                    fallback_root.as_deref(),
                    move |progress| {
                        let _ = progress_tx.send(ReindexMsg::Progress {
                            phase: progress.phase,
                            dirs: progress.dirs,
                            entries: progress.entries,
                            excluded: progress.excluded,
                            current_dir: progress.current_dir,
                        });
                        progress_ctx.request_repaint();
                    },
                );
                let _ = tx.send(msg);
                ctx.request_repaint();
            });
        if let Err(e) = spawned {
            self.reindexing = false;
            self.reindex_started = None;
            self.reindex_progress = None;
            self.set_status(format!("No se pudo iniciar el reindexado: {e}"));
        }
    }

    /// Consulta `latest.json` de GitHub Releases en un hilo de fondo.
    fn spawn_update_check(&mut self) {
        if matches!(
            self.update_phase,
            UpdatePhase::Checking | UpdatePhase::Downloading
        ) {
            return;
        }
        self.update_phase = UpdatePhase::Checking;
        let tx = self.update_tx.clone();
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("spotlite-update-check".into())
            .spawn(move || {
                let result = updater::check_for_update();
                let _ = tx.send(UpdateMsg::Checked(result));
                ctx.request_repaint();
            });
        if let Err(e) = spawned {
            self.update_phase = UpdatePhase::Error(format!("No se pudo iniciar la búsqueda: {e}"));
        }
    }

    /// Descarga en streaming, verifica SHA-256 y aplica la actualización en un hilo de fondo.
    fn spawn_update_download(&mut self, manifest: UpdateManifest) {
        if matches!(
            self.update_phase,
            UpdatePhase::Checking | UpdatePhase::Downloading
        ) {
            return;
        }
        self.set_status(format!("Descargando actualización v{}…", manifest.version));
        self.update_phase = UpdatePhase::Downloading;
        let tx = self.update_tx.clone();
        let ctx = self.ctx.clone();
        let forward_args = self.forward_args.clone();
        let spawned = std::thread::Builder::new()
            .name("spotlite-update-download".into())
            .spawn(move || {
                let result = updater::download_update(&manifest, &forward_args);
                let _ = tx.send(UpdateMsg::Downloaded(result));
                ctx.request_repaint();
            });
        if let Err(e) = spawned {
            let message = format!("No se pudo iniciar la descarga: {e}");
            self.set_status(format!("Error al actualizar: {message}"));
            self.update_phase = UpdatePhase::Error(message);
        }
    }

    fn dismiss_update_dialog(&mut self) {
        let was_whats_new = matches!(self.update_dialog, Some(UpdateDialog::WhatsNew(_)));
        if was_whats_new {
            updater::clear_pending_whats_new();
        }
        let (dialog, pending) =
            dialog_after_dismiss(was_whats_new, self.pending_update_dialog.take());
        self.update_dialog = dialog;
        self.pending_update_dialog = pending;
    }

    /// Registra apertura + elección para el ranking aprendido y persiste el
    /// estado de forma atómica (best-effort: un fallo solo se loguea).
    fn record_open(&self, path: &str, query: &str) {
        let now = unix_now();
        let snapshot = {
            let mut guard = match self.frecency.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.record_launch(path, now);
            guard.record_choice(query, path, now);
            guard.prune(now, FRECENCY_MAX_KEYS, FRECENCY_MAX_AFFINITIES);
            guard.clone()
        };
        if let Err(e) = snapshot.save_atomic(&self.frecency_path) {
            crate::app_log!(
                "spotlite: no se pudo guardar frecency en {}: {e}",
                self.frecency_path.display()
            );
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        if self.visible {
            return;
        }
        self.visible = true;
        self.focus_frames = 3;
        self.refresh_recents();
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn hide_window(&mut self, ctx: &egui::Context) {
        if !self.visible {
            return;
        }
        self.visible = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn toggle_visible(&mut self, ctx: &egui::Context) {
        if self.visible {
            self.hide_window(ctx);
        } else {
            self.show_window(ctx);
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if self.update_dialog.is_some() {
            let escape = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
            // Descarta texto y atajos globales, pero deja pasar navegación
            // inocua (Tab/Enter/flechas/etc.) para el modal.
            ctx.input_mut(|input| {
                input.events.retain(|event| match event {
                    egui::Event::Text(_) => false,
                    egui::Event::Key { key, .. } => modal_key_can_pass(key),
                    _ => true,
                });
            });
            if escape {
                self.dismiss_update_dialog();
            }
            return;
        }
        let panels_open = self.show_filters || self.show_settings || self.show_actions;
        let folder_arrows =
            self.mode == Mode::Folder && self.query_input.is_empty() && !panels_open;
        let recent_folder_arrow =
            self.mode == Mode::Search && self.query_input.is_empty() && !panels_open;
        let (reveal_enter, enter, copy, down, up, escape, tab, alt_up, left, right) = ctx
            .input_mut(|input| {
                let reveal_enter =
                    input.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Enter);
                let enter = input.consume_key(Modifiers::NONE, Key::Enter);
                let copy = input.consume_key(Modifiers::CTRL, Key::C);
                let down = input.consume_key(Modifiers::NONE, Key::ArrowDown);
                let up = input.consume_key(Modifiers::NONE, Key::ArrowUp);
                let escape = input.consume_key(Modifiers::NONE, Key::Escape);
                let tab = input.consume_key(Modifiers::NONE, Key::Tab);
                let alt_up = input.consume_key(Modifiers::ALT, Key::ArrowUp);
                let left = folder_arrows && input.consume_key(Modifiers::NONE, Key::ArrowLeft);
                let right = (folder_arrows || recent_folder_arrow)
                    && input.consume_key(Modifiers::NONE, Key::ArrowRight);
                (
                    reveal_enter,
                    enter,
                    copy,
                    down,
                    up,
                    escape,
                    tab,
                    alt_up,
                    left,
                    right,
                )
            });

        if tab && !panels_open {
            self.set_mode(match self.mode {
                Mode::Search => Mode::Folder,
                Mode::Folder => Mode::Search,
            });
        }

        if self.show_actions {
            self.handle_actions_keys(ctx, enter, reveal_enter, down, up, escape);
            return;
        }

        if escape {
            if self.show_filters {
                self.show_filters = false;
            } else if self.show_settings {
                self.show_settings = false;
            } else if self.mode == Mode::Folder {
                if self.query_input.is_empty() {
                    self.hide_window(ctx);
                } else {
                    self.query_input.clear();
                    self.folder_query.clear();
                    self.refresh_folder_filter();
                    self.folder_selected = 0;
                }
            } else if self.state.escape() {
                self.hide_window(ctx);
            } else {
                self.query_input.clear();
                self.cancel_search();
                self.refresh_recents();
                self.recents_selected = 0;
                self.scroll_to_selected = true;
            }
        }
        if panels_open {
            return;
        }

        if down {
            match self.mode {
                Mode::Folder => {
                    let len = self.folder_view.len();
                    if len > 0 {
                        self.folder_selected = (self.folder_selected + 1) % len;
                        self.scroll_to_selected = true;
                    }
                }
                Mode::Search if self.state.query().is_empty() => {
                    let len = self.recents.len();
                    if len > 0 {
                        self.recents_selected = (self.recents_selected + 1) % len;
                        self.scroll_to_selected = true;
                    }
                }
                Mode::Search => {
                    let len = self.state.hits().len();
                    if len > 0 && self.state.selected() + 1 >= len && len < self.state.total() {
                        // Último resultado visible pero hay más páginas: pedir la
                        // siguiente y avanzar a ella cuando llegue.
                        self.advance_after_more = true;
                        if !self.loading_more {
                            self.request_more();
                        }
                    } else {
                        self.state.move_down();
                        self.scroll_to_selected = true;
                    }
                }
            }
        }
        if up {
            match self.mode {
                Mode::Folder => {
                    let len = self.folder_view.len();
                    if len > 0 {
                        self.folder_selected = (self.folder_selected + len - 1) % len;
                        self.scroll_to_selected = true;
                    }
                }
                Mode::Search if self.state.query().is_empty() => {
                    let len = self.recents.len();
                    if len > 0 {
                        self.recents_selected = (self.recents_selected + len - 1) % len;
                        self.scroll_to_selected = true;
                    }
                }
                Mode::Search => {
                    self.state.move_up();
                    self.scroll_to_selected = true;
                }
            }
        }
        if right {
            match self.mode {
                Mode::Folder => self.folder_enter_selected(),
                Mode::Search => {
                    if let Some(hit) = self.recents.get(self.recents_selected).cloned()
                        && hit.is_dir
                    {
                        self.enter_folder_from_search(&hit.path);
                    }
                }
            }
        }
        if left {
            self.folder_back();
        }
        if self.mode == Mode::Folder
            && self.query_input.is_empty()
            && (alt_up || ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Backspace)))
        {
            self.folder_parent();
            return;
        }

        if copy && let Some(row) = self.selected_row() {
            match platform::copy_to_clipboard(&row.path) {
                Ok(()) => self.set_status("Path copiado al portapapeles"),
                Err(e) => self.set_status(format!("Error al copiar: {e}")),
            }
        }
        if reveal_enter && let Some(row) = self.selected_row() {
            match platform::reveal_in_explorer(&row.path) {
                Ok(()) => self.hide_window(ctx),
                Err(e) => self.set_status(format!("Error al revelar: {e}")),
            }
        }
        if enter {
            match self.mode {
                Mode::Folder => {
                    if let Some(entry) = self.folder_view.get(self.folder_selected).cloned() {
                        if self.folder_jump || entry.is_dir {
                            self.folder_navigate(&entry.path);
                        } else {
                            match platform::open_path(&entry.path) {
                                Ok(()) => {
                                    self.hide_window(ctx);
                                }
                                Err(e) => self.set_status(format!("Error al abrir: {e}")),
                            }
                        }
                    }
                }
                Mode::Search => {
                    if self.state.query().is_empty() {
                        if let Some(hit) = self.recents.get(self.recents_selected) {
                            let path = hit.path.clone();
                            if hit.is_dir {
                                self.enter_folder_from_search(&path);
                            } else {
                                match platform::open_path(&path) {
                                    Ok(()) => {
                                        self.record_open(&path, "");
                                        self.hide_window(ctx);
                                    }
                                    Err(e) => self.set_status(format!("Error al abrir: {e}")),
                                }
                            }
                        }
                    } else if self.state.hits().is_empty()
                        && let Some(calc) = spotlite_calc::evaluate(&self.query_input)
                    {
                        self.copy_calc_result(&calc.formatted);
                    } else if let Some(hit) = self.state.selected_hit() {
                        let path = hit.path.clone();
                        if hit.is_dir {
                            self.enter_folder_from_search(&path);
                        } else {
                            let query = self.state.query().to_string();
                            match platform::open_path(&path) {
                                Ok(()) => {
                                    self.record_open(&path, &query);
                                    self.hide_window(ctx);
                                }
                                Err(e) => self.set_status(format!("Error al abrir: {e}")),
                            }
                        }
                    }
                }
            }
        }
    }

    fn draw_search_row(&mut self, ui: &mut egui::Ui) -> Rect {
        let avail_w = ui.available_width();
        let (row_rect, _) = ui.allocate_exact_size(egui::vec2(avail_w, 40.0), Sense::hover());

        // Ícono de lupa dibujado con primitivas.
        {
            let painter = ui.painter();
            let center = egui::pos2(row_rect.left() + 12.0, row_rect.center().y - 1.0);
            painter.circle_stroke(center, 6.0, Stroke::new(1.6, COL_TEXT_DIM));
            painter.line_segment(
                [
                    egui::pos2(center.x + 4.6, center.y + 4.6),
                    egui::pos2(center.x + 9.0, center.y + 9.0),
                ],
                Stroke::new(1.6, COL_TEXT_DIM),
            );
        }

        // Pills Buscar | Carpetas a la derecha.
        let tabs_w = 122.0;
        let tabs_rect = Rect::from_min_size(
            egui::pos2(row_rect.right() - tabs_w - 4.0, row_rect.center().y - 12.0),
            egui::vec2(tabs_w, 24.0),
        );
        let pill_w = 57.0;
        let pill_gap = 8.0;
        if !self.show_actions {
            for (idx, (mode, label, id)) in [
                (Mode::Search, "Buscar", "mode-search"),
                (Mode::Folder, "Carpetas", "mode-folder"),
            ]
            .into_iter()
            .enumerate()
            {
                let rect = Rect::from_min_size(
                    egui::pos2(
                        tabs_rect.left() + idx as f32 * (pill_w + pill_gap),
                        tabs_rect.top(),
                    ),
                    egui::vec2(pill_w, tabs_rect.height()),
                );
                let active = self.mode == mode;
                let painter = ui.painter().clone();
                if active {
                    painter.rect_filled(rect, 6.0, COL_SELECTED);
                }
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(11.5),
                    if active { COL_TEXT } else { COL_TEXT_DIM },
                );
                let response = ui.interact(rect, ui.scope_id().with(id), Sense::click());
                if response.clicked() {
                    self.set_mode(mode);
                }
            }
        }

        let input_right = if self.show_actions {
            row_rect.right()
        } else {
            tabs_rect.left() - 6.0
        };
        let input_rect = Rect::from_min_max(
            egui::pos2(row_rect.left() + 28.0, row_rect.top()),
            egui::pos2(input_right, row_rect.bottom()),
        );
        let placeholder = if self.show_actions {
            "Filtrar acciones…"
        } else {
            match self.mode {
                Mode::Search => "Buscar archivos y carpetas…",
                Mode::Folder => "Filtrar esta carpeta… o pegá una ruta C:\\",
            }
        };
        let output = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(input_rect)
                    .layout(egui::Layout::left_to_right(Align::Center)),
                |ui| {
                    egui::TextEdit::singleline(&mut self.query_input)
                        .id_salt("spotlite-search")
                        .hint_text(RichText::new(placeholder).color(COL_TEXT_DIM))
                        .font(FontId::proportional(21.0))
                        .text_color(COL_TEXT)
                        .frame(egui::Frame::NONE)
                        .margin(egui::Margin::ZERO)
                        .desired_width(input_rect.width())
                        .show(ui)
                },
            )
            .inner;

        if output.response.changed() {
            let query = self.query_input.clone();
            if self.show_actions {
                self.action_selected = 0;
            } else {
                self.preview_key.clear();
                match self.mode {
                    Mode::Search => {
                        self.search_query = query.clone();
                        let effective = effective_search_query(&query);
                        self.state.set_query(&effective);
                        self.result_limit = INITIAL_RESULTS;
                        self.loading_more = false;
                        self.advance_after_more = false;
                        if effective != query.trim() {
                            self.set_status(format!("Interpretado como: {effective}"));
                        }
                        if self.state.query().is_empty() {
                            self.cancel_search();
                            self.refresh_recents();
                            self.recents_selected = 0;
                        } else {
                            let generation = self.state.generation();
                            self.spawn_search(generation, effective, INITIAL_RESULTS, false, true);
                        }
                    }
                    Mode::Folder => {
                        self.folder_query = query;
                        self.folder_selected = 0;
                        self.refresh_folder_filter();
                    }
                }
            }
            self.scroll_to_selected = true;
        }
        if !output.response.has_focus()
            && should_refocus_search(
                self.show_filters,
                self.show_settings,
                self.update_dialog.is_some(),
            )
        {
            output.response.request_focus();
        }
        row_rect
    }

    fn draw_filters_panel(&mut self, ui: &mut egui::Ui, panel_rect: Rect) {
        ui.scope_builder(egui::UiBuilder::new().max_rect(panel_rect), |ui| {
            ui.set_clip_rect(panel_rect);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 3.0);
            ui.label(
                RichText::new("Exclusiones — qué no indexar")
                    .size(15.5)
                    .color(COL_TEXT),
            );
            ui.add_space(4.0);
            for category in Category::ALL {
                let mut checked = self.exclusions.is_enabled(category);
                let response = ui.add(egui::Checkbox::new(
                    &mut checked,
                    RichText::new(category.label()).size(13.0).color(COL_TEXT),
                ));
                if response.changed() && filters::toggle(&mut self.exclusions, category, checked) {
                    self.filters_dirty = true;
                    if let Err(e) = self.exclusions.save_atomic(&self.exclusions_path) {
                        crate::app_log!(
                            "spotlite: no se pudo guardar exclusiones en {}: {e}",
                            self.exclusions_path.display()
                        );
                    }
                }
                ui.label(
                    RichText::new(category.description())
                        .size(10.5)
                        .color(COL_TEXT_DIM),
                );
                ui.add_space(3.0);
            }
            ui.add_space(4.0);
            if self.reindexing {
                self.draw_reindex_progress(ui, 46);
                ui.add_space(2.0);
            }
            ui.horizontal(|ui| {
                let can_reindex = !self.reindexing;
                if ui
                    .add_enabled(can_reindex, egui::Button::new("Reindexar ahora"))
                    .clicked()
                {
                    self.spawn_reindex();
                }
                if ui.button("Cerrar").clicked() {
                    self.show_filters = false;
                }
            });
        });
    }

    /// Tiempo transcurrido del reindexado en curso (cero si no hay ninguno).
    fn reindex_elapsed(&self) -> Duration {
        self.reindex_started
            .map_or(Duration::ZERO, |started| started.elapsed())
    }

    /// Feedback visible del reindexado en curso: `Spinner` + fase + contadores +
    /// tiempo transcurrido + ruta actual truncada. No dibuja nada si no se
    /// está reindexando.
    fn draw_reindex_progress(&self, ui: &mut egui::Ui, max_dir_chars: usize) {
        if !self.reindexing {
            return;
        }
        let elapsed = self.reindex_elapsed();
        let phase = self
            .reindex_progress
            .as_ref()
            .map(|progress| progress.phase.clone())
            .unwrap_or_else(|| "Reindexando…".to_string());
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(14.0));
            ui.vertical(|ui| {
                ui.label(RichText::new(phase).size(12.0).color(COL_ACCENT));
                let detail = match &self.reindex_progress {
                    Some(progress) => progress_detail_text(progress, elapsed, max_dir_chars),
                    None => format!("{} s", elapsed.as_secs()),
                };
                ui.label(RichText::new(detail).size(11.0).color(COL_TEXT_DIM));
            });
        });
    }

    fn draw_results(&mut self, ui: &mut egui::Ui, list_rect: Rect) {
        let query = self.state.query().to_string();
        if query.is_empty() {
            self.draw_recents(ui, list_rect);
            return;
        }

        let mut rows_rect = list_rect;
        let calc = spotlite_calc::evaluate(&query);
        if let Some(calc) = &calc {
            let card_rect = Rect::from_min_size(list_rect.min, egui::vec2(list_rect.width(), 54.0));
            let painter = ui.painter().with_clip_rect(card_rect);
            painter.rect_filled(
                card_rect.shrink2(egui::vec2(0.0, 1.0)),
                CornerRadius::same(8),
                COL_HOVER,
            );
            painter.rect_stroke(
                card_rect.shrink2(egui::vec2(0.0, 1.0)),
                CornerRadius::same(8),
                Stroke::new(1.0, COL_SELECTED),
                egui::StrokeKind::Inside,
            );
            painter.text(
                egui::pos2(card_rect.left() + 14.0, card_rect.center().y),
                Align2::LEFT_CENTER,
                "=",
                FontId::proportional(22.0),
                COL_TEXT_DIM,
            );
            painter.text(
                egui::pos2(card_rect.left() + 38.0, card_rect.center().y - 8.0),
                Align2::LEFT_CENTER,
                &calc.formatted,
                FontId::proportional(21.0),
                COL_ACCENT,
            );
            painter.text(
                egui::pos2(card_rect.left() + 38.0, card_rect.center().y + 13.0),
                Align2::LEFT_CENTER,
                "Enter o clic para copiar el resultado",
                FontId::proportional(10.5),
                COL_TEXT_DIM,
            );
            let response = ui.interact(
                card_rect,
                ui.scope_id().with("spotlite-calc-card"),
                Sense::click(),
            );
            if response.clicked() {
                let formatted = calc.formatted.clone();
                self.copy_calc_result(&formatted);
            }
            rows_rect.min.y += 62.0;
        }

        let hits = self.state.hits_handle();
        if hits.is_empty() {
            if self.state.loading() {
                ui.painter().text(
                    egui::pos2(rows_rect.center().x, rows_rect.top() + 28.0),
                    Align2::CENTER_TOP,
                    "Buscando…",
                    FontId::proportional(14.0),
                    COL_TEXT_DIM,
                );
            } else if calc.is_none() {
                ui.painter().text(
                    egui::pos2(rows_rect.center().x, rows_rect.top() + 28.0),
                    Align2::CENTER_TOP,
                    "Sin resultados",
                    FontId::proportional(14.0),
                    COL_TEXT_DIM,
                );
            }
            return;
        }

        let selected = self.state.selected();
        let total = self.state.total();
        let row_stride = ROW_HEIGHT + ROW_SPACING;
        let mut scroll_to_selected = self.scroll_to_selected;
        let mut clicked: Option<usize> = None;
        let list_width = rows_rect.width();
        let output = ui
            .scope_builder(egui::UiBuilder::new().max_rect(rows_rect), |ui| {
                ui.spacing_mut().item_spacing.y = ROW_SPACING;
                let output = egui::ScrollArea::vertical()
                    .id_salt("spotlite-results")
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_HEIGHT, hits.len(), |ui, range| {
                        let width = (list_width - 6.0).max(0.0);
                        if scroll_to_selected && !hits.is_empty() {
                            let y = ui.max_rect().top()
                                + (selected as f32 - range.start as f32) * row_stride;
                            ui.scroll_to_rect(
                                Rect::from_min_size(
                                    egui::pos2(ui.max_rect().left(), y),
                                    egui::vec2(width, ROW_HEIGHT),
                                ),
                                Some(Align::Center),
                            );
                            scroll_to_selected = false;
                        }
                        for index in range {
                            let row = RowItem::from_hit(&hits[index]);
                            let is_selected = index == selected;
                            let response = draw_row(ui, &row, &query, is_selected, width);
                            if response.clicked() {
                                clicked = Some(index);
                            }
                        }
                    });
                if hits.len() < total && !self.loading_more {
                    let offset = output.state.clamped_offset().y;
                    let viewport_h = output.inner_rect.height();
                    let content_h = output.content_size.y;
                    if content_h > 0.0 && offset + viewport_h >= content_h - row_stride * 3.0 {
                        self.request_more();
                    }
                }
                output
            })
            .inner;
        let _ = output;
        self.scroll_to_selected = false;

        if let Some(index) = clicked
            && let Some(hit) = hits.get(index)
        {
            let ctx = ui.ctx().clone();
            let path = hit.path.clone();
            if hit.is_dir {
                self.enter_folder_from_search(&path);
            } else {
                match platform::open_path(&path) {
                    Ok(()) => {
                        self.record_open(&path, &query);
                        self.hide_window(&ctx);
                    }
                    Err(e) => self.set_status(format!("Error al abrir: {e}")),
                }
            }
        }
    }

    fn draw_recents(&mut self, ui: &mut egui::Ui, list_rect: Rect) {
        let rows = self.recents.clone();
        if rows.is_empty() {
            ui.painter().text(
                egui::pos2(list_rect.center().x, list_rect.top() + 36.0),
                Align2::CENTER_TOP,
                "Escribe para buscar archivos y carpetas",
                FontId::proportional(14.0),
                COL_TEXT_DIM,
            );
            return;
        }
        let header_h = 20.0;
        ui.painter().text(
            egui::pos2(list_rect.left() + 4.0, list_rect.top() + 2.0),
            Align2::LEFT_TOP,
            "Recientes",
            FontId::proportional(11.0),
            COL_TEXT_DIM,
        );
        let list_rect = Rect::from_min_max(
            egui::pos2(list_rect.left(), list_rect.top() + header_h),
            list_rect.max,
        );
        let selected = self.recents_selected;
        let row_stride = ROW_HEIGHT + ROW_SPACING;
        let mut scroll_to_selected = self.scroll_to_selected;
        let mut clicked: Option<usize> = None;
        let list_width = list_rect.width();
        ui.scope_builder(egui::UiBuilder::new().max_rect(list_rect), |ui| {
            ui.spacing_mut().item_spacing.y = ROW_SPACING;
            let _ = egui::ScrollArea::vertical()
                .id_salt("spotlite-recents")
                .auto_shrink([false, false])
                .show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
                    let width = (list_width - 6.0).max(0.0);
                    if scroll_to_selected && !rows.is_empty() {
                        let y = ui.max_rect().top()
                            + (selected as f32 - range.start as f32) * row_stride;
                        ui.scroll_to_rect(
                            Rect::from_min_size(
                                egui::pos2(ui.max_rect().left(), y),
                                egui::vec2(width, ROW_HEIGHT),
                            ),
                            Some(Align::Center),
                        );
                        scroll_to_selected = false;
                    }
                    for index in range {
                        let row = RowItem::from_hit(&rows[index]);
                        let response = draw_row(ui, &row, "", index == selected, width);
                        if response.clicked() {
                            clicked = Some(index);
                        }
                    }
                });
        });
        self.scroll_to_selected = false;
        if let Some(index) = clicked
            && let Some(hit) = rows.get(index)
        {
            let ctx = ui.ctx().clone();
            let path = hit.path.clone();
            if hit.is_dir {
                self.enter_folder_from_search(&path);
            } else {
                match platform::open_path(&path) {
                    Ok(()) => {
                        self.record_open(&path, "");
                        self.hide_window(&ctx);
                    }
                    Err(e) => self.set_status(format!("Error al abrir: {e}")),
                }
            }
        }
    }

    fn draw_folder_view(&mut self, ui: &mut egui::Ui, list_rect: Rect) {
        if self.folder_view.is_empty() {
            let (message, hint) = match self.folder_note {
                Some(FolderNote::NotFound) => (
                    "Ruta no encontrada",
                    "Revisa la ruta o usa Tab para buscar en todo el equipo",
                ),
                Some(FolderNote::Empty) => ("Carpeta vacía", ""),
                Some(FolderNote::NoResults) => (
                    "Sin resultados en esta carpeta",
                    "El filtro local no mira subcarpetas · Tab busca en todo el equipo",
                ),
                None => ("Carpeta vacía", ""),
            };
            ui.painter().text(
                egui::pos2(list_rect.center().x, list_rect.top() + 28.0),
                Align2::CENTER_TOP,
                message,
                FontId::proportional(14.0),
                COL_TEXT_DIM,
            );
            if !hint.is_empty() {
                ui.painter().text(
                    egui::pos2(list_rect.center().x, list_rect.top() + 50.0),
                    Align2::CENTER_TOP,
                    hint,
                    FontId::proportional(11.0),
                    COL_TEXT_DIM,
                );
            }
            return;
        }
        let selected = self.folder_selected;
        let query = self.folder_query.clone();
        let row_stride = ROW_HEIGHT + ROW_SPACING;
        let mut scroll_to_selected = self.scroll_to_selected;
        let mut clicked: Option<usize> = None;
        let list_width = list_rect.width();
        {
            let view = &self.folder_view;
            ui.scope_builder(egui::UiBuilder::new().max_rect(list_rect), |ui| {
                ui.spacing_mut().item_spacing.y = ROW_SPACING;
                let _ = egui::ScrollArea::vertical()
                    .id_salt("spotlite-folder")
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_HEIGHT, view.len(), |ui, range| {
                        let width = (list_width - 6.0).max(0.0);
                        if scroll_to_selected && !view.is_empty() {
                            let y = ui.max_rect().top()
                                + (selected as f32 - range.start as f32) * row_stride;
                            ui.scroll_to_rect(
                                Rect::from_min_size(
                                    egui::pos2(ui.max_rect().left(), y),
                                    egui::vec2(width, ROW_HEIGHT),
                                ),
                                Some(Align::Center),
                            );
                            scroll_to_selected = false;
                        }
                        for index in range {
                            let row = RowItem::from_entry(&view[index]);
                            let response = draw_row(ui, &row, &query, index == selected, width);
                            if response.clicked() {
                                clicked = Some(index);
                            }
                        }
                    });
            });
        }
        self.scroll_to_selected = false;
        if let Some(index) = clicked
            && let Some(entry) = self.folder_view.get(index).cloned()
        {
            if self.folder_jump || entry.is_dir {
                self.folder_navigate(&entry.path);
            } else {
                let ctx = ui.ctx().clone();
                match platform::open_path(&entry.path) {
                    Ok(()) => self.hide_window(&ctx),
                    Err(e) => self.set_status(format!("Error al abrir: {e}")),
                }
            }
        }
    }

    fn draw_breadcrumb(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let crumbs = view::breadcrumb(&self.folder_path);
        let painter = ui.painter().with_clip_rect(rect);
        let mut x = rect.left() + 2.0;
        let font = FontId::proportional(11.5);
        let mut go: Option<String> = None;
        for (idx, (label, full)) in crumbs.iter().enumerate() {
            if idx > 0 {
                painter.text(
                    egui::pos2(x + 4.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    ">",
                    FontId::proportional(13.0),
                    COL_TEXT_DIM,
                );
                x += 14.0;
            }
            let galley = painter.layout_no_wrap(label.clone(), font.clone(), COL_TEXT_DIM);
            let w = galley.size().x;
            if x + w > rect.right() - 4.0 {
                break;
            }
            let text_rect =
                Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(w, rect.height()));
            let response = ui
                .interact(
                    text_rect,
                    ui.scope_id().with(("spotlite-crumb", idx)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let color = if idx + 1 == crumbs.len() {
                COL_TEXT
            } else if response.hovered() {
                COL_ACCENT
            } else {
                COL_TEXT_DIM
            };
            let galley = painter.layout_no_wrap(label.clone(), font.clone(), color);
            painter.galley(
                egui::pos2(x, rect.center().y - galley.size().y / 2.0),
                galley,
                color,
            );
            if response.clicked() {
                go = Some(full.clone());
            }
            x += w + 8.0;
        }
        if let Some(path) = go {
            self.folder_navigate(&path);
        }
    }

    fn draw_preview(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, rect: Rect) {
        self.ensure_preview(ctx);
        let Some(row) = self.selected_row() else {
            return;
        };
        let painter = ui.painter().with_clip_rect(rect);
        painter.line_segment(
            [
                egui::pos2(rect.left() - PREVIEW_GAP / 2.0, rect.top()),
                egui::pos2(rect.left() - PREVIEW_GAP / 2.0, rect.bottom()),
            ],
            Stroke::new(1.0, COL_SEPARATOR),
        );
        let left = rect.left() + 4.0;
        let max_w = rect.width() - 8.0;
        let title = truncate_chars(&row.name, 36);
        let font_title = FontId::proportional(13.5);
        let galley = painter.layout_no_wrap(title, font_title, COL_TEXT);
        painter.galley(egui::pos2(left, rect.top() + 2.0), galley, COL_TEXT);
        let type_label = view::type_label(row.is_dir, &row.name, &row.path);
        painter.text(
            egui::pos2(left, rect.top() + 24.0),
            Align2::LEFT_TOP,
            type_label,
            FontId::proportional(11.0),
            COL_ACCENT,
        );
        let mut y = rect.top() + 42.0;
        if !row.is_dir && row.size > 0 {
            painter.text(
                egui::pos2(left, y),
                Align2::LEFT_TOP,
                format!("Tamaño: {}", view::format_size(row.size)),
                FontId::proportional(10.5),
                COL_TEXT_DIM,
            );
            y += 14.0;
        }
        if let Some(date) = view::format_date(row.mtime) {
            painter.text(
                egui::pos2(left, y),
                Align2::LEFT_TOP,
                format!("Modificado: {date}"),
                FontId::proportional(10.5),
                COL_TEXT_DIM,
            );
            y += 14.0;
        }
        if row.is_dir
            && let PreviewPane::Folder { total, .. } = &self.preview_pane
        {
            painter.text(
                egui::pos2(left, y),
                Align2::LEFT_TOP,
                format!("{total} elemento(s)"),
                FontId::proportional(10.5),
                COL_TEXT_DIM,
            );
            y += 14.0;
        }
        let path_lines = wrap_chars(&row.path, 34, 2);
        for line in &path_lines {
            painter.text(
                egui::pos2(left, y),
                Align2::LEFT_TOP,
                line,
                FontId::proportional(10.0),
                COL_TEXT_DIM,
            );
            y += 13.0;
        }
        y += 6.0;
        painter.line_segment(
            [egui::pos2(left, y), egui::pos2(left + max_w, y)],
            Stroke::new(1.0, COL_SEPARATOR),
        );
        y += 8.0;
        let body_top = y;
        let body_h = (rect.bottom() - body_top).max(0.0);

        match &self.preview_pane {
            PreviewPane::Empty => {
                painter.text(
                    egui::pos2(left, body_top),
                    Align2::LEFT_TOP,
                    "Archivo vacío",
                    FontId::proportional(11.0),
                    COL_TEXT_DIM,
                );
            }
            PreviewPane::Text { text, truncated } => {
                let mut ty = body_top;
                let max_lines = ((body_h / 13.0).floor() as usize).max(1);
                let mut drawn = 0usize;
                for line in text.lines().take(max_lines) {
                    if ty + 11.0 > rect.bottom() - 12.0 {
                        break;
                    }
                    let clipped_line = truncate_chars(line, 44);
                    painter.text(
                        egui::pos2(left, ty),
                        Align2::LEFT_TOP,
                        clipped_line,
                        FontId::monospace(10.0),
                        COL_TEXT_DIM,
                    );
                    ty += 13.0;
                    drawn += 1;
                }
                if *truncated || drawn < text.lines().count() {
                    painter.text(
                        egui::pos2(left, (ty + 2.0).min(rect.bottom() - 12.0)),
                        Align2::LEFT_TOP,
                        "… (extracto)",
                        FontId::proportional(10.0),
                        COL_TEXT_DIM,
                    );
                }
            }
            PreviewPane::Image {
                texture,
                width,
                height,
            } => {
                let avail_h = (body_h - 20.0).max(20.0);
                let scale = (max_w / *width as f32)
                    .min(avail_h / *height as f32)
                    .min(1.0);
                let w = (*width as f32 * scale).max(1.0);
                let h = (*height as f32 * scale).max(1.0);
                let img_rect = Rect::from_min_size(
                    egui::pos2(left + (max_w - w) / 2.0, body_top),
                    egui::vec2(w, h),
                );
                painter.image(
                    texture.id(),
                    img_rect,
                    Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                painter.text(
                    egui::pos2(left, img_rect.bottom() + 6.0),
                    Align2::LEFT_TOP,
                    format!("{width} x {height} px"),
                    FontId::proportional(10.0),
                    COL_TEXT_DIM,
                );
            }
            PreviewPane::Pdf => {
                draw_preview_card(
                    &painter,
                    left,
                    body_top,
                    max_w,
                    "PDF",
                    "Vista previa no disponible",
                    "Enter para abrir con el visor del sistema",
                );
            }
            PreviewPane::App => {
                draw_preview_card(
                    &painter,
                    left,
                    body_top,
                    max_w,
                    "APP",
                    "Aplicación",
                    "Enter para abrir",
                );
            }
            PreviewPane::Binary => {
                draw_preview_card(
                    &painter,
                    left,
                    body_top,
                    max_w,
                    "BIN",
                    "Sin vista previa de texto",
                    "Archivo binario",
                );
            }
            PreviewPane::Unreadable(msg) => {
                draw_preview_card(&painter, left, body_top, max_w, "!", "No se pudo leer", msg);
            }
            PreviewPane::Folder { children, total } => {
                let mut fy = body_top;
                let max_rows = ((body_h / 15.0).floor() as usize).max(1);
                for child in children.iter().take(max_rows) {
                    if fy + 12.0 > rect.bottom() - 6.0 {
                        break;
                    }
                    let child_kind = kind_of(child.is_dir, &child.name, &child.path);
                    draw_mini_icon(&painter, left, fy, child.is_dir, child_kind);
                    let line = truncate_chars(&child.name, 31);
                    painter.text(
                        egui::pos2(left + 15.0, fy),
                        Align2::LEFT_TOP,
                        line,
                        FontId::proportional(10.5),
                        if child.is_dir { COL_TEXT } else { COL_TEXT_DIM },
                    );
                    fy += 15.0;
                }
                if *total > max_rows && fy + 10.0 <= rect.bottom() {
                    painter.text(
                        egui::pos2(left + 15.0, fy),
                        Align2::LEFT_TOP,
                        format!("... y {} más", total - max_rows),
                        FontId::proportional(10.0),
                        COL_TEXT_DIM,
                    );
                }
            }
        }
    }

    fn draw_settings_panel(&mut self, ui: &mut egui::Ui, panel_rect: Rect) {
        let mut want_check = false;
        let mut want_dialog: Option<UpdateManifest> = None;
        let mut want_download: Option<UpdateManifest> = None;
        let phase_snapshot = self.update_phase.clone();
        ui.scope_builder(egui::UiBuilder::new().max_rect(panel_rect), |ui| {
            ui.set_clip_rect(panel_rect);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 5.0);
            ui.label(RichText::new("Ajustes").size(15.5).color(COL_TEXT));
            ui.horizontal(|ui| {
                let mut preview = self.show_preview;
                if ui
                    .add(egui::Checkbox::new(
                        &mut preview,
                        RichText::new("Mostrar vista previa al seleccionar")
                            .size(13.0)
                            .color(COL_TEXT),
                    ))
                    .changed()
                {
                    self.show_preview = preview;
                    self.preview_key.clear();
                }
            });
            ui.label(
                RichText::new(format!(
                    "Atajo global: {}",
                    self.hotkey_label.as_deref().unwrap_or("no registrado")
                ))
                .size(12.0)
                .color(COL_TEXT_DIM),
            );
            let roots_text = if self.roots.is_empty() {
                "(sin raíces registradas)".to_string()
            } else {
                self.roots.join("  ·  ")
            };
            ui.label(
                RichText::new(format!("Carpetas indexadas: {roots_text}"))
                    .size(12.0)
                    .color(COL_TEXT_DIM),
            );
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Versión: v{}", updater::CURRENT_VERSION))
                        .size(12.0)
                        .color(COL_TEXT_DIM),
                );
                let busy = matches!(
                    phase_snapshot,
                    UpdatePhase::Checking | UpdatePhase::Downloading
                );
                let label = if matches!(phase_snapshot, UpdatePhase::Downloading) {
                    "Actualizando…"
                } else if matches!(phase_snapshot, UpdatePhase::Checking) {
                    "Buscando…"
                } else {
                    "Buscar actualizaciones"
                };
                if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                    want_check = true;
                }
            });
            match &phase_snapshot {
                UpdatePhase::Idle => {
                    ui.label(
                        RichText::new("Actualizaciones desde GitHub Releases")
                            .size(11.0)
                            .color(COL_TEXT_DIM),
                    );
                }
                UpdatePhase::Checking => {
                    ui.label(
                        RichText::new("Buscando actualizaciones…")
                            .size(11.5)
                            .color(COL_ACCENT),
                    );
                }
                UpdatePhase::UpToDate(version) => {
                    ui.label(
                        RichText::new(format!("Al día (v{version})"))
                            .size(11.5)
                            .color(COL_TEXT_DIM),
                    );
                }
                UpdatePhase::Available(manifest) => {
                    ui.label(
                        RichText::new(format!("Nueva versión v{} disponible", manifest.version))
                            .size(12.0)
                            .color(COL_ACCENT),
                    );
                    ui.horizontal(|ui| {
                        if ui.button("Ver cambios").clicked() {
                            want_dialog = Some(manifest.clone());
                        }
                        if ui.button("Actualizar ahora").clicked() {
                            want_download = Some(manifest.clone());
                        }
                    });
                }
                UpdatePhase::Downloading => {
                    ui.label(
                        RichText::new("Descargando y verificando…")
                            .size(11.5)
                            .color(COL_ACCENT),
                    );
                }
                UpdatePhase::Error(error) => {
                    ui.label(
                        RichText::new(format!("Error: {}", truncate_chars(error, 64)))
                            .size(11.0)
                            .color(COL_TEXT_DIM),
                    );
                }
            }
            ui.add_space(2.0);
            if self.reindexing {
                self.draw_reindex_progress(ui, 52);
            }
            ui.horizontal(|ui| {
                let label = if self.reindexing {
                    "Reindexando…"
                } else {
                    "Reindexar ahora"
                };
                if ui
                    .add_enabled(!self.reindexing, egui::Button::new(label))
                    .clicked()
                {
                    self.spawn_reindex();
                }
                if ui.button("Cerrar").clicked() {
                    self.show_settings = false;
                }
            });
        });
        if want_check {
            self.spawn_update_check();
        }
        if let Some(manifest) = want_dialog {
            self.update_dialog = Some(UpdateDialog::Available(manifest));
        }
        if let Some(manifest) = want_download {
            self.spawn_update_download(manifest);
        }
    }

    fn draw_update_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.update_dialog.clone() else {
            return;
        };
        let mut keep_open = true;
        let mut close_requested = false;
        let mut start_update: Option<UpdateManifest> = None;
        let (title, header, notes) = match &dialog {
            UpdateDialog::Available(manifest) => (
                format!("Nueva versión v{} disponible", manifest.version),
                format!(
                    "Versión actual: v{}  ·  Nueva: v{}",
                    updater::CURRENT_VERSION,
                    manifest.version
                ),
                manifest.notes.clone(),
            ),
            UpdateDialog::WhatsNew(whats_new) => (
                format!("Spotlite se actualizó a v{}", whats_new.version),
                "Qué cambió y qué mejoras trae esta versión".to_string(),
                whats_new.notes.clone(),
            ),
        };
        let is_available = matches!(dialog, UpdateDialog::Available(_));
        let (display_notes, notes_truncated) = spotlite_update::truncate_notes_for_display(&notes);
        egui::Window::new(title)
            .open(&mut keep_open)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([560.0, 330.0])
            .show(ctx, |ui| {
                ui.label(RichText::new(header).size(12.0).color(COL_TEXT_DIM));
                ui.separator();
                ui.label(RichText::new("Qué cambió y mejoras").size(13.5).strong());
                egui::ScrollArea::vertical()
                    .max_height(185.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        draw_changelog_notes(ui, &display_notes);
                        if notes_truncated {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "… (notas truncadas; abre 'Ver en GitHub' para leer el changelog completo)",
                                )
                                .size(10.5)
                                .color(COL_TEXT_DIM),
                            );
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    if is_available {
                        if let UpdateDialog::Available(manifest) = &dialog
                            && ui.button("Actualizar ahora").clicked()
                        {
                            start_update = Some(manifest.clone());
                        }
                        if ui.button("Más tarde").clicked() {
                            close_requested = true;
                        }
                    } else if ui.button("Cerrar").clicked() {
                        close_requested = true;
                    }
                    if ui.button("Ver en GitHub").clicked() {
                        let _ = platform::open_path(
                            "https://github.com/leip1493/spotlite/releases/latest",
                        );
                    }
                });
            });
        if close_requested || !keep_open {
            self.dismiss_update_dialog();
            return;
        }
        if let Some(manifest) = start_update {
            self.update_dialog = None;
            self.spawn_update_download(manifest);
        }
    }

    fn draw_actions_panel(&mut self, ui: &mut egui::Ui, body_rect: Rect) {
        let painter = ui.painter().with_clip_rect(body_rect);
        let Some(target) = self.action_target.clone() else {
            painter.text(
                egui::pos2(body_rect.center().x, body_rect.top() + 36.0),
                Align2::CENTER_TOP,
                "Selecciona un archivo o carpeta y abre Acciones",
                FontId::proportional(14.0),
                COL_TEXT_DIM,
            );
            return;
        };
        if let Some(confirm) = self.pending_confirm.clone() {
            let card = Rect::from_min_size(
                egui::pos2(body_rect.left(), body_rect.top() + 2.0),
                egui::vec2(body_rect.width(), (body_rect.height() - 6.0).min(170.0)),
            );
            painter.rect_filled(card, CornerRadius::same(8), COL_HOVER);
            painter.rect_stroke(
                card,
                CornerRadius::same(8),
                Stroke::new(1.0, COL_ACCENT),
                egui::StrokeKind::Inside,
            );
            painter.text(
                egui::pos2(card.left() + 14.0, card.top() + 12.0),
                Align2::LEFT_TOP,
                truncate_chars(&confirm.title, 56),
                FontId::proportional(14.5),
                COL_TEXT,
            );
            let mut dy = card.top() + 38.0;
            for line in wrap_chars(&confirm.detail, 58, 3) {
                painter.text(
                    egui::pos2(card.left() + 14.0, dy),
                    Align2::LEFT_TOP,
                    line,
                    FontId::monospace(11.0),
                    COL_TEXT_DIM,
                );
                dy += 14.0;
            }
            for line in wrap_chars(&confirm.warning, 64, 2) {
                painter.text(
                    egui::pos2(card.left() + 14.0, dy + 4.0),
                    Align2::LEFT_TOP,
                    line,
                    FontId::proportional(10.5),
                    COL_MATCH,
                );
                dy += 13.0;
            }
            let yes_rect = Rect::from_min_size(
                egui::pos2(card.left() + 14.0, card.bottom() - 30.0),
                egui::vec2(96.0, 22.0),
            );
            let no_rect = Rect::from_min_size(
                egui::pos2(yes_rect.right() + 8.0, yes_rect.top()),
                egui::vec2(96.0, 22.0),
            );
            painter.rect_filled(yes_rect, CornerRadius::same(5), COL_SELECTED);
            painter.rect_filled(no_rect, CornerRadius::same(5), COL_HOVER);
            painter.text(
                yes_rect.center(),
                Align2::CENTER_CENTER,
                "Confirmar (Enter)",
                FontId::proportional(10.5),
                COL_TEXT,
            );
            painter.text(
                no_rect.center(),
                Align2::CENTER_CENTER,
                "Cancelar (Esc)",
                FontId::proportional(10.5),
                COL_TEXT_DIM,
            );
            let yes = ui.interact(yes_rect, ui.scope_id().with("confirm-yes"), Sense::click());
            let no = ui.interact(no_rect, ui.scope_id().with("confirm-no"), Sense::click());
            if yes.clicked() {
                self.run_confirm(ui.ctx(), confirm);
            } else if no.clicked() {
                self.pending_confirm = None;
            }
            return;
        }

        painter.text(
            egui::pos2(body_rect.left() + 4.0, body_rect.top() + 2.0),
            Align2::LEFT_TOP,
            format!("Acciones para: {}", truncate_chars(&target.name, 40)),
            FontId::proportional(11.0),
            COL_TEXT_DIM,
        );
        let list_rect = Rect::from_min_max(
            egui::pos2(body_rect.left(), body_rect.top() + 22.0),
            body_rect.max,
        );
        let entries = self.available_actions();
        if entries.is_empty() {
            painter.text(
                egui::pos2(list_rect.center().x, list_rect.top() + 30.0),
                Align2::CENTER_TOP,
                "Sin acciones para esta búsqueda",
                FontId::proportional(13.0),
                COL_TEXT_DIM,
            );
            return;
        }
        let selected = self.action_selected.min(entries.len() - 1);
        let row_h = 42.0;
        let max_rows = ((list_rect.height() / row_h).floor() as usize).max(1);
        let start = selected.saturating_sub(max_rows - 1);
        let mut clicked: Option<usize> = None;
        for (offset, entry) in entries.iter().enumerate().skip(start).take(max_rows) {
            let top = list_rect.top() + (offset - start) as f32 * row_h;
            let rect = Rect::from_min_size(
                egui::pos2(list_rect.left(), top),
                egui::vec2(list_rect.width() - 6.0, row_h - 2.0),
            );
            let response = ui.interact(
                rect,
                ui.scope_id().with(("spotlite-action", offset)),
                Sense::click(),
            );
            let active = offset == selected;
            if active {
                painter.rect_filled(rect, CornerRadius::same(8), COL_SELECTED);
            } else if response.hovered() {
                painter.rect_filled(rect, CornerRadius::same(8), COL_HOVER);
            }
            let icon_color = if active { COL_ACCENT } else { COL_TEXT_DIM };
            painter.rect_filled(
                Rect::from_center_size(
                    egui::pos2(rect.left() + 18.0, rect.center().y),
                    egui::vec2(8.0, 8.0),
                ),
                CornerRadius::same(2),
                icon_color,
            );
            painter.text(
                egui::pos2(rect.left() + 36.0, rect.top() + 6.0),
                Align2::LEFT_TOP,
                truncate_chars(&entry.title, 56),
                FontId::proportional(13.5),
                COL_TEXT,
            );
            painter.text(
                egui::pos2(rect.left() + 36.0, rect.top() + 23.0),
                Align2::LEFT_TOP,
                truncate_chars(&entry.description, 64),
                FontId::proportional(10.5),
                COL_TEXT_DIM,
            );
            if response.clicked() {
                clicked = Some(offset);
            }
        }
        if let Some(index) = clicked {
            self.action_selected = index;
            let kind = entries[index].kind.clone();
            self.trigger_action(kind, ui.ctx());
        }
    }

    fn draw_footer(&mut self, ui: &mut egui::Ui, footer_rect: Rect) {
        let painter = ui.painter().with_clip_rect(footer_rect);
        let button_y = footer_rect.center().y;
        let filter_label = if self.filters_dirty {
            "Filtros •"
        } else {
            "Filtros"
        };
        let filter_rect = Rect::from_min_size(
            footer_rect.min,
            egui::vec2(FOOTER_FILTROS_W, footer_rect.height()),
        );
        let preview_rect = Rect::from_min_size(
            egui::pos2(filter_rect.right() + 2.0, footer_rect.top()),
            egui::vec2(FOOTER_PREVIEW_W, footer_rect.height()),
        );
        let settings_rect = Rect::from_min_size(
            egui::pos2(preview_rect.right() + 2.0, footer_rect.top()),
            egui::vec2(FOOTER_SETTINGS_W, footer_rect.height()),
        );
        let actions_rect = Rect::from_min_size(
            egui::pos2(settings_rect.right() + 2.0, footer_rect.top()),
            egui::vec2(FOOTER_ACTIONS_W, footer_rect.height()),
        );

        let filter_response = ui
            .interact(
                filter_rect,
                ui.scope_id().with("spotlite-filters-toggle"),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let filter_color = if self.show_filters {
            COL_ACCENT
        } else if filter_response.hovered() {
            COL_TEXT
        } else {
            COL_TEXT_DIM
        };
        painter.text(
            egui::pos2(filter_rect.left(), button_y),
            Align2::LEFT_CENTER,
            filter_label,
            FontId::proportional(11.5),
            filter_color,
        );
        if filter_response.clicked() {
            if self.show_actions {
                self.close_actions();
            }
            self.show_filters = !self.show_filters;
            self.show_settings = false;
        }

        let preview_response = ui
            .interact(
                preview_rect,
                ui.scope_id().with("spotlite-preview-toggle"),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let preview_color = if self.show_preview {
            COL_ACCENT
        } else if preview_response.hovered() {
            COL_TEXT
        } else {
            COL_TEXT_DIM
        };
        painter.text(
            egui::pos2(preview_rect.left(), button_y),
            Align2::LEFT_CENTER,
            "Vista previa",
            FontId::proportional(11.0),
            preview_color,
        );
        if preview_response.clicked() {
            self.show_preview = !self.show_preview;
            self.preview_key.clear();
        }

        let settings_response = ui
            .interact(
                settings_rect,
                ui.scope_id().with("spotlite-settings-toggle"),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let settings_color = if self.show_settings {
            COL_ACCENT
        } else if settings_response.hovered() {
            COL_TEXT
        } else {
            COL_TEXT_DIM
        };
        painter.text(
            egui::pos2(settings_rect.left(), button_y),
            Align2::LEFT_CENTER,
            "Ajustes",
            FontId::proportional(11.0),
            settings_color,
        );
        if settings_response.clicked() {
            if self.show_actions {
                self.close_actions();
            }
            self.show_settings = !self.show_settings;
            self.show_filters = false;
        }

        let actions_response = ui
            .interact(
                actions_rect,
                ui.scope_id().with("spotlite-actions-toggle"),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let actions_color = if self.show_actions {
            COL_ACCENT
        } else if actions_response.hovered() {
            COL_TEXT
        } else {
            COL_TEXT_DIM
        };
        painter.text(
            egui::pos2(actions_rect.left(), button_y),
            Align2::LEFT_CENTER,
            "Acciones",
            FontId::proportional(11.0),
            actions_color,
        );
        if actions_response.clicked() {
            self.open_actions();
        }

        let count = self.state.hits().len();
        let total = self.state.total();
        let reindex_elapsed = self.reindex_elapsed();
        // Franja compacta de reindexado: visible en el footer aunque el usuario
        // cierre los paneles de Filtros/Ajustes.
        let compact_progress = self.reindexing.then(|| match &self.reindex_progress {
            Some(progress) => progress_footer_text(progress, reindex_elapsed, 38),
            None => format!("Reindexando… · {} s", reindex_elapsed.as_secs()),
        });
        let left_text = if let Some(text) = compact_progress {
            text
        } else if self.show_actions {
            if self.pending_confirm.is_some() {
                "Confirmar acción · Enter ejecutar · Esc cancelar".to_string()
            } else {
                "Acciones · Arriba/Abajo elegir · Enter ejecutar · Esc cerrar".to_string()
            }
        } else if self.show_filters {
            "Panel de filtros abierto · Esc para cerrar".to_string()
        } else if self.show_settings {
            "Panel de ajustes abierto · Esc para cerrar".to_string()
        } else if self.mode == Mode::Folder {
            if self.folder_jump {
                "Ruta directa · Enter/Derecha o clic para ir".to_string()
            } else if self.folder_note == Some(FolderNote::NotFound) {
                "Ruta no encontrada · Esc limpia".to_string()
            } else if !self.query_input.trim().is_empty() {
                format!(
                    "Filtro local (solo hijos de esta carpeta) · {} de {} · Esc limpia",
                    self.folder_view.len(),
                    self.folder_all.len()
                )
            } else {
                "Enter/Der entrar · Izq volver · Arriba/Abajo · Tab buscar".to_string()
            }
        } else if self.state.query().is_empty() {
            if self.recents.is_empty() {
                "Escribe para buscar archivos y carpetas".to_string()
            } else {
                "Recientes · Arriba/Abajo navegar · Enter abrir · Tab carpetas".to_string()
            }
        } else if self.state.loading() && count == 0 {
            "Buscando…".to_string()
        } else if spotlite_calc::evaluate(self.state.query()).is_some() && count == 0 {
            "Calculadora · Enter para copiar el resultado".to_string()
        } else {
            let suffix = if count == 1 { "" } else { "s" };
            let mut text = if total > count {
                format!("{count} de {total} resultados")
            } else {
                format!("{count} resultado{suffix}")
            };
            if self.loading_more {
                text.push_str(" · cargando más…");
            } else if self.state.loading() {
                text.push_str(" · actualizando…");
            }
            text
        };
        let left_x = actions_rect.right() + 10.0;
        let reserved_right = if self.status.is_some() || self.hotkey_label.is_some() {
            84.0
        } else {
            0.0
        };
        let spinner_w = if self.reindexing { 16.0 } else { 0.0 };
        if self.reindexing {
            let spinner_rect =
                Rect::from_center_size(egui::pos2(left_x + 6.0, button_y), egui::vec2(12.0, 12.0));
            ui.put(spinner_rect, egui::Spinner::new().size(12.0));
        }
        let text_x = left_x + spinner_w;
        let available = (footer_rect.right() - text_x - reserved_right).max(20.0);
        let max_chars = (available / 5.6).floor().max(8.0) as usize;
        painter.text(
            egui::pos2(text_x, button_y),
            Align2::LEFT_CENTER,
            truncate_chars(&left_text, max_chars),
            FontId::proportional(11.0),
            if self.reindexing {
                COL_ACCENT
            } else {
                COL_TEXT_DIM
            },
        );
        if let Some((message, at)) = &self.status {
            if at.elapsed() < status_ttl(message) {
                painter.text(
                    egui::pos2(footer_rect.right(), button_y),
                    Align2::RIGHT_CENTER,
                    message,
                    FontId::proportional(11.0),
                    COL_ACCENT,
                );
            }
        } else if let Some(label) = &self.hotkey_label {
            painter.text(
                egui::pos2(footer_rect.right(), button_y),
                Align2::RIGHT_CENTER,
                label,
                FontId::proportional(11.0),
                COL_TEXT_DIM,
            );
        }
    }

    fn tick_selftest(&mut self, ctx: &egui::Context) {
        let Some(selftest) = self.selftest.as_mut() else {
            return;
        };
        selftest.frames += 1;
        let frames = selftest.frames;
        // Diagnóstico: captura interna del framebuffer para verificar que la UI
        // se pintó de verdad (no sólo que corrieron frames).
        if !selftest.shot_requested && frames >= 3 {
            selftest.shot_requested = true;
            let slot = Arc::clone(&self.selftest_shot);
            ctx.request_screenshot(move |img| {
                let stats = screenshot_stats(&img);
                if let Ok(path) = std::env::var("SPOTLITE_SELFTEST_PNG") {
                    let [w, h] = img.resolution();
                    let bytes: Vec<u8> = img.pixels().iter().flat_map(|p| p.to_array()).collect();
                    if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                        let _ = buf.save(path);
                    }
                }
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(stats);
                }
            });
        }
        if selftest.shot_stats.is_none()
            && let Ok(guard) = self.selftest_shot.lock()
        {
            selftest.shot_stats = guard.clone();
        }
        let got_results = !self.state.hits().is_empty();
        let timed_out = selftest.started.elapsed() >= Duration::from_millis(2500);
        if (frames >= 10 && selftest.shot_stats.is_some() && (got_results || timed_out))
            || frames >= 180
        {
            let hits = self.state.hits().len();
            crate::app_log!("spotlite: selftest renderizó {frames} frames con {hits} resultado(s)");
            crate::app_log!("spotlite: selftest panel_filtros={}", self.show_filters);
            match &selftest.shot_stats {
                Some(stats) => crate::app_log!("spotlite: selftest {stats}"),
                None => crate::app_log!("spotlite: selftest sin captura interna del framebuffer"),
            }
            self.selftest = None;
            println!("selftest ok");
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
}

impl eframe::App for SpotliteApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let hotkeys = take_pending(&self.pending_hotkeys);
        for id in hotkeys {
            if self.hotkey_ids.contains(&id) {
                self.toggle_visible(ctx);
            }
        }

        let menus = take_pending(&self.pending_menu_ids);
        for id in menus {
            let is_show = self.tray.as_ref().is_some_and(|t| t.show_id == id);
            let is_quit = self.tray.as_ref().is_some_and(|t| t.quit_id == id);
            if is_show {
                self.toggle_visible(ctx);
            }
            if is_quit {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }

        while let Ok(msg) = self.search_rx.try_recv() {
            let current = msg.generation == self.state.generation();
            if msg.more {
                if current
                    && self
                        .state
                        .apply_more_results(msg.generation, msg.hits, msg.total)
                {
                    self.loading_more = false;
                    if self.advance_after_more {
                        self.state.move_down();
                        self.advance_after_more = false;
                        self.scroll_to_selected = true;
                    }
                }
            } else {
                self.state
                    .apply_results_with_total(msg.generation, msg.hits, msg.total);
                if current {
                    self.loading_more = false;
                }
            }
        }

        while let Ok(msg) = self.reindex_rx.try_recv() {
            match msg {
                ReindexMsg::Progress {
                    phase,
                    dirs,
                    entries,
                    excluded,
                    current_dir,
                } => {
                    self.reindex_progress = Some(ReindexProgress {
                        phase,
                        dirs,
                        entries,
                        excluded,
                        current_dir,
                    });
                }
                ReindexMsg::Done {
                    index,
                    roots,
                    summary,
                } => {
                    self.reindexing = false;
                    self.reindex_progress = None;
                    self.reindex_started = None;
                    self.index = index;
                    self.roots = roots;
                    self.filters_dirty = false;
                    self.preview_key.clear();
                    self.set_status(summary);
                    self.refresh_recents();
                    match self.mode {
                        Mode::Search => {
                            let query = effective_search_query(&self.query_input);
                            if query.is_empty() {
                                self.cancel_search();
                            } else {
                                // Limpiar y re-aplicar la query bumpea la generación,
                                // descartando búsquedas en vuelo sobre el índice viejo.
                                self.state.set_query("");
                                self.state.set_query(&query);
                                self.result_limit = INITIAL_RESULTS;
                                self.loading_more = false;
                                self.advance_after_more = false;
                                let generation = self.state.generation();
                                self.spawn_search(generation, query, INITIAL_RESULTS, false, false);
                            }
                        }
                        Mode::Folder => {
                            self.cancel_search();
                            let path = self.folder_path.clone();
                            self.load_folder(&path);
                        }
                    }
                }
                ReindexMsg::Failed(error) => {
                    self.reindexing = false;
                    self.reindex_progress = None;
                    self.reindex_started = None;
                    self.set_status(format!("Error al reindexar: {error}"));
                }
            }
            ctx.request_repaint();
        }
        if self.reindexing {
            // Mientras el hilo de reindexado sigue vivo se repinta ~10 veces por
            // segundo para animar el spinner y refrescar el tiempo transcurrido.
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        while let Ok(msg) = self.update_rx.try_recv() {
            match msg {
                UpdateMsg::Checked(Ok(Some(manifest))) => {
                    crate::app_log!(
                        "spotlite: actualización disponible v{} (actual v{})",
                        manifest.version,
                        updater::CURRENT_VERSION
                    );
                    let (dialog, pending) =
                        dialog_after_check(self.update_dialog.as_ref(), manifest.clone());
                    self.update_phase = UpdatePhase::Available(manifest);
                    self.update_dialog = dialog;
                    if let Some(manifest) = pending {
                        self.pending_update_dialog = Some(manifest);
                    }
                }
                UpdateMsg::Checked(Ok(None)) => {
                    self.update_phase = UpdatePhase::UpToDate(updater::CURRENT_VERSION.to_string());
                }
                UpdateMsg::Checked(Err(e)) => {
                    crate::app_log!("spotlite: no se pudo consultar actualizaciones: {e}");
                    self.update_phase = UpdatePhase::Error(e);
                }
                UpdateMsg::Downloaded(Ok(payload)) => {
                    crate::app_log!(
                        "spotlite: actualización v{} descargada y verificada; reiniciando",
                        payload.manifest.version
                    );
                    match updater::launch_apply_update(&payload, &self.forward_args) {
                        Ok(()) => {
                            // Cierre limpio: corren los Drop (tray, hotkey, mutex, log).
                            self.update_dialog = None;
                            self.tray = None;
                            self.hotkey_manager = None;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                        Err(e) => {
                            crate::app_log!("spotlite: no se pudo aplicar actualización: {e}");
                            self.set_status(format!("Error al actualizar: {e}"));
                            self.update_phase = UpdatePhase::Error(e);
                        }
                    }
                }
                UpdateMsg::Downloaded(Err(e)) => {
                    crate::app_log!("spotlite: descarga de actualización falló: {e}");
                    self.set_status(format!("Error al actualizar: {e}"));
                    self.update_phase = UpdatePhase::Error(e);
                }
            }
            ctx.request_repaint();
        }

        if let Some((message, at)) = &self.status {
            let downloading = message.starts_with("Descargando actualización")
                && matches!(self.update_phase, UpdatePhase::Downloading);
            let ttl = status_ttl(message);
            if !downloading && at.elapsed() >= ttl {
                self.status = None;
            } else if !downloading {
                ctx.request_repaint_after(ttl.saturating_sub(at.elapsed()));
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.visible && self.focus_frames > 0 {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.focus_frames = self.focus_frames.saturating_sub(1);
        }

        self.handle_keys(&ctx);
        if self.update_dialog.is_some() {
            // Deshabilita la interacción del fondo mientras el modal está abierto.
            ui.disable();
        }

        let full = ui.max_rect();
        let panel = full.shrink(12.0);
        let content = panel.shrink2(egui::vec2(18.0, 13.0));
        // Arrastrar la ventana desde zonas no interactivas: banda superior
        // (tipo barra de título), franja del ícono de la lupa a la izquierda
        // del input, márgenes y banda inferior. No se usa todo el fondo porque
        // las filas de resultados son clickeables: al moverse la ventana junto
        // con el cursor, un arrastre iniciado en una fila podía soltarse como
        // click (y abrir el archivo).
        let drag_zones = [
            Rect::from_min_max(full.min, egui::pos2(full.max.x, content.top())),
            Rect::from_min_max(
                egui::pos2(content.left(), content.top()),
                egui::pos2(content.left() + 28.0, content.top() + 40.0),
            ),
            Rect::from_min_max(full.min, egui::pos2(content.left(), full.max.y)),
            Rect::from_min_max(egui::pos2(content.right(), full.min.y), full.max),
            Rect::from_min_max(egui::pos2(content.left(), content.bottom()), full.max),
        ];
        let pointer = ui.ctx().pointer_hover_pos();
        if pointer.is_some_and(|p| drag_zones.iter().any(|z| z.contains(p))) {
            ctx.set_cursor_icon(egui::CursorIcon::Grab);
        }
        for (index, zone) in drag_zones.into_iter().enumerate() {
            let response = ui.interact(
                zone,
                egui::Id::unique(("spotlite-window-drag", index)),
                egui::Sense::click_and_drag(),
            );
            if response.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
        }
        let painter = ui.painter().clone();
        paint_backdrop(&painter, full);

        ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
            let search_rect = self.draw_search_row(ui);
            let separator_y = search_rect.bottom() + 6.0;
            let separator_left = search_rect.left();
            let separator_right = search_rect.right();
            ui.painter().line_segment(
                [
                    egui::pos2(separator_left, separator_y),
                    egui::pos2(separator_right, separator_y),
                ],
                Stroke::new(1.0, COL_SEPARATOR),
            );

            let footer_h = 22.0;
            let body_top = separator_y + 6.0;
            let body_bottom = content.bottom() - footer_h;
            let full_body = Rect::from_min_max(
                egui::pos2(content.left(), body_top),
                egui::pos2(content.right(), body_bottom),
            );
            if self.show_actions {
                self.draw_actions_panel(ui, full_body);
            } else if self.show_filters {
                self.draw_filters_panel(ui, full_body);
            } else if self.show_settings {
                self.draw_settings_panel(ui, full_body);
            } else {
                let preview_on = self.show_preview && self.selected_row().is_some();
                let list_right = if preview_on {
                    content.right() - PREVIEW_W - PREVIEW_GAP
                } else {
                    content.right()
                };
                match self.mode {
                    Mode::Folder => {
                        let crumb_rect = Rect::from_min_size(
                            egui::pos2(content.left(), body_top),
                            egui::vec2((list_right - content.left()).max(0.0), 20.0),
                        );
                        self.draw_breadcrumb(ui, crumb_rect);
                        let list_rect = Rect::from_min_max(
                            egui::pos2(content.left(), crumb_rect.bottom() + 4.0),
                            egui::pos2(list_right, body_bottom),
                        );
                        self.draw_folder_view(ui, list_rect);
                    }
                    Mode::Search => {
                        let list_rect = Rect::from_min_max(
                            egui::pos2(content.left(), body_top),
                            egui::pos2(list_right, body_bottom),
                        );
                        self.draw_results(ui, list_rect);
                    }
                }
                if preview_on {
                    let preview_rect = Rect::from_min_max(
                        egui::pos2(content.right() - PREVIEW_W, body_top),
                        egui::pos2(content.right(), body_bottom),
                    );
                    self.draw_preview(&ctx, ui, preview_rect);
                }
            }
            let footer_rect = Rect::from_min_max(
                egui::pos2(content.left(), content.bottom() - footer_h),
                content.max,
            );
            self.draw_footer(ui, footer_rect);
        });

        if self.update_dialog.is_some() {
            let full = ui.max_rect();
            egui::Area::new(egui::Id::unique("spotlite-update-backdrop"))
                .order(egui::Order::Middle)
                .fixed_pos(full.min)
                .interactable(true)
                .show(&ctx, |ui| {
                    let (rect, _response) =
                        ui.allocate_exact_size(full.size(), egui::Sense::click_and_drag());
                    ui.painter()
                        .rect_filled(rect, 0.0, egui::Color32::from_black_alpha(130));
                });
        }
        self.draw_update_dialog(&ctx);
        self.tick_selftest(&ctx);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        COL_PANEL.to_normalized_gamma_f32()
    }
}

fn take_pending<T>(shared: &Arc<Mutex<Vec<T>>>) -> Vec<T> {
    match shared.lock() {
        Ok(mut guard) => std::mem::take(&mut *guard),
        Err(_) => Vec::new(),
    }
}

fn draw_changelog_notes(ui: &mut egui::Ui, notes: &str) {
    for line in notes.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            ui.add_space(4.0);
        } else if let Some(heading) = trimmed.strip_prefix("### ") {
            ui.label(RichText::new(heading).size(12.5).strong().color(COL_TEXT));
        } else if let Some(heading) = trimmed.strip_prefix("## ") {
            ui.label(RichText::new(heading).size(13.5).strong().color(COL_ACCENT));
        } else if let Some(item) = trimmed.strip_prefix("- ") {
            ui.add(egui::Label::new(RichText::new(format!("• {item}")).size(11.5)).wrap());
        } else {
            ui.add(egui::Label::new(RichText::new(trimmed).size(11.5)).wrap());
        }
    }
}

fn env_flag_enabled(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| value.to_str() == Some("1"))
}

/// La fila de búsqueda recupera foco salvo con paneles que la reemplazan o un
/// modal abierto. En la palette de Acciones el mismo TextEdit es el filtro, por
/// lo que `show_actions` no debe impedir el foco.
fn should_refocus_search(
    show_filters: bool,
    show_settings: bool,
    update_dialog_open: bool,
) -> bool {
    !show_filters && !show_settings && !update_dialog_open
}

fn modal_key_can_pass(key: &Key) -> bool {
    matches!(
        key,
        Key::Tab
            | Key::Enter
            | Key::PageUp
            | Key::PageDown
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::Home
            | Key::End
    )
}

/// Estado inicial de actualización en `--selftest`: nunca toca `whats_new.txt`,
/// `update_error.txt` ni `updates/`; solo el manifiesto de ejemplo si se pide.
fn selftest_update_state(enabled: bool) -> (UpdatePhase, Option<UpdateDialog>) {
    if !enabled {
        return (UpdatePhase::Idle, None);
    }
    let sample = updater::selftest_manifest();
    (
        UpdatePhase::Available(sample.clone()),
        Some(UpdateDialog::Available(sample)),
    )
}

fn forward_args_from_args(args: &Args) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(path) = &args.snapshot {
        out.push("--snapshot".to_string());
        out.push(path.to_string_lossy().into_owned());
    }
    if let Some(path) = &args.frecency {
        out.push("--frecency".to_string());
        out.push(path.to_string_lossy().into_owned());
    }
    if let Some(path) = &args.exclusions {
        out.push("--exclusions".to_string());
        out.push(path.to_string_lossy().into_owned());
    }
    out
}

fn dialog_after_check(
    current: Option<&UpdateDialog>,
    manifest: UpdateManifest,
) -> (Option<UpdateDialog>, Option<UpdateManifest>) {
    if matches!(current, Some(UpdateDialog::WhatsNew(_))) {
        (current.cloned(), Some(manifest))
    } else {
        (Some(UpdateDialog::Available(manifest)), None)
    }
}

fn dialog_after_dismiss(
    was_whats_new: bool,
    pending: Option<UpdateManifest>,
) -> (Option<UpdateDialog>, Option<UpdateManifest>) {
    if was_whats_new {
        if let Some(manifest) = pending {
            (Some(UpdateDialog::Available(manifest)), None)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    }
}

/// El resumen del reindexado y sus errores quedan visibles más tiempo que los
/// avisos efímeros de copiar/revelar.
fn status_ttl(message: &str) -> Duration {
    if message.starts_with("Reindexado")
        || message.starts_with("Error al reindexar")
        || message.starts_with("Error al actualizar")
        || message.starts_with("Sin índice")
    {
        Duration::from_secs(10)
    } else if message.starts_with("Descargando actualización") {
        Duration::from_secs(300)
    } else {
        Duration::from_secs(2)
    }
}

/// Raíz por defecto para el indexado inicial desde la UI cuando todavía no hay
/// snapshot: `%USERPROFILE%\Documents` si existe.
fn default_index_root() -> Option<PathBuf> {
    let profile = std::env::var_os("USERPROFILE")?;
    let docs = PathBuf::from(profile).join("Documents");
    docs.is_dir().then_some(docs)
}

/// ¿Hace falta deduplicar rutas al recorrer varias raíces?
///
/// Con una sola raíz `walk` ya garantiza rutas únicas y reservar el conjunto
/// sería memoria de sobra durante el pico; con cero raíces `run_reindex` ya
/// falla antes de recorrer.
fn needs_cross_root_dedup(root_count: usize) -> bool {
    root_count > 1
}

/// `"Escaneando <carpeta>…"`: usa solo el nombre de la raíz y, si no lo tiene
/// (p. ej. `C:\`), la ruta completa.
fn scan_phase_label(root: &Path) -> String {
    let name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| root.to_string_lossy().into_owned());
    format!("Escaneando {name}…")
}

/// Plural simple de los contadores del progreso (`1 carpeta`, `2 carpetas`).
fn progress_plural(count: u64) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// Contadores legibles del reindexado: `12 carpetas · 340 entradas · 5 excluidos · 7 s`.
fn progress_counts_text(progress: &ReindexProgress, elapsed: Duration) -> String {
    format!(
        "{} carpeta{} · {} entrada{} · {} excluido{} · {} s",
        progress.dirs,
        progress_plural(progress.dirs),
        progress.entries,
        progress_plural(progress.entries),
        progress.excluded,
        progress_plural(progress.excluded),
        elapsed.as_secs()
    )
}

/// Contadores + ruta actual truncada de forma segura en UTF-8. Si no hay ruta
/// (fases de apps/escritura/carga) devuelve solo los contadores.
fn progress_detail_text(
    progress: &ReindexProgress,
    elapsed: Duration,
    max_dir_chars: usize,
) -> String {
    let counts = progress_counts_text(progress, elapsed);
    if progress.current_dir.is_empty() || max_dir_chars == 0 {
        counts
    } else {
        format!(
            "{counts} · {}",
            truncate_chars(&progress.current_dir, max_dir_chars)
        )
    }
}

/// Texto compacto para la franja del footer: fase, segundos, contadores y ruta
/// truncada, en ese orden para que el tiempo transcurrido no se pierda cuando
/// el ancho disponible recorta el final.
fn progress_footer_text(
    progress: &ReindexProgress,
    elapsed: Duration,
    max_dir_chars: usize,
) -> String {
    let mut text = format!(
        "{} · {} s · {} carpeta{} · {} entrada{} · {} excluido{}",
        progress.phase,
        elapsed.as_secs(),
        progress.dirs,
        progress_plural(progress.dirs),
        progress.entries,
        progress_plural(progress.entries),
        progress.excluded,
        progress_plural(progress.excluded)
    );
    if !progress.current_dir.is_empty() && max_dir_chars > 0 {
        text.push_str(" · ");
        text.push_str(&truncate_chars(&progress.current_dir, max_dir_chars));
    }
    text
}

/// Progreso de ejemplo para `SPOTLITE_SELFTEST_REINDEX=1`: permite inspeccionar
/// el indicador en el PNG del selftest sin lanzar un reindexado real.
fn selftest_reindex_progress() -> ReindexProgress {
    ReindexProgress::new(
        "Escaneando Documentos…",
        128,
        4_820,
        7,
        r"C:\Users\User\Documents\Repositorios\personales\spotlikes-windows\spotlite",
    )
}

/// Trabajo pesado del reindexado (corre en el hilo `spotlite-reindex`): lee el
/// snapshot vigente para conocer su raíz (o usa la raíz por defecto si aún no
/// hay snapshot), camina el disco con las reglas de exclusión activas, suma
/// apps, escribe el snapshot nuevo sin clonar las entradas y arma el índice.
/// Ante cualquier fallo devuelve `Failed` sin tocar el índice vivo.
///
/// No reporta avance: la UI usa `run_reindex_with_progress` y esta variante
/// queda para los tests que solo miran el resultado final.
#[cfg(test)]
fn run_reindex(
    settings: &ExclusionSettings,
    snapshot_path: &Path,
    fallback_root: Option<&Path>,
) -> ReindexMsg {
    run_reindex_with_progress(settings, snapshot_path, fallback_root, |_| {})
}

/// Igual que `run_reindex` pero avisa el avance por `on_progress`: fases de
/// escaneo por raíz (con `walk_with_progress` si el walker lo expone), apps de
/// Windows, guardado en disco y carga del índice en memoria.
fn run_reindex_with_progress<F>(
    settings: &ExclusionSettings,
    snapshot_path: &Path,
    fallback_root: Option<&Path>,
    mut on_progress: F,
) -> ReindexMsg
where
    F: FnMut(ReindexProgress) + Send,
{
    let started = Instant::now();
    let mut roots: Vec<PathBuf> = match spotlite_store::read(snapshot_path) {
        Ok(snapshot) => {
            let existing = filters::reindex_roots(&snapshot);
            if existing.is_empty() {
                match fallback_root {
                    Some(path) if path.is_dir() => {
                        crate::app_log!(
                            "spotlite: snapshot sin raíces existentes; indexando {}",
                            path.display()
                        );
                        vec![path.to_path_buf()]
                    }
                    _ => {
                        return ReindexMsg::Failed(
                            "el snapshot no tiene raíces existentes para reindexar".to_string(),
                        );
                    }
                }
            } else {
                existing
            }
        }
        Err(e) => match fallback_root {
            Some(path) if path.is_dir() => {
                crate::app_log!(
                    "spotlite: snapshot no disponible ({e}); indexado inicial en {}",
                    path.display()
                );
                vec![path.to_path_buf()]
            }
            _ => {
                return ReindexMsg::Failed(format!(
                    "no se pudo leer el snapshot {}: {e}",
                    snapshot_path.display()
                ));
            }
        },
    };
    let options = WalkOptions {
        exclusion_rules: ExclusionRules::from_settings(settings),
        ..Default::default()
    };
    let mut entries = Vec::new();
    let mut excluded = 0usize;
    let mut dirs_total = 0u64;
    {
        // El `HashSet` de deduplicación solo se reserva con varias raíces y se
        // libera al cerrar este bloque, apenas termina el recorrido: así no
        // queda vivo al enumerar apps, escribir el snapshot ni armar el índice.
        let mut seen: Option<std::collections::HashSet<String>> =
            needs_cross_root_dedup(roots.len()).then(std::collections::HashSet::new);
        for root in &roots {
            let base = ReindexProgress::new(
                scan_phase_label(root),
                dirs_total,
                entries.len() as u64,
                excluded as u64,
                root.to_string_lossy().into_owned(),
            );
            on_progress(base.clone());
            let (outcome, dirs_delta) = {
                #[cfg(spotlite_walk_progress)]
                {
                    let mut dirs_seen = 0u64;
                    let on_progress = &mut on_progress;
                    let base_ref = &base;
                    let outcome = spotlite_walk::walk_with_progress(root, &options, |progress| {
                        dirs_seen = progress.dirs_scanned;
                        on_progress(ReindexProgress {
                            phase: base_ref.phase.clone(),
                            dirs: base_ref.dirs + progress.dirs_scanned,
                            entries: base_ref.entries + progress.entries_found,
                            excluded: base_ref.excluded + progress.excluded,
                            current_dir: progress.current_dir.clone(),
                        });
                    });
                    (outcome, dirs_seen)
                }
                #[cfg(not(spotlite_walk_progress))]
                {
                    // Sin `walk_with_progress` (Track A) no hay avance interno:
                    // se emite una sola actualización al terminar la raíz.
                    let outcome = spotlite_walk::walk(root, &options);
                    on_progress(ReindexProgress {
                        entries: base.entries + outcome.entries.len() as u64,
                        excluded: base.excluded + outcome.excluded as u64,
                        ..base.clone()
                    });
                    (outcome, 0)
                }
            };
            dirs_total += dirs_delta;
            excluded += outcome.excluded;
            for entry in outcome.entries {
                let fresh = match seen.as_mut() {
                    Some(seen) => seen.insert(entry.path.to_lowercase()),
                    None => true,
                };
                if fresh {
                    entries.push(entry);
                }
            }
        }
    }
    let walk_entries = entries.len() as u64;
    let walk_excluded = excluded as u64;
    on_progress(ReindexProgress::new(
        "Indexando apps de Windows…",
        dirs_total,
        walk_entries,
        walk_excluded,
        "",
    ));
    let mut apps = enumerate_shortcut_apps(&default_shortcut_roots());
    apps.extend(enumerate_uwp_apps());
    let app_count = apps.len();
    entries.extend(apps.iter().map(|app| app.to_entry()));
    let total = entries.len();
    on_progress(ReindexProgress::new(
        "Guardando índice en disco…",
        dirs_total,
        total as u64,
        walk_excluded,
        "",
    ));
    let root_texts: Vec<String> = roots
        .drain(..)
        .map(|root| root.to_string_lossy().into_owned())
        .collect();
    let meta = SnapshotMeta {
        created_unix: unix_now(),
        journal_id: None,
        last_usn: None,
        roots: root_texts.clone(),
    };
    if let Some(parent) = snapshot_path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return ReindexMsg::Failed(format!(
            "no se pudo crear el directorio del snapshot {}: {e}",
            snapshot_path.display()
        ));
    }
    if let Err(e) = spotlite_store::write_atomic_parts(snapshot_path, &meta, &entries) {
        return ReindexMsg::Failed(format!(
            "no se pudo escribir el snapshot {}: {e}",
            snapshot_path.display()
        ));
    }
    on_progress(ReindexProgress::new(
        "Cargando índice en memoria…",
        dirs_total,
        total as u64,
        walk_excluded,
        "",
    ));
    let index = Arc::new(Index::from_entries(entries).with_roots(root_texts.clone()));
    let summary =
        filters::reindex_summary(total, app_count, excluded, started.elapsed().as_millis());
    ReindexMsg::Done {
        index,
        roots: root_texts,
        summary,
    }
}

/// Carga el estado de frecencia; ausente o corrupto arranca vacío con log.
fn load_frecency(path: &Path) -> Arc<Mutex<Frecency>> {
    let state = match Frecency::load(path) {
        Ok(frecency) => {
            crate::app_log!(
                "spotlite: frecency cargada desde {} ({} claves)",
                path.display(),
                frecency.len()
            );
            frecency
        }
        Err(e) => {
            crate::app_log!(
                "spotlite: frecency no disponible en {} ({e}); arrancando vacía",
                path.display()
            );
            Frecency::default()
        }
    };
    Arc::new(Mutex::new(state))
}

/// Copia el estado de frecencia bajo lock breve para no bloquear el hilo UI.
fn frecency_snapshot(shared: &Arc<Mutex<Frecency>>) -> Frecency {
    match shared.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Fecha de hoy en `YYYYMMDD` (UTC) para la reescritura NL determinista.
fn today_yyyymmdd() -> i64 {
    unix_to_yyyymmdd(unix_now()).unwrap_or(0)
}

fn effective_search_query(raw: &str) -> String {
    nlu::rewrite_query(raw, today_yyyymmdd())
}

fn screenshot_stats(img: &egui::ColorImage) -> String {
    let pixels = img.pixels();
    let count = pixels.len().max(1);
    let total = count as u64;
    let (mut r, mut g, mut b) = (0u64, 0u64, 0u64);
    let mut dark = 0usize;
    let mut light = 0usize;
    for px in pixels {
        r += px.r() as u64;
        g += px.g() as u64;
        b += px.b() as u64;
        if px.r() < 80 && px.g() < 80 && px.b() < 80 {
            dark += 1;
        }
        if px.r() > 200 && px.g() > 200 && px.b() > 200 {
            light += 1;
        }
    }
    let size = img.resolution();
    format!(
        "screenshot {}x{} avg=({},{},{}) dark_px={:.1}% light_px={:.1}%",
        size[0],
        size[1],
        r / total,
        g / total,
        b / total,
        dark as f64 * 100.0 / count as f64,
        light as f64 * 100.0 / count as f64
    )
}

fn paint_backdrop(painter: &egui::Painter, full: Rect) {
    // Fondo sólido de toda la ventana (opaca) + panel con borde sutil.
    painter.rect_filled(full, CornerRadius::ZERO, COL_PANEL);
    let panel = full.shrink(12.0);
    painter.rect_filled(panel, CornerRadius::same(16), COL_PANEL);
    painter.rect_stroke(
        panel,
        CornerRadius::same(16),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 24)),
        StrokeKind::Inside,
    );
}

fn draw_row(
    ui: &mut egui::Ui,
    row: &RowItem,
    query: &str,
    selected: bool,
    width: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 46.0), Sense::click());
    let painter = ui.painter().with_clip_rect(rect);

    if selected {
        painter.rect_filled(
            rect.shrink2(egui::vec2(0.0, 1.0)),
            CornerRadius::same(8),
            COL_SELECTED,
        );
    } else if response.hovered() {
        painter.rect_filled(
            rect.shrink2(egui::vec2(0.0, 1.0)),
            CornerRadius::same(8),
            COL_HOVER,
        );
    }

    // Ícono del elemento (carpeta o archivo con color por tipo).
    draw_item_icon(
        &painter,
        egui::pos2(rect.left() + 22.0, rect.center().y),
        row.is_dir,
        kind_of(row.is_dir, &row.name, &row.path),
        &row.name,
    );

    // Nombre con los caracteres que matchean la query resaltados.
    let job = name_layout_job(&row.name, query, 15.5, COL_TEXT, COL_MATCH);
    let galley = painter.layout_job(job);
    painter.galley(
        egui::pos2(rect.left() + 42.0, rect.top() + 5.0),
        galley,
        COL_TEXT,
    );

    // Padre · tipo · tamaño · fecha en gris chico.
    let secondary = view::row_secondary(
        parent_dir(&row.path),
        row.is_dir,
        row.size,
        row.mtime,
        &row.name,
        &row.path,
    );
    painter.text(
        egui::pos2(rect.left() + 42.0, rect.top() + 24.0),
        Align2::LEFT_TOP,
        truncate_chars(&secondary, 72),
        FontId::proportional(11.0),
        COL_TEXT_DIM,
    );

    response
}

/// Color distintivo del ícono según el tipo de elemento.
fn kind_color(kind: Kind) -> Color32 {
    match kind {
        Kind::Carpeta => COL_ACCENT,
        Kind::Pdf => Color32::from_rgb(222, 96, 96),
        Kind::Imagen => Color32::from_rgb(92, 184, 130),
        Kind::Texto => Color32::from_rgb(104, 164, 248),
        Kind::Documento => Color32::from_rgb(124, 136, 230),
        Kind::Video => Color32::from_rgb(176, 124, 230),
        Kind::Audio => Color32::from_rgb(232, 164, 92),
        Kind::App => Color32::from_rgb(120, 190, 255),
        Kind::Otros => Color32::from_rgb(128, 140, 158),
    }
}

/// Dibuja el ícono de una fila: carpeta azul o página de color con la
/// extensión (PDF, JPG, TXT...).
fn draw_item_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    is_dir: bool,
    kind: Kind,
    name: &str,
) {
    if is_dir {
        let icon_rect = Rect::from_center_size(center, egui::vec2(18.0, 16.0));
        let tab = Rect::from_min_size(icon_rect.min, egui::vec2(8.0, 3.0));
        painter.rect_filled(tab, CornerRadius::same(1), COL_ACCENT);
        painter.rect_filled(
            Rect::from_min_max(icon_rect.min + egui::vec2(0.0, 2.0), icon_rect.max),
            CornerRadius::same(2),
            COL_ACCENT,
        );
        return;
    }
    let color = kind_color(kind);
    let icon_rect = Rect::from_center_size(center, egui::vec2(20.0, 17.0));
    painter.rect_filled(icon_rect, CornerRadius::same(3), color);
    let fold = Rect::from_min_size(
        egui::pos2(icon_rect.max.x - 5.0, icon_rect.min.y),
        egui::vec2(5.0, 5.0),
    );
    painter.rect_filled(fold, CornerRadius::same(1), Color32::from_black_alpha(70));
    let label = if kind == Kind::App {
        "APP".to_string()
    } else {
        let ext = match name.rfind('.') {
            Some(idx) if idx > 0 => &name[idx + 1..],
            _ => "",
        };
        if ext.is_empty() {
            "DOC".to_string()
        } else {
            truncate_chars(&ext.to_uppercase(), 3)
        }
    };
    painter.text(
        icon_rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(7.5),
        Color32::WHITE,
    );
}

/// Ícono chico para la lista de hijos del panel de vista previa.
fn draw_mini_icon(painter: &egui::Painter, left: f32, top: f32, is_dir: bool, kind: Kind) {
    if is_dir {
        let rect = Rect::from_min_size(egui::pos2(left, top + 2.0), egui::vec2(9.0, 3.0));
        painter.rect_filled(rect, CornerRadius::same(1), COL_ACCENT);
        painter.rect_filled(
            Rect::from_min_size(egui::pos2(left, top + 4.0), egui::vec2(9.0, 7.0)),
            CornerRadius::same(1),
            COL_ACCENT,
        );
    } else {
        let rect = Rect::from_min_size(egui::pos2(left + 1.0, top + 2.0), egui::vec2(7.0, 9.0));
        painter.rect_filled(rect, CornerRadius::same(1), kind_color(kind));
        painter.rect_filled(
            Rect::from_min_size(egui::pos2(left + 2.0, top + 5.0), egui::vec2(5.0, 1.0)),
            CornerRadius::ZERO,
            Color32::from_white_alpha(150),
        );
    }
}

/// Recorta un texto a `max_chars` caracteres agregando `…`.
fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Parte un texto en líneas de hasta `max_chars` (como máximo `max_lines`).
fn wrap_chars(text: &str, max_chars: usize, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        current.push(ch);
        if current.chars().count() >= max_chars {
            lines.push(std::mem::take(&mut current));
            if lines.len() >= max_lines {
                break;
            }
        }
    }
    if !current.is_empty() && lines.len() < max_lines {
        lines.push(current);
    }
    if lines.len() == max_lines
        && text.chars().count() > max_lines * max_chars
        && let Some(last) = lines.last_mut()
    {
        let mut truncated: String = last.chars().take(max_chars.saturating_sub(1)).collect();
        truncated.push('…');
        *last = truncated;
    }
    lines
}

fn draw_preview_card(
    painter: &egui::Painter,
    left: f32,
    top: f32,
    width: f32,
    badge: &str,
    title: &str,
    detail: &str,
) {
    let rect = Rect::from_min_size(egui::pos2(left, top), egui::vec2(width, 88.0));
    painter.rect_filled(rect, CornerRadius::same(8), COL_HOVER);
    painter.text(
        egui::pos2(rect.left() + 12.0, rect.top() + 18.0),
        Align2::LEFT_CENTER,
        badge,
        FontId::proportional(13.0),
        COL_ACCENT,
    );
    painter.text(
        egui::pos2(rect.left() + 12.0, rect.top() + 42.0),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(12.0),
        COL_TEXT,
    );
    painter.text(
        egui::pos2(rect.left() + 12.0, rect.top() + 62.0),
        Align2::LEFT_CENTER,
        truncate_chars(detail, 38),
        FontId::proportional(10.5),
        COL_TEXT_DIM,
    );
}

fn name_layout_job(
    name: &str,
    query: &str,
    size: f32,
    base_color: Color32,
    match_color: Color32,
) -> egui::text::LayoutJob {
    use egui::text::LayoutJob;

    let matched = match_indices(name, query);
    let mut job = LayoutJob {
        text: name.to_string(),
        wrap: egui::text::TextWrapping {
            max_width: f32::INFINITY,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut start_byte = 0usize;
    let mut current: Option<bool> = None;
    for (char_idx, (byte_idx, _)) in name.char_indices().enumerate() {
        let is_match = matched.binary_search(&char_idx).is_ok();
        if let Some(prev) = current
            && prev != is_match
        {
            if start_byte < byte_idx {
                job.sections.push(section(
                    start_byte,
                    byte_idx,
                    prev,
                    size,
                    base_color,
                    match_color,
                ));
            }
            start_byte = byte_idx;
        }
        current = Some(is_match);
    }
    let end = name.len();
    if start_byte < end {
        job.sections.push(section(
            start_byte,
            end,
            current.unwrap_or(false),
            size,
            base_color,
            match_color,
        ));
    }
    if job.sections.is_empty() {
        job.text.clear();
    }
    job
}

fn section(
    start: usize,
    end: usize,
    highlighted: bool,
    size: f32,
    base_color: Color32,
    match_color: Color32,
) -> egui::text::LayoutSection {
    use egui::text::{ByteIndex, LayoutSection, TextFormat};
    LayoutSection::new(
        ByteIndex(start)..ByteIndex(end),
        TextFormat {
            font_id: FontId::proportional(size),
            color: if highlighted { match_color } else { base_color },
            ..Default::default()
        },
    )
}

fn register_hotkey() -> (Option<GlobalHotKeyManager>, Vec<u32>, Option<String>) {
    let manager = match GlobalHotKeyManager::new() {
        Ok(manager) => manager,
        Err(e) => {
            crate::app_log!("spotlite: no se pudo crear el manager de hotkeys: {e}");
            return (None, Vec::new(), None);
        }
    };
    let candidates: [(&str, GlobalModifiers, Code); 2] = [
        ("Alt+Space", GlobalModifiers::ALT, Code::Space),
        (
            "Ctrl+Shift+Space",
            GlobalModifiers::CONTROL | GlobalModifiers::SHIFT,
            Code::Space,
        ),
    ];
    for (label, mods, code) in candidates {
        let hotkey = HotKey::new(Some(mods), code);
        match manager.register(hotkey) {
            Ok(()) => {
                crate::app_log!("spotlite: hotkey global registrado: {label}");
                return (Some(manager), vec![hotkey.id()], Some(label.to_string()));
            }
            Err(e) => {
                crate::app_log!("spotlite: no se pudo registrar {label}: {e}");
            }
        }
    }
    crate::app_log!("spotlite: ningún hotkey global disponible; usa el ícono del tray");
    (Some(manager), Vec::new(), None)
}

fn build_tray() -> Option<TrayHandle> {
    let show_item = MenuItem::new("Mostrar / ocultar Spotlite", true, None);
    let quit_item = MenuItem::new("Salir", true, None);
    let show_id = show_item.id().clone();
    let quit_id = quit_item.id().clone();
    let menu = Menu::new();
    if let Err(e) = menu
        .append(&show_item)
        .and_then(|_| menu.append(&quit_item))
    {
        crate::app_log!("spotlite: no se pudo armar el menú del tray: {e}");
        return None;
    }
    let icon = match Icon::from_rgba(tray_icon_rgba(32), 32, 32) {
        Ok(icon) => icon,
        Err(e) => {
            crate::app_log!("spotlite: ícono de tray inválido: {e}");
            return None;
        }
    };
    match TrayIconBuilder::new()
        .with_tooltip("Spotlite")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .build()
    {
        Ok(tray) => Some(TrayHandle {
            _tray: tray,
            show_id,
            quit_id,
        }),
        Err(e) => {
            crate::app_log!("spotlite: no se pudo crear el ícono del tray: {e}");
            None
        }
    }
}

/// Decodifica un PNG a RGBA8. Devuelve `(ancho, alto, bytes)` o `None` si el
/// asset no se pudiera decodificar.
fn decode_png_rgba(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let decoded = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?;
    let rgba = decoded.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some((width, height, rgba.into_raw()))
}

/// Ícono de la ventana (barra de tareas / Alt+Tab) desde `assets/spotlite-64.png`.
fn load_window_icon() -> Arc<egui::IconData> {
    const SIZE: u32 = 64;
    if let Some((width, height, rgba)) = decode_png_rgba(APP_WINDOW_PNG)
        && width == SIZE
        && height == SIZE
        && rgba.len() == (SIZE * SIZE * 4) as usize
    {
        return Arc::new(egui::IconData {
            rgba,
            width,
            height,
        });
    }
    crate::app_log!("spotlite: spotlite-64.png no se pudo decodificar; usando ícono generado");
    Arc::new(egui::IconData {
        rgba: tray_icon_fallback_rgba(SIZE),
        width: SIZE,
        height: SIZE,
    })
}

/// Ícono de la bandeja del sistema: logo real de `assets/spotlite-32.png`
/// (solo si el PNG no decodificara se cae al generador geométrico).
fn tray_icon_rgba(size: u32) -> Vec<u8> {
    if size == 32
        && let Some((width, height, rgba)) = decode_png_rgba(APP_TRAY_PNG)
        && width == 32
        && height == 32
        && rgba.len() == 32 * 32 * 4
    {
        return rgba;
    }
    tray_icon_fallback_rgba(size)
}

/// Genera un ícono RGBA simple (lente blanca sobre círculo azul) sin assets.
/// Respaldo de `tray_icon_rgba`/`load_window_icon` si un PNG faltara.
fn tray_icon_fallback_rgba(size: u32) -> Vec<u8> {
    let mut data = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) / 2.0;
    let radius = size as f32 / 2.0 - 1.0;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * size + x) * 4) as usize;
            if dist <= radius {
                let ring = (dist - radius * 0.42).abs() <= 1.4;
                let dot = dist <= radius * 0.42 - 1.4;
                let handle = dx > 2.0 && dy > 2.0 && (dx - dy).abs() < 1.8 && dist < radius;
                if ring || dot || handle {
                    data[idx] = 255;
                    data[idx + 1] = 255;
                    data[idx + 2] = 255;
                    data[idx + 3] = 255;
                } else {
                    data[idx] = 66;
                    data[idx + 1] = 133;
                    data[idx + 2] = 244;
                    data[idx + 3] = 255;
                }
            }
        }
    }
    data
}

fn demo_entries() -> Vec<Entry> {
    vec![
        Entry::from_path(
            r"C:\Users\User\Documentos\Proyecto Spotlite\spotlite-plan.md",
            false,
            12_800,
            1_700_000_000,
            101,
        ),
        Entry::from_path(
            r"C:\Users\User\Documentos\Proyecto Spotlite\README.md",
            false,
            4_200,
            1_700_000_100,
            102,
        ),
        Entry::from_path(
            r"C:\Users\User\Documentos\Proyecto Spotlite\src\main.rs",
            false,
            9_800,
            1_700_000_200,
            103,
        ),
        Entry::from_path(
            r"C:\Users\User\Documentos\Proyecto Spotlite\src\app.rs",
            false,
            15_200,
            1_700_000_300,
            104,
        ),
        Entry::from_path(
            r"C:\Users\User\Pictures\Vacaciones\foto-playa.jpg",
            false,
            2_400_000,
            1_700_000_400,
            105,
        ),
        Entry::from_path(r"C:\Users\User\Downloads", true, 0, 1_700_000_500, 106),
    ]
}

/// Resultado de cargar el snapshot al arrancar, con un aviso visible si no hay
/// índice utilizable (en release no hay consola; el mensaje queda en la UI/log).
struct LoadedIndex {
    index: Arc<Index>,
    roots: Vec<String>,
    selftest_query: Option<String>,
    startup_error: Option<String>,
}

/// Carga el índice desde el snapshot; en `--selftest` cae a entradas demo.
/// Devuelve el índice y una query inicial para el selftest.
fn load_index(args: &Args) -> LoadedIndex {
    let snapshot_path: PathBuf = args.snapshot.clone().unwrap_or_else(default_snapshot_path);
    match spotlite_store::read(&snapshot_path) {
        Ok(snapshot) => {
            let count = snapshot.entries.len();
            let query = snapshot
                .entries
                .iter()
                .map(|e| e.name.chars().take(3).collect::<String>())
                .find(|q| !q.trim().is_empty())
                .or_else(|| Some("a".to_string()));
            crate::app_log!(
                "spotlite: snapshot cargado desde {} ({count} entradas)",
                snapshot_path.display()
            );
            let roots = snapshot.meta.roots;
            LoadedIndex {
                index: Arc::new(Index::from_entries(snapshot.entries).with_roots(roots.clone())),
                roots,
                selftest_query: query,
                startup_error: None,
            }
        }
        Err(e) => {
            if args.selftest {
                crate::app_log!(
                    "spotlite: snapshot no disponible en {} ({e}); usando entradas demo para --selftest",
                    snapshot_path.display()
                );
                LoadedIndex {
                    index: Arc::new(Index::from_entries(demo_entries())),
                    roots: vec!["C:\\".to_string()],
                    selftest_query: Some("spotlite".to_string()),
                    startup_error: None,
                }
            } else {
                crate::app_log!(
                    "spotlite: no se pudo leer el snapshot {}: {e}; el índice queda vacío",
                    snapshot_path.display()
                );
                LoadedIndex {
                    index: Arc::new(Index::new()),
                    roots: Vec::new(),
                    selftest_query: None,
                    startup_error: Some(
                        "Sin índice válido · abre Ajustes → Reindexar ahora".to_string(),
                    ),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "spotlite-app-test-{}-{}-{}",
            tag,
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn load_index_missing_snapshot_sets_visible_startup_error() {
        let dir = temp_dir("missing-snapshot");
        let args = Args {
            snapshot: Some(dir.join("no-existe.bin")),
            ..Default::default()
        };
        let loaded = load_index(&args);
        assert!(loaded.index.search("x", 10).is_empty());
        let error = loaded.startup_error.expect("debe avisar en la UI");
        assert!(error.contains("Reindexar ahora"), "error visible: {error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn env_flag_enabled_requires_exact_one() {
        let name = format!(
            "SPOTLITE_TEST_FLAG_{}_{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        // SAFETY: nombre único por test; se limpia al final.
        unsafe { std::env::remove_var(&name) };
        assert!(!env_flag_enabled(&name));
        for (value, expected) in [("1", true), ("0", false), ("", false), ("true", false)] {
            unsafe { std::env::set_var(&name, value) };
            assert_eq!(env_flag_enabled(&name), expected, "valor {value:?}");
        }
        unsafe { std::env::remove_var(&name) };
    }

    #[test]
    fn should_refocus_search_keeps_actions_palette_filter_focused() {
        assert!(should_refocus_search(false, false, false));
        assert!(!should_refocus_search(true, false, false));
        assert!(!should_refocus_search(false, true, false));
        assert!(!should_refocus_search(false, false, true));
        assert!(
            should_refocus_search(false, false, false),
            "show_actions no bloquea el foco"
        );
    }

    #[test]
    fn modal_key_filter_passes_only_safe_navigation_keys() {
        for key in [
            Key::Tab,
            Key::Enter,
            Key::PageUp,
            Key::PageDown,
            Key::ArrowUp,
            Key::ArrowDown,
            Key::Home,
            Key::End,
        ] {
            assert!(modal_key_can_pass(&key), "debe pasar {key:?}");
        }
        for key in [Key::A, Key::C, Key::Space, Key::Delete, Key::F4] {
            assert!(!modal_key_can_pass(&key), "no debe pasar {key:?}");
        }
    }

    #[test]
    fn selftest_update_state_only_uses_sample_when_flag_enabled() {
        let (phase, dialog) = selftest_update_state(false);
        assert!(matches!(phase, UpdatePhase::Idle));
        assert!(dialog.is_none());
        let (phase, dialog) = selftest_update_state(true);
        assert!(matches!(phase, UpdatePhase::Available(_)));
        assert!(matches!(dialog, Some(UpdateDialog::Available(_))));
    }

    #[test]
    fn forward_args_preserve_only_explicit_cli_paths() {
        let args = Args {
            snapshot: Some(PathBuf::from(r"C:\idx\s.bin")),
            frecency: None,
            exclusions: Some(PathBuf::from(r"C:\cfg\ex.json")),
            selftest: false,
        };
        assert_eq!(
            forward_args_from_args(&args),
            vec![
                "--snapshot".to_string(),
                r"C:\idx\s.bin".to_string(),
                "--exclusions".to_string(),
                r"C:\cfg\ex.json".to_string()
            ]
        );
        assert!(forward_args_from_args(&Args::default()).is_empty());
    }

    #[test]
    fn whats_new_dialog_is_not_overwritten_by_available_update_until_dismissed() {
        let whats_new = UpdateDialog::WhatsNew(updater::WhatsNew {
            version: updater::CURRENT_VERSION.to_string(),
            notes: "novedades".to_string(),
        });
        let manifest = updater::selftest_manifest();
        let (dialog, pending) = dialog_after_check(Some(&whats_new), manifest.clone());
        assert!(matches!(dialog, Some(UpdateDialog::WhatsNew(_))));
        assert_eq!(pending, Some(manifest.clone()));
        let (dialog, pending_after) = dialog_after_dismiss(true, pending);
        assert!(matches!(dialog, Some(UpdateDialog::Available(_))));
        assert!(pending_after.is_none());
        assert!(dialog_after_dismiss(false, Some(manifest)).0.is_none());
    }

    #[test]
    fn status_ttl_keeps_update_messages_visible_long_enough() {
        assert_eq!(
            status_ttl("Descargando actualización v0.2.0…"),
            Duration::from_secs(300)
        );
        assert_eq!(
            status_ttl("Error al actualizar: red"),
            Duration::from_secs(10)
        );
        assert_eq!(status_ttl("copiado"), Duration::from_secs(2));
    }

    #[test]
    fn run_reindex_bootstraps_missing_snapshot_from_fallback_root() {
        let dir = temp_dir("bootstrap");
        let root = dir.join("documentos");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("inicio.txt"), b"hola").unwrap();
        std::fs::write(root.join("sub").join("otro.txt"), b"mundo").unwrap();
        let snapshot_path = dir.join("index").join("default.bin");
        let result = run_reindex(
            &ExclusionSettings::default(),
            &snapshot_path,
            Some(root.as_path()),
        );
        match result {
            ReindexMsg::Done {
                index,
                roots,
                summary,
            } => {
                assert_eq!(roots, vec![root.to_string_lossy().into_owned()]);
                assert!(summary.starts_with("Reindexado"), "summary: {summary}");
                let target = root.join("sub").join("inicio.txt");
                assert!(
                    index.find_by_path(&target.to_string_lossy()).is_some(),
                    "el archivo indexado debe estar en el índice"
                );
                let snapshot = spotlite_store::read(&snapshot_path).expect("snapshot escrito");
                assert_eq!(snapshot.meta.roots, roots);
                assert!(!snapshot.entries.is_empty());
                assert_eq!(
                    snapshot
                        .entries
                        .iter()
                        .filter(|e| e.path.ends_with("inicio.txt"))
                        .count(),
                    1,
                    "con una sola raíz la entrada no se duplica ni se pierde"
                );
                assert_eq!(
                    snapshot
                        .entries
                        .iter()
                        .filter(|e| e.path.ends_with("otro.txt"))
                        .count(),
                    1,
                    "con una sola raíz se conservan todas las entradas"
                );
            }
            ReindexMsg::Failed(error) => panic!("reindex falló: {error}"),
            ReindexMsg::Progress { .. } => panic!("run_reindex no devuelve Progress"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cross_root_dedup_only_applies_with_multiple_roots() {
        assert!(!needs_cross_root_dedup(0));
        assert!(
            !needs_cross_root_dedup(1),
            "una sola raíz no debe reservar el HashSet de deduplicación"
        );
        assert!(needs_cross_root_dedup(2));
    }

    #[test]
    fn run_reindex_multi_root_dedupes_paths_repeated_across_roots() {
        let dir = temp_dir("multi-root-dedup");
        let root_a = dir.join("a");
        let root_b = root_a.join("sub");
        std::fs::create_dir_all(&root_b).unwrap();
        std::fs::write(root_a.join("solo_a.txt"), b"a").unwrap();
        std::fs::write(root_b.join("repetido.txt"), b"r").unwrap();
        let snapshot_path = dir.join("index").join("default.bin");
        std::fs::create_dir_all(snapshot_path.parent().unwrap()).unwrap();
        let meta = SnapshotMeta {
            created_unix: 0,
            journal_id: None,
            last_usn: None,
            roots: vec![
                root_a.to_string_lossy().into_owned(),
                root_b.to_string_lossy().into_owned(),
            ],
        };
        spotlite_store::write_atomic_parts(&snapshot_path, &meta, &[]).expect("snapshot inicial");
        let result = run_reindex(&ExclusionSettings::default(), &snapshot_path, None);
        match result {
            ReindexMsg::Done { roots, .. } => {
                assert_eq!(roots, meta.roots, "se conservan el orden y las raíces");
            }
            ReindexMsg::Failed(error) => panic!("reindex falló: {error}"),
            ReindexMsg::Progress { .. } => panic!("run_reindex no devuelve Progress"),
        }
        let snapshot = spotlite_store::read(&snapshot_path).expect("snapshot escrito");
        assert_eq!(snapshot.meta.roots, meta.roots);
        assert_eq!(
            snapshot
                .entries
                .iter()
                .filter(|e| e.path.ends_with("repetido.txt"))
                .count(),
            1,
            "la ruta presente en ambas raíces debe deduplicarse"
        );
        assert_eq!(
            snapshot
                .entries
                .iter()
                .filter(|e| e.path.ends_with("solo_a.txt"))
                .count(),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tray_png_asset_decodes_as_32x32_with_transparent_corner_and_opaque_center() {
        let (width, height, rgba) =
            decode_png_rgba(APP_TRAY_PNG).expect("spotlite-32.png debe decodificar");
        assert_eq!((width, height), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        let alpha_at = |x: usize, y: usize| rgba[(y * 32 + x) * 4 + 3];
        assert_eq!(
            alpha_at(0, 0),
            0,
            "la esquina superior izquierda es transparente"
        );
        assert_eq!(
            alpha_at(31, 31),
            0,
            "la esquina inferior derecha es transparente"
        );
        assert!(alpha_at(16, 16) > 200, "el centro debe ser opaco");
        let tray = tray_icon_rgba(32);
        assert_eq!(tray.len(), 32 * 32 * 4);
        assert_ne!(
            tray,
            tray_icon_fallback_rgba(32),
            "el ícono de bandeja usa el PNG real, no el generador"
        );
        assert_eq!(tray, rgba);
    }

    #[test]
    fn window_png_asset_decodes_to_valid_egui_icon_data() {
        let icon = load_window_icon();
        assert_eq!((icon.width, icon.height), (64, 64));
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        let (width, height, rgba) =
            decode_png_rgba(APP_WINDOW_PNG).expect("spotlite-64.png debe decodificar");
        assert_eq!((width, height), (64, 64));
        assert_eq!(icon.rgba, rgba);
        let center_alpha = rgba[(32 * 64 + 32) * 4 + 3];
        assert!(
            center_alpha > 200,
            "el centro del ícono de ventana es opaco"
        );
        assert_eq!(
            rgba[3], 0,
            "la esquina del ícono de ventana es transparente"
        );
        let _ = egui::ViewportBuilder::default().with_icon(Arc::clone(&icon));
    }

    #[test]
    fn ico_asset_lists_seven_sizes_including_16_32_48_256() {
        let sizes = ico_sizes(APP_ICO).expect("header ICO válido");
        assert_eq!(sizes.len(), 7, "tamaños: {sizes:?}");
        for expected in [16u32, 24, 32, 48, 64, 128, 256] {
            assert!(
                sizes.contains(&expected),
                "falta el tamaño {expected} en {sizes:?}"
            );
        }
    }

    #[test]
    fn run_reindex_emits_progress_phases_before_done() {
        let dir = temp_dir("reindex-progress");
        let root = dir.join("documentos");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("uno.txt"), b"uno").unwrap();
        std::fs::write(root.join("sub").join("dos.txt"), b"dos").unwrap();
        let snapshot_path = dir.join("index").join("default.bin");
        let mut events: Vec<ReindexProgress> = Vec::new();
        let result = run_reindex_with_progress(
            &ExclusionSettings::default(),
            &snapshot_path,
            Some(root.as_path()),
            |progress| events.push(progress),
        );
        assert!(
            matches!(result, ReindexMsg::Done { .. }),
            "el reindexado debe terminar en Done"
        );
        let phases: Vec<&str> = events.iter().map(|e| e.phase.as_str()).collect();
        let first_scan = events
            .iter()
            .position(|e| e.phase.starts_with("Escaneando ") && e.phase.ends_with('…'))
            .unwrap_or_else(|| panic!("falta la fase de escaneo en {phases:?}"));
        assert_eq!(events[first_scan].phase, "Escaneando documentos…");
        let pos = |phase: &str| {
            events
                .iter()
                .position(|e| e.phase == phase)
                .unwrap_or_else(|| panic!("falta la fase {phase:?} en {phases:?}"))
        };
        let apps = pos("Indexando apps de Windows…");
        let write = pos("Guardando índice en disco…");
        let load = pos("Cargando índice en memoria…");
        assert!(
            first_scan < apps && apps < write && write < load,
            "orden de fases inesperado: {phases:?}"
        );
        assert_eq!(
            load,
            events.len() - 1,
            "la última fase es cargar en memoria"
        );
        let mut prev = (0u64, 0u64, 0u64);
        for event in &events {
            assert!(
                event.dirs >= prev.0 && event.entries >= prev.1 && event.excluded >= prev.2,
                "contadores no decrecientes: {event:?} tras {prev:?}"
            );
            prev = (event.dirs, event.entries, event.excluded);
        }
        let last = events.last().unwrap();
        assert!(last.entries >= 2, "contador final de entradas: {last:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn progress_text_shows_phase_counts_and_seconds() {
        let progress = ReindexProgress {
            phase: "Escaneando Documentos…".to_string(),
            dirs: 12,
            entries: 340,
            excluded: 5,
            current_dir: r"C:\Users\User\Documents".to_string(),
        };
        let counts = progress_counts_text(&progress, Duration::from_secs(7));
        assert!(counts.contains("12 carpetas"), "texto: {counts}");
        assert!(counts.contains("340 entradas"), "texto: {counts}");
        assert!(counts.contains("5 excluidos"), "texto: {counts}");
        assert!(counts.contains("7 s"), "texto: {counts}");
        let detail = progress_detail_text(&progress, Duration::from_secs(7), 60);
        assert!(detail.contains("12 carpetas"), "texto: {detail}");
        assert!(detail.contains("7 s"), "texto: {detail}");
        assert!(
            detail.contains(r"C:\Users\User\Documents"),
            "texto: {detail}"
        );
        let singular = ReindexProgress {
            phase: "Guardando índice en disco…".to_string(),
            dirs: 1,
            entries: 1,
            excluded: 0,
            current_dir: String::new(),
        };
        let text = progress_counts_text(&singular, Duration::from_secs(0));
        assert!(text.contains("1 carpeta "), "texto: {text}");
        assert!(text.contains("1 entrada "), "texto: {text}");
        assert!(text.contains("0 excluidos"), "texto: {text}");
        assert!(text.contains("0 s"), "texto: {text}");
        let compact = progress_detail_text(&singular, Duration::from_secs(0), 40);
        assert!(
            !compact.ends_with('·'),
            "sin ruta no queda separador colgando: {compact}"
        );
        let footer = progress_footer_text(&progress, Duration::from_secs(7), 12);
        assert!(
            footer.starts_with("Escaneando Documentos… · 7 s"),
            "footer: {footer}"
        );
        assert!(footer.contains("12 carpetas"), "footer: {footer}");
        assert!(footer.ends_with('…'), "la ruta se trunca: {footer}");
    }

    #[test]
    fn progress_text_truncates_long_paths_utf8_safe() {
        let long_path = r"C:\Users\Usuario\Documentos\Ñandú\Proyectos\año\ configuración\ruta muy larga con tildes\sub";
        let progress = ReindexProgress {
            phase: "Escaneando…".to_string(),
            dirs: 3,
            entries: 9,
            excluded: 0,
            current_dir: long_path.to_string(),
        };
        let detail = progress_detail_text(&progress, Duration::from_secs(1), 24);
        let dir_part = detail
            .rsplit(" · ")
            .next()
            .expect("la parte final es la ruta");
        assert!(
            dir_part.chars().count() <= 24,
            "ruta truncada a 24 caracteres: {dir_part:?}"
        );
        assert!(
            dir_part.ends_with('…'),
            "ruta truncada termina en …: {dir_part:?}"
        );
        assert!(
            dir_part.starts_with("C:\\Users\\"),
            "conserva el inicio: {dir_part:?}"
        );
        assert!(
            long_path.starts_with(dir_part.trim_end_matches('…')),
            "el prefijo debe corresponder a la ruta original"
        );
    }
}
