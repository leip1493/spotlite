//! Actualizador de Spotlite desde GitHub Releases.
//!
//! Flujo: consulta `latest.json` del último release, compara SemVer, descarga
//! los binarios en streaming verificando SHA-256, deja un manifiesto de
//! actualización en staging y lanza el ejecutable nuevo con `--apply-update`.
//! El helper espera al proceso padre, re-verifica los SHA-256, reemplaza los
//! binarios con backups y rollback transaccional, y solo entonces reinicia
//! Spotlite y deja `whats_new.txt` para la ventana de novedades.

#[cfg(test)]
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use spotlite_update::{Sha256, UpdateAsset, UpdateError, UpdateManifest};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APPLY_UPDATE_FLAG: &str = "--apply-update";
const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const MAX_BINARY_BYTES: usize = 64 * 1024 * 1024;
const BINARY_TIMEOUT: Duration = Duration::from_secs(180);
const WHATS_NEW_FILE: &str = "whats_new.txt";
const UPDATE_ERROR_FILE: &str = "update_error.txt";
const PENDING_UPDATE_FILE: &str = "pending_update.json";
const FORWARD_FLAGS: [&str; 3] = ["--snapshot", "--frecency", "--exclusions"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhatsNew {
    pub version: String,
    pub notes: String,
}

impl WhatsNew {
    pub fn to_text(&self) -> String {
        format!("{}\n{}", self.version, self.notes)
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let (version, notes) = text.split_once('\n')?;
        let version = version.trim();
        if version.is_empty() {
            return None;
        }
        Some(Self {
            version: version.to_string(),
            notes: notes.to_string(),
        })
    }
}

#[derive(Debug, Clone)]
pub struct UpdatePayload {
    pub manifest: UpdateManifest,
    pub staged_exe: PathBuf,
    pub staged_cli: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingUpdate {
    version: String,
    notes: String,
    exe_sha256: String,
    cli_sha256: String,
    forward_args: Vec<String>,
}

/// Directorio de datos de usuario (`%LOCALAPPDATA%\spotlite`).
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("spotlite")
}

fn updates_dir_in(data: &Path) -> PathBuf {
    data.join("updates")
}

pub fn whats_new_path() -> PathBuf {
    data_dir().join(WHATS_NEW_FILE)
}

fn update_error_path_in(data: &Path) -> PathBuf {
    data.join(UPDATE_ERROR_FILE)
}

/// Solo en builds debug se permite apuntar a otro manifiesto de pruebas.
pub fn manifest_url() -> String {
    #[cfg(debug_assertions)]
    if let Some(url) = std::env::var("SPOTLITE_UPDATE_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
    {
        return url;
    }
    spotlite_update::DEFAULT_MANIFEST_URL.to_string()
}

pub fn read_pending_whats_new() -> Option<WhatsNew> {
    read_pending_whats_new_at(&whats_new_path())
}

fn read_pending_whats_new_at(path: &Path) -> Option<WhatsNew> {
    let text = fs::read_to_string(path).ok()?;
    WhatsNew::from_text(&text)
}

pub fn clear_pending_whats_new() {
    clear_pending_whats_new_at(&whats_new_path());
}

fn clear_pending_whats_new_at(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Lee y borra `update_error.txt` para mostrarlo una vez al arrancar.
pub fn read_and_clear_update_error() -> Option<String> {
    read_and_clear_update_error_at(&update_error_path_in(&data_dir()))
}

fn read_and_clear_update_error_at(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok();
    let _ = fs::remove_file(path);
    text.map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Consulta el manifiesto publicado y devuelve la actualización solo si es más
/// nueva que `CURRENT_VERSION`.
pub fn check_for_update() -> Result<Option<UpdateManifest>, String> {
    let url = manifest_url();
    let bytes = crate::platform::http_get(&url, MAX_MANIFEST_BYTES)?;
    let text = String::from_utf8(bytes).map_err(|e| format!("manifiesto no UTF-8: {e}"))?;
    let manifest = spotlite_update::parse_manifest(text.trim_start_matches('\u{feff}'))
        .map_err(format_update_error)?;
    if spotlite_update::is_newer(&manifest.version, CURRENT_VERSION).map_err(format_update_error)? {
        Ok(Some(manifest))
    } else {
        Ok(None)
    }
}

fn format_update_error(error: UpdateError) -> String {
    error.to_string()
}

/// Descarga en streaming, verifica SHA-256 y deja staging + `pending_update.json`.
pub fn download_update(
    manifest: &UpdateManifest,
    forward_args: &[String],
) -> Result<UpdatePayload, String> {
    let data = data_dir();
    let mut fetcher = WinHttpFetcher;
    download_update_with(&data, manifest, forward_args, &mut fetcher)
}

fn download_update_with(
    data: &Path,
    manifest: &UpdateManifest,
    forward_args: &[String],
    fetcher: &mut dyn Fetcher,
) -> Result<UpdatePayload, String> {
    let updates = updates_dir_in(data);
    cleanup_stale_updates_in(&updates);
    let dir = updates.join(safe_component(&manifest.version));
    let result = (|| -> Result<UpdatePayload, String> {
        fs::create_dir_all(&dir).map_err(|e| format!("no se pudo crear {}: {e}", dir.display()))?;
        let staged_exe = dir.join("spotlite.exe");
        let staged_cli = dir.join("spotlite-cli.exe");
        download_asset(&manifest.exe, &staged_exe, fetcher)?;
        download_asset(&manifest.cli, &staged_cli, fetcher)?;
        let pending = PendingUpdate {
            version: manifest.version.clone(),
            notes: manifest.notes.clone(),
            exe_sha256: manifest.exe.sha256.clone(),
            cli_sha256: manifest.cli.sha256.clone(),
            forward_args: filter_forward_args(forward_args),
        };
        let pending_path = dir.join(PENDING_UPDATE_FILE);
        write_atomic(&pending_path, pending_to_json(&pending).as_bytes())
            .map_err(|e| format!("no se pudo guardar pending_update.json: {e}"))?;
        Ok(UpdatePayload {
            manifest: manifest.clone(),
            staged_exe,
            staged_cli,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    result
}

trait Fetcher {
    fn fetch(
        &mut self,
        url: &str,
        max_bytes: usize,
        timeout: Duration,
        on_chunk: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String>;
}

struct WinHttpFetcher;

impl Fetcher for WinHttpFetcher {
    fn fetch(
        &mut self,
        url: &str,
        max_bytes: usize,
        timeout: Duration,
        on_chunk: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        crate::platform::http_get_stream(url, max_bytes, timeout, on_chunk)
    }
}

fn download_asset(
    asset: &UpdateAsset,
    destination: &Path,
    fetcher: &mut dyn Fetcher,
) -> Result<(), String> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("no se pudo crear {}: {e}", parent.display()))?;
    }
    let tmp = with_suffix(destination, ".tmp");
    let _ = fs::remove_file(&tmp);
    let mut file =
        fs::File::create(&tmp).map_err(|e| format!("no se pudo crear {}: {e}", tmp.display()))?;
    let mut hasher = Sha256::new();
    let fetch_result = fetcher.fetch(&asset.url, MAX_BINARY_BYTES, BINARY_TIMEOUT, &mut |chunk| {
        hasher.update(chunk);
        file.write_all(chunk)
            .map_err(|e| format!("no se pudo escribir {}: {e}", tmp.display()))
    });
    if let Err(error) = fetch_result {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(format!("no se pudo sincronizar {}: {error}", tmp.display()));
    }
    drop(file);
    let actual = hasher.finalize_hex();
    if actual != asset.sha256 {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "SHA-256 no coincide para {}: esperado {}, obtenido {actual}",
            destination
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("archivo"),
            asset.sha256
        ));
    }
    if let Err(error) = fs::rename(&tmp, destination) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "no se pudo mover {} a {}: {error}",
            tmp.display(),
            destination.display()
        ));
    }
    Ok(())
}

fn safe_component(version: &str) -> String {
    version
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut raw = path.as_os_str().to_os_string();
    raw.push(suffix);
    PathBuf::from(raw)
}

fn unique_tmp_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(".{}.{}.tmp", std::process::id(), nanos)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = with_suffix(path, &unique_tmp_suffix());
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Filtra reenvíos permitidos tras actualizar (solo flags de rutas de datos).
pub fn filter_forward_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let flag = &args[index];
        if FORWARD_FLAGS.contains(&flag.as_str())
            && let Some(value) = args.get(index + 1)
            && !value.is_empty()
            && !value.chars().any(|ch| ch.is_control())
        {
            out.push(flag.clone());
            out.push(value.clone());
            index += 2;
            continue;
        }
        index += 1;
    }
    out
}

