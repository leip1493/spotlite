use spotlite_frecency::{Frecency, FrecencyError, MAX_AFFINITY, MAX_BOOST};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const NOW: u64 = 1_700_000_000;
const DAY: u64 = 86_400;

#[test]
fn unknown_key_and_empty_state_boost_zero() {
    let frecency = Frecency::default();
    assert_eq!(frecency.boost("nunca-lanzada", NOW), 0);
    assert!(frecency.is_empty());
    assert_eq!(frecency.len(), 0);
    const { assert!(MAX_BOOST > 0) };
    const { assert!(MAX_AFFINITY > 0) };
}

#[test]
fn recorded_launch_has_positive_boost_and_unknown_stays_zero() {
    let mut frecency = Frecency::default();
    frecency.record_launch("app", NOW);

    assert!(frecency.boost("app", NOW) > 0);
    assert_eq!(frecency.boost("otra", NOW), 0);
}

#[test]
fn more_launches_gives_greater_boost() {
    let mut once = Frecency::default();
    once.record_launch("app", NOW);

    let mut several = Frecency::default();
    for _ in 0..3 {
        several.record_launch("app", NOW);
    }

    assert!(several.boost("app", NOW) > once.boost("app", NOW));
}

#[test]
fn boost_decays_with_seven_day_half_life() {
    let mut frecency = Frecency::default();
    for _ in 0..10_000 {
        frecency.record_launch("app", NOW);
    }

    let fresh = frecency.boost("app", NOW);
    let one_week = frecency.boost("app", NOW + 7 * DAY);
    let two_weeks = frecency.boost("app", NOW + 14 * DAY);

    assert!(
        fresh.abs_diff(one_week * 2) <= 2,
        "a los 7 días se espera ~mitad: fresh={fresh}, one_week={one_week}"
    );
    assert!(
        fresh.abs_diff(two_weeks * 4) <= 4,
        "a los 14 días se espera ~cuarto: fresh={fresh}, two_weeks={two_weeks}"
    );
    assert!(one_week < fresh);
    assert!(two_weeks < one_week);
}

#[test]
fn older_launch_never_beats_recent_launch_with_same_launches() {
    let mut recent = Frecency::default();
    let mut old = Frecency::default();
    for _ in 0..10_000 {
        recent.record_launch("app", NOW);
        old.record_launch("app", NOW - 30 * DAY);
    }

    assert!(old.boost("app", NOW) < recent.boost("app", NOW));

    let later = recent.boost("app", NOW + 30 * DAY);
    let much_later = recent.boost("app", NOW + 60 * DAY);
    assert!(later < recent.boost("app", NOW));
    assert!(much_later <= later);
}

#[test]
fn affinity_only_matches_normalized_query_and_key() {
    let mut frecency = Frecency::default();
    frecency.record_choice("  Foo   BAR ", "app", NOW);
    frecency.record_choice("  CAFÉ   Ñandú  ", "otra", NOW);

    assert!(frecency.affinity_bonus("foo bar", "app", NOW) > 0);
    assert_eq!(
        frecency.affinity_bonus("  FOO\tbar  ", "app", NOW),
        frecency.affinity_bonus("foo bar", "app", NOW)
    );
    assert!(frecency.affinity_bonus("café ñandú", "otra", NOW) > 0);

    assert_eq!(frecency.affinity_bonus("foo bar", "distinta-key", NOW), 0);
    assert_eq!(frecency.affinity_bonus("otra query", "app", NOW), 0);
    assert_eq!(frecency.affinity_bonus("foo", "app", NOW), 0);
}

#[test]
fn empty_or_whitespace_query_is_ignored_for_affinity() {
    let mut frecency = Frecency::default();
    frecency.record_choice("", "app", NOW);
    frecency.record_choice(" \t\n ", "app", NOW);

    assert_eq!(frecency.affinity_bonus("", "app", NOW), 0);
    assert!(frecency.is_empty());
    assert_eq!(frecency.len(), 0);
}

