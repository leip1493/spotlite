//! Walker NTFS sin privilegios para Spotlite (VS2b).
//!
//! Recorre un árbol de directorios en Windows sin requerir administrador:
//! - No incluye `root` en `entries`; incluye archivos y directorios debajo.
//! - Omite por completo directorios excluidos (ni se emiten ni se descienden).
//! - Con `follow_links == false` no emite ni desciende reparse points
//!   (junctions / symlinks de directorio ni de archivo).
//! - Con `follow_links == true` desciende reparse points de directorio con
//!   protección contra ciclos (por ruta canónica visitada).
//! - Los errores de permisos/IO se acumulan en `errors` sin abortar el walk.
//! - Soporta rutas > 260 chars usando el prefijo verbatim `\\?\` en las llamadas
//!   Win32 internas, devolviendo en `Entry.path` la ruta normal sin `\\?\`.
//! - `Entry.mtime` en segundos unix; `size` real para archivos y `0` para dirs.
//! - `Entry.file_id` es el FileId NTFS real (obtenido con
//!   `GetFileInformationByHandleEx(FileIdBothDirectoryInfo)`).
//! - `entries` ordenado por `path` ascendente (determinista).
//!
//! ## Exclusiones builtin
//!
//! [`is_excluded_dir`] reconoce (case-insensitive) los directorios de sistema:
//! `$Recycle.Bin`, `System Volume Information`, `$WinREAgent`, `Config.Msi`,
//! `$SysReset`, `Windows.old`.

#![cfg(windows)]

use spotlite_core::entry::Entry;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// Opciones del walk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalkOptions {
    /// Seguir junctions/symlinks de directorio (con protección contra ciclos).
    pub follow_links: bool,
    /// Nombres de directorio (o rutas completas) a excluir, case-insensitive.
    pub extra_excludes: Vec<String>,
    /// Profundidad máxima (hijos directos de `root` = profundidad 1).
    pub max_depth: Option<usize>,
    /// Reglas de exclusión por categoría (artefactos de build, dependencias,
    /// temporales, binarios…) más extras del usuario. Ver `spotlite-config`.
    pub exclusion_rules: spotlite_config::ExclusionRules,
}

/// Error no fatal ocurrido durante el walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkError {
    /// Ruta (normal, sin `\\?\`) asociada al error.
    pub path: String,
    /// Descripción del error.
    pub message: String,
}

/// Resultado de un walk: entradas recolectadas y errores no fatales.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WalkOutcome {
    pub entries: Vec<Entry>,
    pub errors: Vec<WalkError>,
    /// Cantidad de directorios/archivos saltados por las reglas de exclusión.
    pub excluded: usize,
}

/// Progreso incremental de un walk en curso (ver [`walk_with_progress`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkProgress {
    /// Directorios enumerados hasta el momento (incluye la raíz).
    pub dirs_scanned: u64,
    /// Entradas (archivos y directorios) encontradas hasta el momento.
    pub entries_found: u64,
    /// Elementos descartados por reglas de exclusión hasta el momento.
    pub excluded: u64,
    /// Último directorio que se empezó a enumerar (ruta normal, sin `\\?\`).
    pub current_dir: String,
}

/// Intervalo mínimo entre eventos intermedios de progreso (~120 ms).
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

/// Acumuladores compartidos por los workers cuando se reporta progreso.
///
/// Los conteos son atómicos (una operación por directorio/entrada, sin locks);
/// el mutex solo protege `current_dir` y se toma una vez por directorio.
struct ProgressShared {
    dirs_scanned: AtomicU64,
    entries_found: AtomicU64,
    excluded: AtomicU64,
    current_dir: Mutex<String>,
}

impl ProgressShared {
    fn new(root: &str) -> Self {
        Self {
            dirs_scanned: AtomicU64::new(0),
            entries_found: AtomicU64::new(0),
            excluded: AtomicU64::new(0),
            current_dir: Mutex::new(root.to_string()),
        }
    }

    /// Foto del avance actual; cada contador es monótono entre llamadas.
    fn snapshot(&self) -> WalkProgress {
        WalkProgress {
            dirs_scanned: self.dirs_scanned.load(Ordering::Relaxed),
            entries_found: self.entries_found.load(Ordering::Relaxed),
            excluded: self.excluded.load(Ordering::Relaxed),
            current_dir: self.current_dir.lock().unwrap().clone(),
        }
    }
}