fn pending_to_json(pending: &PendingUpdate) -> String {
    serde_json::json!({
        "version": pending.version,
        "notes": pending.notes,
        "exe_sha256": pending.exe_sha256,
        "cli_sha256": pending.cli_sha256,
        "forward_args": pending.forward_args,
    })
    .to_string()
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn pending_from_json(text: &str) -> Result<PendingUpdate, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("pending_update.json inválido: {e}"))?;
    let string_field = |name: &str| -> Result<String, String> {
        value
            .get(name)
            .and_then(|field| field.as_str())
            .map(str::to_string)
            .ok_or_else(|| format!("falta el campo '{name}' en pending_update.json"))
    };
    let version = string_field("version")?;
    let notes = string_field("notes")?;
    let exe_sha256 = string_field("exe_sha256")?.to_ascii_lowercase();
    let cli_sha256 = string_field("cli_sha256")?.to_ascii_lowercase();
    if version.is_empty() {
        return Err("versión vacía en pending_update.json".into());
    }
    if !valid_sha256(&exe_sha256) || !valid_sha256(&cli_sha256) {
        return Err("SHA-256 inválido en pending_update.json".into());
    }
    let raw_items = value
        .get("forward_args")
        .and_then(|field| field.as_array())
        .ok_or_else(|| "falta forward_args en pending_update.json".to_string())?;
    let mut raw_args = Vec::with_capacity(raw_items.len());
    for item in raw_items {
        let Some(arg) = item.as_str() else {
            return Err("forward_args debe contener solo strings".into());
        };
        raw_args.push(arg.to_string());
    }
    let forward_args = filter_forward_args(&raw_args);
    if forward_args != raw_args {
        return Err("forward_args contiene flags no permitidos".into());
    }
    Ok(PendingUpdate {
        version,
        notes,
        exe_sha256,
        cli_sha256,
        forward_args,
    })
}

