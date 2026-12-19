//! Enumeración de aplicaciones lanzables de Windows.
//!
//! Fuentes:
//! - accesos directos `.lnk` en el Menú Inicio del usuario y de todos los
//!   usuarios, y en los escritorios del usuario y público;
//! - aplicaciones UWP/Store de `shell:AppsFolder` (best-effort, vía COM).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use spotlite_core::entry::Entry;

/// Origen de una aplicación enumerada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppSource {
    StartMenu,
    Desktop,
    Uwp,
}

/// Aplicación lanzable descubierta en el sistema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// Nombre visible, sin la extensión `.lnk`.
    pub name: String,
    /// Ruta del `.lnk` o `shell:AppsFolder\<AppUserModelId>` para UWP.
    pub shortcut_path: String,
    /// Destino resuelto del acceso directo (mejor esfuerzo).
    pub target: Option<String>,
    pub source: AppSource,
}

/// Raíces estándar donde Windows guarda accesos directos de aplicaciones.
///
/// Orden:
/// 1. `%APPDATA%\Microsoft\Windows\Start Menu\Programs`
/// 2. `%PROGRAMDATA%\Microsoft\Windows\Start Menu\Programs`
/// 3. `%USERPROFILE%\Desktop`
/// 4. `%PUBLIC%\Desktop`
///
/// Política: solo se devuelven las rutas cuya variable de entorno está
/// definida y cuyo directorio existe en disco. Las ausentes se filtran.
pub fn default_shortcut_roots() -> Vec<PathBuf> {
    let candidates = [
        (
            "APPDATA",
            &["Microsoft", "Windows", "Start Menu", "Programs"][..],
        ),
        (
            "PROGRAMDATA",
            &["Microsoft", "Windows", "Start Menu", "Programs"][..],
        ),
        ("USERPROFILE", &["Desktop"][..]),
        ("PUBLIC", &["Desktop"][..]),
    ];
    let mut roots = Vec::new();
    for (var, parts) in candidates {
        let Some(base) = std::env::var_os(var) else {
            continue;
        };
        if base.is_empty() {
            continue;
        }
        let mut path = PathBuf::from(base);
        for part in parts {
            path.push(part);
        }
        if path.is_dir() {
            roots.push(path);
        }
    }
    roots
}

/// Enumera accesos directos `.lnk` bajo `roots` recursivamente.
///
/// - No sigue symlinks ni junctions/reparse points.
/// - Acepta la extensión `.lnk` sin distinguir mayúsculas/minúsculas.
/// - El nombre visible es el `file_stem` (sin `.lnk`); se ignoran nombres
///   vacíos o solo con espacios.
/// - Dedupe por `(name.to_lowercase(), target.map(to_lowercase))`; cuando hay
///   colisión gana la ruta lexicográficamente menor.
/// - `source` se deduce de los componentes de la ruta: `Start Menu` →
///   `StartMenu`, `Desktop` → `Desktop`, cualquier otra → `StartMenu`.
/// - Orden final determinista: `name` asc, luego `shortcut_path` asc.
/// - Raíces inexistentes y errores de lectura se ignoran sin panic.
pub fn enumerate_shortcut_apps(roots: &[PathBuf]) -> Vec<AppEntry> {
    #[cfg(windows)]
    let _com = win::ComGuard::new();

    let mut files = Vec::new();
    for root in roots {
        collect_shortcut_files(root, &mut files);
    }
    files.sort();

    let mut apps = Vec::new();
    let mut seen: HashSet<(String, Option<String>)> = HashSet::new();
    for path in files {
        let Some(name) = shortcut_display_name(&path) else {
            continue;
        };
        let target = resolve_target(&path);
        let key = (
            name.to_lowercase(),
            target.as_ref().map(|t| t.to_lowercase()),
        );
        if !seen.insert(key) {
            continue;
        }
        apps.push(AppEntry {
            shortcut_path: path.to_string_lossy().into_owned(),
            name,
            target,
            source: classify_source(&path),
        });
    }

    apps.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.shortcut_path.cmp(&b.shortcut_path))
    });
    apps
}

