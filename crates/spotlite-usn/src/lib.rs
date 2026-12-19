//! Capa de acceso al volumen NTFS vía USN/MFT para Spotlite (VS7).
//!
//! Este crate encapsula:
//! - el parseo **puro** (sin Win32) de los buffers de registros USN devueltos
//!   por `FSCTL_ENUM_USN_DATA` y `FSCTL_READ_USN_JOURNAL`;
//! - la resolución de rutas a partir de `file_id`/`parent_id` (`resolve_paths`);
//! - las llamadas Win32 (`CreateFileW` + `DeviceIoControl`) que requieren
//!   **administrador** para abrir el volumen (`\\.\C:`).
//!
//! La UI no debe correr elevada: el orquestador expone esta capa por un helper
//! privilegiado (named pipe). Sin elevación, [`enumerate_mft`] y
//! [`read_journal`] devuelven [`UsnError::AccessDenied`] de forma limpia.

use std::fmt;

use spotlite_core::entry::Entry;
use std::collections::{HashMap, HashSet};

/// Bit de `USN_REASON_FILE_CREATE`.
pub const USN_REASON_FILE_CREATE: u32 = 0x0000_0100;
/// Bit de `USN_REASON_FILE_DELETE`.
pub const USN_REASON_FILE_DELETE: u32 = 0x0000_0200;
/// Bit de `USN_REASON_RENAME_OLD_NAME`.
pub const USN_REASON_RENAME_OLD_NAME: u32 = 0x0000_1000;
/// Bit de `USN_REASON_RENAME_NEW_NAME`.
pub const USN_REASON_RENAME_NEW_NAME: u32 = 0x0000_2000;

/// `FILE_ATTRIBUTE_DIRECTORY`.
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;

/// Diferencia entre 1601-01-01 (FILETIME) y 1970-01-01 (unix) en unidades de
/// 100 ns.
const WINDOWS_TO_UNIX_100NS: i64 = 116_444_736_000_000_000;

/// Convierte un `FILETIME` (100 ns desde 1601, UTC) a segundos unix.
/// Valores anteriores a 1970 devuelven 0.
fn filetime_to_unix_seconds(ticks: u64) -> u64 {
    let ticks = ticks as i64;
    if ticks <= WINDOWS_TO_UNIX_100NS {
        0
    } else {
        ((ticks - WINDOWS_TO_UNIX_100NS) / 10_000_000) as u64
    }
}

/// Error de la capa USN/MFT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsnError {
    /// El acceso al volumen fue denegado. Abrir `\\.\C:` requiere administrador.
    AccessDenied,
    /// El journal USN del volumen no está activo.
    JournalNotActive,
    /// El `journal_id` pedido es cero o no corresponde al journal actual.
    InvalidJournal,
    /// Error de Win32/IO con la operación que falló.
    Io {
        op: &'static str,
        code: u32,
        message: String,
    },
    /// Buffer o registro con formato inválido.
    Corrupt(&'static str),
    /// El volumen no es NTFS o no se pudo normalizar la letra de unidad.
    UnsupportedVolume,
}

impl fmt::Display for UsnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UsnError::AccessDenied => write!(
                f,
                "acceso denegado al volumen: se requiere ejecutar como administrador para enumerar el MFT o leer el journal USN"
            ),
            UsnError::JournalNotActive => write!(
                f,
                "el journal USN no está activo en el volumen (activarlo con `fsutil usn createjournal`)"
            ),
            UsnError::InvalidJournal => write!(
                f,
                "journal USN inválido: el journal_id no corresponde al journal actual del volumen"
            ),
            UsnError::Io { op, code, message } => {
                write!(f, "error de E/S en {op} (código {code}): {message}")
            }
            UsnError::Corrupt(detail) => write!(f, "datos USN corruptos o truncados: {detail}"),
            UsnError::UnsupportedVolume => write!(
                f,
                "volumen no soportado: se requiere un volumen NTFS con letra de unidad (por ejemplo C:)"
            ),
        }
    }
}

impl std::error::Error for UsnError {}

/// Cambio individual reportado por el journal USN.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsnChange {
    pub file_id: u64,
    pub parent_id: u64,
    pub name: String,
    pub is_dir: bool,
    pub reason: u32,
    pub usn: i64,
}