#[test]
fn repeated_choices_increase_affinity_up_to_the_cap() {
    let mut frecency = Frecency::default();
    frecency.record_choice("query", "app", NOW);
    let once = frecency.affinity_bonus("query", "app", NOW);

    frecency.record_choice("query", "app", NOW);
    let twice = frecency.affinity_bonus("query", "app", NOW);
    assert!(
        twice > once,
        "elegir dos veces debe pesar más que una: once={once}, twice={twice}"
    );

    for _ in 0..10 {
        frecency.record_choice("query", "app", NOW);
    }
    assert_eq!(frecency.affinity_bonus("query", "app", NOW), MAX_AFFINITY);
}

#[test]
fn affinity_decays_with_seven_day_half_life_and_never_grows_when_older() {
    let mut frecency = Frecency::default();
    frecency.record_choice("query", "app", NOW);

    let fresh = frecency.affinity_bonus("query", "app", NOW);
    let one_week = frecency.affinity_bonus("query", "app", NOW + 7 * DAY);
    let two_weeks = frecency.affinity_bonus("query", "app", NOW + 14 * DAY);
    let much_later = frecency.affinity_bonus("query", "app", NOW + 100 * DAY);

    assert!(
        fresh.abs_diff(one_week * 2) <= 2,
        "afinidad a 7 días ~mitad: fresh={fresh}, one_week={one_week}"
    );
    assert!(
        fresh.abs_diff(two_weeks * 4) <= 4,
        "afinidad a 14 días ~cuarto: fresh={fresh}, two_weeks={two_weeks}"
    );
    assert!(one_week < fresh);
    assert!(two_weeks < one_week);
    assert!(much_later <= two_weeks);
}

#[test]
fn prune_keeps_most_recent_keys_and_reports_removed_count() {
    let mut frecency = Frecency::default();
    for _ in 0..100 {
        frecency.record_launch("vieja", NOW - 10 * DAY);
        frecency.record_launch("media", NOW - 5 * DAY);
        frecency.record_launch("reciente", NOW);
    }

    // media tiene actividad por afinidad más reciente que su lanzamiento.
    frecency.record_choice("q", "media", NOW - DAY);

    let removed = frecency.prune(NOW, 2, 10);

    assert_eq!(removed, 1, "solo debe eliminarse la clave vieja");
    assert_eq!(frecency.len(), 2);
    assert_eq!(frecency.boost("vieja", NOW), 0);
    assert!(frecency.boost("media", NOW) > 0);
    assert!(frecency.boost("reciente", NOW) > 0);
    assert!(frecency.affinity_bonus("q", "media", NOW) > 0);

    let recent: Vec<String> = frecency
        .recent_keys(10)
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    assert_eq!(recent, vec!["reciente", "media"]);
}

#[test]
fn prune_removes_oldest_affinities_per_key_and_counts_them() {
    let mut frecency = Frecency::default();
    frecency.record_launch("app", NOW);
    frecency.record_choice("vieja", "app", NOW - 3 * DAY);
    frecency.record_choice("media", "app", NOW - 2 * DAY);
    frecency.record_choice("nueva", "app", NOW - DAY);

    let removed = frecency.prune(NOW, 10, 2);

    assert_eq!(removed, 1);
    assert_eq!(frecency.len(), 1);
    assert_eq!(frecency.affinity_bonus("vieja", "app", NOW), 0);
    assert!(frecency.affinity_bonus("media", "app", NOW) > 0);
    assert!(frecency.affinity_bonus("nueva", "app", NOW) > 0);
    assert!(frecency.boost("app", NOW) > 0);
}

