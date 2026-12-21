//! Script de compilación de `spotlite-app`.
//!
//! En Windows incrusta `assets/spotlite.ico` como recurso del ejecutable
//! `spotlite.exe`: genera un `.rc` en `OUT_DIR`, lo compila con `rc.exe` y
//! enlaza el `.res` resultante solo en ese binario (los tests no se tocan).
//!
//! También detecta si `spotlite-walk` ya expone `walk_with_progress` (Track A)
//! para activar `cfg(spotlite_walk_progress)`; así `app.rs` compila tanto con
//! el walker con progreso como con el `walk()` clásico.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Ruta relativa (desde la raíz del crate) del icono multi-tamaño.
const ICO_REL: &str = "../../assets/spotlite.ico";
/// Biblioteca del walker donde vive el progreso incremental (Track A).
const WALK_LIB_REL: &str = "../../crates/spotlite-walk/src/lib.rs";
/// Recurso de icono generado en `OUT_DIR`.
const RES_NAME: &str = "spotlite.res";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICO_REL}");
    println!("cargo:rerun-if-changed={WALK_LIB_REL}");
    println!("cargo:rustc-check-cfg=cfg(spotlite_walk_progress)");
    if let Ok(source) = fs::read_to_string(WALK_LIB_REL)
        && source.contains("pub fn walk_with_progress")
    {
        println!("cargo:rustc-cfg=spotlite_walk_progress");
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR siempre está definido"),
    );
    let ico_raw = manifest_dir.join(ICO_REL);
    let ico = fs::canonicalize(&ico_raw).unwrap_or_else(|e| {
        panic!(
            "Spotlite: falta el icono del ejecutable en {} ({e}). Restaura assets/spotlite.ico antes de compilar.",
            ico_raw.display()
        )
    });
    let ico = strip_verbatim_prefix(&ico);
    validate_ico(&ico);

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR siempre está definido"));
    let rc_path = out_dir.join("spotlite.rc");
    let res_path = out_dir.join(RES_NAME);

    let rc_source = format!(
        "// Generado por build.rs de spotlite-app: icono real de Spotlite.\r\n1 ICON \"{}\"\r\n",
        escape_rc_string(&ico)
    );
    fs::write(&rc_path, rc_source).unwrap_or_else(|e| {
        panic!(
            "Spotlite: no se pudo escribir el recurso {} ({e})",
            rc_path.display()
        )
    });

    let rc_exe = find_rc_exe().unwrap_or_else(|| {
        panic!(
            "Spotlite: no se encontró rc.exe en PATH ni en Windows Kits 10 (x64). Instala el Windows SDK o agrega rc.exe al PATH para incrustar el icono del ejecutable."
        )
    });

    // `Command` entrecomilla cada argumento por separado, así que las rutas con
    // espacios (p. ej. `Program Files (x86)`) llegan intactas a rc.exe.
    let output = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .output()
        .unwrap_or_else(|e| {
            panic!(
                "Spotlite: no se pudo ejecutar rc.exe ({}): {e}",
                rc_exe.display()
            )
        });
    if !output.status.success() {
        panic!(
            "Spotlite: rc.exe falló al compilar el icono (código {:?}):\n{}{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let res_len = fs::metadata(&res_path).map(|meta| meta.len()).unwrap_or(0);
    if res_len == 0 {
        panic!(
            "Spotlite: rc.exe generó un recurso vacío en {}",
            res_path.display()
        );
    }

    println!("cargo:rustc-link-arg-bin=spotlite={}", res_path.display());
}

/// Quita el prefijo verbatim `\\?\` que `canonicalize()` agrega en Windows:
/// `rc.exe` no lo entiende bien y la ruta ya es absoluta.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let Some(rest) = text.strip_prefix(r"\\?\") else {
        return path.to_path_buf();
    };
    if let Some(unc) = rest.strip_prefix(r"UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    PathBuf::from(rest)
}

/// Falla temprano con un mensaje claro si el `.ico` no tiene header válido.
fn validate_ico(path: &Path) {
    let bytes = fs::read(path).unwrap_or_else(|e| {
        panic!(
            "Spotlite: no se pudo leer el icono {} ({e})",
            path.display()
        )
    });
    let valid_header =
        bytes.len() >= 6 && bytes[0] == 0 && bytes[1] == 0 && bytes[2] == 1 && bytes[3] == 0;
    let count = if valid_header {
        u16::from_le_bytes([bytes[4], bytes[5]]) as usize
    } else {
        0
    };
    if count == 0 || bytes.len() < 6 + count * 16 {
        panic!(
            "Spotlite: {} no es un .ico válido (header o directorio de imágenes corrupto)",
            path.display()
        );
    }
}

/// Escapa una ruta para usarla como cadena literal dentro de un `.rc`: rc.exe
/// interpreta las barras invertidas como escapes (`\a` = campana), así que hay
/// que duplicarlas.
fn escape_rc_string(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// Busca `rc.exe`: primero en `PATH`, luego en Windows Kits 10 (x64), con la
/// versión más nueva primero.
fn find_rc_exe() -> Option<PathBuf> {
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(root) = env::var_os(var) else {
            continue;
        };
        let kits_bin = PathBuf::from(&root)
            .join("Windows Kits")
            .join("10")
            .join("bin");
        let mut candidates: Vec<PathBuf> = fs::read_dir(&kits_bin)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|dir| dir.join("x64").join("rc.exe").is_file())
            .collect();
        candidates.sort_by_key(|dir| std::cmp::Reverse(version_key(dir)));
        if let Some(dir) = candidates.into_iter().next() {
            return Some(dir.join("x64").join("rc.exe"));
        }
    }
    None
}

/// Clave de orden numérico para nombres de versión tipo `10.0.19041.0`.
fn version_key(dir: &Path) -> Vec<u64> {
    let Some(name) = dir.file_name() else {
        return Vec::new();
    };
    name.to_string_lossy()
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect()
}