impl UsnChange {
    /// `USN_REASON_FILE_CREATE` (0x100).
    pub fn is_create(&self) -> bool {
        self.reason & USN_REASON_FILE_CREATE != 0
    }

    /// `USN_REASON_FILE_DELETE` (0x200).
    pub fn is_delete(&self) -> bool {
        self.reason & USN_REASON_FILE_DELETE != 0
    }

    /// `USN_REASON_RENAME_OLD_NAME` (0x1000).
    pub fn is_rename_old(&self) -> bool {
        self.reason & USN_REASON_RENAME_OLD_NAME != 0
    }

    /// `USN_REASON_RENAME_NEW_NAME` (0x2000).
    pub fn is_rename_new(&self) -> bool {
        self.reason & USN_REASON_RENAME_NEW_NAME != 0
    }
}

/// Lote de cambios devuelto por [`read_journal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsnBatch {
    pub changes: Vec<UsnChange>,
    pub next_usn: i64,
}

/// Registro del MFT obtenido con `FSCTL_ENUM_USN_DATA`.
///
/// `mtime` está en segundos unix (convertido del `Timestamp` FILETIME del
/// registro USN). `size` es siempre 0: el journal USN no transporta tamaños.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MftRecord {
    pub file_id: u64,
    pub parent_id: u64,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: u64,
}

/// Resultado de una enumeración completa del MFT de un volumen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MftEnumeration {
    pub records: Vec<MftRecord>,
    pub journal_id: u64,
    pub next_usn: i64,
}

/// Layout de un registro USN según su `MajorVersion`.
struct RecordLayout {
    header_len: usize,
    file_id_off: usize,
    parent_off: usize,
    usn_off: usize,
    timestamp_off: usize,
    reason_off: usize,
    attributes_off: usize,
    name_len_off: usize,
    name_offset_off: usize,
}

const LAYOUT_V2: RecordLayout = RecordLayout {
    header_len: 60,
    file_id_off: 8,
    parent_off: 16,
    usn_off: 24,
    timestamp_off: 32,
    reason_off: 40,
    attributes_off: 52,
    name_len_off: 56,
    name_offset_off: 58,
};

const LAYOUT_V3: RecordLayout = RecordLayout {
    header_len: 76,
    file_id_off: 8,
    parent_off: 24,
    usn_off: 40,
    timestamp_off: 48,
    reason_off: 56,
    attributes_off: 68,
    name_len_off: 72,
    name_offset_off: 74,
};

/// Registro USN ya decodificado (campos comunes a V2 y V3).
#[derive(Debug, Clone)]
struct RawUsnRecord {
    file_id: u64,
    parent_id: u64,
    usn: i64,
    timestamp: u64,
    reason: u32,
    attributes: u32,
    name: String,
}