#[test]
fn prune_with_zero_limits_clears_everything_safely() {
    let mut frecency = Frecency::default();
    frecency.record_launch("a", NOW);
    frecency.record_launch("b", NOW - DAY);
    frecency.record_choice("q1", "a", NOW);
    frecency.record_choice("q2", "a", NOW);
    frecency.record_choice("q3", "b", NOW);

    let mut only_aff_keys = frecency.clone();
    let removed_affs = frecency.prune(NOW, 10, 0);
    assert_eq!(removed_affs, 3, "se eliminan las tres afinidades");
    assert_eq!(frecency.len(), 2, "las claves con lanzamientos permanecen");
    assert_eq!(frecency.affinity_bonus("q1", "a", NOW), 0);
    assert!(frecency.boost("a", NOW) > 0);

    let removed_keys = only_aff_keys.prune(NOW, 0, 10);
    assert_eq!(removed_keys, 2, "se eliminan las dos claves");
    assert!(only_aff_keys.is_empty());
    assert_eq!(only_aff_keys.recent_keys(10), Vec::new());

    let mut both_zero = Frecency::default();
    both_zero.record_launch("a", NOW);
    both_zero.record_choice("q", "a", NOW);
    both_zero.record_choice("q", "solo-afinidad", NOW);
    let removed_both = both_zero.prune(NOW, 0, 0);
    assert_eq!(removed_both, 4, "dos afinidades y dos claves");
    assert!(both_zero.is_empty());
    assert_eq!(
        both_zero.prune(NOW, 0, 0),
        0,
        "podar dos veces no elimina nada"
    );
}

#[test]
fn prune_drops_keys_without_launches_or_affinities_after_pruning() {
    let mut frecency = Frecency::default();
    frecency.record_launch("con-lanzamiento", NOW);
    frecency.record_choice("q", "solo-afinidad", NOW);
    frecency.record_choice("otra", "solo-afinidad", NOW);

    let removed = frecency.prune(NOW, 10, 1);

    assert_eq!(removed, 1, "se elimina la afinidad descartada");
    let mut second = Frecency::default();
    second.record_choice("q", "solo-afinidad", NOW);
    let removed_second = second.prune(NOW, 10, 0);
    assert_eq!(removed_second, 2, "una afinidad y la clave que quedó vacía");
    assert!(second.is_empty());
    assert_eq!(frecency.len(), 2);
}

#[test]
fn prune_ties_are_deterministic_by_key_and_query_ascending() {
    let mut frecency = Frecency::default();
    frecency.record_launch("b", NOW);
    frecency.record_launch("a", NOW);
    frecency.record_launch("c", NOW);
    frecency.record_choice("zeta", "a", NOW);
    frecency.record_choice("alfa", "a", NOW);
    frecency.record_choice("beta", "a", NOW);

    let removed = frecency.prune(NOW, 2, 2);
    assert_eq!(removed, 2, "una clave y una afinidad");
    assert_eq!(frecency.boost("c", NOW), 0, "se conservan 'a' y 'b'");
    assert!(frecency.boost("a", NOW) > 0);
    assert!(frecency.boost("b", NOW) > 0);
    assert!(frecency.affinity_bonus("alfa", "a", NOW) > 0);
    assert!(frecency.affinity_bonus("beta", "a", NOW) > 0);
    assert_eq!(frecency.affinity_bonus("zeta", "a", NOW), 0);

    // Repetir la poda sobre el resultado no cambia nada.
    let mut again = frecency.clone();
    assert_eq!(again.prune(NOW, 2, 2), 0);
    assert_eq!(again, frecency);
}

#[test]
fn prune_preserves_signals_for_retained_keys_and_affinities() {
    let mut frecency = Frecency::default();
    frecency.record_launch("reciente", NOW);
    frecency.record_choice("consulta", "reciente", NOW);
    frecency.record_launch("vieja", NOW - 30 * DAY);

    let boost_before = frecency.boost("reciente", NOW);
    let affinity_before = frecency.affinity_bonus("consulta", "reciente", NOW);

    let removed = frecency.prune(NOW, 1, 1);
    assert_eq!(removed, 1);

    assert_eq!(frecency.boost("reciente", NOW), boost_before);
    assert_eq!(
        frecency.affinity_bonus("consulta", "reciente", NOW),
        affinity_before
    );
    assert_eq!(
        frecency.composite("consulta", 100, "reciente", NOW),
        100 + boost_before + affinity_before
    );
    let recent = frecency.recent_keys(5);
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].0, "reciente");
    assert_eq!(recent[0].1, NOW);
}