/// Copia en streaming el `pending_update.json` ya existente al directorio de
/// staging (o lo reescribe con los argumentos actuales) y lanza el helper nuevo.
/// No escribe `whats_new.txt` hasta que el swap haya tenido éxito.
pub fn launch_apply_update(payload: &UpdatePayload, forward_args: &[String]) -> Result<(), String> {
    let data = data_dir();
    let updates_root = updates_dir_in(&data)
        .canonicalize()
        .map_err(|e| format!("no se pudo resolver el directorio de updates: {e}"))?;
    let exe_canon = payload
        .staged_exe
        .canonicalize()
        .map_err(|e| format!("exe en staging inválido: {e}"))?;
    let cli_canon = payload
        .staged_cli
        .canonicalize()
        .map_err(|e| format!("cli en staging inválido: {e}"))?;
    if !exe_canon.is_file() || !cli_canon.is_file() {
        return Err("los binarios en staging no son archivos regulares".into());
    }
    if !exe_canon.starts_with(&updates_root) || !cli_canon.starts_with(&updates_root) {
        return Err("los binarios en staging están fuera de updates/".into());
    }
    let staging_dir = exe_canon
        .parent()
        .ok_or_else(|| "staging sin directorio padre".to_string())?;
    if cli_canon.parent() != Some(staging_dir) {
        return Err("spotlite.exe y spotlite-cli.exe deben estar en el mismo staging".into());
    }
    let pending = PendingUpdate {
        version: payload.manifest.version.clone(),
        notes: payload.manifest.notes.clone(),
        exe_sha256: payload.manifest.exe.sha256.clone(),
        cli_sha256: payload.manifest.cli.sha256.clone(),
        forward_args: filter_forward_args(forward_args),
    };
    let pending_path = staging_dir.join(PENDING_UPDATE_FILE);
    write_atomic(&pending_path, pending_to_json(&pending).as_bytes())
        .map_err(|e| format!("no se pudo guardar pending_update.json: {e}"))?;

    let install_exe = std::env::current_exe()
        .map_err(|e| format!("no se pudo obtener el ejecutable actual: {e}"))?;
    let install_dir = install_exe
        .parent()
        .ok_or_else(|| "el ejecutable actual no tiene carpeta padre".to_string())?
        .to_path_buf();
    let mut command = Command::new(&payload.staged_exe);
    command.args([
        APPLY_UPDATE_FLAG,
        &std::process::id().to_string(),
        &install_dir.to_string_lossy(),
        &payload.staged_exe.to_string_lossy(),
        &payload.staged_cli.to_string_lossy(),
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("no se pudo lanzar el actualizador: {e}"))
}

/// Modo helper (`--apply-update <pid_padre> <install_dir> <staged_exe> <staged_cli>`).
pub fn run_apply_update(args: &[String]) -> Result<(), String> {
    let parent_pid: u32 = args
        .first()
        .ok_or_else(|| "falta pid padre".to_string())?
        .parse()
        .map_err(|_| "pid padre inválido".to_string())?;
    let install_dir = PathBuf::from(
        args.get(1)
            .ok_or_else(|| "falta carpeta de instalación".to_string())?,
    );
    let staged_exe = PathBuf::from(args.get(2).ok_or_else(|| "falta exe nuevo".to_string())?);
    let staged_cli = PathBuf::from(args.get(3).ok_or_else(|| "falta cli nuevo".to_string())?);
    let current = std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .map_err(|e| format!("no se pudo resolver el ejecutable en ejecución: {e}"))?;
    let staged_canon = staged_exe
        .canonicalize()
        .map_err(|e| format!("staged_exe inválido: {e}"))?;
    if current != staged_canon {
        return Err("el ejecutable en ejecución no coincide con staged_exe".into());
    }
    let mut hooks = RealApplyHooks;
    apply_update_core(
        &data_dir(),
        &install_dir,
        parent_pid,
        &staged_exe,
        &staged_cli,
        &mut hooks,
        ApplyOptions::default(),
    )
}

#[derive(Debug, Clone, Copy)]
struct ApplyOptions {
    retries: usize,
    retry_delay: Duration,
    wait_timeout_ms: u32,
}

impl Default for ApplyOptions {
    fn default() -> Self {
        Self {
            retries: 150,
            retry_delay: Duration::from_millis(150),
            wait_timeout_ms: 30_000,
        }
    }
}

trait ApplyHooks {
    fn wait_exit(&mut self, pid: u32, timeout_ms: u32) -> bool;
    fn relaunch(&mut self, exe: &Path, args: &[String]) -> Result<(), String>;
}

struct RealApplyHooks;

impl ApplyHooks for RealApplyHooks {
    fn wait_exit(&mut self, pid: u32, timeout_ms: u32) -> bool {
        crate::platform::wait_for_process_exit(pid, timeout_ms)
    }

    fn relaunch(&mut self, exe: &Path, args: &[String]) -> Result<(), String> {
        Command::new(exe)
            .args(args)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("no se pudo reiniciar Spotlite: {e}"))
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_update_core(
    data: &Path,
    install_dir: &Path,
    parent_pid: u32,
    staged_exe: &Path,
    staged_cli: &Path,
    hooks: &mut dyn ApplyHooks,
    options: ApplyOptions,
) -> Result<(), String> {
    let error_path = update_error_path_in(data);
    let fail = |message: String| -> Result<(), String> {
        let _ = write_atomic(&error_path, message.as_bytes());
        Err(message)
    };
    if parent_pid == 0 {
        return fail("pid padre inválido".into());
    }
    let updates_root = match updates_dir_in(data).canonicalize() {
        Ok(path) => path,
        Err(error) => return fail(format!("no se pudo resolver updates/: {error}")),
    };
    let exe_canon = match staged_exe.canonicalize() {
        Ok(path) => path,
        Err(error) => return fail(format!("staged_exe inválido: {error}")),
    };
    let cli_canon = match staged_cli.canonicalize() {
        Ok(path) => path,
        Err(error) => return fail(format!("staged_cli inválido: {error}")),
    };
    if !exe_canon.is_file() || !cli_canon.is_file() {
        return fail("staged_exe y staged_cli deben ser archivos regulares".into());
    }
    if !exe_canon.starts_with(&updates_root) || !cli_canon.starts_with(&updates_root) {
        return fail("los binarios en staging están fuera de updates/".into());
    }
    let Some(staging_dir) = exe_canon.parent() else {
        return fail("staging sin directorio padre".into());
    };
    if cli_canon.parent() != Some(staging_dir) {
        return fail("staged_exe y staged_cli deben estar en el mismo staging".into());
    }
    let pending_path = staging_dir.join(PENDING_UPDATE_FILE);
    let pending_text = match fs::read_to_string(&pending_path) {
        Ok(text) => text,
        Err(error) => return fail(format!("no se pudo leer pending_update.json: {error}")),
    };
    let pending = match pending_from_json(&pending_text) {
        Ok(pending) => pending,
        Err(error) => return fail(error),
    };
    let actual_exe = match sha256_file(&exe_canon) {
        Ok(hash) => hash,
        Err(error) => return fail(format!("no se pudo verificar staged_exe: {error}")),
    };
    if actual_exe != pending.exe_sha256 {
        return fail("SHA-256 de staged_exe no coincide antes de aplicar".into());
    }
    let actual_cli = match sha256_file(&cli_canon) {
        Ok(hash) => hash,
        Err(error) => return fail(format!("no se pudo verificar staged_cli: {error}")),
    };
    if actual_cli != pending.cli_sha256 {
        return fail("SHA-256 de staged_cli no coincide antes de aplicar".into());
    }
    if let Err(error) = fs::create_dir_all(install_dir) {
        return fail(format!(
            "no se pudo crear {}: {error}",
            install_dir.display()
        ));
    }
    if !hooks.wait_exit(parent_pid, options.wait_timeout_ms) {
        return fail("el proceso anterior no terminó; actualización abortada".into());
    }
    // Re-verificación inmediatamente posterior a la espera (cierra TOCTOU
    // durante los hasta 30 s que puede tardar el proceso anterior en salir).
    let reverified_exe = match sha256_file(&exe_canon) {
        Ok(hash) => hash,
        Err(error) => return fail(format!("no se pudo re-verificar staged_exe: {error}")),
    };
    if reverified_exe != pending.exe_sha256 {
        return fail(
            "SHA-256 de staged_exe cambió durante la espera; actualización abortada".into(),
        );
    }
    let reverified_cli = match sha256_file(&cli_canon) {
        Ok(hash) => hash,
        Err(error) => return fail(format!("no se pudo re-verificar staged_cli: {error}")),
    };
    if reverified_cli != pending.cli_sha256 {
        return fail(
            "SHA-256 de staged_cli cambió durante la espera; actualización abortada".into(),
        );
    }

    let target_exe = install_dir.join("spotlite.exe");
    let target_cli = install_dir.join("spotlite-cli.exe");
    let backup_exe = match swap_with_backup(
        &exe_canon,
        &target_exe,
        options.retries,
        options.retry_delay,
    ) {
        Ok(backup) => backup,
        Err(error) => {
            let message = format!("no se pudo reemplazar spotlite.exe: {error}");
            let _ = write_atomic(&error_path, message.as_bytes());
            let _ = hooks.relaunch(&target_exe, &pending.forward_args);
            return Err(message);
        }
    };
    let backup_cli = match swap_with_backup(
        &cli_canon,
        &target_cli,
        options.retries,
        options.retry_delay,
    ) {
        Ok(backup) => backup,
        Err(error) => {
            rollback_swap(&target_exe, backup_exe);
            let message = format!("no se pudo reemplazar spotlite-cli.exe: {error}");
            let _ = write_atomic(&error_path, message.as_bytes());
            let _ = hooks.relaunch(&target_exe, &pending.forward_args);
            return Err(message);
        }
    };

    let whats_new = WhatsNew {
        version: pending.version.clone(),
        notes: pending.notes.clone(),
    };
    if let Err(error) = write_atomic(&data.join(WHATS_NEW_FILE), whats_new.to_text().as_bytes()) {
        rollback_swap(&target_exe, backup_exe);
        rollback_swap(&target_cli, backup_cli);
        let message = format!("no se pudo guardar whats_new.txt: {error}");
        let _ = write_atomic(&error_path, message.as_bytes());
        let _ = hooks.relaunch(&target_exe, &pending.forward_args);
        return Err(message);
    }
    if let Err(error) = hooks.relaunch(&target_exe, &pending.forward_args) {
        let _ = fs::remove_file(data.join(WHATS_NEW_FILE));
        rollback_swap(&target_exe, backup_exe);
        rollback_swap(&target_cli, backup_cli);
        let message = format!("no se pudo reiniciar Spotlite: {error}");
        let _ = write_atomic(&error_path, message.as_bytes());
        return Err(message);
    }
    if let Some(path) = backup_exe {
        let _ = fs::remove_file(path);
    }
    if let Some(path) = backup_cli {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize_hex())
}

fn retry_io<T>(
    mut operation: impl FnMut() -> std::io::Result<T>,
    retries: usize,
    delay: Duration,
) -> Result<T, String> {
    let attempts = retries.max(1);
    let mut last_error = String::new();
    for attempt in 0..attempts {
        match operation() {
            Ok(value) => return Ok(value),
            Err(error) => last_error = error.to_string(),
        }
        if attempt + 1 < attempts {
            std::thread::sleep(delay);
        }
    }
    Err(last_error)
}

fn swap_with_backup(
    staged: &Path,
    target: &Path,
    retries: usize,
    delay: Duration,
) -> Result<Option<PathBuf>, String> {
    let parent = target
        .parent()
        .ok_or_else(|| "destino sin carpeta padre".to_string())?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let backup = with_suffix(target, ".bak");
    let tmp = with_suffix(target, ".new");
    let had_target = target.is_file();
    if had_target {
        let _ = fs::remove_file(&backup);
        retry_io(|| fs::rename(target, &backup), retries, delay)
            .map_err(|e| format!("no se pudo respaldar {}: {e}", target.display()))?;
    }
    let copy_result = retry_io(
        || {
            let _ = fs::remove_file(&tmp);
            fs::copy(staged, &tmp).map(|_| ())
        },
        retries,
        delay,
    );
    if let Err(error) = copy_result {
        let _ = fs::remove_file(&tmp);
        if had_target {
            let _ = fs::remove_file(target);
            let _ = fs::rename(&backup, target);
        }
        return Err(format!("no se pudo copiar {}: {error}", staged.display()));
    }
    if let Err(error) = retry_io(|| fs::rename(&tmp, target), retries, delay) {
        let _ = fs::remove_file(&tmp);
        if had_target {
            let _ = fs::remove_file(target);
            let _ = fs::rename(&backup, target);
        }
        return Err(format!("no se pudo activar {}: {error}", target.display()));
    }
    Ok(had_target.then_some(backup))
}

fn rollback_swap(target: &Path, backup: Option<PathBuf>) {
    const ROLLBACK_RETRIES: usize = 10;
    const ROLLBACK_DELAY: Duration = Duration::from_millis(100);
    let remove_target = |path: &Path| -> Result<(), String> {
        retry_io(
            || {
                if path.exists() {
                    fs::remove_file(path)
                } else {
                    Ok(())
                }
            },
            ROLLBACK_RETRIES,
            ROLLBACK_DELAY,
        )
    };
    if let Some(backup) = backup {
        if let Err(error) = remove_target(target) {
            crate::log::line(&format!(
                "spotlite: rollback no pudo quitar {}: {error}",
                target.display()
            ));
        }
        if let Err(error) = retry_io(
            || fs::rename(&backup, target),
            ROLLBACK_RETRIES,
            ROLLBACK_DELAY,
        ) {
            crate::log::line(&format!(
                "spotlite: rollback no pudo restaurar {} desde {}: {error}",
                target.display(),
                backup.display()
            ));
        }
    } else if let Err(error) = remove_target(target) {
        crate::log::line(&format!(
            "spotlite: rollback no pudo quitar {}: {error}",
            target.display()
        ));
    }
}

/// Borra subdirectorios viejos de `updates/` (nunca el directorio raíz).
pub fn cleanup_stale_updates() -> usize {
    cleanup_stale_updates_in(&updates_dir_in(&data_dir()))
}

fn cleanup_stale_updates_in(updates: &Path) -> usize {
    let Ok(entries) = fs::read_dir(updates) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        match fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            Err(error) => crate::log::line(&format!(
                "spotlite: no se pudo limpiar staging {}: {error}",
                path.display()
            )),
        }
    }
    removed
}