/// Decodifica registros `USN_RECORD` V2/V3 encadenados desde el inicio de
/// `buffer`. Un buffer truncado o con un registro inconsistente devuelve
/// [`UsnError::Corrupt`] (no se ignora silenciosamente).
fn parse_raw_usn_records(buffer: &[u8]) -> Result<Vec<RawUsnRecord>, UsnError> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < buffer.len() {
        let remaining = buffer.len() - offset;
        if remaining < 4 {
            return Err(UsnError::Corrupt(
                "resto de buffer USN menor a 4 bytes: falta RecordLength",
            ));
        }
        let record_len = u32::from_le_bytes(
            buffer[offset..offset + 4]
                .try_into()
                .expect("4 bytes verificados"),
        ) as usize;
        if record_len == 0 {
            return Err(UsnError::Corrupt("USN_RECORD con RecordLength cero"));
        }
        if record_len > remaining {
            return Err(UsnError::Corrupt(
                "USN_RECORD truncado: RecordLength excede el buffer disponible",
            ));
        }
        let rec = &buffer[offset..offset + record_len];
        if record_len < 8 {
            return Err(UsnError::Corrupt(
                "USN_RECORD demasiado corto para MajorVersion/MinorVersion",
            ));
        }
        let major = u16::from_le_bytes(rec[4..6].try_into().expect("rango verificado"));
        let layout = match major {
            2 => &LAYOUT_V2,
            3 => &LAYOUT_V3,
            _ => {
                return Err(UsnError::Corrupt(
                    "versión de USN_RECORD no soportada (se espera V2 o V3)",
                ));
            }
        };
        if record_len < layout.header_len {
            return Err(UsnError::Corrupt("USN_RECORD más corto que su cabecera"));
        }
        let u64_at = |off: usize| -> u64 {
            u64::from_le_bytes(rec[off..off + 8].try_into().expect("rango verificado"))
        };
        let i64_at = |off: usize| -> i64 {
            i64::from_le_bytes(rec[off..off + 8].try_into().expect("rango verificado"))
        };
        let u32_at = |off: usize| -> u32 {
            u32::from_le_bytes(rec[off..off + 4].try_into().expect("rango verificado"))
        };
        let u16_at = |off: usize| -> u16 {
            u16::from_le_bytes(rec[off..off + 2].try_into().expect("rango verificado"))
        };

        let file_id = u64_at(layout.file_id_off);
        let parent_id = u64_at(layout.parent_off);
        let usn = i64_at(layout.usn_off);
        let timestamp = u64_at(layout.timestamp_off);
        let reason = u32_at(layout.reason_off);
        let attributes = u32_at(layout.attributes_off);
        let name_len = u16_at(layout.name_len_off) as usize;
        let name_offset = u16_at(layout.name_offset_off) as usize;

        if !name_len.is_multiple_of(2) {
            return Err(UsnError::Corrupt("FileNameLength impar en USN_RECORD"));
        }
        if name_len > 0 && name_offset < layout.header_len {
            return Err(UsnError::Corrupt(
                "FileNameOffset apunta dentro de la cabecera del registro",
            ));
        }
        let name_end = name_offset
            .checked_add(name_len)
            .ok_or(UsnError::Corrupt("rango de nombre USN desbordado"))?;
        if name_end > record_len {
            return Err(UsnError::Corrupt(
                "nombre USN fuera de los límites del registro",
            ));
        }
        let units: Vec<u16> = rec[name_offset..name_end]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        out.push(RawUsnRecord {
            file_id,
            parent_id,
            usn,
            timestamp,
            reason,
            attributes,
            name: String::from_utf16_lossy(&units),
        });
        offset += record_len;
    }
    Ok(out)
}

/// Parsea una secuencia de `USN_RECORD` (V2/V3) encadenados por `RecordLength`
/// (u32 LE) desde el inicio de `buffer`.
///
/// Política de truncados: cualquier registro incompleto o inconsistente
/// (buffer final < 4 bytes, `RecordLength` 0 o mayor que el buffer, cabecera
/// incompleta, versión distinta de 2/3, `FileNameLength` impar, nombre fuera
/// del registro) devuelve [`UsnError::Corrupt`]. Los nombres se decodifican
/// UTF-16LE con `from_utf16_lossy`. En V3 el `file_id`/`parent_id` expuesto es
/// la mitad baja (64 bits) del `FILE_ID_128`.
pub fn parse_usn_records(buffer: &[u8]) -> Result<Vec<UsnChange>, UsnError> {
    Ok(parse_raw_usn_records(buffer)?
        .into_iter()
        .map(|r| UsnChange {
            file_id: r.file_id,
            parent_id: r.parent_id,
            name: r.name,
            is_dir: r.attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
            reason: r.reason,
            usn: r.usn,
        })
        .collect())
}

