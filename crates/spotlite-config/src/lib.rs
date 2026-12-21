//! Configuración de exclusiones de Spotlite.
//!
//! Categorías tildables/destildables que el walker y el watcher usan para no
//! indexar ruido (artefactos de build, árboles de dependencias, temporales y
//! binarios de librerías). El archivo `exclusions.json` es editable a mano:
//!
//! ```json
//! {
//!   "version": 1,
//!   "disabled": ["temp"],
//!   "extra_dirs": ["micache"],
//!   "extra_suffixes": [".zip"]
//! }
//! ```

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const CONFIG_VERSION: u32 = 1;
/// Máximo de entradas permitidas en `extra_dirs` y en `extra_suffixes`.
pub const MAX_EXTRA_ENTRIES: usize = 512;
/// Largo máximo (en caracteres) de cada entrada de `extra_dirs`/`extra_suffixes`.
pub const MAX_EXTRA_ENTRY_LEN: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    BuildArtifacts,
    DependencyTrees,
    TempFiles,
    LibraryBinaries,
}

impl Category {
    pub const ALL: [Category; 4] = [
        Category::BuildArtifacts,
        Category::DependencyTrees,
        Category::TempFiles,
        Category::LibraryBinaries,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Category::BuildArtifacts => "build",
            Category::DependencyTrees => "deps",
            Category::TempFiles => "temp",
            Category::LibraryBinaries => "bins",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        let lower = id.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|c| c.id() == lower)
    }

    pub fn label(self) -> &'static str {
        match self {
            Category::BuildArtifacts => "Artefactos de build",
            Category::DependencyTrees => "Árboles de dependencias",
            Category::TempFiles => "Temporales y cachés",
            Category::LibraryBinaries => "Binarios de librerías",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Category::BuildArtifacts => {
                "dist, build, out, target, .next, __pycache__, coverage, cmake-build-*"
            }
            Category::DependencyTrees => {
                "node_modules, .venv, venv, vendor, .gradle, Pods, bower_components"
            }
            Category::TempFiles => {
                "tmp, temp, .cache y archivos .tmp .temp .log .bak .old .orig .part .crdownload .swp"
            }
            Category::LibraryBinaries => {
                "archivos .dll .lib .pdb .rlib .rmeta .o .obj .a .so .dylib .pyc .class .wasm"
            }
        }
    }

    /// Nombres de directorio (minúsculas) que excluye la categoría.
    pub fn dir_names(self) -> &'static [&'static str] {
        match self {
            Category::BuildArtifacts => &[
                "dist",
                "build",
                "out",
                "target",
                ".next",
                ".nuxt",
                ".svelte-kit",
                ".output",
                "coverage",
                ".parcel-cache",
                ".turbo",
                ".vercel",
                "__pycache__",
                ".pytest_cache",
                ".mypy_cache",
                ".ruff_cache",
                "cmake-build-debug",
                "cmake-build-release",
            ],
            Category::DependencyTrees => &[
                "node_modules",
                ".venv",
                "venv",
                ".virtualenv",
                "vendor",
                ".gradle",
                ".pnpm-store",
                "bower_components",
                "pods",
                "site-packages",
                ".yarn",
                ".npm",
            ],
            Category::TempFiles => &["tmp", "temp", ".tmp", ".cache", "tempfiles"],
            Category::LibraryBinaries => &[],
        }
    }

    /// Sufijos de archivo (minúsculas) que excluye la categoría.
    pub fn file_suffixes(self) -> &'static [&'static str] {
        match self {
            Category::BuildArtifacts => &[".tsbuildinfo"],
            Category::DependencyTrees => &[],
            Category::TempFiles => &[
                ".tmp",
                ".temp",
                ".log",
                ".bak",
                ".old",
                ".orig",
                ".crdownload",
                ".part",
                ".download",
                ".swp",
                ".swo",
                "~",
            ],
            Category::LibraryBinaries => &[
                ".dll", ".lib", ".pdb", ".rlib", ".rmeta", ".a", ".so", ".dylib", ".d", ".exp",
                ".ilk", ".idb", ".obj", ".o", ".pyc", ".pyo", ".class", ".wasm",
            ],
        }
    }
}