/// Manifiesto de ejemplo para verificar el diálogo con `--selftest` y
/// `SPOTLITE_SELFTEST_UPDATE=1`.
pub fn selftest_manifest() -> UpdateManifest {
    let asset = UpdateAsset {
        url: "https://github.com/leip1493/spotlite/releases/download/v0.2.0/spotlite.exe"
            .to_string(),
        sha256: "0".repeat(64),
    };
    UpdateManifest {
        version: "0.2.0".to_string(),
        tag: "v0.2.0".to_string(),
        notes: "## Novedades de ejemplo\n\n- Ventana de cambios al actualizar.\n- Instalador sin Rust.\n- Mejoras de rendimiento y seguridad."
            .to_string(),
        exe: asset.clone(),
        cli: asset,
        zip: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "spotlite-updater-{name}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    struct TestHooks {
        wait_result: bool,
        relaunch_error: bool,
        mutate_on_wait: Option<PathBuf>,
        relaunched: Vec<(PathBuf, Vec<String>)>,
    }

    impl TestHooks {
        fn ok() -> Self {
            Self {
                wait_result: true,
                relaunch_error: false,
                mutate_on_wait: None,
                relaunched: Vec::new(),
            }
        }
    }

    impl ApplyHooks for TestHooks {
        fn wait_exit(&mut self, _pid: u32, _timeout_ms: u32) -> bool {
            if let Some(path) = self.mutate_on_wait.take() {
                let _ = fs::write(path, b"alterado-durante-espera");
            }
            self.wait_result
        }

        fn relaunch(&mut self, exe: &Path, args: &[String]) -> Result<(), String> {
            self.relaunched.push((exe.to_path_buf(), args.to_vec()));
            if self.relaunch_error {
                Err("spawn simulado falló".into())
            } else {
                Ok(())
            }
        }
    }

    struct FakeFetcher {
        responses: HashMap<String, Vec<u8>>,
        fail_url: Option<String>,
    }

    impl Fetcher for FakeFetcher {
        fn fetch(
            &mut self,
            url: &str,
            max_bytes: usize,
            _timeout: Duration,
            on_chunk: &mut dyn FnMut(&[u8]) -> Result<(), String>,
        ) -> Result<(), String> {
            if self.fail_url.as_deref() == Some(url) {
                return Err(format!("fallo simulado de red para {url}"));
            }
            let bytes = self
                .responses
                .get(url)
                .ok_or_else(|| format!("respuesta no configurada para {url}"))?;
            if bytes.len() > max_bytes {
                return Err("respuesta demasiado grande".into());
            }
            for chunk in bytes.chunks(3) {
                on_chunk(chunk)?;
            }
            Ok(())
        }
    }

    fn manifest_for(exe: &[u8], cli: &[u8]) -> UpdateManifest {
        UpdateManifest {
            version: "0.2.0".to_string(),
            tag: "v0.2.0".to_string(),
            notes: "### Añadido\n- algo".to_string(),
            exe: UpdateAsset {
                url: "https://github.com/leip1493/spotlite/releases/download/v0.2.0/spotlite.exe"
                    .to_string(),
                sha256: spotlite_update::sha256_hex(exe),
            },
            cli: UpdateAsset {
                url:
                    "https://github.com/leip1493/spotlite/releases/download/v0.2.0/spotlite-cli.exe"
                        .to_string(),
                sha256: spotlite_update::sha256_hex(cli),
            },
            zip: None,
        }
    }

    fn prepare_staging(
        dry: &TempDir,
        staged_exe_bytes: &[u8],
        staged_cli_bytes: &[u8],
        forward_args: &[String],
    ) -> (PathBuf, PathBuf, PathBuf) {
        let data = dry.path.join("data");
        let staging = data.join("updates").join("0.2.0");
        fs::create_dir_all(&staging).unwrap();
        let staged_exe = staging.join("spotlite.exe");
        let staged_cli = staging.join("spotlite-cli.exe");
        fs::write(&staged_exe, staged_exe_bytes).unwrap();
        fs::write(&staged_cli, staged_cli_bytes).unwrap();
        let pending = PendingUpdate {
            version: "0.2.0".to_string(),
            notes: "### Añadido\n- ventana de novedades".to_string(),
            exe_sha256: spotlite_update::sha256_hex(staged_exe_bytes),
            cli_sha256: spotlite_update::sha256_hex(staged_cli_bytes),
            forward_args: filter_forward_args(forward_args),
        };
        fs::write(staging.join(PENDING_UPDATE_FILE), pending_to_json(&pending)).unwrap();
        (data, staged_exe, staged_cli)
    }

    fn prepare_install(dry: &TempDir) -> PathBuf {
        let install = dry.path.join("install");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("spotlite.exe"), b"exe-viejo").unwrap();
        fs::write(install.join("spotlite-cli.exe"), b"cli-viejo").unwrap();
        install
    }

    fn fast_options(retries: usize) -> ApplyOptions {
        ApplyOptions {
            retries,
            retry_delay: Duration::from_millis(1),
            wait_timeout_ms: 50,
        }
    }

    #[test]
    fn whats_new_text_roundtrips_multiline_notes() {
        let original = WhatsNew {
            version: "0.2.0".to_string(),
            notes: "## Cambios\n\n- uno\n- dos".to_string(),
        };
        let text = original.to_text();
        assert_eq!(WhatsNew::from_text(&text), Some(original));
        assert_eq!(WhatsNew::from_text(""), None);
        assert_eq!(WhatsNew::from_text("sin-salto"), None);
    }

    #[test]
    fn safe_component_removes_path_characters() {
        assert_eq!(safe_component("0.2.0-beta.1"), "0.2.0-beta.1");
        assert_eq!(safe_component("../../evil"), ".._.._evil");
    }

    #[test]
    fn filter_forward_args_only_keeps_known_flags_with_values() {
        let input: Vec<String> = [
            "--snapshot",
            "C:/idx/a.bin",
            "--apply-update",
            "x",
            "--frecency",
            "",
            "--exclusions",
            "C:/cfg/ex.json",
            "--selftest",
            "--snapshot=otro",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        assert_eq!(
            filter_forward_args(&input),
            vec![
                "--snapshot".to_string(),
                "C:/idx/a.bin".to_string(),
                "--exclusions".to_string(),
                "C:/cfg/ex.json".to_string()
            ]
        );
        assert!(filter_forward_args(&["--snapshot".into()]).is_empty());
    }

    #[test]
    fn pending_update_json_roundtrips_and_rejects_invalid_args() {
        let pending = PendingUpdate {
            version: "0.2.0".into(),
            notes: "notas ñ".into(),
            exe_sha256: "a".repeat(64),
            cli_sha256: "b".repeat(64),
            forward_args: vec!["--snapshot".into(), "C:/x.bin".into()],
        };
        let json = pending_to_json(&pending);
        assert_eq!(pending_from_json(&json).unwrap(), pending);
        let tampered = json.replace("--snapshot", "--apply-update");
        assert!(pending_from_json(&tampered).is_err());
        assert!(pending_from_json("no-json").is_err());
    }

    #[test]
    fn apply_update_happy_path_swaps_both_writes_notes_and_relaunches() {
        let dry = TempDir::new("happy");
        let args = vec!["--snapshot".to_string(), "C:/idx/a.bin".to_string()];
        let (data, staged_exe, staged_cli) =
            prepare_staging(&dry, b"exe-nuevo", b"cli-nuevo", &args);
        let install = prepare_install(&dry);
        let mut hooks = TestHooks::ok();
        apply_update_core(
            &data,
            &install,
            42,
            &staged_exe,
            &staged_cli,
            &mut hooks,
            fast_options(2),
        )
        .unwrap();
        assert_eq!(
            fs::read(install.join("spotlite.exe")).unwrap(),
            b"exe-nuevo"
        );
        assert_eq!(
            fs::read(install.join("spotlite-cli.exe")).unwrap(),
            b"cli-nuevo"
        );
        assert!(data.join(WHATS_NEW_FILE).is_file());
        assert!(!data.join(UPDATE_ERROR_FILE).exists());
        assert!(!install.join("spotlite.exe.bak").exists());
        assert!(!install.join("spotlite-cli.exe.bak").exists());
        assert_eq!(hooks.relaunched.len(), 1);
        assert_eq!(hooks.relaunched[0].0, install.join("spotlite.exe"));
        assert_eq!(hooks.relaunched[0].1, args);
    }

    #[test]
    fn apply_update_aborts_without_touching_targets_when_parent_wait_times_out() {
        let dry = TempDir::new("wait");
        let (data, staged_exe, staged_cli) = prepare_staging(&dry, b"exe-nuevo", b"cli-nuevo", &[]);
        let install = prepare_install(&dry);
        let mut hooks = TestHooks::ok();
        hooks.wait_result = false;
        let error = apply_update_core(
            &data,
            &install,
            42,
            &staged_exe,
            &staged_cli,
            &mut hooks,
            fast_options(2),
        )
        .unwrap_err();
        assert!(error.contains("no terminó"));
        assert_eq!(
            fs::read(install.join("spotlite.exe")).unwrap(),
            b"exe-viejo"
        );
        assert_eq!(
            fs::read(install.join("spotlite-cli.exe")).unwrap(),
            b"cli-viejo"
        );
        assert!(data.join(UPDATE_ERROR_FILE).is_file());
        assert!(!data.join(WHATS_NEW_FILE).exists());
        assert!(hooks.relaunched.is_empty());
    }

    #[test]
    fn apply_update_aborts_when_staged_cli_is_missing() {
        let dry = TempDir::new("missing-cli");
        let (data, staged_exe, staged_cli) = prepare_staging(&dry, b"exe-nuevo", b"cli-nuevo", &[]);
        fs::remove_file(&staged_cli).unwrap();
        let install = prepare_install(&dry);
        let mut hooks = TestHooks::ok();
        let error = apply_update_core(
            &data,
            &install,
            42,
            &staged_exe,
            &staged_cli,
            &mut hooks,
            fast_options(2),
        )
        .unwrap_err();
        assert!(error.contains("staged_cli"));
        assert_eq!(
            fs::read(install.join("spotlite.exe")).unwrap(),
            b"exe-viejo"
        );
        assert_eq!(
            fs::read(install.join("spotlite-cli.exe")).unwrap(),
            b"cli-viejo"
        );
        assert!(data.join(UPDATE_ERROR_FILE).is_file());
        assert!(!data.join(WHATS_NEW_FILE).exists());
    }

    #[test]
    fn apply_update_rolls_back_exe_when_cli_swap_fails() {
        let dry = TempDir::new("rollback-cli");
        let (data, staged_exe, staged_cli) = prepare_staging(&dry, b"exe-nuevo", b"cli-nuevo", &[]);
        let install = prepare_install(&dry);
        let cli_target = install.join("spotlite-cli.exe");
        fs::remove_file(&cli_target).unwrap();
        fs::create_dir(&cli_target).unwrap();
        let mut hooks = TestHooks::ok();
        let error = apply_update_core(
            &data,
            &install,
            42,
            &staged_exe,
            &staged_cli,
            &mut hooks,
            fast_options(2),
        )
        .unwrap_err();
        assert!(error.contains("spotlite-cli.exe"));
        assert_eq!(
            fs::read(install.join("spotlite.exe")).unwrap(),
            b"exe-viejo",
            "debe restaurar el exe viejo"
        );
        assert!(data.join(UPDATE_ERROR_FILE).is_file());
        assert!(!data.join(WHATS_NEW_FILE).exists());
        assert_eq!(hooks.relaunched.len(), 1);
        assert_eq!(hooks.relaunched[0].0, install.join("spotlite.exe"));
        assert!(!install.join("spotlite.exe.bak").exists());
    }

    #[test]
    fn apply_update_rolls_back_both_when_relaunch_fails() {
        let dry = TempDir::new("rollback-relaunch");
        let (data, staged_exe, staged_cli) = prepare_staging(&dry, b"exe-nuevo", b"cli-nuevo", &[]);
        let install = prepare_install(&dry);
        let mut hooks = TestHooks::ok();
        hooks.relaunch_error = true;
        let error = apply_update_core(
            &data,
            &install,
            42,
            &staged_exe,
            &staged_cli,
            &mut hooks,
            fast_options(2),
        )
        .unwrap_err();
        assert!(error.contains("reiniciar"));
        assert_eq!(
            fs::read(install.join("spotlite.exe")).unwrap(),
            b"exe-viejo"
        );
        assert_eq!(
            fs::read(install.join("spotlite-cli.exe")).unwrap(),
            b"cli-viejo"
        );
        assert!(data.join(UPDATE_ERROR_FILE).is_file());
        assert!(!data.join(WHATS_NEW_FILE).exists());
        assert!(!install.join("spotlite.exe.bak").exists());
        assert!(!install.join("spotlite-cli.exe.bak").exists());
    }

    #[test]
    fn apply_update_rejects_toctou_sha_changes_before_touching_targets() {
        let dry = TempDir::new("toctou");
        let (data, staged_exe, staged_cli) = prepare_staging(&dry, b"exe-nuevo", b"cli-nuevo", &[]);
        fs::write(&staged_cli, b"cli-alterado").unwrap();
        let install = prepare_install(&dry);
        let mut hooks = TestHooks::ok();
        let error = apply_update_core(
            &data,
            &install,
            42,
            &staged_exe,
            &staged_cli,
            &mut hooks,
            fast_options(2),
        )
        .unwrap_err();
        assert!(error.contains("SHA-256"));
        assert_eq!(
            fs::read(install.join("spotlite.exe")).unwrap(),
            b"exe-viejo"
        );
        assert_eq!(
            fs::read(install.join("spotlite-cli.exe")).unwrap(),
            b"cli-viejo"
        );
        assert!(data.join(UPDATE_ERROR_FILE).is_file());
        assert!(!data.join(WHATS_NEW_FILE).exists());
        assert!(hooks.relaunched.is_empty());
    }

    #[test]
    fn apply_update_rehashes_after_wait_exit_and_rejects_changed_staged_exe() {
        let dry = TempDir::new("rehash-after-wait");
        let (data, staged_exe, staged_cli) = prepare_staging(&dry, b"exe-nuevo", b"cli-nuevo", &[]);
        let install = prepare_install(&dry);
        let mut hooks = TestHooks::ok();
        hooks.mutate_on_wait = Some(staged_exe.clone());
        let error = apply_update_core(
            &data,
            &install,
            42,
            &staged_exe,
            &staged_cli,
            &mut hooks,
            fast_options(2),
        )
        .unwrap_err();
        assert!(error.contains("durante la espera"));
        assert_eq!(
            fs::read(install.join("spotlite.exe")).unwrap(),
            b"exe-viejo"
        );
        assert_eq!(
            fs::read(install.join("spotlite-cli.exe")).unwrap(),
            b"cli-viejo"
        );
        assert!(data.join(UPDATE_ERROR_FILE).is_file());
        assert!(!data.join(WHATS_NEW_FILE).exists());
        assert!(hooks.relaunched.is_empty());
    }

    #[test]
    fn apply_update_rejects_staged_paths_outside_updates_dir() {
        let dry = TempDir::new("outside");
        let (data, staged_exe, staged_cli) = prepare_staging(&dry, b"exe-nuevo", b"cli-nuevo", &[]);
        let outside_dir = dry.path.join("outside");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_exe = outside_dir.join("spotlite.exe");
        let outside_cli = outside_dir.join("spotlite-cli.exe");
        fs::write(&outside_exe, b"exe-nuevo").unwrap();
        fs::write(&outside_cli, b"cli-nuevo").unwrap();
        let install = prepare_install(&dry);
        let mut hooks = TestHooks::ok();
        let error = apply_update_core(
            &data,
            &install,
            42,
            &outside_exe,
            &outside_cli,
            &mut hooks,
            fast_options(2),
        )
        .unwrap_err();
        assert!(error.contains("fuera de updates"));
        assert_eq!(
            fs::read(install.join("spotlite.exe")).unwrap(),
            b"exe-viejo"
        );
        assert!(hooks.relaunched.is_empty());
        let _ = staged_exe;
        let _ = staged_cli;
    }

    #[test]
    fn update_error_and_whats_new_files_roundtrip_and_clear() {
        let dry = TempDir::new("files");
        let error_path = dry.path.join(UPDATE_ERROR_FILE);
        write_atomic(&error_path, b"fallo de prueba").unwrap();
        assert_eq!(
            read_and_clear_update_error_at(&error_path).as_deref(),
            Some("fallo de prueba")
        );
        assert!(!error_path.exists());
        assert_eq!(read_and_clear_update_error_at(&error_path), None);

        let notes_path = dry.path.join(WHATS_NEW_FILE);
        let notes = WhatsNew {
            version: "0.2.0".into(),
            notes: "novedades".into(),
        };
        write_atomic(&notes_path, notes.to_text().as_bytes()).unwrap();
        assert_eq!(read_pending_whats_new_at(&notes_path), Some(notes));
        clear_pending_whats_new_at(&notes_path);
        assert!(!notes_path.exists());
        fs::write(&notes_path, b"corrupto").unwrap();
        assert_eq!(read_pending_whats_new_at(&notes_path), None);
    }

    #[test]
    fn cleanup_stale_updates_removes_old_version_dirs() {
        let dry = TempDir::new("cleanup");
        let updates = dry.path.join("updates");
        fs::create_dir_all(updates.join("0.1.0")).unwrap();
        fs::create_dir_all(updates.join("0.2.0")).unwrap();
        fs::write(updates.join("suelto.txt"), b"x").unwrap();
        assert_eq!(cleanup_stale_updates_in(&updates), 2);
        assert!(!updates.join("0.1.0").exists());
        assert!(!updates.join("0.2.0").exists());
        assert!(updates.join("suelto.txt").is_file());
        assert_eq!(cleanup_stale_updates_in(&dry.path.join("no-existe")), 0);
    }

    #[test]
    fn download_update_streams_verifies_and_cleans_up_on_hash_mismatch() {
        let dry = TempDir::new("download");
        let data = dry.path.join("data");
        fs::create_dir_all(data.join("updates").join("viejo")).unwrap();
        let exe_bytes = b"exe-nuevo-stream";
        let cli_bytes = b"cli-nuevo-stream";
        let manifest = manifest_for(exe_bytes, cli_bytes);
        let mut fetcher = FakeFetcher {
            responses: HashMap::from([
                (manifest.exe.url.clone(), exe_bytes.to_vec()),
                (manifest.cli.url.clone(), cli_bytes.to_vec()),
            ]),
            fail_url: None,
        };
        let args = vec![
            "--snapshot".to_string(),
            "C:/idx/a.bin".to_string(),
            "--raro".to_string(),
            "x".to_string(),
        ];
        let payload = download_update_with(&data, &manifest, &args, &mut fetcher).unwrap();
        assert!(payload.staged_exe.is_file());
        assert!(payload.staged_cli.is_file());
        assert_eq!(fs::read(&payload.staged_exe).unwrap(), exe_bytes);
        assert_eq!(fs::read(&payload.staged_cli).unwrap(), cli_bytes);
        let pending_text = fs::read_to_string(
            payload
                .staged_exe
                .parent()
                .unwrap()
                .join(PENDING_UPDATE_FILE),
        )
        .unwrap();
        let pending = pending_from_json(&pending_text).unwrap();
        assert_eq!(pending.forward_args, vec!["--snapshot", "C:/idx/a.bin"]);
        assert!(!data.join("updates").join("viejo").exists());

        let mut bad_fetcher = FakeFetcher {
            responses: HashMap::from([
                (manifest.exe.url.clone(), exe_bytes.to_vec()),
                (manifest.cli.url.clone(), b"contenido-alterado".to_vec()),
            ]),
            fail_url: None,
        };
        let error = download_update_with(&data, &manifest, &[], &mut bad_fetcher).unwrap_err();
        assert!(error.contains("SHA-256"));
        assert!(!data.join("updates").join("0.2.0").exists());
    }

    #[test]
    fn download_update_cleans_staging_when_second_asset_fails() {
        let dry = TempDir::new("download-fail");
        let data = dry.path.join("data");
        let exe_bytes = b"exe";
        let cli_bytes = b"cli";
        let manifest = manifest_for(exe_bytes, cli_bytes);
        let mut fetcher = FakeFetcher {
            responses: HashMap::from([
                (manifest.exe.url.clone(), exe_bytes.to_vec()),
                (manifest.cli.url.clone(), cli_bytes.to_vec()),
            ]),
            fail_url: Some(manifest.cli.url.clone()),
        };
        let error = download_update_with(&data, &manifest, &[], &mut fetcher).unwrap_err();
        assert!(error.contains("fallo simulado"));
        assert!(!data.join("updates").join("0.2.0").exists());
    }

    #[test]
    fn selftest_manifest_is_valid_for_the_updater_parser() {
        let manifest = selftest_manifest();
        assert!(spotlite_update::is_newer(&manifest.version, CURRENT_VERSION).unwrap());
        assert!(spotlite_update::sha256_hex(b"x").len() == 64);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requiere red"]
    fn http_get_github_smoke() {
        let mut bytes = Vec::new();
        crate::platform::http_get_stream(
            "https://github.com/leip1493/spotlite",
            1024 * 1024,
            Duration::from_secs(30),
            |chunk| {
                bytes.extend_from_slice(chunk);
                Ok(())
            },
        )
        .expect("GET a GitHub");
        assert!(!bytes.is_empty(), "respuesta vacía");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requiere red"]
    fn http_get_follows_github_redirect_smoke() {
        let mut bytes = Vec::new();
        crate::platform::http_get_stream(
            "https://github.com/rust-lang/rust/releases/latest",
            4 * 1024 * 1024,
            Duration::from_secs(60),
            |chunk| {
                bytes.extend_from_slice(chunk);
                Ok(())
            },
        )
        .expect("GET con redirección de GitHub");
        assert!(!bytes.is_empty());
    }
}