/// Sumidero de progreso monomorfizado: `walk()` usa [`SinProgreso`], que se
/// reduce a nada en el camino caliente.
trait ProgressSink: Sync {
    fn start_dir(&self, dir: &str);
    fn finish_dir(&self);
    fn add_entry(&self);
    fn add_excluded(&self);
}

/// Implementación vacía para `walk()` (cero overhead).
struct SinProgreso;

impl ProgressSink for SinProgreso {
    #[inline(always)]
    fn start_dir(&self, _dir: &str) {}
    #[inline(always)]
    fn finish_dir(&self) {}
    #[inline(always)]
    fn add_entry(&self) {}
    #[inline(always)]
    fn add_excluded(&self) {}
}

impl ProgressSink for ProgressShared {
    fn start_dir(&self, dir: &str) {
        *self.current_dir.lock().unwrap() = dir.to_string();
    }

    fn finish_dir(&self) {
        self.dirs_scanned.fetch_add(1, Ordering::Relaxed);
    }

    fn add_entry(&self) {
        self.entries_found.fetch_add(1, Ordering::Relaxed);
    }

    fn add_excluded(&self) {
        self.excluded.fetch_add(1, Ordering::Relaxed);
    }
}

/// Despierta al emisor de progreso al concluir el walk (incluso si hay panic),
/// para que el hilo coordinador siempre termine y emita el evento final.
struct FinishFlag<'a> {
    finished: &'a Mutex<bool>,
    cv: &'a Condvar,
}

impl Drop for FinishFlag<'_> {
    fn drop(&mut self) {
        let mut guard = self
            .finished
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = true;
        self.cv.notify_all();
    }
}

/// Directorios de sistema excluidos por defecto (comparación case-insensitive).
const BUILTIN_EXCLUDED_DIRS: &[&str] = &[
    "$Recycle.Bin",
    "System Volume Information",
    "$WinREAgent",
    "Config.Msi",
    "$SysReset",
    "Windows.old",
];

/// Indica si `name` es un directorio de sistema excluido por defecto
/// (comparación case-insensitive).
pub fn is_excluded_dir(name: &str) -> bool {
    BUILTIN_EXCLUDED_DIRS
        .iter()
        .any(|d| d.eq_ignore_ascii_case(name))
}

/// Exclusiones extra normalizadas una sola vez por walk.
struct Excludes {
    names: Vec<String>,
    paths: Vec<String>,
}

impl Excludes {
    fn new(extra: &[String]) -> Self {
        let mut names = Vec::new();
        let mut paths = Vec::new();
        for e in extra {
            let e = e.trim_end_matches(['\\', '/']);
            if e.is_empty() {
                continue;
            }
            if !e.contains(['\\', '/']) {
                names.push(e.to_string());
            } else {
                paths.push(e.replace('/', "\\"));
            }
        }
        Self { names, paths }
    }

    fn matches(&self, name: &str, path: &str) -> bool {
        self.names.iter().any(|e| e.eq_ignore_ascii_case(name))
            || self.paths.iter().any(|e| e.eq_ignore_ascii_case(path))
    }
}

/// Tarea de enumeración de un directorio.
struct Task {
    display: String,
    depth: usize,
}

struct QueueState {
    queue: Vec<Task>,
    /// Tareas pendientes totales: en cola + en proceso.
    remaining: usize,
}

struct Shared {
    state: Mutex<QueueState>,
    cv: Condvar,
    /// Rutas canónicas ya visitadas (solo se usa con `follow_links`).
    visited: Mutex<HashSet<String>>,
}

/// Recorre `root` según `opts`.
///
/// Camino sin reporte de progreso: no crea hilos extra ni toca atómicos.
pub fn walk(root: &Path, opts: &WalkOptions) -> WalkOutcome {
    walk_inner(root, opts, &SinProgreso)
}

