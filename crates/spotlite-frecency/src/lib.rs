//! Ranking aprendido estilo Lume para Spotlite: frecuencia, recencia y
//! afinidad query→resultado, con reloj inyectado y persistencia binaria.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Tope del componente de frecuencia/recencia.
pub const MAX_BOOST: u64 = 1 << 38;

/// Tope del componente de afinidad query→resultado.
pub const MAX_AFFINITY: u64 = 1 << 44;

/// Firma del formato binario de persistencia.
pub const MAGIC: &[u8; 8] = b"SPOTFRQ1";

/// Versión actual del formato binario.
pub const FORMAT_VERSION: u32 = 1;

const CHECKSUM_LEN: usize = 8;
const MIN_ENCODED_LEN: usize = MAGIC.len() + 4 + 4 + CHECKSUM_LEN;
const MIN_KEY_ENTRY_LEN: usize = 4 + 8 + 8 + 4;
const MIN_AFFINITY_ENTRY_LEN: usize = 4 + 8 + 8;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Errores de decodificación y de persistencia de [`Frecency`].
#[derive(Debug)]
pub enum FrecencyError {
    /// Fallo de E/S al leer o escribir el archivo.
    Io(io::Error),
    /// La firma inicial no es [`MAGIC`].
    InvalidMagic,
    /// El formato tiene una versión no soportada.
    UnsupportedVersion(u32),
    /// El checksum FNV-1a 64 no coincide con el contenido.
    ChecksumMismatch,
    /// Los bytes terminan antes de completar la estructura declarada.
    Truncated,
    /// Un contador o longitud declarada excede lo que resta del buffer.
    InvalidLength,
    /// Una key o query no es UTF-8 válido.
    InvalidUtf8,
    /// Hay una key o query repetida dentro de la misma entrada.
    DuplicateEntry,
    /// Sobran bytes al final del payload.
    TrailingBytes,
    /// La ruta no tiene nombre de archivo o no pudo prepararse.
    InvalidPath,
}

impl fmt::Display for FrecencyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "error de E/S en frecency: {error}"),
            Self::InvalidMagic => write!(f, "firma de frecency inválida"),
            Self::UnsupportedVersion(version) => {
                write!(f, "versión de frecency no soportada: {version}")
            }
            Self::ChecksumMismatch => write!(f, "checksum de frecency inválido"),
            Self::Truncated => write!(f, "datos de frecency truncados"),
            Self::InvalidLength => write!(f, "longitud o contador de frecency inválido"),
            Self::InvalidUtf8 => write!(f, "texto UTF-8 inválido en frecency"),
            Self::DuplicateEntry => write!(f, "entrada duplicada en frecency"),
            Self::TrailingBytes => write!(f, "bytes sobrantes al final de frecency"),
            Self::InvalidPath => write!(f, "ruta inválida para persistir frecency"),
        }
    }
}

impl std::error::Error for FrecencyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for FrecencyError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

const DAY: u64 = 86_400;
const HALF_LIFE: u64 = 7 * DAY;
const ONE_Q32: u64 = 1 << 32;

/// `2^(-d/7)` en Q32 para `d = 0..=7` días. El último valor es exactamente 1/2.
const DECAY_BY_DAY_Q32: [u64; 8] = [
    4_294_967_296,
    3_890_053_517,
    3_523_313_526,
    3_191_148_437,
    2_890_298_656,
    2_617_811_889,
    2_371_014_177,
    2_147_483_648,
];

/// Aporte de una elección individual antes de aplicar decaimiento y tope.
const AFFINITY_UNIT: u64 = 1 << 42;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AffinityStat {
    choices: u64,
    last_choice: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct KeyStats {
    launches: u64,
    last_launch: u64,
    affinities: BTreeMap<String, AffinityStat>,
}

/// Estado de ranking aprendido. El reloj no vive acá: `now` se inyecta en cada
/// operación que dependa del tiempo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frecency {
    keys: BTreeMap<String, KeyStats>,
}

impl Frecency {
    /// Score de frecuencia/recencia de `key` en el instante `now`.
    pub fn boost(&self, key: &str, now: u64) -> u64 {
        let Some(stat) = self.keys.get(key) else {
            return 0;
        };
        if stat.launches == 0 {
            return 0;
        }
        apply_decay(stat.launches, now.saturating_sub(stat.last_launch)).min(MAX_BOOST)
    }

    /// Registra un lanzamiento de `key` en `now`.
    pub fn record_launch(&mut self, key: &str, now: u64) {
        let stat = self.keys.entry(key.to_owned()).or_default();
        stat.launches = stat.launches.saturating_add(1);
        stat.last_launch = stat.last_launch.max(now);
    }

