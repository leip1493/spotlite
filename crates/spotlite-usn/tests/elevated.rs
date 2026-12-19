//! Tests de integración reales contra el volumen NTFS `C:`.
//! Requieren administrador (abrir `\\.\C:` está restringido).
//! Correr con: `powershell -File scripts/run-elevated-tests.ps1`
//! o directamente elevado: `cargo test -p spotlite-usn -- --ignored --nocapture`.
#![cfg(windows)]

use spotlite_usn::{
    UsnError, enumerate_mft, enumerate_volume_entries, read_journal, resolve_paths,
};

#[test]
#[ignore = "requiere administrador"]
fn elevated_enumerate_mft_c_has_over_100k_records_and_paths() {
    let mft = enumerate_mft("C:").expect("enumerar MFT de C: (requiere administrador)");
    assert_ne!(mft.journal_id, 0, "journal_id de C: debe ser distinto de 0");
    assert!(
        mft.next_usn > 0,
        "next_usn del journal debe ser > 0, llegó {}",
        mft.next_usn
    );
    assert!(
        mft.records.len() > 100_000,
        "se esperaban >100k registros MFT en C:, llegaron {}",
        mft.records.len()
    );

    let entries = resolve_paths(&mft.records, "C:");
    assert!(!entries.is_empty(), "resolve_paths no produjo entradas");
    assert!(
        entries.iter().all(|e| e.path.starts_with("C:\\")),
        "todos los paths resueltos deben empezar con C:\\"
    );
    assert!(
        entries.iter().all(|e| e.file_id != 5),
        "el registro raíz (file_id 5) no debe aparecer en las entradas"
    );
    assert!(
        entries
            .iter()
            .any(|e| e.path.eq_ignore_ascii_case("C:\\Windows") && e.is_dir),
        "debería existir C:\\Windows como directorio"
    );

    let via_wrapper = enumerate_volume_entries("C:").expect("enumerate_volume_entries(C:)");
    assert!(
        via_wrapper.len() > 100_000,
        "se esperaban >100k entradas de C:, llegaron {}",
        via_wrapper.len()
    );
    assert!(
        via_wrapper.iter().all(|e| e.path.starts_with("C:\\")),
        "todas las entradas del wrapper deben empezar con C:\\"
    );
    assert!(
        via_wrapper.iter().all(|e| e.path != "C:" && e.file_id != 5),
        "el record raíz debe quedar filtrado"
    );
}

#[test]
#[ignore = "requiere administrador"]
fn elevated_read_journal_from_current_next_usn_keeps_monotonic() {
    let mft = enumerate_mft("C:").expect("enumerar MFT de C: (requiere administrador)");
    let since = mft.next_usn;
    let batch = read_journal("C:", mft.journal_id, since)
        .expect("leer journal USN de C: desde next_usn actual");
    assert!(
        batch.next_usn >= since,
        "next_usn del lote ({}) debe ser >= since_usn ({})",
        batch.next_usn,
        since
    );
    // Un lote de journal reciente puede estar vacío o traer cambios, pero
    // cualquier cambio reportado debe tener usn >= since.
    assert!(
        batch.changes.iter().all(|c| c.usn >= since),
        "todos los cambios del lote deben tener usn >= since_usn ({since})"
    );
}

#[test]
#[ignore = "requiere administrador"]
fn elevated_read_journal_rejects_invalid_journal_ids() {
    match read_journal("C:", 0, 0) {
        Err(UsnError::InvalidJournal) => {}
        other => panic!("journal_id 0: se esperaba InvalidJournal, llegó {other:?}"),
    }
    let mft = enumerate_mft("C:").expect("enumerar MFT de C: (requiere administrador)");
    let wrong = mft.journal_id.wrapping_add(1).max(1);
    if wrong != mft.journal_id {
        match read_journal("C:", wrong, 0) {
            Err(UsnError::InvalidJournal) => {}
            other => panic!("journal_id erróneo: se esperaba InvalidJournal, llegó {other:?}"),
        }
    }
}