/// Recorre `root` según `opts` e invoca `on_progress` con el avance acumulado.
///
/// El callback se ejecuta siempre desde un único hilo coordinador: el primer
/// evento se emite de inmediato, los intermedios se throttlean a ~120 ms y al
/// concluir el walk se garantiza un evento final con los totales definitivos
/// (coinciden con `WalkOutcome::entries.len()` y `WalkOutcome::excluded`). Los
/// workers solo actualizan contadores atómicos (más un lock por directorio para
/// `current_dir`), sin contención por archivo.
pub fn walk_with_progress<F>(root: &Path, options: &WalkOptions, on_progress: F) -> WalkOutcome
where
    F: FnMut(&WalkProgress) + Send,
{
    let progress = ProgressShared::new(&normalize_root(root));
    let finished = Mutex::new(false);
    let finished_cv = Condvar::new();

    std::thread::scope(|scope| {
        let progress_ref = &progress;
        let finished_ref = &finished;
        let cv_ref = &finished_cv;
        let emitter = scope.spawn(move || {
            let mut on_progress = on_progress;
            loop {
                on_progress(&progress_ref.snapshot());
                let guard = finished_ref.lock().unwrap();
                if *guard {
                    break;
                }
                let (guard, _timeout) = cv_ref.wait_timeout(guard, PROGRESS_INTERVAL).unwrap();
                let done = *guard;
                drop(guard);
                if done {
                    break;
                }
            }
            // Emisión final garantizada: los workers ya terminaron y los
            // acumuladores reflejan los totales definitivos del walk.
            on_progress(&progress_ref.snapshot());
        });

        // Garantiza despertar al emisor aunque `walk_inner` entre en panic.
        let finish_guard = FinishFlag {
            finished: &finished,
            cv: &finished_cv,
        };
        let outcome = walk_inner(root, options, &progress);
        drop(finish_guard);
        emitter
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
        outcome
    })
}

/// Implementación común del walk, parametrizada por el sumidero de progreso.
fn walk_inner<P: ProgressSink>(root: &Path, opts: &WalkOptions, progress: &P) -> WalkOutcome {
    let root_display = normalize_root(root);
    let excludes = Excludes::new(&opts.extra_excludes);
    let visited = Mutex::new(HashSet::new());
    if opts.follow_links {
        visited.lock().unwrap().insert(canonical_key(&root_display));
    }
    let shared = Shared {
        state: Mutex::new(QueueState {
            queue: vec![Task {
                display: root_display,
                depth: 1,
            }],
            remaining: 1,
        }),
        cv: Condvar::new(),
        visited,
    };

    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut results: Vec<(Vec<Entry>, Vec<WalkError>, usize)> = Vec::with_capacity(threads);
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let shared = &shared;
            let excludes = &excludes;
            handles.push(scope.spawn(move || worker(shared, opts, excludes, progress)));
        }
        for handle in handles {
            results.push(
                handle
                    .join()
                    .unwrap_or_else(|p| std::panic::resume_unwind(p)),
            );
        }
    });

    let mut entries = Vec::new();
    let mut errors = Vec::new();
    let mut excluded = 0usize;
    for (mut e, mut er, ex) in results {
        entries.append(&mut e);
        errors.append(&mut er);
        excluded += ex;
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    errors.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.message.cmp(&b.message)));
    WalkOutcome {
        entries,
        errors,
        excluded,
    }
}

