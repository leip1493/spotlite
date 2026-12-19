//! Vista previa de texto acotada para archivos locales.
//!
//! `preview_file` nunca falla: cualquier error de E/S se reporta como
//! [`PreviewKind::Unreadable`] con el mensaje del error en `text`.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Máximo de líneas devueltas para un archivo de texto.
const MAX_LINES: usize = 200;
/// Ventana inicial en la que se busca un byte NUL para detectar binarios.
const NUL_PROBE_BYTES: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewKind {
    Text,
    Empty,
    Binary,
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePreview {
    pub kind: PreviewKind,
    pub text: String,
    pub truncated: bool,
}

impl FilePreview {
    fn new(kind: PreviewKind, text: String, truncated: bool) -> Self {
        Self {
            kind,
            text,
            truncated,
        }
    }

    fn unreadable(err: io::Error) -> Self {
        Self::new(PreviewKind::Unreadable, err.to_string(), false)
    }
}

/// Si el texto supera `max_lines` líneas, devuelve las primeras `max_lines`
/// unidas por `\n` (sin salto final). Una `\n` final no cuenta como línea extra.
fn limit_lines(text: &str, max_lines: usize) -> Option<String> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let lines: Vec<&str> = body.split('\n').collect();
    if lines.len() > max_lines {
        Some(lines[..max_lines].join("\n"))
    } else {
        None
    }
}

pub fn preview_file(path: &Path, max_bytes: usize) -> FilePreview {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) => return FilePreview::unreadable(e),
    };

    // take(max_bytes + 1): si se leen max_bytes + 1 bytes, había más contenido.
    let mut buf = Vec::new();
    if let Err(e) = file
        .by_ref()
        .take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut buf)
    {
        return FilePreview::unreadable(e);
    }

    let mut truncated = false;
    if buf.len() > max_bytes {
        buf.truncate(max_bytes);
        truncated = true;
    }

    if buf.is_empty() {
        return FilePreview::new(PreviewKind::Empty, String::new(), false);
    }

    let probe_len = buf.len().min(NUL_PROBE_BYTES);
    if buf[..probe_len].contains(&0) {
        return FilePreview::new(PreviewKind::Binary, String::new(), false);
    }

    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if text.contains("\r\n") {
        text = text.replace("\r\n", "\n");
    }
    if let Some(cut) = limit_lines(&text, MAX_LINES) {
        text = cut;
        truncated = true;
    }

    FilePreview::new(PreviewKind::Text, text, truncated)
}