    /// Aprende que para `query` se eligió `key` en `now`.
    pub fn record_choice(&mut self, query: &str, key: &str, now: u64) {
        let query = normalize_query(query);
        if query.is_empty() {
            return;
        }
        let stat = self
            .keys
            .entry(key.to_owned())
            .or_default()
            .affinities
            .entry(query)
            .or_default();
        stat.choices = stat.choices.saturating_add(1);
        stat.last_choice = stat.last_choice.max(now);
    }

    /// Bonus de afinidad de `key` para `query` en `now`, o 0 si no hay elección previa.
    pub fn affinity_bonus(&self, query: &str, key: &str, now: u64) -> u64 {
        let query = normalize_query(query);
        if query.is_empty() {
            return 0;
        }
        let Some(stat) = self
            .keys
            .get(key)
            .and_then(|key_stat| key_stat.affinities.get(&query))
        else {
            return 0;
        };
        if stat.choices == 0 {
            return 0;
        }
        let raw = (stat.choices as u128) * (AFFINITY_UNIT as u128);
        let raw = raw.min(MAX_AFFINITY as u128) as u64;
        apply_decay(raw, now.saturating_sub(stat.last_choice)).min(MAX_AFFINITY)
    }

    /// Score compuesto: `base_score + boost(key) + affinity_bonus(query, key)`.
    pub fn composite(&self, query: &str, base_score: u64, key: &str, now: u64) -> u64 {
        base_score
            .saturating_add(self.boost(key, now))
            .saturating_add(self.affinity_bonus(query, key, now))
    }

    /// Cantidad de claves conocidas.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Elimina todo lo aprendido para `key` (lanzamientos y afinidades).
    pub fn forget(&mut self, key: &str) {
        self.keys.remove(key);
    }

    /// Indica si no hay ninguna clave conocida.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Claves con actividad ordenadas por último uso descendente (para la
    /// lista de recientes cuando la query está vacía).
    pub fn recent_keys(&self, limit: usize) -> Vec<(String, u64)> {
        if limit == 0 {
            return Vec::new();
        }
        let mut out: Vec<(String, u64)> = self
            .keys
            .iter()
            .map(|(key, stat)| (key.clone(), key_last_activity(stat)))
            .filter(|(_, last)| *last > 0)
            .collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out.truncate(limit);
        out
    }

    /// Poda determinista y acotada del estado. Por cada clave conserva las
    /// `max_affinities_per_key` afinidades con mayor `last_choice` (empate por
    /// query ascendente); luego conserva como máximo `max_keys` claves con
    /// mayor última actividad (empate por key ascendente) y elimina las claves
    /// que quedan sin lanzamientos ni afinidades. Devuelve la cantidad total de
    /// entradas eliminadas (claves y afinidades).
    pub fn prune(&mut self, _now: u64, max_keys: usize, max_affinities_per_key: usize) -> usize {
        let mut removed = 0usize;

        for stat in self.keys.values_mut() {
            if stat.affinities.len() <= max_affinities_per_key {
                continue;
            }
            let mut ranked: Vec<(String, u64)> = stat
                .affinities
                .iter()
                .map(|(query, affinity)| (query.clone(), affinity.last_choice))
                .collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let excess: Vec<String> = ranked
                .into_iter()
                .skip(max_affinities_per_key)
                .map(|(query, _)| query)
                .collect();
            for query in excess {
                if stat.affinities.remove(&query).is_some() {
                    removed += 1;
                }
            }
        }

        let dead: Vec<String> = self
            .keys
            .iter()
            .filter(|(_, stat)| stat.launches == 0 && stat.affinities.is_empty())
            .map(|(key, _)| key.clone())
            .collect();
        for key in dead {
            if self.keys.remove(&key).is_some() {
                removed += 1;
            }
        }

        if self.keys.len() > max_keys {
            let mut ranked: Vec<(String, u64)> = self
                .keys
                .iter()
                .map(|(key, stat)| (key.clone(), key_last_activity(stat)))
                .collect();
            ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            for (key, _) in ranked.into_iter().skip(max_keys) {
                if self.keys.remove(&key).is_some() {
                    removed += 1;
                }
            }
        }

        removed
    }

    /// Serializa el estado a bytes: firma, versión, entradas ordenadas y
    /// checksum FNV-1a 64 al final.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        let key_count = u32::try_from(self.keys.len()).expect("demasiadas claves para el formato");
        out.extend_from_slice(&key_count.to_le_bytes());

        for (key, stat) in &self.keys {
            push_str(&mut out, key);
            out.extend_from_slice(&stat.launches.to_le_bytes());
            out.extend_from_slice(&stat.last_launch.to_le_bytes());
            let affinity_count = u32::try_from(stat.affinities.len())
                .expect("demasiadas afinidades para el formato");
            out.extend_from_slice(&affinity_count.to_le_bytes());

            for (query, affinity) in &stat.affinities {
                push_str(&mut out, query);
                out.extend_from_slice(&affinity.choices.to_le_bytes());
                out.extend_from_slice(&affinity.last_choice.to_le_bytes());
            }
        }

