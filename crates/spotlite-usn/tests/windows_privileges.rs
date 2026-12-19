//! Tests reales sin privilegios: en este shell no elevado, abrir `\\.\C:`
//! debe fallar de forma limpia con `UsnError::AccessDenied`.
#![cfg(windows)]

use spotlite_usn::{UsnError, enumerate_mft, enumerate_volume_entries, read_journal};

fn assert_access_denied<T: std::fmt::Debug>(label: &str, res: Result<T, UsnError>) {
    match res {
        Err(UsnError::AccessDenied) => {}
        Err(other) => panic!("{label}: se esperaba AccessDenied, llegó {other:?}"),
        Ok(_) => panic!(
            "{label}: se esperaba AccessDenied pero la llamada tuvo éxito (¿el shell está elevado?)"
        ),
    }
}

#[test]
fn enumerate_mft_without_admin_returns_access_denied_for_drive_spellings() {
    for volume in ["C:", "C:\\", "C", "C:/", "c:"] {
        assert_access_denied(volume, enumerate_mft(volume));
    }
}

#[test]
fn read_journal_without_admin_returns_access_denied() {
    assert_access_denied("read_journal(C:, 0, 0)", read_journal("C:", 0, 0));
    assert_access_denied("read_journal(C:, 123, 0)", read_journal("C:", 123, 0));
}

#[test]
fn enumerate_volume_entries_without_admin_returns_access_denied() {
    assert_access_denied("C:", enumerate_volume_entries("C:"));
}

#[test]
fn invalid_volume_specifications_return_unsupported_volume() {
    for volume in ["", "CD", "1:", "C:\\Users", "AB:", "C:extra", "  "] {
        match enumerate_mft(volume) {
            Err(UsnError::UnsupportedVolume) => {}
            other => panic!("{volume:?}: se esperaba UnsupportedVolume, llegó {other:?}"),
        }
        match read_journal(volume, 0, 0) {
            Err(UsnError::UnsupportedVolume) => {}
            other => panic!("{volume:?}: se esperaba UnsupportedVolume, llegó {other:?}"),
        }
    }
}
