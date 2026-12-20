//! Helpers de plataforma Windows para `spotlite`: abrir, revelar en Explorer,
//! copiar al portapapeles, posición inicial de la ventana.

use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::time::Duration;

/// Ruta absoluta a un ejecutable del sistema bajo `%SystemRoot%` (fallback
/// `C:\Windows`), para evitar secuestros por PATH o directorio de trabajo.
pub fn system_exe(relative: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join(relative)
}

/// Devuelve `ComSpec` solo si es una ruta absoluta existente a `cmd.exe`;
/// en caso contrario usa `%SystemRoot%\System32\cmd.exe`.
pub fn cmd_exe_from(
    comspec: Option<&Path>,
    system_root: Option<&Path>,
    exists: &dyn Fn(&Path) -> bool,
) -> PathBuf {
    if let Some(comspec) = comspec
        && comspec.is_absolute()
        && comspec
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe"))
        && exists(comspec)
    {
        return comspec.to_path_buf();
    }
    let root = system_root
        .filter(|value| !value.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32").join("cmd.exe")
}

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

/// Resuelve una cabecera `Location` contra la URL base y valida el resultado
/// con la allowlist estricta de hosts del actualizador. Rechaza controles,
/// esquemas distintos de HTTPS, protocol-relative no permitidos y vacíos.
pub fn resolve_redirect_location(base_url: &str, location: &str) -> Result<String, String> {
    let location = location.trim();
    if location.is_empty() || location.chars().any(|c| c.is_control()) {
        return Err("redirección vacía o con caracteres de control".into());
    }
    let base = spotlite_update::validate_update_url(base_url)
        .map_err(|e| format!("URL base inválida: {e}"))?;
    let candidate = if location.starts_with("https://") {
        location.to_string()
    } else if location.starts_with("//") {
        format!("https:{location}")
    } else if location.starts_with("http://")
        || location.starts_with("ftp://")
        || location.contains("://")
    {
        return Err("redirección a un esquema no permitido".into());
    } else if location.starts_with('/') {
        format!("https://{}{}", base.host, location)
    } else if location.starts_with('?') || location.starts_with('#') {
        let path = base
            .path_and_query
            .split(['?', '#'])
            .next()
            .unwrap_or(&base.path_and_query);
        format!("https://{}{}{}", base.host, path, location)
    } else {
        // Para un Location relativo sin '/' inicial, la query/fragmento no
        // forman parte de la ruta base que se usa para resolver el directorio.
        let base_path = base
            .path_and_query
            .split(['?', '#'])
            .next()
            .unwrap_or(&base.path_and_query);
        let directory = match base_path.rfind('/') {
            Some(index) => &base_path[..=index],
            None => "/",
        };
        format!("https://{}{}{}", base.host, directory, location)
    };
    spotlite_update::validate_update_url(&candidate)
        .map_err(|e| format!("redirección no permitida ({candidate}): {e}"))?;
    Ok(candidate)
}

#[cfg(windows)]
mod win {
    use super::to_wide;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::ptr;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::GetLastError;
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
        Command::new(super::system_exe("explorer.exe"))
            .raw_arg(format!("/select,\"{clean}\""))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("no se pudo lanzar explorer.exe: {e}"))
    }

    fn cmd_exe() -> std::path::PathBuf {
        let comspec = std::env::var_os("ComSpec").map(std::path::PathBuf::from);
        super::cmd_exe_from(
            comspec.as_deref(),
            std::env::var_os("SystemRoot")
                .as_deref()
                .map(std::path::Path::new),
            &|path| path.is_file(),
        )
    }

    fn wt_exe() -> Option<std::path::PathBuf> {
        let local = std::env::var_os("LOCALAPPDATA")?;
        let candidate = std::path::PathBuf::from(local)
            .join("Microsoft")
            .join("WindowsApps")
            .join("wt.exe");
        candidate.is_file().then_some(candidate)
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
        Command::new(cmd_exe())
            .raw_arg(super::cmd_exec_line(command))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("no se pudo lanzar el comando: {e}"))
    }

    /// Abre una terminal en `dir` (Windows Terminal si está; si no, cmd).
    pub fn open_terminal_at(dir: &str) -> Result<(), String> {
        if let Some(wt) = wt_exe()
            && let Ok(_child) = Command::new(wt).args(["-d", dir]).spawn()
        {
            return Ok(());
        }
        Command::new(cmd_exe())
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

    struct WinHttpHandle(*mut std::ffi::c_void);

    impl WinHttpHandle {
        fn new(handle: *mut std::ffi::c_void, context: &str) -> Result<Self, String> {
            if handle.is_null() {
                let code = unsafe { GetLastError() };
                Err(format!("{context}: error WinHTTP {code}"))
            } else {
                Ok(Self(handle))
            }
        }
    }

    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            unsafe {
                windows_sys::Win32::Networking::WinHttp::WinHttpCloseHandle(self.0);
            }
        }
    }

    enum WinResponse {
        Done,
        Redirect(String),
    }

    fn query_location(request: *mut std::ffi::c_void) -> Result<String, String> {
        use std::ffi::c_void;
        use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
        use windows_sys::Win32::Networking::WinHttp::{
            WINHTTP_QUERY_LOCATION, WinHttpQueryHeaders,
        };
        let mut required: u32 = 0;
        let first = unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_LOCATION,
                ptr::null(),
                ptr::null_mut(),
                &mut required,
                ptr::null_mut(),
            )
        };
        if first == 0 {
            let code = unsafe { GetLastError() };
            if code != ERROR_INSUFFICIENT_BUFFER || required == 0 {
                return Err(format!(
                    "el servidor redirigió sin cabecera Location válida (error {code})"
                ));
            }
        }
        let units = (required as usize).div_ceil(size_of::<u16>());
        let mut buffer = vec![0u16; units.max(1)];
        let mut len = (buffer.len() * size_of::<u16>()) as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_LOCATION,
                ptr::null(),
                buffer.as_mut_ptr().cast::<c_void>(),
                &mut len,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(format!(
                "no se pudo leer la cabecera Location (error {})",
                unsafe { GetLastError() }
            ));
        }
        let actual = (len as usize / size_of::<u16>()).min(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..actual]);
        Ok(text.trim_end_matches('\0').to_string())
    }

    fn request_once(
        parsed: &spotlite_update::ParsedUrl,
        max_bytes: usize,
        deadline: Instant,
        on_chunk: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<WinResponse, String> {
        use std::ffi::c_void;
        use windows_sys::Win32::Networking::WinHttp::{
            INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
            WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
            WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpConnect, WinHttpOpen,
            WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
            WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        };
        if Instant::now() >= deadline {
            return Err("tiempo total de descarga agotado".into());
        }
        let agent = to_wide(&format!("Spotlite/{}", env!("CARGO_PKG_VERSION")));
        let host_w = to_wide(&parsed.host);
        let path_w = to_wide(&parsed.path_and_query);
        let verb_w = to_wide("GET");
        unsafe {
            let session = WinHttpHandle::new(
                WinHttpOpen(
                    agent.as_ptr(),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                ),
                "WinHttpOpen",
            )?;
            if WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000) == 0 {
                return Err(format!(
                    "WinHttpSetTimeouts falló (error {})",
                    GetLastError()
                ));
            }
            let connect = WinHttpHandle::new(
                WinHttpConnect(session.0, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0),
                "WinHttpConnect",
            )?;
            let request = WinHttpHandle::new(
                WinHttpOpenRequest(
                    connect.0,
                    verb_w.as_ptr(),
                    path_w.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    WINHTTP_FLAG_SECURE,
                ),
                "WinHttpOpenRequest",
            )?;
            let redirect: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            if WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&redirect as *const u32).cast::<c_void>(),
                size_of::<u32>() as u32,
            ) == 0
            {
                return Err(format!(
                    "no se pudo desactivar redirecciones automáticas (error {})",
                    GetLastError()
                ));
            }
            if WinHttpSendRequest(request.0, ptr::null(), 0, ptr::null(), 0, 0, 0) == 0 {
                return Err(format!(
                    "WinHttpSendRequest falló (error {})",
                    GetLastError()
                ));
            }
            if WinHttpReceiveResponse(request.0, ptr::null_mut()) == 0 {
                return Err(format!(
                    "WinHttpReceiveResponse falló (error {})",
                    GetLastError()
                ));
            }
            let mut status: u32 = 0;
            let mut status_len = size_of::<u32>() as u32;
            if WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                ptr::null(),
                (&mut status as *mut u32).cast::<c_void>(),
                &mut status_len,
                ptr::null_mut(),
            ) == 0
            {
                return Err(format!(
                    "WinHttpQueryHeaders falló (error {})",
                    GetLastError()
                ));
            }
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok(WinResponse::Redirect(query_location(request.0)?));
            }
            if !(200..300).contains(&status) {
                return Err(format!("el servidor respondió HTTP {status}"));
            }
            let mut total = 0usize;
            let mut buffer = [0u8; 8192];
            loop {
                if Instant::now() >= deadline {
                    return Err("tiempo total de descarga agotado".into());
                }
                let mut read: u32 = 0;
                let ok = WinHttpReadData(
                    request.0,
                    buffer.as_mut_ptr().cast::<c_void>(),
                    buffer.len() as u32,
                    &mut read,
                );
                if ok == 0 {
                    return Err(format!("WinHttpReadData falló (error {})", GetLastError()));
                }
                if read == 0 {
                    break;
                }
                let chunk = &buffer[..read as usize];
                total = total.saturating_add(chunk.len());
                if total > max_bytes {
                    return Err(format!(
                        "la respuesta supera el límite de {} bytes",
                        max_bytes
                    ));
                }
                on_chunk(chunk)?;
            }
            Ok(WinResponse::Done)
        }
    }

    /// GET HTTPS con WinHTTP (TLS del sistema, sin dependencias externas).
    /// Sin redirecciones automáticas: resuelve y valida cada salto (máx. 5)
    /// con la allowlist de `spotlite_update`, aplica deadline total y entrega
    /// el cuerpo por bloques para no acumular el binario en memoria.
    pub fn http_get_stream(
        url: &str,
        max_bytes: usize,
        timeout: Duration,
        mut on_chunk: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        let mut current_url = url.to_string();
        for hop in 0..=5 {
            if Instant::now() >= deadline {
                return Err("tiempo total de descarga agotado".into());
            }
            let parsed = spotlite_update::validate_update_url(&current_url)
                .map_err(|e| format!("URL de actualización no permitida: {e}"))?;
            match request_once(&parsed, max_bytes, deadline, &mut on_chunk)? {
                WinResponse::Done => return Ok(()),
                WinResponse::Redirect(location) => {
                    if hop == 5 {
                        return Err("demasiadas redirecciones al descargar".into());
                    }
                    current_url = super::resolve_redirect_location(&current_url, &location)?;
                }
            }
        }
        Err("demasiadas redirecciones al descargar".into())
    }

    pub fn http_get(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        http_get_stream(url, max_bytes, Duration::from_secs(30), |chunk| {
            out.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(out)
    }

    /// Espera hasta `timeout_ms` a que termine el proceso `pid`; devuelve
    /// `true` si terminó o ya no existía, `false` si venció el tiempo.
    pub fn wait_for_process_exit(pid: u32, timeout_ms: u32) -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_OBJECT_0: u32 = 0;
        unsafe {
            let handle = OpenProcess(SYNCHRONIZE, 0, pid);
            if handle == 0 {
                return true;
            }
            let result = WaitForSingleObject(handle, timeout_ms);
            CloseHandle(handle);
            result == WAIT_OBJECT_0
        }
    }
}