#[test]
fn len_counts_distinct_keys_and_forget_removes_launches_and_affinities() {
    let mut frecency = Frecency::default();
    frecency.record_launch("a", NOW);
    frecency.record_launch("a", NOW);
    frecency.record_launch("b", NOW);
    frecency.record_choice("query", "c", NOW);
    frecency.record_choice("query", "a", NOW);

    assert_eq!(frecency.len(), 3);
    assert!(!frecency.is_empty());

    frecency.forget("a");
    assert_eq!(frecency.len(), 2);
    assert_eq!(frecency.boost("a", NOW), 0);
    assert_eq!(frecency.affinity_bonus("query", "a", NOW), 0);

    frecency.forget("c");
    assert_eq!(frecency.len(), 1);
    assert_eq!(frecency.affinity_bonus("query", "c", NOW), 0);

    frecency.forget("b");
    assert!(frecency.is_empty());
    assert_eq!(frecency.len(), 0);

    frecency.forget("inexistente");
    assert_eq!(frecency.len(), 0);
}

#[test]
fn composite_affinity_beats_a_higher_base_score_tier() {
    let mut frecency = Frecency::default();
    frecency.record_choice("  Rust   CLI ", "cargo", NOW);

    let chosen = frecency.composite("rust cli", 1 << 40, "cargo", NOW);
    let other = frecency.composite("rust cli", 4 << 40, "otro", NOW);

    assert!(
        other > (1 << 40),
        "el otro candidato debe tener mayor base_score"
    );
    assert!(
        chosen > other,
        "la afinidad debe mandar sobre un base_score mayor: chosen={chosen}, other={other}"
    );
    assert_eq!(other, 4 << 40);
}

#[test]
fn composite_without_affinity_preserves_base_tier_order_despite_boost() {
    let mut frecency = Frecency::default();
    for _ in 0..10_000 {
        frecency.record_launch("usada", NOW);
    }

    let used = frecency.composite("q", 1 << 40, "usada", NOW);
    let unused = frecency.composite("q", 2 << 40, "otra", NOW);

    assert_eq!(used, (1 << 40) + frecency.boost("usada", NOW));
    const { assert!(MAX_BOOST < (1 << 40)) };
    assert!(
        used < unused,
        "el boost no debe cruzar un tier de 2^40: used={used}, unused={unused}"
    );
}

#[test]
fn composite_sums_signals_saturating_at_u64_max() {
    let mut frecency = Frecency::default();
    frecency.record_launch("cargo", NOW);
    frecency.record_choice("rust", "cargo", NOW);

    let base = 1_u64 << 30;
    let expected = base
        .saturating_add(frecency.boost("cargo", NOW))
        .saturating_add(frecency.affinity_bonus("rust", "cargo", NOW));
    assert_eq!(frecency.composite("rust", base, "cargo", NOW), expected);
    assert_eq!(frecency.composite("rust", u64::MAX, "cargo", NOW), u64::MAX);
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn seal_payload(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"SPOTFRQ1");
    out.extend_from_slice(&1_u32.to_le_bytes());
    out.extend_from_slice(payload);
    let checksum = fnv1a(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    out
}

fn sample_state() -> Frecency {
    let mut frecency = Frecency::default();
    for timestamp in [NOW - 3 * DAY, NOW - 2 * DAY, NOW] {
        frecency.record_launch("cargo", timestamp);
    }
    frecency.record_launch("app-ñandú", NOW - DAY);
    frecency.record_choice("  Rust   CLI ", "cargo", NOW - DAY);
    frecency.record_choice("rust cli", "cargo", NOW);
    frecency.record_choice("café", "app-ñandú", NOW - 4 * DAY);
    frecency
}

#[test]
fn encode_decode_round_trip_preserves_state_and_is_deterministic() {
    let frecency = sample_state();
    let bytes = frecency.encode();

    assert!(bytes.len() > 24);
    assert_eq!(&bytes[..8], b"SPOTFRQ1");
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 1);
    let checksum = u64::from_le_bytes(bytes[bytes.len() - 8..].try_into().unwrap());
    assert_eq!(checksum, fnv1a(&bytes[..bytes.len() - 8]));

    let decoded = Frecency::decode(&bytes).expect("bytes válidos deben decodificar");
    assert_eq!(decoded, frecency);
    assert_eq!(
        decoded.encode(),
        bytes,
        "la codificación debe ser determinista"
    );

    let empty = Frecency::default();
    let empty_bytes = empty.encode();
    assert_eq!(empty_bytes.len(), 24);
    assert_eq!(Frecency::decode(&empty_bytes).unwrap(), empty);
}