/// Bucle de un hilo trabajador: saca tareas de la cola compartida, enumera el
/// directorio y encola los subdirectorios. Termina cuando `remaining == 0`.
fn worker<P: ProgressSink>(
    shared: &Shared,
    opts: &WalkOptions,
    excludes: &Excludes,
    progress: &P,
) -> (Vec<Entry>, Vec<WalkError>, usize) {
    let mut entries = Vec::new();
    let mut errors = Vec::new();
    let mut excluded = 0usize;
    let rules = &opts.exclusion_rules;
    let mut enumerator = win::Enumerator::new();
    let mut raw = Vec::new();
    let mut children: Vec<Task> = Vec::new();

    loop {
        let task = {
            let mut st = shared.state.lock().unwrap();
            loop {
                if let Some(t) = st.queue.pop() {
                    break Some(t);
                }
                if st.remaining == 0 {
                    break None;
                }
                st = shared.cv.wait(st).unwrap();
            }
        };
        let Some(task) = task else {
            break;
        };

        let depth = task.depth;
        if let Some(max) = opts.max_depth
            && depth > max
        {
            finish_task(shared, 0, &mut children);
            continue;
        }

        children.clear();
        let can_descend = opts.max_depth.is_none_or(|max| depth < max);
        progress.start_dir(&task.display);
        match enumerator.list_dir(&task.display, &mut raw) {
            Ok(()) => {
                for r in raw.drain(..) {
                    let is_dir = r.is_dir;
                    if !opts.follow_links && r.is_reparse {
                        continue;
                    }
                    let child = join_display(&task.display, &r.name);
                    if is_dir
                        && (is_excluded_dir(&r.name)
                            || excludes.matches(&r.name, &child)
                            || rules.is_excluded_dir(&r.name))
                    {
                        excluded += 1;
                        progress.add_excluded();
                        continue;
                    }
                    if !is_dir && rules.is_excluded_file(&r.name) {
                        excluded += 1;
                        progress.add_excluded();
                        continue;
                    }
                    let descend = if is_dir && can_descend {
                        if opts.follow_links {
                            let key = canonical_key(&child);
                            let mut vis = shared.visited.lock().unwrap();
                            vis.insert(key)
                        } else {
                            true
                        }
                    } else {
                        false
                    };
                    if descend {
                        children.push(Task {
                            display: child.clone(),
                            depth: depth + 1,
                        });
                    }
                    let size = if is_dir { 0 } else { r.size };
                    entries.push(Entry {
                        path: child,
                        name: r.name,
                        is_dir,
                        size,
                        mtime: r.mtime,
                        file_id: r.file_id,
                    });
                    progress.add_entry();
                }
            }
            Err(e) => {
                errors.push(WalkError {
                    path: task.display,
                    message: e.to_string(),
                });
            }
        }
        progress.finish_dir();

        finish_task(shared, children.len(), &mut children);
    }

    (entries, errors, excluded)
}

/// Registra el fin de una tarea y publica los hijos en la cola compartida.
fn finish_task(shared: &Shared, added: usize, children: &mut Vec<Task>) {
    let mut st = shared.state.lock().unwrap();
    let was_empty = st.queue.is_empty();
    if added > 0 {
        st.remaining += added;
        st.queue.append(children);
    }
    st.remaining -= 1;
    if st.remaining == 0 || (added > 0 && was_empty) {
        shared.cv.notify_all();
    }
}

fn normalize_root(root: &Path) -> String {
    let abs = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let s = abs.to_string_lossy().replace('/', "\\");
    let s = strip_verbatim_prefix(&s);
    let trimmed = if s.len() > 3 {
        s.trim_end_matches('\\')
    } else {
        &s
    };
    if trimmed.is_empty() {
        s
    } else {
        trimmed.to_string()
    }
}

/// Quita el prefijo verbatim `\\?\` (o `\\?\UNC\`) para la ruta visible.
fn strip_verbatim_prefix(s: &str) -> String {
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{}", rest)
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.to_string()
    }
}

fn join_display(parent: &str, name: &str) -> String {
    if parent.ends_with('\\') || parent.ends_with('/') {
        format!("{}{}", parent, name)
    } else {
        format!(r"{}\{}", parent, name)
    }
}

fn canonical_key(display: &str) -> String {
    match fs::canonicalize(display) {
        Ok(p) => p.to_string_lossy().to_lowercase(),
        Err(_) => display.replace('/', "\\").to_lowercase(),
    }
}

/// Diferencia entre 1601-01-01 y 1970-01-01 en unidades de 100 ns (FILETIME).
const WINDOWS_TO_UNIX_100NS: i64 = 116_444_736_000_000_000;

/// Convierte un `FILETIME` (100 ns desde 1601, UTC) a segundos unix.
fn filetime_to_unix_seconds(ticks: i64) -> u64 {
    if ticks <= WINDOWS_TO_UNIX_100NS {
        0
    } else {
        ((ticks - WINDOWS_TO_UNIX_100NS) / 10_000_000) as u64
    }
}

/// Entrada cruda devuelta por la enumeración Win32 de un directorio.
#[derive(Debug)]
struct RawEntry {
    name: String,
    is_dir: bool,
    is_reparse: bool,
    size: u64,
    mtime: u64,
    file_id: u64,
}

