//! Entrada de archivo/directorio normalizada.

/// Metadato de una entrada del índice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Ruta completa sin separador final (salvo raíces como `C:\`).
    pub path: String,
    /// Último componente de la ruta.
    pub name: String,
    pub is_dir: bool,
    /// Tamaño en bytes (0 para directorios).
    pub size: u64,
    /// mtime en segundos unix (0 si desconocido).
    pub mtime: u64,
    /// FileId NTFS si se conoce (0 si no).
    pub file_id: u64,
}

impl Entry {
    pub fn from_path(
        path: impl Into<String>,
        is_dir: bool,
        size: u64,
        mtime: u64,
        file_id: u64,
    ) -> Self {
        let raw: String = path.into();
        let path = trim_trailing_separators(&raw);
        let name = final_component(&path);
        Self {
            path,
            name,
            is_dir,
            size,
            mtime,
            file_id,
        }
    }
}

fn trim_trailing_separators(s: &str) -> String {
    // Conservar raíces: "C:\", "C:/", "/", "\\"
    let is_root = |s: &str| {
        if s == "/" || s == "\\" {
            return true;
        }
        let b = s.as_bytes();
        b.len() == 3 && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
    };
    let mut end = s.len();
    while end > 0 {
        let last = s.as_bytes()[end - 1];
        if (last == b'\\' || last == b'/') && !is_root(&s[..end]) {
            end -= 1;
        } else {
            break;
        }
    }
    s[..end].to_string()
}

fn final_component(path: &str) -> String {
    match path.rsplit(['\\', '/']).next() {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => path.to_string(),
    }
}