#[cfg(windows)]
pub use win::{
    copy_to_clipboard, http_get, http_get_stream, initial_window_position, move_to_trash,
    open_path, open_terminal_at, reveal_in_explorer, spawn_command, wait_for_process_exit,
};

#[cfg(not(windows))]
pub fn http_get_stream(
    _url: &str,
    _max_bytes: usize,
    _timeout: Duration,
    _on_chunk: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
    Err("actualizador disponible solo en Windows".into())
}

#[cfg(not(windows))]
pub fn http_get(_url: &str, _max_bytes: usize) -> Result<Vec<u8>, String> {
    Err("actualizador disponible solo en Windows".into())
}

#[cfg(not(windows))]
pub fn wait_for_process_exit(_pid: u32, _timeout_ms: u32) -> bool {
    true
}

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
    use std::time::Duration;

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

    #[test]
    fn system_exe_builds_absolute_path_under_system_root() {
        let explorer = system_exe("explorer.exe");
        assert!(explorer.is_absolute());
        assert_eq!(explorer.file_name().unwrap(), "explorer.exe");
        assert!(
            explorer
                .to_string_lossy()
                .to_lowercase()
                .contains("explorer.exe")
        );

        let cmd = system_exe("System32\\cmd.exe");
        assert!(cmd.is_absolute());
        assert_eq!(cmd.file_name().unwrap(), "cmd.exe");
        assert!(
            cmd.to_string_lossy()
                .to_lowercase()
                .ends_with("system32\\cmd.exe")
        );
    }

    #[test]
    fn cmd_exe_from_only_trusts_absolute_existing_comspec_cmd() {
        let root = Path::new(r"C:\CustomWindows");
        let trusted = Path::new(r"C:\Windows\System32\cmd.exe");
        assert_eq!(
            cmd_exe_from(Some(trusted), Some(root), &|_| true),
            trusted.to_path_buf()
        );
        assert_eq!(
            cmd_exe_from(Some(Path::new(r"relative\cmd.exe")), Some(root), &|_| true),
            PathBuf::from(r"C:\CustomWindows\System32\cmd.exe")
        );
        assert_eq!(
            cmd_exe_from(Some(Path::new(r"C:\temp\evil.exe")), Some(root), &|_| true),
            PathBuf::from(r"C:\CustomWindows\System32\cmd.exe")
        );
        assert_eq!(
            cmd_exe_from(Some(trusted), Some(root), &|_| false),
            PathBuf::from(r"C:\CustomWindows\System32\cmd.exe")
        );
    }

    const BASE_RELEASE: &str =
        "https://github.com/leip1493/spotlite/releases/download/v0.2.0/spotlite.exe";

    #[test]
    fn resolve_redirect_accepts_absolute_and_relative_github_locations() {
        assert_eq!(
            resolve_redirect_location(BASE_RELEASE, "https://objects.githubusercontent.com/x?y=1")
                .unwrap(),
            "https://objects.githubusercontent.com/x?y=1"
        );
        assert_eq!(
            resolve_redirect_location(BASE_RELEASE, "/leip1493/spotlite/releases/latest").unwrap(),
            "https://github.com/leip1493/spotlite/releases/latest"
        );
        assert_eq!(
            resolve_redirect_location(
                "https://github.com/leip1493/spotlite/releases/latest/download/latest.json",
                "latest-next.json"
            )
            .unwrap(),
            "https://github.com/leip1493/spotlite/releases/latest/download/latest-next.json"
        );
        assert_eq!(
            resolve_redirect_location(BASE_RELEASE, "//release-assets.githubusercontent.com/a")
                .unwrap(),
            "https://release-assets.githubusercontent.com/a"
        );
    }

    #[test]
    fn resolve_redirect_relative_ignores_query_and_fragment_for_directory() {
        let base =
            "https://github.com/leip1493/spotlite/releases/download/v0.2.0/latest.json?old=/a/b";
        assert_eq!(
            resolve_redirect_location(base, "next.json?redirect=/evil/path#frag").unwrap(),
            "https://github.com/leip1493/spotlite/releases/download/v0.2.0/next.json?redirect=/evil/path#frag"
        );
        assert_eq!(
            resolve_redirect_location(base, "sub/file.exe?x=/y").unwrap(),
            "https://github.com/leip1493/spotlite/releases/download/v0.2.0/sub/file.exe?x=/y"
        );
        assert_eq!(
            resolve_redirect_location(base, "?fresh=/query").unwrap(),
            "https://github.com/leip1493/spotlite/releases/download/v0.2.0/latest.json?fresh=/query"
        );
    }

    #[test]
    fn resolve_redirect_rejects_hostile_locations() {
        assert!(resolve_redirect_location(BASE_RELEASE, "").is_err());
        assert!(resolve_redirect_location(BASE_RELEASE, "http://github.com/x").is_err());
        assert!(resolve_redirect_location(BASE_RELEASE, "ftp://github.com/x").is_err());
        assert!(resolve_redirect_location(BASE_RELEASE, "https://evil.tld/x").is_err());
        assert!(resolve_redirect_location(BASE_RELEASE, "//evil.tld/x").is_err());
        assert!(resolve_redirect_location(BASE_RELEASE, "/ok\r\nX: y").is_err());
        assert!(resolve_redirect_location("https://evil.tld/a", "/ok").is_err());
        assert!(resolve_redirect_location(BASE_RELEASE, "https://user@github.com/x").is_err());
    }

    #[test]
    fn http_get_stream_rejects_hosts_outside_allowlist() {
        let result = http_get_stream(
            "https://api.github.com/repos/leip1493/spotlite",
            1024,
            Duration::from_secs(1),
            |_| Ok(()),
        );
        assert!(result.is_err());
    }
}