/// Parsea el buffer de salida de `FSCTL_ENUM_USN_DATA`.
///
/// Formato: los primeros 8 bytes (u64 LE) son el `next_start_id` (el
/// `StartFileReferenceNumber` de la siguiente llamada); a continuación vienen
/// `USN_RECORD` V2/V3 encadenados por `RecordLength`.
///
/// Devuelve `(records, next_start_id, next_usn)` donde `next_usn` es el mayor
/// `Usn` observado entre los registros (0 si no hay registros). Un buffer
/// vacío devuelve `Ok((vec![], 0, 0))`; un buffer de 1..7 bytes devuelve
/// [`UsnError::Corrupt`]. `mtime` se convierte de FILETIME a segundos unix y
/// `size` queda en 0.
pub fn parse_mft_enum_buffer(buffer: &[u8]) -> Result<(Vec<MftRecord>, u64, i64), UsnError> {
    if buffer.is_empty() {
        return Ok((Vec::new(), 0, 0));
    }
    if buffer.len() < 8 {
        return Err(UsnError::Corrupt(
            "buffer FSCTL_ENUM_USN_DATA truncado: falta next_start_id de 8 bytes",
        ));
    }
    let next_start_id = u64::from_le_bytes(buffer[0..8].try_into().expect("8 bytes verificados"));
    let raw = parse_raw_usn_records(&buffer[8..])?;
    let next_usn = raw.iter().map(|r| r.usn).max().unwrap_or(0);
    let records = raw
        .into_iter()
        .map(|r| MftRecord {
            file_id: r.file_id,
            parent_id: r.parent_id,
            name: r.name,
            is_dir: r.attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
            size: 0,
            mtime: filetime_to_unix_seconds(r.timestamp),
        })
        .collect();
    Ok((records, next_start_id, next_usn))
}

/// Parsea el buffer de salida de `FSCTL_READ_USN_JOURNAL`.
///
/// Los primeros 8 bytes (i64 LE) son el `next_usn` a usar en la próxima
/// lectura; el resto son `USN_RECORD` V2/V3. Un buffer vacío se trata como
/// "sin cambios" conservando `since_usn` como `next_usn`; un buffer de 1..7
/// bytes o con registros corruptos devuelve [`UsnError::Corrupt`].
fn parse_read_journal_buffer(buffer: &[u8], since_usn: i64) -> Result<UsnBatch, UsnError> {
    if buffer.is_empty() {
        return Ok(UsnBatch {
            changes: Vec::new(),
            next_usn: since_usn,
        });
    }
    if buffer.len() < 8 {
        return Err(UsnError::Corrupt(
            "buffer FSCTL_READ_USN_JOURNAL truncado: falta next_usn de 8 bytes",
        ));
    }
    let next_usn = i64::from_le_bytes(buffer[0..8].try_into().expect("8 bytes verificados"));
    let changes = parse_usn_records(&buffer[8..])?;
    Ok(UsnBatch { changes, next_usn })
}

/// Normaliza el prefijo raíz del volumen: quita separadores finales salvo que
/// el prefijo sea sólo separadores (p. ej. `"C:\\"` → `"C:"`).
fn normalize_root_prefix(root_prefix: &str) -> String {
    let trimmed = root_prefix.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        root_prefix.to_string()
    } else {
        trimmed.to_string()
    }
}

fn join_path(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else if parent.ends_with('\\') || parent.ends_with('/') {
        format!("{parent}{name}")
    } else {
        format!("{parent}\\{name}")
    }
}

/// Resuelve la ruta completa de `id` subiendo por `parent_id` de forma
/// iterativa, con memoización por `file_id` y detección de ciclos.
///
/// `None` significa inalcanzable (huérfano o ciclo) y queda memoizado.
fn resolve_path_for(
    id: u64,
    by_id: &HashMap<u64, &MftRecord>,
    memo: &mut HashMap<u64, Option<String>>,
    prefix: &str,
) -> Option<String> {
    if let Some(cached) = memo.get(&id) {
        return cached.clone();
    }
    let mut chain: Vec<u64> = Vec::new();
    let mut on_chain: HashSet<u64> = HashSet::new();
    let mut cur = id;
    let mut acc: Option<String> = loop {
        if let Some(cached) = memo.get(&cur) {
            break cached.clone();
        }
        let Some(rec) = by_id.get(&cur).copied() else {
            break None;
        };
        if rec.parent_id == rec.file_id || rec.parent_id == 0 {
            let root_path = prefix.to_string();
            memo.insert(cur, Some(root_path.clone()));
            break Some(root_path);
        }
        if !on_chain.insert(cur) {
            for &member in &chain {
                memo.insert(member, None);
            }
            return None;
        }
        chain.push(cur);
        cur = rec.parent_id;
    };
    for cid in chain.iter().rev() {
        acc = match acc {
            Some(parent_path) => {
                let rec = by_id.get(cid).copied()?;
                let full = join_path(&parent_path, &rec.name);
                memo.insert(*cid, Some(full.clone()));
                Some(full)
            }
            None => {
                memo.insert(*cid, None);
                None
            }
        };
    }
    acc
}

