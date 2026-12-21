//! Tests reales sin privilegios: en un shell no elevado, abrir `\\.\C:`
//! debe fallar de forma limpia con `UsnError::AccessDenied`.
//! En shells elevados (como los runners `windows-latest` de GitHub Actions),
//! estos 3 tests se omiten para evitar falsos negativos y no enumerar `C:`.
#![cfg(windows)]

use spotlite_usn::{UsnError, enumerate_mft, enumerate_volume_entries, read_journal};
use std::ffi::c_void;
use std::mem::size_of;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

fn is_process_elevated() -> bool {
    let mut token: HANDLE = 0;
    // SAFETY: GetCurrentProcess devuelve un pseudo-handle válido y `token` es
    // una salida local que cerramos con CloseHandle antes de salir.
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut returned: u32 = 0;
    // SAFETY: `token` es válido y el buffer coincide con `size_of::<TOKEN_ELEVATION>()`.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast::<c_void>(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
    };
    unsafe { CloseHandle(token) };
    ok != 0 && elevation.TokenIsElevated != 0
}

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
    if is_process_elevated() {
        eprintln!("omitido: el proceso actual está elevado");
        return;
    }
    for volume in ["C:", "C:\\", "C", "C:/", "c:"] {
        assert_access_denied(volume, enumerate_mft(volume));
    }
}

#[test]
fn read_journal_without_admin_returns_access_denied() {
    if is_process_elevated() {
        eprintln!("omitido: el proceso actual está elevado");
        return;
    }
    assert_access_denied("read_journal(C:, 0, 0)", read_journal("C:", 0, 0));
    assert_access_denied("read_journal(C:, 123, 0)", read_journal("C:", 123, 0));
}

#[test]
fn enumerate_volume_entries_without_admin_returns_access_denied() {
    if is_process_elevated() {
        eprintln!("omitido: el proceso actual está elevado");
        return;
    }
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