#[test]
fn frecency_error_implements_display_and_error() {
    fn assert_error<T: std::error::Error + Send + Sync + 'static>() {}
    assert_error::<FrecencyError>();

    let error = Frecency::decode(&[]).unwrap_err();
    assert!(!error.to_string().is_empty());
}

#[test]
fn decode_rejects_bad_magic_version_and_checksum() {
    let bytes = sample_state().encode();

    let mut bad_magic = bytes.clone();
    bad_magic[0] ^= 0x01;
    assert!(Frecency::decode(&bad_magic).is_err());

    let mut bad_version = bytes.clone();
    bad_version[8..12].copy_from_slice(&99_u32.to_le_bytes());
    assert!(Frecency::decode(&bad_version).is_err());

    let mut bad_checksum = bytes.clone();
    let last = bad_checksum.len() - 1;
    bad_checksum[last] ^= 0x01;
    assert!(Frecency::decode(&bad_checksum).is_err());
}

#[test]
fn decode_rejects_every_single_byte_flip() {
    let bytes = sample_state().encode();
    for index in 0..bytes.len() {
        let mut corrupted = bytes.clone();
        corrupted[index] ^= 0x01;
        assert!(
            Frecency::decode(&corrupted).is_err(),
            "flip en byte {index} no fue detectado"
        );
    }
}

#[test]
fn decode_rejects_every_truncation_and_trailing_bytes() {
    let bytes = sample_state().encode();
    for length in 0..bytes.len() {
        assert!(
            Frecency::decode(&bytes[..length]).is_err(),
            "truncado a {length} bytes fue aceptado"
        );
    }

    let mut extended = bytes.clone();
    extended.push(0);
    assert!(Frecency::decode(&extended).is_err());

    let mut trailing_payload = bytes[..bytes.len() - 8].to_vec();
    trailing_payload.push(0);
    assert!(Frecency::decode(&seal_payload(&trailing_payload[12..])).is_err());
}

#[test]
fn decode_rejects_malformed_valid_checksum_payloads_before_allocating() {
    // key_count enorme sin cuerpo.
    assert!(Frecency::decode(&seal_payload(&u32::MAX.to_le_bytes())).is_err());

    // key_len enorme con cuerpo vacío.
    let mut payload = Vec::new();
    payload.extend_from_slice(&1_u32.to_le_bytes());
    payload.extend_from_slice(&u32::MAX.to_le_bytes());
    assert!(Frecency::decode(&seal_payload(&payload)).is_err());

    // affinity_count enorme: única key completa pero sin afinidades.
    let mut payload = Vec::new();
    payload.extend_from_slice(&1_u32.to_le_bytes());
    payload.extend_from_slice(&1_u32.to_le_bytes());
    payload.push(b'a');
    payload.extend_from_slice(&0_u64.to_le_bytes());
    payload.extend_from_slice(&0_u64.to_le_bytes());
    payload.extend_from_slice(&u32::MAX.to_le_bytes());
    assert!(Frecency::decode(&seal_payload(&payload)).is_err());

    // UTF-8 inválido en key.
    let mut payload = Vec::new();
    payload.extend_from_slice(&1_u32.to_le_bytes());
    payload.extend_from_slice(&2_u32.to_le_bytes());
    payload.extend_from_slice(&[0xFF, 0xFE]);
    payload.extend_from_slice(&0_u64.to_le_bytes());
    payload.extend_from_slice(&0_u64.to_le_bytes());
    payload.extend_from_slice(&0_u32.to_le_bytes());
    assert!(Frecency::decode(&seal_payload(&payload)).is_err());

    // UTF-8 inválido en query de afinidad.
    let mut payload = Vec::new();
    payload.extend_from_slice(&1_u32.to_le_bytes());
    payload.extend_from_slice(&1_u32.to_le_bytes());
    payload.push(b'a');
    payload.extend_from_slice(&0_u64.to_le_bytes());
    payload.extend_from_slice(&0_u64.to_le_bytes());
    payload.extend_from_slice(&1_u32.to_le_bytes());
    payload.extend_from_slice(&2_u32.to_le_bytes());
    payload.extend_from_slice(&[0xFF, 0xFE]);
    payload.extend_from_slice(&0_u64.to_le_bytes());
    payload.extend_from_slice(&0_u64.to_le_bytes());
    assert!(Frecency::decode(&seal_payload(&payload)).is_err());
}

