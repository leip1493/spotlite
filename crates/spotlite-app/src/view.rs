//! Helpers puros de presentación para el overlay (metadata de filas,
//! breadcrumb, filtro local de carpetas y formato de tamaños/fechas).

use spotlite_core::entry::Entry;
use spotlite_core::query::{self, Query};

const MONTHS: [&str; 12] = [
    "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
];

/// Formatea bytes como `412 KB`, `2.5 MB`, etc.
pub fn format_size(bytes: u64) -> String {
    if bytes >= 1_073_741_824 {
        let v = bytes as f64 / 1_073_741_824.0;
        format!("{} GB", trim_decimal(v))
    } else if bytes >= 1_048_576 {
        let v = bytes as f64 / 1_048_576.0;
        format!("{} MB", trim_decimal(v))
    } else if bytes >= 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{bytes} B")
    }
}

fn trim_decimal(v: f64) -> String {
    let s = format!("{v:.1}");
    s.strip_suffix(".0").unwrap_or(&s).to_string()
}

/// Fecha corta local-ish a partir de mtime unix (`12 mar 2026`).
pub fn format_date(mtime: u64) -> Option<String> {
    let key = query::unix_to_yyyymmdd(mtime)?;
    let day = key % 100;
    let month = (key / 100) % 100;
    let year = key / 10000;
    let month_name = MONTHS.get((month as usize).saturating_sub(1))?;
    Some(format!("{day} {month_name} {year}"))
}

/// Etiqueta de tipo visible en filas y vista previa.
pub fn type_label(is_dir: bool, name: &str, path: &str) -> String {
    if is_dir {
        return "Carpeta".to_string();
    }
    if path.len() >= 16 && path[..16].eq_ignore_ascii_case("shell:AppsFolder") {
        return "Aplicación".to_string();
    }
    match name.rfind('.') {
        Some(idx) if idx > 0 => name[idx + 1..].to_uppercase(),
        _ => "Archivo".to_string(),
    }
}

/// Línea secundaria de una fila: `padre · TIPO · tamaño · fecha`.
pub fn row_secondary(
    parent: &str,
    is_dir: bool,
    size: u64,
    mtime: u64,
    name: &str,
    path: &str,
) -> String {
    let mut out = String::from(parent);
    out.push_str(" · ");
    out.push_str(&type_label(is_dir, name, path));
    if !is_dir && size > 0 {
        out.push_str(" · ");
        out.push_str(&format_size(size));
    }
    if let Some(date) = format_date(mtime) {
        out.push_str(" · ");
        out.push_str(&date);
    }
    out
}

/// Normaliza una ruta escrita/pegada por el usuario: comillas externas fuera,
/// `/` → `\` y separador final recortado (salvo raíz de unidad `C:`).
pub fn normalize_typed_path(raw: &str) -> String {
    let mut t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t = &t[1..t.len() - 1];
    }
    let mut s = t.replace('/', "\\");
    while s.len() > 2 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// Heurística: lo escrito parece una ruta directa (contiene separador o drive).
pub fn looks_like_path(raw: &str) -> bool {
    let t = normalize_typed_path(raw);
    if t.is_empty() {
        return false;
    }
    t.contains('\\')
        || (t.len() >= 2 && t.as_bytes()[1] == b':')
        || t.eq_ignore_ascii_case("shell:AppsFolder")
}

/// Segmentos del breadcrumb: `(etiqueta, ruta completa acumulada)`.
pub fn breadcrumb(path: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut acc = String::new();
    for (idx, part) in path.split('\\').enumerate() {
        if part.is_empty() {
            continue;
        }
        if idx == 0 {
            acc.push_str(part);
        } else {
            if !acc.is_empty() {
                acc.push('\\');
            }
            acc.push_str(part);
        }
        out.push((part.to_string(), acc.clone()));
    }
    out
}

/// Filtro local del modo Carpetas: operadores completos (`ext:`, `kind:`,
/// `size:`, `fecha:`, `!`, `'`, `^` y términos fuzzy) pero solo sobre el
/// nombre de la entrada (sin tiers de path).
pub fn name_matches_query(q: &Query, e: &Entry) -> bool {
    if q.dir_only && !e.is_dir {
        return false;
    }
    if !query::matches_metadata(q, e.is_dir, &e.name, &e.path, e.size, e.mtime) {
        return false;
    }
    let lower = e.name.to_lowercase();
    if !q.exts.is_empty() {
        if e.is_dir {
            return false;
        }
        let ext = match lower.rfind('.') {
            Some(idx) if idx > 0 => &lower[idx + 1..],
            _ => "",
        };
        if !q.exts.iter().any(|x| x == ext) {
            return false;
        }
    }
    if q.excludes.iter().any(|x| lower.contains(x.as_str())) {
        return false;
    }
    if q.literals.iter().any(|l| !lower.contains(l.as_str())) {
        return false;
    }
    if q.prefixes.iter().any(|p| !lower.starts_with(p.as_str())) {
        return false;
    }
    for term in &q.terms {
        if lower.contains(term.as_str()) {
            continue;
        }
        let mut chars = lower.chars();
        let mut matched = true;
        for wanted in term.chars() {
            if !chars.any(|c| c == wanted) {
                matched = false;
                break;
            }
        }
        if !matched {
            return false;
        }
    }
    true
}