#[derive(Debug)]
pub enum ConfigError {
    Io(io::Error),
    Json(String),
    UnsupportedVersion {
        found: u32,
        supported: u32,
    },
    UnknownCategory(String),
    TooManyExtras {
        field: &'static str,
        found: usize,
        max: usize,
    },
    ExtraEntryTooLong {
        field: &'static str,
        length: usize,
        max: usize,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io(e) => write!(f, "error de E/S en config: {e}"),
            ConfigError::Json(msg) => write!(f, "config JSON inválida: {msg}"),
            ConfigError::UnsupportedVersion { found, supported } => {
                write!(
                    f,
                    "versión de config no soportada: {found} (soportada: {supported})"
                )
            }
            ConfigError::UnknownCategory(id) => {
                write!(f, "categoría de exclusión desconocida: {id}")
            }
            ConfigError::TooManyExtras { field, found, max } => {
                write!(f, "demasiadas entradas en {field}: {found} (máximo {max})")
            }
            ConfigError::ExtraEntryTooLong { field, length, max } => {
                write!(
                    f,
                    "entrada de {field} demasiado larga: {length} caracteres (máximo {max})"
                )
            }
        }
    }
}

impl std::error::Error for ConfigError {}

impl From<io::Error> for ConfigError {
    fn from(e: io::Error) -> Self {
        ConfigError::Io(e)
    }
}

