//! Snapshot binario en disco de Spotlite (VS2d, formato v2 compacto).
//!
//! Formato v2: magic + versión u32 + cuerpo + checksum FNV-1a 64.
//! El cuerpo usa varints LEB128, tabla de paths única ordenada y front-coded,
//! tabla de nombres excepcionales (solo cuando `name` no es el último
//! componente de `path`) y flags empaquetados junto al id de path.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::Path;

use spotlite_core::entry::Entry;

const MAGIC: &[u8; 8] = b"SPOTLITE";
/// Versión del formato binario.
pub const FORMAT_VERSION: u32 = 2;
/// Tamaño mínimo en bytes de una entrada serializada (tag y tres varints de 1 byte).
const ENTRY_MIN_SIZE: u64 = 4;
/// Flag de entrada: directorio.
const FLAG_IS_DIR: u64 = 0b001;
/// Flag de entrada: el nombre está en la tabla de nombres excepcionales.
const FLAG_NAME_DIFF: u64 = 0b010;
/// Bit reservado: debe ser cero.
const FLAG_RESERVED: u64 = 0b100;
/// Bits de flags empaquetados en el tag de cada entrada.
const FLAG_BITS: u32 = 3;

/// Metadatos del snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SnapshotMeta {
    pub created_unix: u64,
    pub journal_id: Option<u64>,
    pub last_usn: Option<i64>,
    pub roots: Vec<String>,
}

/// Snapshot completo del índice.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub meta: SnapshotMeta,
    pub entries: Vec<Entry>,
}