mod win {
    use super::{RawEntry, filetime_to_unix_seconds};
    use std::ffi::c_void;
    use std::io;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdBothDirectoryInfo, GetFileInformationByHandleEx,
        OPEN_EXISTING,
    };

    /// Buffer de enumeración (64 KB, alineado a 8 bytes con `Vec<u64>`).
    const BUF_BYTES: usize = 64 * 1024;
    const NAME_OFFSET: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    /// Enumerador reutilizable por hilo: conserva el buffer de 64 KB y los
    /// buffers auxiliares (ruta normalizada y UTF-16) entre directorios.
    pub struct Enumerator {
        buf: Vec<u64>,
        wide: Vec<u16>,
        norm: String,
    }

    impl Enumerator {
        pub fn new() -> Self {
            Self {
                buf: vec![0u64; BUF_BYTES / 8],
                wide: Vec::with_capacity(320),
                norm: String::with_capacity(320),
            }
        }

        /// Enumera un directorio usando `CreateFileW` +
        /// `GetFileInformationByHandleEx` (`FileIdBothDirectoryInfo`).
        /// `display` es la ruta normal (sin `\\?\`); se le agrega el prefijo
        /// verbatim internamente. `out` se limpia y reutiliza su capacidad.
        pub fn list_dir(&mut self, display: &str, out: &mut Vec<RawEntry>) -> io::Result<()> {
            out.clear();
            self.norm.clear();
            if display.contains('/') {
                for c in display.chars() {
                    self.norm.push(if c == '/' { '\\' } else { c });
                }
            } else {
                self.norm.push_str(display);
            }
            self.wide.clear();
            if self.norm.starts_with(r"\\?\") {
                self.wide.extend(self.norm.encode_utf16());
            } else if let Some(rest) = self.norm.strip_prefix(r"\\") {
                self.wide.extend(r"\\?\UNC\".encode_utf16());
                self.wide.extend(rest.encode_utf16());
            } else {
                self.wide.extend(r"\\?\".encode_utf16());
                self.wide.extend(self.norm.encode_utf16());
            }
            self.wide.push(0);

            unsafe {
                let handle = CreateFileW(
                    self.wide.as_ptr(),
                    FILE_LIST_DIRECTORY,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                    0,
                );
                if handle == INVALID_HANDLE_VALUE || handle == 0 {
                    return Err(io::Error::last_os_error());
                }
                let _guard = HandleGuard(handle);

                loop {
                    let ok = GetFileInformationByHandleEx(
                        handle,
                        FileIdBothDirectoryInfo,
                        self.buf.as_mut_ptr() as *mut c_void,
                        BUF_BYTES as u32,
                    );
                    if ok == 0 {
                        let err = io::Error::last_os_error();
                        if err.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                            break;
                        }
                        return Err(err);
                    }
                    let base = self.buf.as_ptr() as *const u8;
                    let mut offset = 0usize;
                    loop {
                        let info = std::ptr::read_unaligned(
                            base.add(offset) as *const FILE_ID_BOTH_DIR_INFO
                        );
                        let name_len = (info.FileNameLength / 2) as usize;
                        let name_ptr = base.add(offset + NAME_OFFSET) as *const u16;
                        let name_slice = std::slice::from_raw_parts(name_ptr, name_len);
                        let is_dot = name_len == 1 && name_slice[0] == b'.' as u16;
                        let is_dotdot = name_len == 2
                            && name_slice[0] == b'.' as u16
                            && name_slice[1] == b'.' as u16;
                        if !is_dot && !is_dotdot {
                            let name = String::from_utf16_lossy(name_slice);
                            let attrs = info.FileAttributes;
                            let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
                            let is_reparse = attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                            let size = if is_dir {
                                0
                            } else {
                                info.EndOfFile.max(0) as u64
                            };
                            out.push(RawEntry {
                                name,
                                is_dir,
                                is_reparse,
                                size,
                                mtime: filetime_to_unix_seconds(info.LastWriteTime),
                                file_id: info.FileId as u64,
                            });
                        }
                        let next = info.NextEntryOffset as usize;
                        if next == 0 {
                            break;
                        }
                        offset += next;
                        if offset >= BUF_BYTES {
                            break;
                        }
                    }
                }
            }
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{SystemTime, UNIX_EPOCH};

        static COUNTER: AtomicU64 = AtomicU64::new(0);

        fn temp_dir(label: &str) -> PathBuf {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let p = std::env::temp_dir().join(format!(
                "spotlite-walk-unit-{label}-{}-{nanos}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&p).unwrap();
            p
        }

        #[test]
        fn enumerator_reuses_enumeration_buffer_across_calls() {
            let dir = temp_dir("bufreuse");
            std::fs::write(dir.join("a.txt"), b"hola").unwrap();
            std::fs::write(dir.join("b.txt"), b"mundo").unwrap();
            std::fs::create_dir_all(dir.join("sub")).unwrap();

            let display = dir.display().to_string();
            let mut en = Enumerator::new();
            let mut out = Vec::new();

            let buf_ptr_before = en.buf.as_ptr();
            let buf_cap_before = en.buf.capacity();

            en.list_dir(&display, &mut out).expect("primer listado");
            let len1 = out.len();
            assert_eq!(len1, 3, "a.txt, b.txt y sub: {out:?}");
            let wide_ptr_after_first = en.wide.as_ptr();
            let wide_cap_after_first = en.wide.capacity();

            en.list_dir(&display, &mut out).expect("segundo listado");
            assert_eq!(
                out.len(),
                len1,
                "out debe limpiarse/reutilizarse, no acumular"
            );
            assert_eq!(
                en.buf.as_ptr(),
                buf_ptr_before,
                "el buffer de enumeración debe reutilizarse sin reasignar"
            );
            assert_eq!(en.buf.capacity(), buf_cap_before);
            assert_eq!(
                en.wide.as_ptr(),
                wide_ptr_after_first,
                "el buffer UTF-16 debe reutilizarse"
            );
            assert_eq!(en.wide.capacity(), wide_cap_after_first);

            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Directorio temporal único con limpieza en `Drop`.
    struct TempTree {
        path: PathBuf,
    }

    impl TempTree {
        fn new(label: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "spotlite-walk-progress-{label}-{}-{nanos}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("crear temp dir");
            Self { path }
        }

        /// Raíz absoluta normalizada (sin prefijo verbatim `\\?\`).
        fn root(&self) -> PathBuf {
            let abs = fs::canonicalize(&self.path).expect("canonicalizar raíz");
            let s = abs.to_string_lossy();
            let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
            let s = if s.len() > 3 {
                s.trim_end_matches('\\')
            } else {
                s
            };
            PathBuf::from(s)
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn assert_counts_non_decreasing(events: &[WalkProgress]) {
        for pair in events.windows(2) {
            let (prev, next) = (&pair[0], &pair[1]);
            assert!(
                next.dirs_scanned >= prev.dirs_scanned,
                "dirs_scanned decreció: {} -> {} ({events:?})",
                prev.dirs_scanned,
                next.dirs_scanned
            );
            assert!(
                next.entries_found >= prev.entries_found,
                "entries_found decreció: {} -> {} ({events:?})",
                prev.entries_found,
                next.entries_found
            );
            assert!(
                next.excluded >= prev.excluded,
                "excluded decreció: {} -> {} ({events:?})",
                prev.excluded,
                next.excluded
            );
        }
    }

    fn assert_current_dir_under_root(events: &[WalkProgress], root: &Path) {
        let root_norm = root.to_string_lossy().replace('/', "\\").to_lowercase();
        for ev in events {
            assert!(
                Path::new(&ev.current_dir).is_absolute(),
                "current_dir debe ser absoluto: {:?}",
                ev.current_dir
            );
            assert!(
                ev.current_dir.to_lowercase().starts_with(&root_norm),
                "current_dir {:?} debe colgar de {:?}",
                ev.current_dir,
                root_norm
            );
        }
    }

    #[test]
    fn walk_with_progress_empty_root_emits_final_event() {
        let tree = TempTree::new("empty");
        let root = tree.root();
        let opts = WalkOptions::default();

        let expected = walk(&root, &opts);
        assert!(expected.entries.is_empty());
        assert_eq!(expected.excluded, 0);

        let mut events = Vec::new();
        let outcome = walk_with_progress(&root, &opts, |p| events.push(p.clone()));

        assert_eq!(outcome, expected, "mismo resultado que walk()");
        assert!(!events.is_empty(), "siempre debe haber al menos un evento");
        assert_counts_non_decreasing(&events);
        assert_current_dir_under_root(&events, &root);

        let last = events.last().unwrap();
        assert_eq!(last.entries_found, outcome.entries.len() as u64);
        assert_eq!(last.excluded, outcome.excluded as u64);
        assert_eq!(last.dirs_scanned, 1, "la raíz vacía se enumera una vez");
        assert_eq!(
            last.current_dir.to_lowercase(),
            root.to_string_lossy().replace('/', "\\").to_lowercase()
        );
    }

    #[test]
    fn walk_with_progress_matches_walk_with_excluded_dirs() {
        let tree = TempTree::new("excluded");
        let root = tree.root();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src").join("main.rs"), "fn main() {}").unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("docs").join("guía ñ.txt"), "hola").unwrap();
        fs::create_dir_all(root.join("sub").join("vacío")).unwrap();
        fs::write(root.join("raíz.txt"), "abc").unwrap();
        // Excluido por nombre en `extra_excludes` (no se desciende).
        fs::create_dir_all(root.join("node_modules").join("pkg")).unwrap();
        fs::write(root.join("node_modules").join("pkg").join("index.js"), "x").unwrap();
        // Excluido por builtin (`$Recycle.Bin`).
        fs::create_dir_all(root.join("$Recycle.Bin")).unwrap();
        fs::write(root.join("$Recycle.Bin").join("basura.txt"), "x").unwrap();

        let opts = WalkOptions {
            extra_excludes: vec!["node_modules".to_string()],
            ..WalkOptions::default()
        };

        let expected = walk(&root, &opts);
        assert!(expected.errors.is_empty(), "{:?}", expected.errors);
        assert_eq!(expected.excluded, 2, "node_modules y $Recycle.Bin");
        assert_eq!(
            expected.entries.len(),
            7,
            "{:?}",
            expected.entries.iter().map(|e| &e.path).collect::<Vec<_>>()
        );

        let mut events = Vec::new();
        let outcome = walk_with_progress(&root, &opts, |p| events.push(p.clone()));

        assert_eq!(outcome, expected);
        assert_eq!(outcome.errors, expected.errors);
        assert_eq!(
            outcome.entries, expected.entries,
            "mismo orden determinista"
        );
        assert_eq!(outcome.excluded, expected.excluded);

        assert!(!events.is_empty());
        assert_counts_non_decreasing(&events);
        assert_current_dir_under_root(&events, &root);

        let last = events.last().unwrap();
        assert_eq!(last.entries_found, outcome.entries.len() as u64);
        assert_eq!(last.excluded, outcome.excluded as u64);
        let dir_entries = outcome.entries.iter().filter(|e| e.is_dir).count() as u64;
        assert_eq!(
            last.dirs_scanned,
            dir_entries + 1,
            "raíz + directorios emitidos (los excluidos no se enumeran)"
        );
    }

    #[test]
    fn walk_with_progress_reports_monotonic_counts_and_final_totals() {
        let tree = TempTree::new("many");
        let root = tree.root();
        // Suficientes directorios/archivos para dar tiempo a varios ticks de
        // throttling; el test no depende de cuántos eventos intermedios salgan
        // porque la emisión final siempre ocurre.
        for a in 0..6 {
            for b in 0..4 {
                for c in 0..3 {
                    let dir = root
                        .join(format!("d{a}"))
                        .join(format!("s{b}"))
                        .join(format!("t{c}"));
                    fs::create_dir_all(&dir).unwrap();
                    fs::write(dir.join(format!("f{c}.txt")), "x").unwrap();
                }
            }
            fs::write(root.join(format!("d{a}")).join("nota.txt"), "x").unwrap();
        }

        let opts = WalkOptions::default();
        let expected = walk(&root, &opts);
        assert!(expected.errors.is_empty(), "{:?}", expected.errors);

        let mut events = Vec::new();
        let outcome = walk_with_progress(&root, &opts, |p| events.push(p.clone()));

        assert_eq!(outcome, expected, "entries/excluded/errores idénticos");
        assert_eq!(
            outcome.entries, expected.entries,
            "mismo orden determinista"
        );
        assert_eq!(outcome.excluded, expected.excluded);

        assert!(!events.is_empty());
        assert_counts_non_decreasing(&events);
        assert_current_dir_under_root(&events, &root);

        let last = events.last().unwrap();
        assert_eq!(
            last.entries_found,
            outcome.entries.len() as u64,
            "el total final debe coincidir con outcome.entries.len()"
        );
        assert_eq!(last.excluded, outcome.excluded as u64);
        let dir_entries = outcome.entries.iter().filter(|e| e.is_dir).count() as u64;
        assert_eq!(last.dirs_scanned, dir_entries + 1);
        assert!(
            outcome.entries.len() as u64 > dir_entries,
            "el fixture debe incluir archivos"
        );
    }
}