        let checksum = fnv1a(&out);
        out.extend_from_slice(&checksum.to_le_bytes());
        out
    }

    /// Decodifica bytes producidos por [`Self::encode`], validando firma,
    /// versión, checksum, longitudes, UTF-8, duplicados y bytes sobrantes
    /// antes de alocar estructuras grandes.
    pub fn decode(bytes: &[u8]) -> Result<Self, FrecencyError> {
        if bytes.len() < MIN_ENCODED_LEN {
            return Err(FrecencyError::Truncated);
        }
        let body_len = bytes.len() - CHECKSUM_LEN;
        let stored_checksum = u64::from_le_bytes(
            bytes[body_len..]
                .try_into()
                .map_err(|_| FrecencyError::Truncated)?,
        );
        if stored_checksum != fnv1a(&bytes[..body_len]) {
            return Err(FrecencyError::ChecksumMismatch);
        }
        if &bytes[..MAGIC.len()] != MAGIC {
            return Err(FrecencyError::InvalidMagic);
        }

        let mut cursor = Cursor::new(&bytes[MAGIC.len()..body_len]);
        let version = cursor.read_u32()?;
        if version != FORMAT_VERSION {
            return Err(FrecencyError::UnsupportedVersion(version));
        }
        let key_count = cursor.read_u32()? as usize;
        if key_count > cursor.remaining() / MIN_KEY_ENTRY_LEN {
            return Err(FrecencyError::InvalidLength);
        }

        let mut keys = BTreeMap::new();
        for _ in 0..key_count {
            let key = cursor.read_string()?;
            let launches = cursor.read_u64()?;
            let last_launch = cursor.read_u64()?;
            let affinity_count = cursor.read_u32()? as usize;
            if affinity_count > cursor.remaining() / MIN_AFFINITY_ENTRY_LEN {
                return Err(FrecencyError::InvalidLength);
            }

            let mut affinities = BTreeMap::new();
            for _ in 0..affinity_count {
                let query = cursor.read_string()?;
                let choices = cursor.read_u64()?;
                let last_choice = cursor.read_u64()?;
                if affinities
                    .insert(
                        query,
                        AffinityStat {
                            choices,
                            last_choice,
                        },
                    )
                    .is_some()
                {
                    return Err(FrecencyError::DuplicateEntry);
                }
            }

            if keys
                .insert(
                    key,
                    KeyStats {
                        launches,
                        last_launch,
                        affinities,
                    },
                )
                .is_some()
            {
                return Err(FrecencyError::DuplicateEntry);
            }
        }

        if cursor.remaining() != 0 {
            return Err(FrecencyError::TrailingBytes);
        }
        Ok(Self { keys })
    }

    /// Guarda el estado de forma atómica: escribe un temporal único en el
    /// mismo directorio, hace `sync_all` y lo renombra sobre `path`. Si algo
    /// falla, el temporal se elimina. Crea los directorios padre faltantes.
    pub fn save_atomic(&self, path: &Path) -> Result<(), FrecencyError> {
        let file_name = path.file_name().ok_or(FrecencyError::InvalidPath)?;
        let parent = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        fs::create_dir_all(parent)?;

        let bytes = self.encode();
        let (temp_path, mut file) = create_temp_file(parent, file_name)?;
        let write_result = (|| -> io::Result<()> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);

        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(FrecencyError::Io(error));
        }
        if let Err(error) = fs::rename(&temp_path, path) {
            let _ = fs::remove_file(&temp_path);
            return Err(FrecencyError::Io(error));
        }
        Ok(())
    }

    /// Carga el estado desde `path` y lo valida con [`Self::decode`].
    pub fn load(path: &Path) -> Result<Self, FrecencyError> {
        let bytes = fs::read(path)?;
        Self::decode(&bytes)
    }
}

/// Última actividad de una clave: máximo entre `last_launch` (si hubo
/// lanzamientos) y `last_choice` de sus afinidades (si hubo elecciones).
fn key_last_activity(stat: &KeyStats) -> u64 {
    let mut last = 0u64;
    if stat.launches > 0 {
        last = last.max(stat.last_launch);
    }
    for affinity in stat.affinities.values() {
        if affinity.choices > 0 {
            last = last.max(affinity.last_choice);
        }
    }
    last
}