/// Resuelve rutas completas (`Entry`) para los registros del MFT usando
/// `parent_id`/`file_id`.
///
/// - Raíces del volumen: registros con `parent_id == file_id` (p. ej. el
///   registro 5 de NTFS) o `parent_id == 0`; su ruta es `root_prefix` y **no**
///   se emiten como entradas.
/// - Los registros cuyo padre no está en el mapa (huérfanos) y los que
///   dependen de un ciclo se ignoran; la resolución es iterativa con
///   detección de ciclos, nunca se cuelga.
/// - `Entry.file_id = file_id`, `size` se copia de `MftRecord.size` (0 cuando
///   proviene del journal USN), `mtime` ya viene en segundos unix y `is_dir`
///   de `FILE_ATTRIBUTE_DIRECTORY`.
/// - Salida ordenada por `(path, file_id)` ascendente (determinista).
/// - Ante `file_id` duplicados gana la primera aparición en `records`.
pub fn resolve_paths(records: &[MftRecord], root_prefix: &str) -> Vec<Entry> {
    let prefix = normalize_root_prefix(root_prefix);
    let mut by_id: HashMap<u64, &MftRecord> = HashMap::new();
    let mut unique: Vec<&MftRecord> = Vec::new();
    for rec in records {
        if by_id.contains_key(&rec.file_id) {
            continue;
        }
        by_id.insert(rec.file_id, rec);
        unique.push(rec);
    }
    let mut memo: HashMap<u64, Option<String>> = HashMap::new();
    let mut entries = Vec::new();
    for rec in unique {
        if rec.file_id == 0 || rec.parent_id == rec.file_id || rec.parent_id == 0 {
            continue;
        }
        if let Some(path) = resolve_path_for(rec.file_id, &by_id, &mut memo, &prefix) {
            entries.push(Entry::from_path(
                path,
                rec.is_dir,
                rec.size,
                rec.mtime,
                rec.file_id,
            ));
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.file_id.cmp(&b.file_id)));
    entries
}

/// Volumen normalizado: ruta de dispositivo Win32 y prefijo de paths visible.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VolumeSpec {
    device_path: String,
    root_prefix: String,
}

