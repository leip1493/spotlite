//! Helpers de plataforma Windows para `spotlite`: abrir, revelar en Explorer,
//! copiar al portapapeles, posición inicial de la ventana.

/// Posición lógica (x, y) de la ventana: centrada horizontalmente y con el
/// borde superior al 20% de la altura de la pantalla, sin salirse por abajo.
pub fn centered_top_position(screen_w: f32, screen_h: f32, win_w: f32, win_h: f32) -> (f32, f32) {
    let x = ((screen_w - win_w) / 2.0).max(0.0);
    let max_y = (screen_h - win_h).max(0.0);
    let y = (screen_h * 0.20).clamp(0.0, max_y);
    (x.round(), y.round())
}

/// Convierte un `str` a UTF-16 con terminador NUL (para APIs `*W` de Win32).
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Línea de comando para recetas: `/D` ignora AutoRun del registro, `/V:OFF`
/// desactiva expansión retardada y `/S` conserva las comillas internas.
pub fn cmd_exec_line(command: &str) -> String {
    format!("/D /V:OFF /S /C \"{command}\"")
}

/// Guardia de instancia única (mutex con nombre de Windows). Mantenerla viva
/// durante toda la ejecución; al soltarla se libera el mutex.
#[cfg(windows)]
pub struct SingleInstanceGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// Adquiere el mutex de instancia única de Spotlite.
/// `Ok(Some(guard))` = esta es la única instancia; `Ok(None)` = ya hay otra;
/// `Err` = no se pudo crear el mutex (se limpia solo al salir).
#[cfg(windows)]
pub fn acquire_single_instance() -> Result<Option<SingleInstanceGuard>, String> {
    acquire_single_instance_named("Local\\Spotlite.SingleInstance")
}

#[cfg(windows)]
fn acquire_single_instance_named(name: &str) -> Result<Option<SingleInstanceGuard>, String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, SetLastError,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let wide = to_wide(name);
    unsafe {
        SetLastError(0);
        let handle = CreateMutexW(ptr::null(), 1, wide.as_ptr());
        if handle == 0 {
            return Err(format!("CreateMutexW fallo (error {})", GetLastError()));
        }
        let err = GetLastError();
        if err == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            return Ok(None);
        }
        Ok(Some(SingleInstanceGuard { handle }))
    }
}

#[cfg(not(windows))]
pub struct SingleInstanceGuard;

#[cfg(not(windows))]
pub fn acquire_single_instance() -> Result<Option<SingleInstanceGuard>, String> {
    Ok(Some(SingleInstanceGuard))
}

#[cfg(windows)]
mod win {
    use super::to_wide;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::ptr;

    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalFree, GlobalLock, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
        SHFileOperationW, ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL,
    };

    /// Abre `path` con la aplicación asociada (`ShellExecuteW` verbo `open`).
    pub fn open_path(path: &str) -> Result<(), String> {
        let verb = to_wide("open");
        let file = to_wide(path);
        let result = unsafe {
            ShellExecuteW(
                0,
                verb.as_ptr(),
                file.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result > 32 {
            Ok(())
        } else {
            Err(format!("ShellExecuteW devolvió {result}"))
        }
    }

    /// Revela `path` seleccionado en una ventana de Explorer.
    pub fn reveal_in_explorer(path: &str) -> Result<(), String> {
        let clean = path.replace('"', "");
        Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{clean}\""))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("no se pudo lanzar explorer.exe: {e}"))
    }

    /// Copia `text` al portapapeles de Windows como `CF_UNICODETEXT`.
    pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
        let wide = to_wide(text);
        let bytes = wide.len() * size_of::<u16>();
        unsafe {
            if OpenClipboard(0) == 0 {
                return Err("OpenClipboard falló".into());
            }
            let outcome = copy_locked(&wide, bytes);
            CloseClipboard();
            outcome
        }
    }

    fn copy_locked(wide: &[u16], bytes: usize) -> Result<(), String> {
        unsafe {
            if EmptyClipboard() == 0 {
                return Err("EmptyClipboard falló".into());
            }
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if hmem == 0 {
                return Err("GlobalAlloc falló".into());
            }
            let dst = GlobalLock(hmem).cast::<u16>();
            if dst.is_null() {
                let _ = GlobalFree(hmem);
                return Err("GlobalLock falló".into());
            }
            ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            GlobalUnlock(hmem);
            if SetClipboardData(CF_UNICODETEXT as u32, hmem) == 0 {
                let _ = GlobalFree(hmem);
                return Err("SetClipboardData falló".into());
            }
            Ok(())
        }
    }

    /// Manda un archivo o carpeta a la Papelera de Reciclaje (deshacible).
    pub fn move_to_trash(path: &str) -> Result<(), String> {
        let mut from = to_wide(path);
        from.push(0); // lista doblemente terminada en NUL
        let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI) as u16;
        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc == 0 && op.fAnyOperationsAborted == 0 {
            Ok(())
        } else {
            Err(format!("SHFileOperationW devolvió {rc}"))
        }
    }

    /// Ejecuta una receta de usuario a través de `cmd /C` (sin shell implícito
    /// más allá de lo que el usuario escribió en `commands.txt`; los valores
    /// de los placeholders ya vienen entrecomillados y validados por
    /// `actions::CustomCommand::expand`).
    pub fn spawn_command(command: &str) -> Result<(), String> {
        Command::new("cmd")
            .raw_arg(super::cmd_exec_line(command))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("no se pudo lanzar el comando: {e}"))
    }

    /// Abre una terminal en `dir` (Windows Terminal si está; si no, cmd).
    pub fn open_terminal_at(dir: &str) -> Result<(), String> {
        if let Ok(_child) = Command::new("wt.exe").args(["-d", dir]).spawn() {
            return Ok(());
        }
        Command::new("cmd")
            .arg("/K")
            .current_dir(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("no se pudo abrir la terminal: {e}"))
    }

    /// Posición inicial en puntos lógicos según el monitor primario y su DPI.
    pub fn initial_window_position(win_w: f32, win_h: f32) -> (f32, f32) {
        unsafe {
            let screen_w = GetSystemMetrics(SM_CXSCREEN).max(1) as f32;
            let screen_h = GetSystemMetrics(SM_CYSCREEN).max(1) as f32;
            let dpi = GetDpiForSystem();
            let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
            super::centered_top_position(screen_w / scale, screen_h / scale, win_w, win_h)
        }
    }
}