/// Normaliza una query: trim, lowercase y colapso de espacios.
fn normalize_query(query: &str) -> String {
    query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Devuelve `(semanas_completas, factor_q32)` para `2^(-age/7días)`.
fn decay_q32(age: u64) -> (u64, u64) {
    let full_weeks = age / HALF_LIFE;
    let rem = age % HALF_LIFE;
    let day = (rem / DAY) as usize;
    let sec_in_day = rem % DAY;
    let start = DECAY_BY_DAY_Q32[day];
    let end = DECAY_BY_DAY_Q32[day + 1];
    let factor = start - (start - end) * sec_in_day / DAY;
    debug_assert!(factor <= ONE_Q32);
    (full_weeks, factor)
}

/// Aplica el decaimiento de media vida a un `raw` u64, sin floats y sin
/// overflow: `raw * factor_q32 / 2^(32 + semanas)`.
fn apply_decay(raw: u64, age: u64) -> u64 {
    let (full_weeks, factor_q32) = decay_q32(age);
    if full_weeks >= 64 {
        return 0;
    }
    let shift = (32 + full_weeks) as u32;
    (((raw as u128) * (factor_q32 as u128)) >> shift) as u64
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn push_str(out: &mut Vec<u8>, value: &str) {
    let len = u32::try_from(value.len()).expect("texto demasiado largo para el formato");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(value.as_bytes());
}

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

fn create_temp_file(
    parent: &Path,
    file_name: &std::ffi::OsStr,
) -> Result<(PathBuf, File), FrecencyError> {
    let pid = std::process::id();
    for _ in 0..16 {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let mut temp_name = OsString::from(".");
        temp_name.push(file_name);
        temp_name.push(format!(".{pid}.{id}.tmp"));
        let temp_path = parent.join(temp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => return Ok((temp_path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(FrecencyError::Io(error)),
        }
    }
    Err(FrecencyError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "no se pudo crear un archivo temporal único",
    )))
}

/// Lector acotado: toda longitud se valida contra los bytes restantes antes
/// de crear una referencia o un `String`.
struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], FrecencyError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(FrecencyError::InvalidLength)?;
        if end > self.bytes.len() {
            return Err(FrecencyError::Truncated);
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u32(&mut self) -> Result<u32, FrecencyError> {
        let raw: [u8; 4] = self
            .take(4)?
            .try_into()
            .map_err(|_| FrecencyError::Truncated)?;
        Ok(u32::from_le_bytes(raw))
    }

    fn read_u64(&mut self) -> Result<u64, FrecencyError> {
        let raw: [u8; 8] = self
            .take(8)?
            .try_into()
            .map_err(|_| FrecencyError::Truncated)?;
        Ok(u64::from_le_bytes(raw))
    }

    fn read_string(&mut self) -> Result<String, FrecencyError> {
        let len = self.read_u32()? as usize;
        let raw = self.take(len)?;
        let text = std::str::from_utf8(raw).map_err(|_| FrecencyError::InvalidUtf8)?;
        Ok(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000;

    #[test]
    fn boost_saturates_at_max_boost() {
        let mut frecency = Frecency::default();
        frecency.keys.insert(
            "app".to_owned(),
            KeyStats {
                launches: u64::MAX,
                last_launch: NOW,
                affinities: BTreeMap::new(),
            },
        );

        assert_eq!(frecency.boost("app", NOW), MAX_BOOST);
        assert!(
            frecency.boost("app", NOW + 7 * DAY) <= MAX_BOOST,
            "un contador enorme tampoco puede superar el tope al envejecer"
        );
        assert!(frecency.boost("app", NOW + 30 * HALF_LIFE) <= MAX_BOOST);
    }

    #[test]
    fn composite_keeps_tier_order_even_with_saturated_boost() {
        let mut frecency = Frecency::default();
        frecency.keys.insert(
            "usada".to_owned(),
            KeyStats {
                launches: u64::MAX,
                last_launch: NOW,
                affinities: BTreeMap::new(),
            },
        );

        let boosted = frecency.composite("q", 1 << 40, "usada", NOW);
        let plain = frecency.composite("q", 2 << 40, "otra", NOW);

        assert_eq!(boosted, (1 << 40) + MAX_BOOST);
        assert!(
            boosted < plain,
            "boost={MAX_BOOST} debe ser menor que un tier 2^40"
        );
    }

    #[test]
    fn recent_keys_sorted_by_last_use_desc_and_respects_limit() {
        let mut frecency = Frecency::default();
        frecency.record_launch("a", 100);
        frecency.record_launch("b", 300);
        frecency.record_choice("q", "c", 200);
        let all: Vec<String> = frecency
            .recent_keys(10)
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(all, vec!["b", "c", "a"]);
        let top: Vec<String> = frecency
            .recent_keys(2)
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(top, vec!["b", "c"]);
        assert!(frecency.recent_keys(0).is_empty());
        assert!(Frecency::default().recent_keys(5).is_empty());
    }
}