/// Errores del almacenamiento de snapshots.
#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    BadMagic,
    UnsupportedVersion { found: u32, supported: u32 },
    ChecksumMismatch { expected: u64, actual: u64 },
    Truncated,
    Corrupt(&'static str),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Io(e) => write!(f, "error de I/O: {e}"),
            StoreError::BadMagic => write!(f, "magic inválido"),
            StoreError::UnsupportedVersion { found, supported } => {
                write!(f, "versión no soportada: {found} (soportada: {supported})")
            }
            StoreError::ChecksumMismatch { expected, actual } => {
                write!(
                    f,
                    "checksum no coincide: esperado {expected:#018x}, actual {actual:#018x}"
                )
            }
            StoreError::Truncated => write!(f, "snapshot truncado"),
            StoreError::Corrupt(msg) => write!(f, "snapshot corrupto: {msg}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

fn checksum(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn zigzag_encode(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

fn zigzag_decode(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn put_opt_u64(out: &mut Vec<u8>, v: Option<u64>) {
    match v {
        Some(x) => {
            out.push(1);
            put_varint(out, x);
        }
        None => out.push(0),
    }
}

fn put_opt_i64(out: &mut Vec<u8>, v: Option<i64>) {
    match v {
        Some(x) => {
            out.push(1);
            put_varint(out, zigzag_encode(x));
        }
        None => out.push(0),
    }
}

fn last_component(path: &str) -> &str {
    match path.rsplit(['\\', '/']).next() {
        Some(n) if !n.is_empty() => n,
        _ => path,
    }
}

fn put_front_coded_table(out: &mut Vec<u8>, strings: &[&str]) {
    put_varint(out, strings.len() as u64);
    let mut prev: &[u8] = &[];
    for &s in strings {
        let bytes = s.as_bytes();
        let max = prev.len().min(bytes.len());
        let mut shared = 0;
        while shared < max && prev[shared] == bytes[shared] {
            shared += 1;
        }
        let suffix = &bytes[shared..];
        put_varint(out, shared as u64);
        put_varint(out, suffix.len() as u64);
        out.extend_from_slice(suffix);
        prev = bytes;
    }
}

/// Codifica un snapshot en el formato binario v2.
pub fn encode(snapshot: &Snapshot) -> Vec<u8> {
    encode_parts(&snapshot.meta, &snapshot.entries)
}

/// Codifica metadatos y entradas en el formato binario v2 sin clonar las entradas.
pub fn encode_parts(meta: &SnapshotMeta, entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());

    put_varint(&mut out, meta.created_unix);
    put_opt_u64(&mut out, meta.journal_id);
    put_opt_i64(&mut out, meta.last_usn);
    put_varint(&mut out, meta.roots.len() as u64);
    for root in &meta.roots {
        put_str(&mut out, root);
    }

    put_varint(&mut out, entries.len() as u64);

    let mut paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    paths.sort_unstable();
    paths.dedup();
    let path_ids: HashMap<&str, u64> = paths
        .iter()
        .enumerate()
        .map(|(i, &p)| (p, i as u64))
        .collect();
    put_front_coded_table(&mut out, &paths);

    let mut names: Vec<&str> = entries
        .iter()
        .filter(|e| e.name != last_component(&e.path))
        .map(|e| e.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    let name_ids: HashMap<&str, u64> = names
        .iter()
        .enumerate()
        .map(|(i, &n)| (n, i as u64))
        .collect();
    put_front_coded_table(&mut out, &names);

    for e in entries {
        let path_id = path_ids[e.path.as_str()];
        let name_diff = e.name != last_component(&e.path);
        let flags = u64::from(e.is_dir) * FLAG_IS_DIR + if name_diff { FLAG_NAME_DIFF } else { 0 };
        put_varint(&mut out, (path_id << FLAG_BITS) | flags);
        if name_diff {
            put_varint(&mut out, name_ids[e.name.as_str()]);
        }
        put_varint(&mut out, e.size);
        put_varint(&mut out, e.mtime);
        put_varint(&mut out, e.file_id);
    }
    let sum = checksum(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    out
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], StoreError> {
        if n > self.remaining() {
            return Err(StoreError::Truncated);
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, StoreError> {
        Ok(self.take(1)?[0])
    }

    fn varint(&mut self) -> Result<u64, StoreError> {
        let mut result = 0u64;
        let mut shift = 0u32;
        for i in 0..10 {
            let b = self.u8()?;
            if i == 9 && b > 1 {
                return Err(StoreError::Corrupt("varint inválido"));
            }
            result |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
        Err(StoreError::Corrupt("varint inválido"))
    }

    fn string(&mut self) -> Result<String, StoreError> {
        let len = self.varint()?;
        let len = usize::try_from(len).map_err(|_| StoreError::Truncated)?;
        let b = self.take(len)?;
        std::str::from_utf8(b)
            .map(str::to_string)
            .map_err(|_| StoreError::Corrupt("utf8 inválido"))
    }

    fn opt_u64(&mut self) -> Result<Option<u64>, StoreError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.varint()?)),
            _ => Err(StoreError::Corrupt("tag de opción inválido")),
        }
    }

    fn opt_i64(&mut self) -> Result<Option<i64>, StoreError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(zigzag_decode(self.varint()?))),
            _ => Err(StoreError::Corrupt("tag de opción inválido")),
        }
    }
}

fn read_front_coded_table(r: &mut Reader<'_>) -> Result<Vec<String>, StoreError> {
    let count = r.varint()?;
    if count > r.remaining() as u64 / 2 {
        return Err(StoreError::Corrupt("cantidad de tabla inválida"));
    }
    let mut table: Vec<String> = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let shared = r.varint()?;
        let prev_len = table.last().map_or(0, |s| s.len()) as u64;
        if shared > prev_len {
            return Err(StoreError::Corrupt("prefijo compartido inválido"));
        }
        let shared = shared as usize;
        let suffix_len = r.varint()?;
        let suffix_len = usize::try_from(suffix_len).map_err(|_| StoreError::Truncated)?;
        let suffix = r.take(suffix_len)?;
        let mut cur = Vec::with_capacity(shared + suffix_len);
        if let Some(prev) = table.last() {
            cur.extend_from_slice(&prev.as_bytes()[..shared]);
        }
        cur.extend_from_slice(suffix);
        let s = String::from_utf8(cur).map_err(|_| StoreError::Corrupt("utf8 inválido"))?;
        table.push(s);
    }
    Ok(table)
}

