use std::path::Path;

use spotlite_config::{Category, ExclusionSettings};

pub enum ExclusionsError {
    Usage(String),
    Runtime(String),
}

pub fn default_path() -> String {
    spotlite_config::default_config_path(std::env::var("LOCALAPPDATA").ok().as_deref())
        .to_string_lossy()
        .into_owned()
}

pub fn list(path: &str) -> Result<String, String> {
    let settings = ExclusionSettings::load_or_default(Path::new(path));
    let mut out = String::new();
    out.push_str(&format!("config: {path}\n"));
    for category in Category::ALL {
        let mark = if settings.is_enabled(category) {
            "x"
        } else {
            " "
        };
        out.push_str(&format!(
            "[{mark}] {:<5} {} — {}\n",
            category.id(),
            category.label(),
            category.description()
        ));
    }
    out.push_str(&format!(
        "extras: dirs={:?} suffixes={:?}",
        settings.extra_dirs, settings.extra_suffixes
    ));
    Ok(out)
}

/// Aplica asignaciones `<categoria>=on|off` y persiste la config.
pub fn set(assignments: &[String], path: &str) -> Result<String, ExclusionsError> {
    let mut settings = ExclusionSettings::load_or_default(Path::new(path));
    let mut changed = Vec::new();
    for assignment in assignments {
        let Some((id, value)) = assignment.split_once('=') else {
            return Err(ExclusionsError::Usage(format!(
                "se esperaba <categoria>=on|off (recibido: {assignment})"
            )));
        };
        let Some(category) = Category::from_id(id) else {
            return Err(ExclusionsError::Usage(format!(
                "categoría desconocida: {id} (válidas: build, deps, temp, bins)"
            )));
        };
        let on = match value.trim().to_ascii_lowercase().as_str() {
            "on" | "true" | "1" | "si" | "sí" => true,
            "off" | "false" | "0" | "no" => false,
            other => {
                return Err(ExclusionsError::Usage(format!(
                    "valor inválido para {id}: {other} (usá on u off)"
                )));
            }
        };
        settings.set_enabled(category, on);
        changed.push(format!("{id}={}", if on { "on" } else { "off" }));
    }
    settings
        .save_atomic(Path::new(path))
        .map_err(|e| ExclusionsError::Runtime(format!("no se pudo guardar {path}: {e}")))?;
    Ok(format!("{} (guardado en {path})", changed.join(", ")))
}