#[cfg(windows)]
pub use win::{
    copy_to_clipboard, initial_window_position, move_to_trash, open_path, open_terminal_at,
    reveal_in_explorer, spawn_command,
};

#[cfg(not(windows))]
pub fn move_to_trash(_path: &str) -> Result<(), String> {
    Err("solo disponible en Windows".into())
}

#[cfg(not(windows))]
pub fn spawn_command(_command: &str) -> Result<(), String> {
    Err("solo disponible en Windows".into())
}

#[cfg(not(windows))]
pub fn open_terminal_at(_dir: &str) -> Result<(), String> {
    Err("solo disponible en Windows".into())
}

#[cfg(not(windows))]
pub fn open_path(_path: &str) -> Result<(), String> {
    Err("solo disponible en Windows".into())
}

#[cfg(not(windows))]
pub fn reveal_in_explorer(_path: &str) -> Result<(), String> {
    Err("solo disponible en Windows".into())
}

#[cfg(not(windows))]
pub fn copy_to_clipboard(_text: &str) -> Result<(), String> {
    Err("solo disponible en Windows".into())
}

#[cfg(not(windows))]
pub fn initial_window_position(win_w: f32, win_h: f32) -> (f32, f32) {
    centered_top_position(1920.0, 1080.0, win_w, win_h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_top_position_centers_horizontally_and_places_top_at_20_percent() {
        assert_eq!(
            centered_top_position(1920.0, 1080.0, 680.0, 400.0),
            (620.0, 216.0)
        );
    }

    #[test]
    fn centered_top_position_clamps_on_small_screens() {
        assert_eq!(
            centered_top_position(800.0, 500.0, 680.0, 400.0),
            (60.0, 100.0)
        );
        assert_eq!(
            centered_top_position(600.0, 300.0, 680.0, 400.0),
            (0.0, 0.0)
        );
    }

    #[test]
    fn wide_string_is_utf16_with_nul_terminator() {
        assert_eq!(to_wide("ab"), vec![97u16, 98, 0]);
        assert_eq!(to_wide(""), vec![0]);
        assert_eq!(to_wide("ñ"), vec![0x00F1, 0]);
    }

    #[cfg(windows)]
    #[test]
    fn single_instance_rejects_second_holder_and_releases_on_drop() {
        let name = format!(
            "Local\\Spotlite.Test.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let first = acquire_single_instance_named(&name)
            .expect("crear mutex")
            .expect("primera instancia debe adquirir");
        let second = acquire_single_instance_named(&name).expect("consultar mutex");
        assert!(second.is_none(), "la segunda instancia debe rechazarse");
        drop(first);
        let third = acquire_single_instance_named(&name).expect("consultar mutex tras drop");
        assert!(third.is_some(), "al soltar el mutex debe poder adquirirse");
    }

    #[test]
    fn cmd_exec_line_disables_autorun_and_delayed_expansion() {
        let line = cmd_exec_line("echo \"hola mundo\"");
        assert!(line.starts_with("/D /V:OFF /S /C \""));
        assert!(line.contains("echo \"hola mundo\""));
        assert!(line.ends_with('"'));
    }
}