/// Acepta `"C:"`, `"C:\\"`, `"C"`, `"C:/"` (y `"\\\\.\\C:"`) y normaliza a
/// `\\.\C:` + prefijo `C:`. Cualquier otra forma devuelve
/// [`UsnError::UnsupportedVolume`].
fn normalize_volume(volume: &str) -> Result<VolumeSpec, UsnError> {
    let trimmed = volume.trim();
    let s = trimmed.strip_prefix(r"\\.\").unwrap_or(trimmed);
    let bytes = s.as_bytes();
    let Some(&first) = bytes.first() else {
        return Err(UsnError::UnsupportedVolume);
    };
    if !first.is_ascii_alphabetic() {
        return Err(UsnError::UnsupportedVolume);
    }
    let rest = &s[1..];
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    if rest.chars().any(|c| c != '\\' && c != '/') {
        return Err(UsnError::UnsupportedVolume);
    }
    let letter = (first as char).to_ascii_uppercase();
    Ok(VolumeSpec {
        device_path: format!(r"\\.\{letter}:"),
        root_prefix: format!("{letter}:"),
    })
}

/// Enumeración completa del MFT del volumen vía `FSCTL_ENUM_USN_DATA`.
///
/// Requiere administrador (abrir `\\.\C:` está restringido); sin elevación
/// devuelve [`UsnError::AccessDenied`]. El `next_usn` del resultado es el
/// `NextUsn` del journal en el momento de consultar
/// `FSCTL_QUERY_USN_JOURNAL`, apto para iniciar [`read_journal`] sin perder
/// cambios. Se itera hasta que el buffer devuelto no trae registros (o
/// `ERROR_HANDLE_EOF`).
pub fn enumerate_mft(volume: &str) -> Result<MftEnumeration, UsnError> {
    let spec = normalize_volume(volume)?;
    win::enumerate_mft(&spec)
}

/// Lee cambios incrementales del journal USN vía `FSCTL_READ_USN_JOURNAL`.
///
/// `since_usn` es el USN desde el cual leer (normalmente el `next_usn` de la
/// enumeración previa o de la lectura anterior). `journal_id` debe ser el del
/// journal actual; cero o distinto del vigente devuelve
/// [`UsnError::InvalidJournal`]. Requiere administrador: sin elevación devuelve
/// [`UsnError::AccessDenied`].
pub fn read_journal(volume: &str, journal_id: u64, since_usn: i64) -> Result<UsnBatch, UsnError> {
    let spec = normalize_volume(volume)?;
    win::read_journal(&spec, journal_id, since_usn)
}

/// Conveniencia: enumera el MFT del volumen, resuelve paths con el prefijo del
/// volumen (`"C:"` → `"C:\\..."`) y filtra cualquier registro raíz.
pub fn enumerate_volume_entries(volume: &str) -> Result<Vec<Entry>, UsnError> {
    let spec = normalize_volume(volume)?;
    let mft = win::enumerate_mft(&spec)?;
    let root_ids: HashSet<u64> = mft
        .records
        .iter()
        .filter(|r| r.file_id == 0 || r.parent_id == r.file_id || r.parent_id == 0)
        .map(|r| r.file_id)
        .collect();
    let mut entries = resolve_paths(&mft.records, &spec.root_prefix);
    entries
        .retain(|e| !root_ids.contains(&e.file_id) && e.file_id != 0 && e.path != spec.root_prefix);
    Ok(entries)
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_ENUM_USN_DATA: u32 = 0x0009_00b3;
    const FSCTL_READ_USN_JOURNAL: u32 = 0x0009_00bb;
    const FSCTL_QUERY_USN_JOURNAL: u32 = 0x0009_00f4;

    const ERROR_ACCESS_DENIED_CODE: u32 = 5;
    const ERROR_HANDLE_EOF_CODE: u32 = 38;
    const ERROR_INVALID_FUNCTION_CODE: u32 = 1;
    const ERROR_NOT_SUPPORTED_CODE: u32 = 50;
    const ERROR_INVALID_PARAMETER_CODE: u32 = 87;
    const ERROR_JOURNAL_DELETE_IN_PROGRESS_CODE: u32 = 1178;
    const ERROR_JOURNAL_NOT_ACTIVE_CODE: u32 = 1179;

    /// ~1 MiB alineado a 8 bytes (buffer `Vec<u64>`).
    const BUFFER_BYTES: usize = 1024 * 1024;
    const USN_QUERY_BUF_BYTES: usize = 64;
    const USN_JOURNAL_DATA_V0_MIN: usize = 56;

    const OP_CREATE_FILE: &str = "CreateFileW";
    const OP_QUERY: &str = "DeviceIoControl(FSCTL_QUERY_USN_JOURNAL)";
    const OP_ENUM: &str = "DeviceIoControl(FSCTL_ENUM_USN_DATA)";
    const OP_READ: &str = "DeviceIoControl(FSCTL_READ_USN_JOURNAL)";

    #[repr(C)]
    struct MftEnumDataV0 {
        start_file_reference_number: u64,
        low_usn: i64,
        high_usn: i64,
    }

    #[repr(C)]
    struct ReadUsnJournalDataV0 {
        start_usn: i64,
        reason_mask: u32,
        return_only_on_close: u32,
        timeout: u64,
        bytes_to_wait_for: u64,
        usn_journal_id: u64,
    }

    #[derive(Debug, Clone, Copy)]
    struct JournalInfo {
        journal_id: u64,
        next_usn: i64,
    }

    struct HandleGuard(HANDLE);

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn last_error_code() -> u32 {
        std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32
    }

    fn map_win_error(op: &'static str, code: u32) -> UsnError {
        match code {
            ERROR_ACCESS_DENIED_CODE => UsnError::AccessDenied,
            ERROR_JOURNAL_NOT_ACTIVE_CODE | ERROR_JOURNAL_DELETE_IN_PROGRESS_CODE => {
                UsnError::JournalNotActive
            }
            ERROR_INVALID_FUNCTION_CODE
            | ERROR_NOT_SUPPORTED_CODE
            | ERROR_INVALID_PARAMETER_CODE => UsnError::UnsupportedVolume,
            _ => UsnError::Io {
                op,
                code,
                message: std::io::Error::from_raw_os_error(code as i32).to_string(),
            },
        }
    }

    fn open_volume(spec: &VolumeSpec) -> Result<HandleGuard, UsnError> {
        let wide: Vec<u16> = spec
            .device_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle == 0 {
            return Err(map_win_error(OP_CREATE_FILE, last_error_code()));
        }
        Ok(HandleGuard(handle))
    }

    fn query_journal(handle: HANDLE) -> Result<JournalInfo, UsnError> {
        let mut out = [0u8; USN_QUERY_BUF_BYTES];
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_QUERY_USN_JOURNAL,
                std::ptr::null(),
                0,
                out.as_mut_ptr() as *mut c_void,
                out.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(map_win_error(OP_QUERY, last_error_code()));
        }
        if (returned as usize) < USN_JOURNAL_DATA_V0_MIN {
            return Err(UsnError::Corrupt(
                "respuesta USN_JOURNAL_DATA_V0 truncada de FSCTL_QUERY_USN_JOURNAL",
            ));
        }
        let journal_id = u64::from_le_bytes(out[0..8].try_into().expect("8 bytes"));
        let next_usn = i64::from_le_bytes(out[16..24].try_into().expect("8 bytes"));
        Ok(JournalInfo {
            journal_id,
            next_usn,
        })
    }

    pub fn enumerate_mft(spec: &VolumeSpec) -> Result<MftEnumeration, UsnError> {
        let handle = open_volume(spec)?;
        let journal = query_journal(handle.0)?;
        let mut buf = vec![0u64; BUFFER_BYTES / size_of::<u64>()];
        let mut records: Vec<MftRecord> = Vec::new();
        let mut start_id: u64 = 0;

        loop {
            let input = MftEnumDataV0 {
                start_file_reference_number: start_id,
                low_usn: 0,
                high_usn: i64::MAX,
            };
            let mut returned: u32 = 0;
            let ok = unsafe {
                DeviceIoControl(
                    handle.0,
                    FSCTL_ENUM_USN_DATA,
                    &input as *const MftEnumDataV0 as *const c_void,
                    size_of::<MftEnumDataV0>() as u32,
                    buf.as_mut_ptr() as *mut c_void,
                    BUFFER_BYTES as u32,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let code = last_error_code();
                if code == ERROR_HANDLE_EOF_CODE {
                    break;
                }
                return Err(map_win_error(OP_ENUM, code));
            }
            let n = returned as usize;
            if n == 0 {
                break;
            }
            if n > BUFFER_BYTES {
                return Err(UsnError::Corrupt(
                    "FSCTL_ENUM_USN_DATA devolvió más bytes que el buffer",
                ));
            }
            let bytes =
                unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, BUFFER_BYTES) };
            let (batch, next_start_id, _max_usn) = parse_mft_enum_buffer(&bytes[..n])?;
            if batch.is_empty() {
                break;
            }
            records.extend(batch);
            if next_start_id == start_id {
                // Salvaguarda contra un volumen que no avance el cursor.
                break;
            }
            start_id = next_start_id;
        }

        Ok(MftEnumeration {
            records,
            journal_id: journal.journal_id,
            next_usn: journal.next_usn,
        })
    }

    pub fn read_journal(
        spec: &VolumeSpec,
        journal_id: u64,
        since_usn: i64,
    ) -> Result<UsnBatch, UsnError> {
        let handle = open_volume(spec)?;
        if journal_id == 0 {
            return Err(UsnError::InvalidJournal);
        }
        let journal = query_journal(handle.0)?;
        if journal.journal_id != journal_id {
            return Err(UsnError::InvalidJournal);
        }
        let input = ReadUsnJournalDataV0 {
            start_usn: since_usn,
            reason_mask: 0xFFFF_FFFF,
            return_only_on_close: 0,
            timeout: 0,
            bytes_to_wait_for: 0,
            usn_journal_id: journal_id,
        };
        let mut buf = vec![0u64; BUFFER_BYTES / size_of::<u64>()];
        let mut returned: u32 = 0;
        let ok = unsafe {
            DeviceIoControl(
                handle.0,
                FSCTL_READ_USN_JOURNAL,
                &input as *const ReadUsnJournalDataV0 as *const c_void,
                size_of::<ReadUsnJournalDataV0>() as u32,
                buf.as_mut_ptr() as *mut c_void,
                BUFFER_BYTES as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let code = last_error_code();
            if code == ERROR_HANDLE_EOF_CODE {
                return Ok(UsnBatch {
                    changes: Vec::new(),
                    next_usn: since_usn,
                });
            }
            return Err(map_win_error(OP_READ, code));
        }
        let n = returned as usize;
        if n > BUFFER_BYTES {
            return Err(UsnError::Corrupt(
                "FSCTL_READ_USN_JOURNAL devolvió más bytes que el buffer",
            ));
        }
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, BUFFER_BYTES) };
        parse_read_journal_buffer(&bytes[..n], since_usn)
    }
}