#[test]
fn decode_never_panics_on_1000_fuzz_blobs() {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    for i in 0..1000_u32 {
        let len = (next() as usize) % 160 + 1;
        let mut blob = Vec::with_capacity(len);
        for _ in 0..len {
            blob.push(next() as u8);
        }
        let candidate = if i % 2 == 0 {
            blob
        } else {
            seal_payload(&blob)
        };
        let _ = Frecency::decode(&candidate);
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "spotlite-frecency-{label}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("crear temp dir de prueba");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn save_atomic_and_load_round_trip_without_leaving_temp_files() {
    let dir = TempDir::new("roundtrip");
    let target = dir.path().join("frecency.db");
    let state = sample_state();

    state.save_atomic(&target).expect("guardar estado");
    assert_eq!(Frecency::load(&target).unwrap(), state);
    assert_eq!(fs::read(&target).unwrap(), state.encode());

    let entries: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["frecency.db".to_owned()],
        "no deben quedar temporales"
    );

    let mut updated = state.clone();
    updated.record_launch("nueva-app", NOW + DAY);
    updated.save_atomic(&target).expect("sobrescribir estado");
    assert_eq!(Frecency::load(&target).unwrap(), updated);

    let entries: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["frecency.db".to_owned()],
        "sin residuos tras sobrescribir"
    );
}

#[test]
fn save_atomic_creates_missing_parent_directories() {
    let dir = TempDir::new("parents");
    let target = dir.path().join("nested").join("deeper").join("frecency.db");

    sample_state()
        .save_atomic(&target)
        .expect("crear directorios y guardar");
    assert_eq!(Frecency::load(&target).unwrap(), sample_state());
}

#[test]
fn save_atomic_cleans_temp_when_rename_fails() {
    let dir = TempDir::new("cleanup");
    let target = dir.path().join("destino-que-es-directorio");
    fs::create_dir(&target).unwrap();

    let error = sample_state()
        .save_atomic(&target)
        .expect_err("renombrar sobre un directorio debe fallar");
    assert!(!error.to_string().is_empty());

    let entries: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["destino-que-es-directorio".to_owned()],
        "el temporal debe limpiarse aunque falle el rename"
    );
}

#[test]
fn load_reports_missing_or_corrupt_file_and_invalid_target_path() {
    let dir = TempDir::new("errors");
    assert!(matches!(
        Frecency::load(&dir.path().join("no-existe.db")),
        Err(FrecencyError::Io(_))
    ));

    let corrupt = dir.path().join("corrupto.db");
    fs::write(&corrupt, b"SPOTFRQ1 basura").unwrap();
    assert!(Frecency::load(&corrupt).is_err());

    assert!(matches!(
        sample_state().save_atomic(Path::new("")),
        Err(FrecencyError::InvalidPath)
    ));
}