/// Decodifica un snapshot, validando magic, versión, integridad y longitudes.
pub fn decode(bytes: &[u8]) -> Result<Snapshot, StoreError> {
    if bytes.len() < 8 {
        return Err(StoreError::Truncated);
    }
    if &bytes[..8] != MAGIC {
        return Err(StoreError::BadMagic);
    }
    if bytes.len() < 12 {
        return Err(StoreError::Truncated);
    }
    let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if version != FORMAT_VERSION {
        return Err(StoreError::UnsupportedVersion {
            found: version,
            supported: FORMAT_VERSION,
        });
    }
    if bytes.len() < 20 {
        return Err(StoreError::Truncated);
    }
    let body_end = bytes.len() - 8;
    let stored = u64::from_le_bytes([
        bytes[body_end],
        bytes[body_end + 1],
        bytes[body_end + 2],
        bytes[body_end + 3],
        bytes[body_end + 4],
        bytes[body_end + 5],
        bytes[body_end + 6],
        bytes[body_end + 7],
    ]);
    let actual = checksum(&bytes[..body_end]);
    if stored != actual {
        return Err(StoreError::ChecksumMismatch {
            expected: stored,
            actual,
        });
    }

    let mut r = Reader::new(&bytes[12..body_end]);
    let created_unix = r.varint()?;
    let journal_id = r.opt_u64()?;
    let last_usn = r.opt_i64()?;
    let roots_count = r.varint()?;
    if roots_count > r.remaining() as u64 {
        return Err(StoreError::Corrupt("cantidad de roots inválida"));
    }
    let mut roots = Vec::with_capacity(roots_count as usize);
    for _ in 0..roots_count {
        roots.push(r.string()?);
    }
    let meta = SnapshotMeta {
        created_unix,
        journal_id,
        last_usn,
        roots,
    };

    let entry_count = r.varint()?;
    let paths = read_front_coded_table(&mut r)?;
    let names = read_front_coded_table(&mut r)?;
    if entry_count > r.remaining() as u64 / ENTRY_MIN_SIZE {
        return Err(StoreError::Corrupt("cantidad de entradas inválida"));
    }
    let mut entries = Vec::with_capacity(entry_count as usize);
    for _ in 0..entry_count {
        let tag = r.varint()?;
        let flags = tag & ((1 << FLAG_BITS) - 1);
        if flags & FLAG_RESERVED != 0 {
            return Err(StoreError::Corrupt("flag inválido"));
        }
        let path_id = usize::try_from(tag >> FLAG_BITS)
            .map_err(|_| StoreError::Corrupt("path_id inválido"))?;
        let path = paths
            .get(path_id)
            .ok_or(StoreError::Corrupt("path_id inválido"))?;
        let is_dir = flags & FLAG_IS_DIR != 0;
        let name = if flags & FLAG_NAME_DIFF != 0 {
            let name_id = r.varint()?;
            let name_id =
                usize::try_from(name_id).map_err(|_| StoreError::Corrupt("name_id inválido"))?;
            names
                .get(name_id)
                .ok_or(StoreError::Corrupt("name_id inválido"))?
                .clone()
        } else {
            last_component(path).to_string()
        };
        entries.push(Entry {
            path: path.clone(),
            name,
            is_dir,
            size: r.varint()?,
            mtime: r.varint()?,
            file_id: r.varint()?,
        });
    }
    if r.remaining() != 0 {
        return Err(StoreError::Corrupt("bytes extra al final"));
    }
    Ok(Snapshot { meta, entries })
}

/// Escribe un snapshot de forma atómica a `path`.
pub fn write_atomic(path: &Path, snapshot: &Snapshot) -> Result<(), StoreError> {
    write_atomic_parts(path, &snapshot.meta, &snapshot.entries)
}

/// Escribe metadatos y entradas de forma atómica a `path` sin clonar las entradas.
pub fn write_atomic_parts(
    path: &Path,
    meta: &SnapshotMeta,
    entries: &[Entry],
) -> Result<(), StoreError> {
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_name = format!(
        ".spotlite-{}-{}-{}.tmp",
        std::process::id(),
        nanos,
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let tmp_path = parent.join(tmp_name);
    let data = encode_parts(meta, entries);

    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        if let Err(e) = file
            .write_all(&data)
            .and_then(|_| file.flush())
            .and_then(|_| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
        drop(file);
        if let Err(e) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(e);
        }
        Ok(())
    })();

    result.map_err(StoreError::Io)
}

