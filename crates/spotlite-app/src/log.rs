//! Log liviano a archivo + stderr. En release no hay consola
//! (`windows_subsystem = "windows"`), así que los avisos de arranque, errores
//! de snapshot y pánicos quedan en `%LOCALAPPDATA%\spotlite\spotlite.log`.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Atajo para reemplazar `eprintln!` en la app: además de stderr deja la línea
/// en el log a archivo (visible en release sin consola).
#[macro_export]
macro_rules! app_log {
    ($($arg:tt)*) => { $crate::log::line(&format!($($arg)*)) };
}

const MAX_LOG_BYTES: u64 = 1024 * 1024;
static LOCK: Mutex<()> = Mutex::new(());

pub fn default_log_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("spotlite").join("spotlite.log")
}

/// Escribe una línea en stderr y en el log (rota a `.old` si supera 1 MiB).
/// Nunca entra en pánico: si no se puede escribir el archivo, queda stderr.
pub fn line(message: &str) {
    if message.starts_with("spotlite: ") {
        eprintln!("{message}");
    } else {
        eprintln!("spotlite: {message}");
    }
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = default_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.len() > MAX_LOG_BYTES
    {
        let old = path.with_extension("log.old");
        let _ = std::fs::rename(&path, old);
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "[{secs}] {message}");
    }
}

/// Instala un panic hook que deja el pánico en el log antes de abortar/salir.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "ubicación desconocida".to_string());
        let thread = std::thread::current()
            .name()
            .unwrap_or("sin nombre")
            .to_string();
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "payload no textual".to_string());
        line(&format!("PANIC en hilo '{thread}' ({location}): {payload}"));
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_message_writes_to_file_without_panicking() {
        // El logger usa la ruta real de LOCALAPPDATA; verificamos que la
        // operación no entre en pánico y que el archivo quede escribible.
        line("spotlite-test-log-line");
        let path = default_log_path();
        assert!(
            path.exists(),
            "el log debería existir en {}",
            path.display()
        );
    }
}
