use spotlite_core::entry::Entry;
use spotlite_usn::{UsnChange, UsnError};

fn change(reason: u32) -> UsnChange {
    UsnChange {
        file_id: 42,
        parent_id: 5,
        name: "x.txt".to_string(),
        is_dir: false,
        reason,
        usn: 100,
    }
}

#[test]
fn usn_change_helpers_detect_file_create_bit() {
    assert!(change(0x100).is_create());
    assert!(!change(0x100).is_delete());
    assert!(!change(0x200).is_create());
    assert!(!change(0).is_create());
}

#[test]
fn usn_change_helpers_detect_delete_and_rename_bits() {
    assert!(change(0x200).is_delete());
    assert!(change(0x1000).is_rename_old());
    assert!(!change(0x1000).is_rename_new());
    assert!(change(0x2000).is_rename_new());
    assert!(!change(0x2000).is_rename_old());
    let both = change(0x1000 | 0x2000);
    assert!(both.is_rename_old());
    assert!(both.is_rename_new());
}

#[test]
fn usn_change_helpers_ignore_other_reason_bits() {
    // DATA_EXTEND | DATA_OVERWRITE | DATA_TRUNCATION | CLOSE no son create/delete/rename.
    let other = change(0x1 | 0x2 | 0x4 | 0x8000_0000);
    assert!(!other.is_create());
    assert!(!other.is_delete());
    assert!(!other.is_rename_old());
    assert!(!other.is_rename_new());
}

#[test]
fn usn_change_and_batch_are_comparable_and_cloneable() {
    let a = change(0x100);
    let b = a.clone();
    assert_eq!(a, b);
    let batch = spotlite_usn::UsnBatch {
        changes: vec![a],
        next_usn: 101,
    };
    assert_eq!(batch.changes.len(), 1);
    assert_eq!(batch.next_usn, 101);
}

#[test]
fn error_display_access_denied_mentions_administrator() {
    let msg = UsnError::AccessDenied.to_string();
    assert!(
        msg.contains("administrador"),
        "AccessDenied debe explicar que requiere administrador: {msg}"
    );
    assert!(msg.to_lowercase().contains("denegado") || msg.to_lowercase().contains("acceso"));
}

#[test]
fn error_display_journal_variants_are_clear() {
    let inactive = UsnError::JournalNotActive.to_string();
    assert!(
        inactive.to_lowercase().contains("journal") && inactive.to_lowercase().contains("activo"),
        "JournalNotActive poco claro: {inactive}"
    );
    let invalid = UsnError::InvalidJournal.to_string();
    assert!(
        invalid.to_lowercase().contains("journal") || invalid.to_lowercase().contains("diario"),
        "InvalidJournal poco claro: {invalid}"
    );
}

#[test]
fn error_display_io_and_corrupt_and_unsupported() {
    let io = UsnError::Io {
        op: "DeviceIoControl(FSCTL_ENUM_USN_DATA)",
        code: 1234,
        message: "fallo de prueba".to_string(),
    };
    let msg = io.to_string();
    assert!(msg.contains("DeviceIoControl(FSCTL_ENUM_USN_DATA)"));
    assert!(msg.contains("1234"));
    assert!(msg.contains("fallo de prueba"));

    let corrupt = UsnError::Corrupt("registro truncado").to_string();
    assert!(corrupt.contains("registro truncado"));
    let unsupported = UsnError::UnsupportedVolume.to_string();
    assert!(unsupported.to_lowercase().contains("volumen"));
}

#[test]
fn error_implements_std_error() {
    let err: Box<dyn std::error::Error + Send + Sync> = Box::new(UsnError::AccessDenied);
    assert!(!err.to_string().is_empty());
}

// Asegura que Entry sigue siendo usable como contrato público del crate.
#[test]
fn entry_type_is_reachable_from_dependency() {
    let e = Entry {
        path: "C:\\x".to_string(),
        name: "x".to_string(),
        is_dir: false,
        size: 0,
        mtime: 0,
        file_id: 1,
    };
    assert_eq!(e.file_id, 1);
}