fn resolve_target(path: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        win::resolve_shortcut_target(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

fn is_lnk(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
}

impl AppEntry {
    /// Construye la `Entry` del índice para este acceso directo.
    ///
    /// `path` = `shortcut_path`, `name` = nombre visible ya sin `.lnk`,
    /// `is_dir` = false, `file_id` = 0. `size` y `mtime` se leen del archivo
    /// `.lnk` si existe; si no existe (p. ej. rutas `shell:AppsFolder\...`),
    /// quedan en 0.
    pub fn to_entry(&self) -> Entry {
        let (size, mtime) = fs::metadata(&self.shortcut_path)
            .ok()
            .map(|meta| {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                (meta.len(), mtime)
            })
            .unwrap_or((0, 0));
        let mut entry = Entry::from_path(self.shortcut_path.clone(), false, size, mtime, 0);
        entry.name = self.name.clone();
        entry
    }
}

/// Construye la `Entry` del índice para un `AppEntry`.
pub fn entry_for_shortcut(app: &AppEntry) -> Entry {
    app.to_entry()
}

/// Enumera aplicaciones de `shell:AppsFolder` (UWP/Store y apps registradas
/// allí por el shell).
///
/// `shortcut_path` = `shell:AppsFolder\<parsing name>` (lanzable con
/// `ShellExecute`), `target` = `Some(<parsing name>)` (AppUserModelId para
/// apps empaquetadas; ruta para apps Win32 registradas en el folder).
/// Best-effort: ante cualquier fallo de COM devuelve `Vec::new()` y registra el
/// motivo en stderr, sin panic. Orden: `name` asc, luego `shortcut_path` asc.
pub fn enumerate_uwp_apps() -> Vec<AppEntry> {
    #[cfg(windows)]
    {
        let _com = win::ComGuard::new();
        match win::enumerate_appsfolder() {
            Ok(items) => {
                let mut seen = HashSet::new();
                let mut apps: Vec<AppEntry> = items
                    .into_iter()
                    .filter_map(|(name, id)| {
                        if name.trim().is_empty() || id.trim().is_empty() {
                            return None;
                        }
                        let shortcut_path = format!("shell:AppsFolder\\{id}");
                        if !seen.insert(shortcut_path.clone()) {
                            return None;
                        }
                        Some(AppEntry {
                            name,
                            shortcut_path,
                            target: Some(id),
                            source: AppSource::Uwp,
                        })
                    })
                    .collect();
                apps.sort_by(|a, b| {
                    a.name
                        .cmp(&b.name)
                        .then_with(|| a.shortcut_path.cmp(&b.shortcut_path))
                });
                apps
            }
            Err(err) => {
                eprintln!("spotlite-apps: enumerate_uwp_apps falló: {err}");
                Vec::new()
            }
        }
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

fn shortcut_display_name(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    if stem.trim().is_empty() {
        return None;
    }
    Some(stem.to_string())
}

fn classify_source(path: &Path) -> AppSource {
    let mut is_start = false;
    let mut is_desktop = false;
    for comp in path.components() {
        let Some(s) = comp.as_os_str().to_str() else {
            continue;
        };
        if s.eq_ignore_ascii_case("Start Menu") {
            is_start = true;
        } else if s.eq_ignore_ascii_case("Desktop") {
            is_desktop = true;
        }
    }
    if is_start {
        AppSource::StartMenu
    } else if is_desktop {
        AppSource::Desktop
    } else {
        AppSource::StartMenu
    }
}

fn collect_shortcut_files(root: &Path, out: &mut Vec<PathBuf>) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if is_reparse_point(&entry) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() && is_lnk(&p) {
                out.push(p);
            }
        }
    }
}

fn is_reparse_point(entry: &fs::DirEntry) -> bool {
    let Ok(ft) = entry.file_type() else {
        return true;
    };
    if ft.is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        match entry.metadata() {
            Ok(meta) => meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0,
            Err(_) => true,
        }
    }
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
mod win {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize, IPersistFile, STGM_READ,
    };
    use windows::Win32::UI::Shell::{
        BHID_EnumItems, IEnumShellItems, IShellItem, IShellLinkW, SHCreateItemFromParsingName,
        SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellLink,
    };
    use windows::core::{Interface, PCWSTR, w};

    /// Inicializa COM por hilo (STA) y lo desinicializa solo si esta guarda
    /// fue quien lo inicializó. Si COM ya estaba inicializado en otro modelo
    /// (`RPC_E_CHANGED_MODE`), no se desinicializa.
    pub struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        pub fn new() -> Self {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            Self {
                should_uninit: hr.is_ok(),
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn wide_os(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Resuelve el destino de un `.lnk` con COM (`IShellLinkW` + `IPersistFile`).
    /// Requiere que COM esté inicializado en el hilo. Devuelve `None` ante
    /// cualquier error o si el destino es una cadena vacía.
    pub fn resolve_shortcut_target(path: &Path) -> Option<String> {
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_ALL).ok()?;
            let persist: IPersistFile = link.cast().ok()?;
            let path_w = wide_os(path.as_os_str());
            persist.Load(PCWSTR(path_w.as_ptr()), STGM_READ).ok()?;
            let mut buf = vec![0u16; 32_768];
            link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if len == 0 {
                return None;
            }
            let target = String::from_utf16_lossy(&buf[..len]);
            if target.trim().is_empty() {
                None
            } else {
                Some(target)
            }
        }
    }

    /// Enumera `shell:AppsFolder` con COM y devuelve pares
    /// `(nombre visible, parsing name)`.
    pub fn enumerate_appsfolder() -> Result<Vec<(String, String)>, String> {
        unsafe {
            let folder: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)
                .map_err(|e| format!("SHCreateItemFromParsingName(shell:AppsFolder): {e}"))?;
            let enumerator: IEnumShellItems = folder
                .BindToHandler(None, &BHID_EnumItems)
                .map_err(|e| format!("BindToHandler(BHID_EnumItems): {e}"))?;
            let mut out = Vec::new();
            loop {
                let mut items = [None; 1];
                let mut fetched = 0u32;
                if let Err(e) = enumerator.Next(&mut items, Some(&mut fetched)) {
                    if out.is_empty() {
                        return Err(format!("IEnumShellItems::Next: {e}"));
                    }
                    break;
                }
                if fetched == 0 {
                    break;
                }
                let Some(item) = items[0].take() else {
                    continue;
                };
                let name = display_name(&item, SIGDN_NORMALDISPLAY);
                let id = display_name(&item, SIGDN_PARENTRELATIVEPARSING);
                if let (Some(name), Some(id)) = (name, id) {
                    out.push((name, id));
                }
            }
            Ok(out)
        }
    }

    fn display_name(item: &IShellItem, sigdn: SIGDN) -> Option<String> {
        unsafe {
            let pwstr = item.GetDisplayName(sigdn).ok()?;
            if pwstr.0.is_null() {
                return None;
            }
            let text = pwstr.to_string().ok();
            CoTaskMemFree(Some(pwstr.0 as *const _));
            let text = text?;
            if text.trim().is_empty() {
                None
            } else {
                Some(text)
            }
        }
    }
}