/// Estado de las exclusiones tal como se persiste en `exclusions.json`.
/// `disabled` lista las categorías destildadas (vacío = todas activas).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExclusionSettings {
    pub disabled: Vec<Category>,
    pub extra_dirs: Vec<String>,
    pub extra_suffixes: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct RawSettings {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    disabled: Vec<String>,
    #[serde(default)]
    extra_dirs: Vec<String>,
    #[serde(default)]
    extra_suffixes: Vec<String>,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

impl ExclusionSettings {
    pub fn is_enabled(&self, category: Category) -> bool {
        !self.disabled.contains(&category)
    }

    pub fn set_enabled(&mut self, category: Category, on: bool) {
        if on {
            self.disabled.retain(|c| *c != category);
        } else if !self.disabled.contains(&category) {
            self.disabled.push(category);
        }
    }

    pub fn to_json(&self) -> String {
        let raw = RawSettings {
            version: CONFIG_VERSION,
            disabled: self.disabled.iter().map(|c| c.id().to_string()).collect(),
            extra_dirs: self.extra_dirs.clone(),
            extra_suffixes: self.extra_suffixes.clone(),
        };
        serde_json::to_string_pretty(&raw).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json(text: &str) -> Result<Self, ConfigError> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| ConfigError::Json(e.to_string()))?;
        if !value.is_object() {
            return Err(ConfigError::Json(
                "se esperaba un objeto JSON de configuración".to_string(),
            ));
        }
        let raw: RawSettings =
            serde_json::from_value(value).map_err(|e| ConfigError::Json(e.to_string()))?;
        if raw.version != CONFIG_VERSION {
            return Err(ConfigError::UnsupportedVersion {
                found: raw.version,
                supported: CONFIG_VERSION,
            });
        }
        validate_extras("extra_dirs", &raw.extra_dirs)?;
        validate_extras("extra_suffixes", &raw.extra_suffixes)?;
        let mut disabled: Vec<Category> = Vec::new();
        for id in &raw.disabled {
            let category =
                Category::from_id(id).ok_or_else(|| ConfigError::UnknownCategory(id.clone()))?;
            if !disabled.contains(&category) {
                disabled.push(category);
            }
        }
        Ok(Self {
            disabled,
            extra_dirs: raw.extra_dirs,
            extra_suffixes: raw.extra_suffixes,
        })
    }

    /// Carga el archivo; si no existe o está corrupto devuelve el default.
    /// Delega en [`Self::load_or_default_checked`] y descarta el aviso.
    pub fn load_or_default(path: &Path) -> Self {
        Self::load_or_default_checked(path).0
    }

    /// Carga el archivo con diagnóstico.
    ///
    /// - Si el archivo no existe: `(default, None)`.
    /// - Si es válido: `(settings, None)`.
    /// - Si está corrupto (bytes no UTF-8, JSON inválido, versión no soportada,
    ///   categoría desconocida o límites excedidos): `(default, Some(mensaje))`
    ///   y además copia los bytes originales a un backup único
    ///   `exclusions.json.corrupt.<nanos>.bak` en el mismo directorio, sin
    ///   modificar el original ni pisar backups anteriores.
    pub fn load_or_default_checked(path: &Path) -> (Self, Option<String>) {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => {
                let msg = format!("no se pudo leer la configuración {}: {e}", path.display());
                return (Self::default(), Some(msg));
            }
        };
        let parsed = std::str::from_utf8(&bytes)
            .map_err(|e| ConfigError::Json(format!("contenido no es UTF-8 válido: {e}")))
            .and_then(Self::from_json);
        match parsed {
            Ok(settings) => (settings, None),
            Err(err) => {
                let detalle_backup = match backup_corrupt(path, &bytes) {
                    Ok(dest) => format!(" se guardó una copia en {}", dest.display()),
                    Err(e) => format!(" no se pudo crear la copia de respaldo: {e}"),
                };
                let msg = format!(
                    "la configuración {} es inválida ({err}); se usan los valores por defecto.{detalle_backup}",
                    path.display()
                );
                (Self::default(), Some(msg))
            }
        }
    }

    /// Escritura atómica: temporal en el mismo directorio + rename.
    pub fn save_atomic(&self, path: &Path) -> Result<(), ConfigError> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("exclusions.json");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = parent.join(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
        let bytes = self.to_json();
        let result = (|| -> io::Result<()> {
            fs::write(&tmp, bytes.as_bytes())?;
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result.map_err(ConfigError::Io)
    }
}

fn validate_extras(field: &'static str, entries: &[String]) -> Result<(), ConfigError> {
    if entries.len() > MAX_EXTRA_ENTRIES {
        return Err(ConfigError::TooManyExtras {
            field,
            found: entries.len(),
            max: MAX_EXTRA_ENTRIES,
        });
    }
    for entry in entries {
        let length = entry.chars().count();
        if length > MAX_EXTRA_ENTRY_LEN {
            return Err(ConfigError::ExtraEntryTooLong {
                field,
                length,
                max: MAX_EXTRA_ENTRY_LEN,
            });
        }
    }
    Ok(())
}

/// Copia los bytes corruptos a un backup único en el mismo directorio que
/// `path`, usando `create_new` para nunca sobrescribir un backup existente.
fn backup_corrupt(path: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("exclusions.json");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut attempt: u32 = 0;
    loop {
        let file_name = if attempt == 0 {
            format!("{name}.corrupt.{nanos}.bak")
        } else {
            format!("{name}.corrupt.{nanos}.{attempt}.bak")
        };
        let dest = parent.join(file_name);
        match OpenOptions::new().write(true).create_new(true).open(&dest) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    let _ = fs::remove_file(&dest);
                    return Err(e);
                }
                return Ok(dest);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                attempt = attempt.saturating_add(1);
                if attempt == u32::MAX {
                    return Err(e);
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// Reglas ya resueltas (categorías activas + extras) para consultar rápido en
/// el camino caliente del walker/watcher.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExclusionRules {
    dirs: HashSet<String>,
    suffixes: HashSet<String>,
}

impl ExclusionRules {
    pub fn from_settings(settings: &ExclusionSettings) -> Self {
        let mut dirs: HashSet<String> = HashSet::new();
        let mut suffixes: HashSet<String> = HashSet::new();
        for category in Category::ALL {
            if settings.is_enabled(category) {
                for d in category.dir_names() {
                    dirs.insert(d.to_ascii_lowercase());
                }
                for s in category.file_suffixes() {
                    suffixes.insert(s.to_ascii_lowercase());
                }
            }
        }
        for d in &settings.extra_dirs {
            let name = d.trim().to_ascii_lowercase();
            if !name.is_empty() {
                dirs.insert(name);
            }
        }
        for s in &settings.extra_suffixes {
            let raw = s.trim().to_ascii_lowercase();
            if raw.is_empty() {
                continue;
            }
            let normalized = if raw.starts_with('.') || raw == "~" {
                raw
            } else {
                format!(".{raw}")
            };
            suffixes.insert(normalized);
        }
        Self { dirs, suffixes }
    }

    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty() && self.suffixes.is_empty()
    }

    pub fn is_excluded_dir(&self, name: &str) -> bool {
        !self.dirs.is_empty() && self.dirs.contains(&name.to_ascii_lowercase())
    }

    pub fn is_excluded_file(&self, name: &str) -> bool {
        if self.suffixes.is_empty() {
            return false;
        }
        let lower = name.to_ascii_lowercase();
        self.suffixes.iter().any(|s| lower.ends_with(s.as_str()))
    }

    /// `true` si la ruta (o alguno de sus directorios padre) cae en una regla
    /// de exclusión. No toca el disco.
    pub fn is_excluded_path(&self, path: &Path) -> bool {
        if self.is_empty() {
            return false;
        }
        for component in path.components() {
            if let std::path::Component::Normal(os) = component
                && let Some(name) = os.to_str()
                && self.is_excluded_dir(name)
            {
                return true;
            }
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            return self.is_excluded_file(name);
        }
        false
    }
}

pub const DATA_DIR_POINTER: &str = "data-dir.txt";

/// Directorio de datos de usuario. Por defecto `%LOCALAPPDATA%\spotlite`, pero
/// si existe `data-dir.txt` alli con una ruta absoluta, se usa esa carpeta.
pub fn data_dir_from(local_app_data: Option<&str>) -> PathBuf {
    match local_app_data {
        Some(dir) if !dir.is_empty() => {
            let default = PathBuf::from(dir).join("spotlite");
            if let Ok(raw) = fs::read_to_string(default.join(DATA_DIR_POINTER)) {
                // Windows puede escribir un BOM UTF-8 al inicio del archivo;
                // `trim()` no lo elimina porque no es un espacio en blanco.
                let candidate = raw.trim_start_matches('\u{feff}').trim();
                if !candidate.is_empty() {
                    let path = PathBuf::from(candidate);
                    if path.is_absolute() {
                        return path;
                    }
                }
            }
            default
        }
        _ => PathBuf::from("spotlite"),
    }
}

/// `%LOCALAPPDATA%\spotlite\exclusions.json` (o `data-dir.txt` si existe; fallback relativo).
pub fn default_config_path(local_app_data: Option<&str>) -> PathBuf {
    match local_app_data {
        Some(dir) if !dir.is_empty() => data_dir_from(Some(dir)).join("exclusions.json"),
        _ => PathBuf::from("spotlite-exclusions.json"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "spotlite-config-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn data_dir_defaults_without_pointer_and_honors_absolute_pointer() {
        let base = TempDir::new("data");
        let base_s = base.0.to_string_lossy().into_owned();
        let default = base.0.join("spotlite");
        assert_eq!(data_dir_from(Some(&base_s)), default);
        assert_eq!(
            default_config_path(Some(&base_s)),
            default.join("exclusions.json")
        );
        fs::create_dir_all(&default).unwrap();
        let custom = TempDir::new("custom");
        fs::write(
            default.join(DATA_DIR_POINTER),
            custom.0.to_string_lossy().as_bytes(),
        )
        .unwrap();
        assert_eq!(data_dir_from(Some(&base_s)), custom.0);
        assert_eq!(
            default_config_path(Some(&base_s)),
            custom.0.join("exclusions.json")
        );
    }

    #[test]
    fn data_dir_ignores_relative_or_empty_pointer() {
        let base = TempDir::new("badptr");
        let base_s = base.0.to_string_lossy().into_owned();
        let default = base.0.join("spotlite");
        fs::create_dir_all(&default).unwrap();
        fs::write(default.join(DATA_DIR_POINTER), b"relativa/datos").unwrap();
        assert_eq!(data_dir_from(Some(&base_s)), default);
        fs::write(default.join(DATA_DIR_POINTER), b"   \n").unwrap();
        assert_eq!(data_dir_from(Some(&base_s)), default);
    }

    #[test]
    fn data_dir_strips_utf8_bom_from_pointer() {
        let base = TempDir::new("bom");
        let base_s = base.0.to_string_lossy().into_owned();
        let default = base.0.join("spotlite");
        fs::create_dir_all(&default).unwrap();
        let custom = TempDir::new("bomcustom");
        // Windows puede guardar el puntero con BOM UTF-8 y fin de línea CRLF.
        let mut content = String::from('\u{feff}');
        content.push_str(&custom.0.to_string_lossy());
        content.push_str("\r\n");
        fs::write(default.join(DATA_DIR_POINTER), content.as_bytes()).unwrap();
        // Debe devolver la ruta absoluta sin el BOM inicial.
        assert_eq!(data_dir_from(Some(&base_s)), custom.0);
        assert_eq!(
            default_config_path(Some(&base_s)),
            custom.0.join("exclusions.json")
        );
    }
}