/// Lee y decodifica un snapshot desde `path`.
pub fn read(path: &Path) -> Result<Snapshot, StoreError> {
    let bytes = std::fs::read(path)?;
    decode(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let uniq = format!(
                "spotlite-store-test-{}-{}-{}",
                tag,
                std::process::id(),
                TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
            );
            let dir = std::env::temp_dir().join(uniq);
            fs::create_dir_all(&dir).expect("crear dir temporal");
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn t_put_varint(out: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn wrap_v2_body(body: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"SPOTLITE");
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(body);
        let sum = checksum(&bytes);
        bytes.extend_from_slice(&sum.to_le_bytes());
        bytes
    }

    fn minimal_meta_body() -> Vec<u8> {
        let mut body = Vec::new();
        t_put_varint(&mut body, 0); // created_unix
        body.push(0); // journal_id None
        body.push(0); // last_usn None
        t_put_varint(&mut body, 0); // roots count
        body
    }

    fn v1_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"SPOTLITE");
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes()); // entry_count
        bytes.extend_from_slice(&0u64.to_le_bytes()); // created_unix
        bytes.push(0); // journal_id None
        bytes.push(0); // last_usn None
        bytes.extend_from_slice(&0u64.to_le_bytes()); // roots count
        let sum = checksum(&bytes);
        bytes.extend_from_slice(&sum.to_le_bytes());
        bytes
    }

    #[test]
    fn format_version_is_2() {
        assert_eq!(FORMAT_VERSION, 2);
    }

    #[test]
    fn v1_snapshot_is_rejected_as_unsupported_version() {
        let err = decode(&v1_bytes()).unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::UnsupportedVersion {
                    found: 1,
                    supported: 2
                }
            ),
            "err inesperado: {err:?}"
        );
    }

    #[test]
    fn read_v1_snapshot_fails_with_unsupported_version() {
        let tmp = TempDir::new("v1read");
        let path = tmp.0.join("v1.bin");
        fs::write(&path, v1_bytes()).unwrap();
        let err = read(&path).unwrap_err();
        assert!(
            matches!(
                err,
                StoreError::UnsupportedVersion {
                    found: 1,
                    supported: 2
                }
            ),
            "err inesperado: {err:?}"
        );
    }

    #[test]
    fn flip_every_byte_is_rejected() {
        let snap = Snapshot {
            meta: SnapshotMeta {
                created_unix: 42,
                journal_id: Some(7),
                last_usn: Some(-9),
                roots: vec!["C:\\".into(), "D:\\datos 🚀".into()],
            },
            entries: vec![
                Entry::from_path("C:\\uno\\dos.txt", false, 1, 2, 3),
                Entry::from_path("C:\\dir", true, 0, 4, 5),
            ],
        };
        let bytes = encode(&snap);
        for i in 0..bytes.len() {
            let mut mutated = bytes.clone();
            mutated[i] ^= 0x01;
            assert!(
                decode(&mutated).is_err(),
                "flip en offset {i} debería fallar"
            );
        }
    }

    #[test]
    fn truncate_every_length_is_rejected_without_panic() {
        let snap = Snapshot {
            meta: SnapshotMeta {
                created_unix: 99,
                journal_id: Some(123),
                last_usn: Some(-5),
                roots: vec!["C:\\".into()],
            },
            entries: vec![Entry::from_path("C:\\a\\b.bin", false, 10, 20, 30)],
        };
        let bytes = encode(&snap);
        for len in 0..bytes.len() {
            assert!(
                decode(&bytes[..len]).is_err(),
                "truncado a {len} bytes debería fallar"
            );
        }
    }

    #[test]
    fn bad_magic_is_bad_magic() {
        let mut bytes = encode(&Snapshot::default());
        bytes[0] = b'X';
        assert!(matches!(decode(&bytes), Err(StoreError::BadMagic)));
    }

    #[test]
    fn unsupported_version_is_reported() {
        let mut bytes = encode(&Snapshot::default());
        let future = FORMAT_VERSION + 7;
        bytes[8..12].copy_from_slice(&future.to_le_bytes());
        match decode(&bytes) {
            Err(StoreError::UnsupportedVersion { found, supported }) => {
                assert_eq!(found, future);
                assert_eq!(supported, FORMAT_VERSION);
            }
            other => panic!("esperaba UnsupportedVersion, obtuve {other:?}"),
        }
    }

    #[test]
    fn extra_bytes_at_end_are_corrupt() {
        let original = encode(&Snapshot::default());
        let mut bytes = original[..original.len() - 8].to_vec();
        bytes.push(0xAB);
        let sum = checksum(&bytes);
        bytes.extend_from_slice(&sum.to_le_bytes());
        assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn invalid_utf8_is_corrupt() {
        let mut body = minimal_meta_body();
        t_put_varint(&mut body, 0); // entry_count
        t_put_varint(&mut body, 1); // paths table count
        t_put_varint(&mut body, 0); // shared prefix
        t_put_varint(&mut body, 1); // suffix len
        body.push(0xFF); // UTF-8 inválido
        t_put_varint(&mut body, 0); // names table count
        let bytes = wrap_v2_body(&body);
        assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn invalid_is_dir_flag_is_corrupt() {
        let mut body = minimal_meta_body();
        t_put_varint(&mut body, 1); // entry_count
        t_put_varint(&mut body, 1); // paths table count
        t_put_varint(&mut body, 0); // shared prefix
        t_put_varint(&mut body, 6); // suffix len
        body.extend_from_slice(b"C:\\abc");
        t_put_varint(&mut body, 0); // names table count
        t_put_varint(&mut body, 0b100); // tag: path_id 0, flag reservado
        let bytes = wrap_v2_body(&body);
        assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn absurd_entry_count_is_rejected_without_allocation() {
        let mut body = minimal_meta_body();
        t_put_varint(&mut body, u64::MAX); // entry_count
        t_put_varint(&mut body, 0); // paths table count
        t_put_varint(&mut body, 0); // names table count
        let bytes = wrap_v2_body(&body);
        assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn absurd_root_count_is_rejected_without_allocation() {
        let mut body = Vec::new();
        t_put_varint(&mut body, 0); // created_unix
        body.push(0); // journal_id None
        body.push(0); // last_usn None
        t_put_varint(&mut body, u64::MAX); // roots count
        let bytes = wrap_v2_body(&body);
        assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));
    }

    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            // xorshift64*
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        fn next_byte(&mut self) -> u8 {
            (self.next_u64() >> 56) as u8
        }

        fn next_usize(&mut self, bound: usize) -> usize {
            (self.next_u64() as usize) % bound
        }
    }

    #[test]
    fn deterministic_fuzz_1000_blobs_never_panics() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let valid = encode(&Snapshot {
            meta: SnapshotMeta {
                created_unix: 5,
                journal_id: Some(6),
                last_usn: Some(-7),
                roots: vec!["C:\\".into()],
            },
            entries: vec![Entry::from_path("C:\\f.txt", false, 1, 2, 3)],
        });

        for case in 0..1000 {
            let blob: Vec<u8> = match case % 4 {
                0 => {
                    let len = rng.next_usize(300);
                    (0..len).map(|_| rng.next_byte()).collect()
                }
                1 => {
                    let mut v = valid.clone();
                    let mutations = 1 + rng.next_usize(4);
                    for _ in 0..mutations {
                        let idx = rng.next_usize(v.len());
                        v[idx] ^= rng.next_byte();
                    }
                    v
                }
                2 => {
                    // magic y versión válidos, cuerpo y checksum aleatorios
                    let mut v = b"SPOTLITE".to_vec();
                    v.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
                    let len = rng.next_usize(200);
                    v.extend((0..len).map(|_| rng.next_byte()));
                    v
                }
                _ => {
                    // cuerpo aleatorio con checksum válido: ejercita el parser profundo
                    let mut v = b"SPOTLITE".to_vec();
                    v.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
                    let len = rng.next_usize(200);
                    v.extend((0..len).map(|_| rng.next_byte()));
                    let sum = checksum(&v);
                    v.extend_from_slice(&sum.to_le_bytes());
                    v
                }
            };
            let result = std::panic::catch_unwind(|| decode(&blob));
            assert!(result.is_ok(), "decode paniqueó en el caso {case}");
            // Si por azar decodifica, debe ser un snapshot consistente; nunca panic.
            let _ = result.unwrap();
        }
    }

    #[test]
    fn write_atomic_and_read_roundtrip() {
        let tmp = TempDir::new("roundtrip");
        let path = tmp.0.join("snapshot.bin");
        let snap = Snapshot {
            meta: SnapshotMeta {
                created_unix: 123,
                journal_id: Some(9),
                last_usn: Some(77),
                roots: vec!["C:\\".into()],
            },
            entries: vec![Entry::from_path("C:\\a\\b.txt", false, 10, 20, 30)],
        };
        write_atomic(&path, &snap).expect("write_atomic");
        let loaded = read(&path).expect("read");
        assert_eq!(loaded, snap);
        let names: Vec<_> = fs::read_dir(&tmp.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["snapshot.bin".to_string()]);
    }

    #[test]
    fn write_atomic_replaces_existing_file() {
        let tmp = TempDir::new("replace");
        let path = tmp.0.join("snapshot.bin");
        fs::write(&path, b"previous invalid content").unwrap();

        let first = Snapshot {
            meta: SnapshotMeta {
                created_unix: 1,
                ..Default::default()
            },
            entries: vec![],
        };
        write_atomic(&path, &first).expect("primer write");
        let second = Snapshot {
            meta: SnapshotMeta {
                created_unix: 2,
                journal_id: Some(5),
                last_usn: Some(6),
                roots: vec!["C:\\".into(), "D:\\".into()],
            },
            entries: vec![Entry::from_path("C:\\x", true, 0, 1, 2)],
        };
        write_atomic(&path, &second).expect("segundo write");
        assert_eq!(read(&path).expect("read"), second);

        let names: Vec<_> = fs::read_dir(&tmp.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["snapshot.bin".to_string()]);
    }

    #[test]
    fn write_atomic_missing_parent_is_err() {
        let tmp = TempDir::new("noparent");
        let path = tmp.0.join("no_existe").join("snapshot.bin");
        let err = write_atomic(&path, &Snapshot::default()).unwrap_err();
        assert!(matches!(err, StoreError::Io(_)), "err inesperado: {err:?}");
    }

    #[test]
    fn read_corrupt_file_is_err() {
        let tmp = TempDir::new("corrupt");
        let path = tmp.0.join("snapshot.bin");
        let mut bytes = encode(&Snapshot::default());
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        fs::write(&path, &bytes).unwrap();
        let err = read(&path).unwrap_err();
        assert!(
            matches!(err, StoreError::ChecksumMismatch { .. }),
            "err inesperado: {err:?}"
        );
    }

    #[test]
    fn roundtrip_empty_snapshot() {
        let snap = Snapshot::default();
        let bytes = encode(&snap);
        let decoded = decode(&bytes).expect("decode empty snapshot");
        assert_eq!(decoded, snap);
    }

    #[test]
    fn roundtrip_meta_and_many_entries() {
        let snap = Snapshot {
            meta: SnapshotMeta {
                created_unix: 1_700_000_000,
                journal_id: Some(u64::MAX),
                last_usn: Some(-42),
                roots: vec![
                    "C:\\".to_string(),
                    "D:/datos/ñandú 🗂️".to_string(),
                    String::new(),
                ],
            },
            entries: (0..100u64)
                .map(|i| {
                    Entry::from_path(
                        format!("C:\\dir_{i}\\f_{i}.bin"),
                        i % 2 == 0,
                        i,
                        i * 7,
                        i + 1,
                    )
                })
                .collect(),
        };
        let bytes = encode(&snap);
        let decoded = decode(&bytes).expect("decode meta snapshot");
        assert_eq!(decoded, snap);
    }

    #[test]
    fn roundtrip_single_entry_with_extreme_fields() {
        let long_path = format!("C:\\raíz\\{}", "segmento_largo_日本語_📁\\".repeat(80));
        let mut snap = Snapshot::default();
        snap.entries.push(Entry {
            path: long_path,
            name: "archivo 🚀 ñandú.txt".to_string(),
            is_dir: false,
            size: u64::MAX,
            mtime: u64::MAX - 1,
            file_id: u64::MAX,
        });
        snap.entries.push(Entry {
            path: "C:\\vacío".to_string(),
            name: "vacío".to_string(),
            is_dir: true,
            size: 0,
            mtime: 0,
            file_id: 0,
        });
        let bytes = encode(&snap);
        let decoded = decode(&bytes).expect("decode single entry");
        assert_eq!(decoded, snap);
    }

    #[test]
    fn front_coded_tables_compress_repeated_paths() {
        let long_dir = format!(
            "C:\\Users\\spotlite\\{}",
            "carpeta_con_nombre_largo\\".repeat(20)
        );
        let entries: Vec<Entry> = (0..500u64)
            .map(|i| {
                Entry::from_path(
                    format!("{long_dir}archivo_{i}.txt"),
                    i % 5 == 0,
                    i,
                    i * 11,
                    i + 100,
                )
            })
            .collect();
        let raw_path_bytes: usize = entries.iter().map(|e| e.path.len()).sum();
        let snap = Snapshot {
            meta: SnapshotMeta::default(),
            entries,
        };
        let bytes = encode(&snap);
        let decoded = decode(&bytes).expect("decode v2 compacto");
        assert_eq!(decoded, snap);
        assert!(
            bytes.len() < raw_path_bytes / 4,
            "encoded {} bytes vs raw paths {}",
            bytes.len(),
            raw_path_bytes
        );
    }

    #[test]
    fn roundtrip_varint_boundary_values() {
        let values = [
            0u64,
            1,
            127,
            128,
            16_383,
            16_384,
            (1 << 21) - 1,
            1 << 21,
            (1 << 28) - 1,
            1 << 28,
            (1 << 35) - 1,
            1 << 35,
            (1 << 42) - 1,
            1 << 42,
            (1 << 49) - 1,
            1 << 49,
            (1 << 56) - 1,
            1 << 56,
            u64::MAX,
        ];
        let entries: Vec<Entry> = values
            .iter()
            .enumerate()
            .map(|(i, &v)| Entry {
                path: format!("C:\\v{i}"),
                name: format!("v{i}"),
                is_dir: i % 2 == 0,
                size: v,
                mtime: v,
                file_id: v,
            })
            .collect();
        let snap = Snapshot {
            meta: SnapshotMeta {
                created_unix: u64::MAX,
                journal_id: Some(1 << 63),
                last_usn: Some(i64::MIN),
                roots: vec![String::new()],
            },
            entries,
        };
        let decoded = decode(&encode(&snap)).expect("decode varints límite");
        assert_eq!(decoded, snap);
    }

    #[test]
    fn invalid_front_coded_prefix_is_corrupt() {
        let mut body = minimal_meta_body();
        t_put_varint(&mut body, 0); // entry_count
        t_put_varint(&mut body, 1); // paths table count
        t_put_varint(&mut body, 1); // shared prefix > previous (0)
        t_put_varint(&mut body, 0); // suffix len
        t_put_varint(&mut body, 0); // names table count
        let bytes = wrap_v2_body(&body);
        assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn out_of_range_table_ids_are_corrupt() {
        // path_id fuera de rango
        let mut body = minimal_meta_body();
        t_put_varint(&mut body, 1); // entry_count
        t_put_varint(&mut body, 0); // paths table count
        t_put_varint(&mut body, 0); // names table count
        t_put_varint(&mut body, 5 << 3); // path_id 5 inexistente, flags 0
        body.extend_from_slice(&[0, 0, 0]); // size, mtime, file_id
        let bytes = wrap_v2_body(&body);
        assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));

        // name_id fuera de rango
        let mut body = minimal_meta_body();
        t_put_varint(&mut body, 1); // entry_count
        t_put_varint(&mut body, 1); // paths table count
        t_put_varint(&mut body, 0); // shared
        t_put_varint(&mut body, 6); // suffix len
        body.extend_from_slice(b"C:\\abc");
        t_put_varint(&mut body, 0); // names table count
        t_put_varint(&mut body, 0b10); // flags: name_diff
        t_put_varint(&mut body, 3); // name_id inexistente
        body.extend_from_slice(&[0, 0, 0]); // size, mtime, file_id
        let bytes = wrap_v2_body(&body);
        assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));
    }

    #[test]
    fn overlong_varint_is_corrupt_without_panic() {
        for bad in [
            vec![0x80; 10],
            vec![0xFF; 9].into_iter().chain([0x02]).collect(),
            vec![0x80; 11],
        ] {
            let mut body = bad;
            body.push(0); // journal_id None
            body.push(0); // last_usn None
            let bytes = wrap_v2_body(&body);
            assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));
        }
    }

    #[test]
    fn encode_parts_matches_encode_bytes() {
        let snap = Snapshot {
            meta: SnapshotMeta {
                created_unix: 1_700_000_123,
                journal_id: Some(42),
                last_usn: Some(-77),
                roots: vec!["C:\\".into(), "D:\\datos".into()],
            },
            entries: vec![
                Entry::from_path("C:\\uno\\dos.txt", false, 10, 20, 30),
                Entry::from_path("C:\\dir", true, 0, 40, 50),
                Entry {
                    path: "C:\\raro\\path".into(),
                    name: "nombre excepcional".into(),
                    is_dir: false,
                    size: 1,
                    mtime: 2,
                    file_id: 3,
                },
            ],
        };
        let expected = encode(&snap);
        let actual = encode_parts(&snap.meta, &snap.entries);
        assert_eq!(actual, expected);
    }

    #[test]
    fn encode_parts_roundtrips_with_decode() {
        let meta = SnapshotMeta {
            created_unix: 999,
            journal_id: Some(1),
            last_usn: Some(-1),
            roots: vec!["C:\\".into()],
        };
        let entries = vec![
            Entry::from_path("C:\\a\\b.txt", false, 1, 2, 3),
            Entry::from_path("C:\\a", true, 0, 4, 5),
        ];
        let bytes = encode_parts(&meta, &entries);
        let decoded = decode(&bytes).expect("decode encode_parts");
        assert_eq!(decoded, Snapshot { meta, entries });
    }

    #[test]
    fn encode_parts_empty_snapshot() {
        let meta = SnapshotMeta::default();
        let entries: [Entry; 0] = [];
        let bytes = encode_parts(&meta, &entries);
        assert_eq!(bytes, encode(&Snapshot::default()));
        let decoded = decode(&bytes).expect("decode vacío");
        assert_eq!(decoded, Snapshot::default());
    }

    #[test]
    fn write_atomic_parts_readable_by_read() {
        let tmp = TempDir::new("partswrite");
        let path = tmp.0.join("snapshot.bin");
        let meta = SnapshotMeta {
            created_unix: 123,
            journal_id: Some(9),
            last_usn: Some(77),
            roots: vec!["C:\\".into()],
        };
        let entries = vec![
            Entry::from_path("C:\\a\\b.txt", false, 10, 20, 30),
            Entry::from_path("C:\\x", true, 0, 1, 2),
        ];
        write_atomic_parts(&path, &meta, &entries).expect("write_atomic_parts");
        let loaded = read(&path).expect("read");
        assert_eq!(loaded, Snapshot { meta, entries });
        let names: Vec<_> = fs::read_dir(&tmp.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["snapshot.bin".to_string()]);
    }

    #[test]
    fn write_atomic_parts_empty_snapshot() {
        let tmp = TempDir::new("partswriteempty");
        let path = tmp.0.join("snapshot.bin");
        let meta = SnapshotMeta::default();
        let entries: [Entry; 0] = [];
        write_atomic_parts(&path, &meta, &entries).expect("write_atomic_parts vacío");
        assert_eq!(read(&path).expect("read"), Snapshot::default());
    }

    #[test]
    fn invalid_optional_tag_is_corrupt() {
        for tag in [2u8, 0xFF] {
            let mut body = Vec::new();
            t_put_varint(&mut body, 0); // created_unix
            body.push(tag); // journal_id tag inválido
            let bytes = wrap_v2_body(&body);
            assert!(matches!(decode(&bytes), Err(StoreError::Corrupt(_))));
        }
    }
}
