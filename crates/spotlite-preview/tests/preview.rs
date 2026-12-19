use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use spotlite_preview::{FilePreview, PreviewKind, preview_file};

/// Directorio temporal propio (sin crate `tempfile`): temp_dir + pid + nanos,
/// con limpieza en `Drop`.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "spotlite-preview-{}-{}-{}",
            tag,
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let file = self.path.join(name);
        std::fs::write(&file, bytes).unwrap();
        file
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn texto_truncado_por_max_bytes() {
    let dir = TempDir::new("max-bytes");
    let file = dir.write("largo.txt", b"abcdefghij\n");

    let preview = preview_file(&file, 5);

    assert_eq!(
        preview,
        FilePreview {
            kind: PreviewKind::Text,
            text: "abcde".to_string(),
            truncated: true,
        }
    );
}

#[test]
fn texto_truncado_por_mas_de_200_lineas() {
    let dir = TempDir::new("max-lineas");
    let contenido = (0..250)
        .map(|i| format!("linea {i:03}"))
        .collect::<Vec<_>>()
        .join("\n");
    let file = dir.write("muchas.txt", contenido.as_bytes());

    let preview = preview_file(&file, contenido.len() + 100);

    assert_eq!(preview.kind, PreviewKind::Text);
    assert!(preview.truncated);
    let lineas: Vec<&str> = preview.text.split('\n').collect();
    assert_eq!(lineas.len(), 200);
    assert_eq!(lineas[0], "linea 000");
    assert_eq!(lineas[199], "linea 199");
    assert!(!preview.text.contains("linea 200"));
}

#[test]
fn crlf_se_normaliza_a_lf() {
    let dir = TempDir::new("crlf");
    let file = dir.write("win.txt", b"uno\r\ndos\r\ntres\r\n");

    let preview = preview_file(&file, 1024);

    assert_eq!(
        preview,
        FilePreview {
            kind: PreviewKind::Text,
            text: "uno\ndos\ntres\n".to_string(),
            truncated: false,
        }
    );
}

#[test]
fn utf8_invalido_se_decodifica_lossy() {
    let dir = TempDir::new("lossy");
    let file = dir.write("binario.txt", b"ok \xFF\xFE fin");

    let preview = preview_file(&file, 1024);

    assert_eq!(
        preview,
        FilePreview {
            kind: PreviewKind::Text,
            text: "ok \u{FFFD}\u{FFFD} fin".to_string(),
            truncated: false,
        }
    );
}

#[test]
fn binario_con_nul_se_clasifica_como_binary() {
    let dir = TempDir::new("binario");
    let file = dir.write("img.png", b"\x89PNG\r\n\x1a\n\x00\x00\x00datos");

    let preview = preview_file(&file, 1024);

    assert_eq!(
        preview,
        FilePreview {
            kind: PreviewKind::Binary,
            text: String::new(),
            truncated: false,
        }
    );
}

#[test]
fn nul_despues_de_8192_bytes_no_es_binario() {
    let dir = TempDir::new("nul-tarde");
    let mut contenido = vec![b'a'; 9000];
    contenido.push(0);
    let file = dir.write("tarde.txt", &contenido);

    let preview = preview_file(&file, 20_000);

    assert_eq!(preview.kind, PreviewKind::Text);
    assert!(!preview.truncated);
    assert_eq!(preview.text.len(), 9001);
}

#[test]
fn archivo_vacio_se_clasifica_como_empty() {
    let dir = TempDir::new("vacio");
    let file = dir.write("vacio.txt", b"");

    let preview = preview_file(&file, 1024);

    assert_eq!(
        preview,
        FilePreview {
            kind: PreviewKind::Empty,
            text: String::new(),
            truncated: false,
        }
    );
}

#[test]
fn archivo_inexistente_es_unreadable_con_error_io() {
    let dir = TempDir::new("inexistente");
    let file = dir.path.join("no-existe.txt");

    let preview = preview_file(&file, 1024);

    assert_eq!(preview.kind, PreviewKind::Unreadable);
    assert!(!preview.text.is_empty());
    assert!(!preview.truncated);
}

#[test]
fn texto_normal_se_devuelve_completo() {
    let dir = TempDir::new("normal");
    let file = dir.write("notas.txt", b"hola mundo\nsegunda linea\n");

    let preview = preview_file(&file, 1024);

    assert_eq!(
        preview,
        FilePreview {
            kind: PreviewKind::Text,
            text: "hola mundo\nsegunda linea\n".to_string(),
            truncated: false,
        }
    );
}