/// Aplica el filtro local del modo Carpetas a una lista de hijos.
pub fn filter_children(entries: &[Entry], raw_query: &str) -> Vec<Entry> {
    let q = query::parse(raw_query);
    if q.is_empty() {
        return entries.to_vec();
    }
    entries
        .iter()
        .filter(|e| name_matches_query(&q, e))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, size: u64, mtime: u64) -> Entry {
        Entry::from_path(format!(r"C:\docs\{name}"), is_dir, size, mtime, 1)
    }

    #[test]
    fn sizes_format_in_kb_mb_gb() {
        assert_eq!(format_size(900), "900 B");
        assert_eq!(format_size(2048), "2 KB");
        assert_eq!(format_size(2_621_440), "2.5 MB");
        assert_eq!(format_size(1_073_741_824), "1 GB");
    }

    #[test]
    fn dates_format_from_unix() {
        assert_eq!(format_date(1_735_689_600).as_deref(), Some("1 ene 2025"));
        assert_eq!(format_date(0), None);
    }

    #[test]
    fn type_labels() {
        assert_eq!(type_label(true, "Pagos", r"C:\docs\Pagos"), "Carpeta");
        assert_eq!(type_label(false, "notas.rs", r"C:\n.rs"), "RS");
        assert_eq!(
            type_label(false, "Spotify", r"shell:AppsFolder\SpotifyAB!Spotify"),
            "Aplicación"
        );
    }

    #[test]
    fn secondary_line_includes_parent_type_size_and_date() {
        let line = row_secondary(
            r"C:\docs",
            false,
            2_621_440,
            1_735_689_600,
            "factura.pdf",
            r"C:\docs\factura.pdf",
        );
        assert_eq!(line, r"C:\docs · PDF · 2.5 MB · 1 ene 2025");
        let dir_line = row_secondary(r"C:\", true, 0, 0, "docs", r"C:\docs");
        assert_eq!(dir_line, r"C:\ · Carpeta");
    }

    #[test]
    fn normalizes_quoted_and_slashed_paths() {
        assert_eq!(
            normalize_typed_path(r#"  "C:/Users/User/Documents/"  "#),
            r"C:\Users\User\Documents"
        );
        assert_eq!(normalize_typed_path("C:/"), "C:");
        assert!(looks_like_path("C:/Users"));
        assert!(looks_like_path(r"Documents\Pagos"));
        assert!(!looks_like_path("pagos luis"));
        assert!(!looks_like_path("kind:pdf"));
    }

    #[test]
    fn breadcrumb_accumulates_paths() {
        let crumbs = breadcrumb(r"C:\Users\User\Documents\Pagos ITTI");
        assert_eq!(
            crumbs.last().map(|(_, p)| p.as_str()),
            Some(r"C:\Users\User\Documents\Pagos ITTI")
        );
        assert_eq!(crumbs[0], ("C:".to_string(), "C:".to_string()));
        assert_eq!(crumbs[1].1, r"C:\Users");
    }

    #[test]
    fn local_filter_applies_operators_and_metadata() {
        let entries = vec![
            entry("Pagos ITTI", true, 0, 1_735_689_600),
            entry("factura.pdf", false, 2_000_000, 1_735_689_600),
            entry("foto.jpg", false, 3_000_000, 1_735_689_600 + 400 * 86_400),
        ];
        let names = |raw: &str| -> Vec<String> {
            filter_children(&entries, raw)
                .into_iter()
                .map(|e| e.name)
                .collect()
        };
        assert_eq!(names(""), vec!["Pagos ITTI", "factura.pdf", "foto.jpg"]);
        assert_eq!(names("kind:pdf"), vec!["factura.pdf"]);
        assert_eq!(names("kind:pdf size:>1mb"), vec!["factura.pdf"]);
        assert_eq!(names("fecha:>2025"), vec!["foto.jpg"]);
        assert_eq!(names("dir:"), vec!["Pagos ITTI"]);
        assert_eq!(names("^fac"), vec!["factura.pdf"]);
        assert_eq!(names("!pdf"), vec!["Pagos ITTI", "foto.jpg"]);
        assert_eq!(names("'ctura"), vec!["factura.pdf"]);
        assert!(names("zzz").is_empty());
    }
}
