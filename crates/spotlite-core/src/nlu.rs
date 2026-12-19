//! Reescritura determinista de lenguaje natural a la sintaxis de `query`.
//! Sin LLM: reconoce tipos, fechas relativas y verbos iniciales en español.

/// Reescribe una frase natural a una query de Spotlite. Si no reconoce nada,
/// devuelve el texto original recortado.
///
/// `today` es la fecha actual en formato `YYYYMMDD`.
pub fn rewrite_query(input: &str, today: i64) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .collect();
    let norm: Vec<String> = tokens.iter().map(|t| strip_accents(t)).collect();
    let mut consumed = vec![false; tokens.len()];
    let mut filters: Vec<String> = Vec::new();
    let mut kinds: Vec<String> = Vec::new();
    let mut changed = false;

    // Verbo inicial ("buscar", "mostrame", "dame"...).
    let mut start = 0;
    if !norm.is_empty()
        && matches!(
            norm[0].as_str(),
            "buscar"
                | "buscame"
                | "busca"
                | "encontrar"
                | "encontrame"
                | "encontra"
                | "mostrar"
                | "mostrame"
                | "mostra"
                | "dame"
                | "ver"
                | "abrir"
                | "abre"
                | "abri"
        )
    {
        consumed[0] = true;
        changed = true;
        start = 1;
    }

    let has_kind_filter = tokens.iter().any(|t| t.starts_with("kind:"));
    let has_date_filter = tokens.iter().any(|t| t.starts_with("fecha:"));
    let has_size_filter = tokens.iter().any(|t| t.starts_with("size:"));

    let mut i = start;
    while i < tokens.len() {
        // Frases de fecha (2-4 tokens).
        if today > 0
            && !has_date_filter
            && let Some((next, value)) = match_date_phrase(&norm, i, today)
        {
            for flag in &mut consumed[i..next] {
                *flag = true;
            }
            filters.push(format!("fecha:{value}"));
            changed = true;
            i = next;
            continue;
        }
        // Tipo por palabra suelta.
        if !has_kind_filter && !consumed[i] {
            if let Some(kind) = match norm[i].as_str() {
                "pdf" | "pdfs" => Some("pdf"),
                "imagen" | "imagenes" | "foto" | "fotos" => Some("imagen"),
                "documento" | "documentos" | "doc" | "docs" => Some("documento"),
                "video" | "videos" => Some("video"),
                "audio" | "audios" | "musica" => Some("audio"),
                "carpeta" | "carpetas" | "folder" | "folders" => Some("carpeta"),
                "app" | "apps" | "aplicacion" | "aplicaciones" => Some("app"),
                "texto" | "textos" | "txt" => Some("texto"),
                _ => None,
            } {
                if !kinds.iter().any(|k| k == kind) {
                    kinds.push(kind.to_string());
                    filters.push(format!("kind:{kind}"));
                }
                consumed[i] = true;
                changed = true;
                i += 1;
                continue;
            }
            if !has_size_filter {
                let size = match norm[i].as_str() {
                    "grandes" | "pesados" | "pesado" | "grande" => Some("size:>10mb"),
                    "chicos" | "pequenos" | "pequeno" | "chico" => Some("size:<100kb"),
                    _ => None,
                };
                if let Some(size) = size {
                    if !filters.iter().any(|f| f == size) {
                        filters.push(size.to_string());
                    }
                    consumed[i] = true;
                    changed = true;
                    i += 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    // Palabras vacías: solo se descartan si hubo alguna reescritura, para no
    // alterar búsquedas literales normales ("carta de poder").
    let stopwords = [
        "de", "del", "la", "el", "los", "las", "un", "una", "unos", "unas", "en", "que", "con",
        "para", "por", "y", "o", "mi", "mis", "este", "esta", "estos", "estas", "mes", "ano",
        "archivos", "archivo", "algo", "sobre",
    ];
    let mut terms: Vec<String> = Vec::new();
    for (idx, token) in tokens.iter().enumerate() {
        if consumed[idx] {
            continue;
        }
        if changed && stopwords.contains(&norm[idx].as_str()) {
            continue;
        }
        if !terms.contains(token) {
            terms.push(token.clone());
        }
    }
    if !changed {
        return trimmed.to_string();
    }
    let mut out = filters;
    out.extend(terms);
    if out.is_empty() {
        trimmed.to_string()
    } else {
        out.join(" ")
    }
}

/// Reconoce frases de fecha desde `i`; devuelve el índice siguiente y el valor
/// para `fecha:`.
fn match_date_phrase(norm: &[String], i: usize, today: i64) -> Option<(usize, String)> {
    let (year, month, _) = split_ymd(today)?;
    let get = |offset: usize| norm.get(i + offset).map(String::as_str);
    if get(0) == Some("de") && get(1) == Some("este") && get(2) == Some("ano") {
        return Some((i + 3, format!("{year}")));
    }
    if get(0) == Some("este") && get(1) == Some("ano") {
        return Some((i + 2, format!("{year}")));
    }
    if (get(0) == Some("del") || get(0) == Some("el"))
        && get(1) == Some("ano")
        && get(2) == Some("pasado")
    {
        return Some((i + 3, format!("{}", year - 1)));
    }
    if get(0) == Some("ano") && get(1) == Some("pasado") {
        return Some((i + 2, format!("{}", year - 1)));
    }
    if get(0) == Some("de") && get(1) == Some("este") && get(2) == Some("mes") {
        return Some((i + 3, format!("{year:04}-{month:02}")));
    }
    if get(0) == Some("este") && get(1) == Some("mes") {
        return Some((i + 2, format!("{year:04}-{month:02}")));
    }
    if (get(0) == Some("del") || get(0) == Some("el"))
        && get(1) == Some("mes")
        && get(2) == Some("pasado")
    {
        let (py, pm) = if month == 1 {
            (year - 1, 12)
        } else {
            (year, month - 1)
        };
        return Some((i + 3, format!("{py:04}-{pm:02}")));
    }
    if get(0) == Some("mes") && get(1) == Some("pasado") {
        let (py, pm) = if month == 1 {
            (year - 1, 12)
        } else {
            (year, month - 1)
        };
        return Some((i + 2, format!("{py:04}-{pm:02}")));
    }
    if get(0) == Some("de") && get(1) == Some("hoy") {
        return Some((i + 2, format_date_ymd(today)));
    }
    if get(0) == Some("hoy") {
        return Some((i + 1, format_date_ymd(today)));
    }
    if get(0) == Some("de") && get(1) == Some("ayer") {
        let y = add_days(today, -1)?;
        return Some((i + 2, format_date_ymd(y)));
    }
    if get(0) == Some("ayer") {
        let y = add_days(today, -1)?;
        return Some((i + 1, format_date_ymd(y)));
    }
    if matches!(get(0), Some("ultimos") | Some("ultimas"))
        && let Some(n) = get(1)
        && let Ok(days) = n.parse::<i64>()
        && matches!(get(2), Some("dia") | Some("dias"))
    {
        let start = add_days(today, -days.clamp(1, 3650))?;
        return Some((i + 3, format!(">={}", format_date_ymd(start))));
    }
    None
}

/// Quita acentos comunes del español y normaliza a minúsculas.
pub fn strip_accents(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' => 'a',
            'é' | 'è' | 'ë' => 'e',
            'í' | 'ì' | 'ï' => 'i',
            'ó' | 'ò' | 'ö' => 'o',
            'ú' | 'ù' | 'ü' => 'u',
            'ñ' => 'n',
            _ => c,
        })
        .collect::<String>()
        .to_lowercase()
}

fn split_ymd(key: i64) -> Option<(i64, i64, i64)> {
    if !(19000101..=99991231).contains(&key) {
        return None;
    }
    Some((key / 10000, (key / 100) % 100, key % 100))
}

fn format_date_ymd(key: i64) -> String {
    let y = key / 10000;
    let m = (key / 100) % 100;
    let d = key % 100;
    format!("{y:04}-{m:02}-{d:02}")
}

/// Suma días a una fecha `YYYYMMDD` usando días desde la época (UTC).
pub fn add_days(key: i64, delta: i64) -> Option<i64> {
    let (y, m, d) = split_ymd(key)?;
    let days = days_from_civil(y, m, d) + delta;
    let (ny, nm, nd) = civil_from_days(days);
    Some(ny * 10000 + nm * 100 + nd)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: i64 = 20261218;

    #[test]
    fn plain_queries_are_untouched() {
        assert_eq!(rewrite_query("carta de poder", TODAY), "carta de poder");
        assert_eq!(rewrite_query("pago itti", TODAY), "pago itti");
        assert_eq!(rewrite_query("", TODAY), "");
    }

    #[test]
    fn type_words_become_kind_filters() {
        assert_eq!(rewrite_query("pdfs", TODAY), "kind:pdf");
        assert_eq!(
            rewrite_query("facturas pdf de itti de este año", TODAY),
            "kind:pdf fecha:2026 facturas itti"
        );
        assert_eq!(
            rewrite_query("mostrame fotos y videos de ayer", TODAY),
            "kind:imagen kind:video fecha:2026-12-17"
        );
    }

    #[test]
    fn date_phrases_work() {
        assert_eq!(
            rewrite_query("contratos de este mes", TODAY),
            "fecha:2026-12 contratos"
        );
        assert_eq!(
            rewrite_query("recibos del año pasado", TODAY),
            "fecha:2025 recibos"
        );
        assert_eq!(
            rewrite_query("archivos grandes de hoy", TODAY),
            "size:>10mb fecha:2026-12-18"
        );
        assert_eq!(rewrite_query("últimos 7 días", TODAY), "fecha:>=2026-12-11");
    }

    #[test]
    fn explicit_filters_are_not_duplicated() {
        assert_eq!(rewrite_query("kind:pdf pdf", TODAY), "kind:pdf pdf");
        assert_eq!(
            rewrite_query("fecha:2024 de este año", TODAY),
            "fecha:2024 de este año"
        );
    }

    #[test]
    fn date_arithmetic_handles_month_and_year_edges() {
        assert_eq!(add_days(20260101, -1), Some(20251231));
        assert_eq!(add_days(20240301, -1), Some(20240229));
        assert_eq!(add_days(20261218, -7), Some(20261211));
    }
}