#[cfg(not(windows))]
mod win {
    use super::*;

    pub fn enumerate_mft(_spec: &VolumeSpec) -> Result<MftEnumeration, UsnError> {
        Err(UsnError::UnsupportedVolume)
    }

    pub fn read_journal(
        _spec: &VolumeSpec,
        _journal_id: u64,
        _since_usn: i64,
    ) -> Result<UsnBatch, UsnError> {
        Err(UsnError::UnsupportedVolume)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v2_record(file_id: u64, parent_id: u64, usn: i64, name: &str) -> Vec<u8> {
        let name_bytes: Vec<u8> = name.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let len = (60 + name_bytes.len() + 7) & !7;
        let mut b = vec![0u8; len];
        b[0..4].copy_from_slice(&(len as u32).to_le_bytes());
        b[4..6].copy_from_slice(&2u16.to_le_bytes());
        b[8..16].copy_from_slice(&file_id.to_le_bytes());
        b[16..24].copy_from_slice(&parent_id.to_le_bytes());
        b[24..32].copy_from_slice(&usn.to_le_bytes());
        b[40..44].copy_from_slice(&0x100u32.to_le_bytes());
        b[52..56].copy_from_slice(&0x20u32.to_le_bytes());
        b[56..58].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        b[58..60].copy_from_slice(&60u16.to_le_bytes());
        b[60..60 + name_bytes.len()].copy_from_slice(&name_bytes);
        b
    }

    #[test]
    fn parse_read_journal_buffer_reads_next_usn_and_records() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&500i64.to_le_bytes());
        buf.extend_from_slice(&v2_record(7, 5, 499, "x.txt"));
        let batch = parse_read_journal_buffer(&buf, 400).expect("buffer válido");
        assert_eq!(batch.next_usn, 500);
        assert_eq!(batch.changes.len(), 1);
        assert_eq!(batch.changes[0].file_id, 7);
        assert_eq!(batch.changes[0].name, "x.txt");
        assert!(batch.changes[0].is_create());
    }

    #[test]
    fn parse_read_journal_buffer_handles_prefix_only_and_empty() {
        let mut prefix = Vec::new();
        prefix.extend_from_slice(&123i64.to_le_bytes());
        let batch = parse_read_journal_buffer(&prefix, 100).expect("sólo prefijo");
        assert_eq!(batch.next_usn, 123);
        assert!(batch.changes.is_empty());

        let empty = parse_read_journal_buffer(&[], 100).expect("buffer vacío");
        assert_eq!(empty.next_usn, 100);
        assert!(empty.changes.is_empty());
    }

    #[test]
    fn parse_read_journal_buffer_rejects_short_prefix_and_corrupt_records() {
        assert!(matches!(
            parse_read_journal_buffer(&[1, 2, 3], 0),
            Err(UsnError::Corrupt(_))
        ));
        let mut buf = Vec::new();
        buf.extend_from_slice(&500i64.to_le_bytes());
        buf.extend_from_slice(&[0xFFu8; 16]);
        assert!(matches!(
            parse_read_journal_buffer(&buf, 0),
            Err(UsnError::Corrupt(_))
        ));
    }
}
