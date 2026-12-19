//! Parser de la query estilo Spotlight.
//!
//! Sintaxis (tokens separados por espacios, todo case-insensitive):
//! - `palabra`      término fuzzy (subsecuencia)
//! - `'texto`       subcadena contigua exacta
//! - `^texto`       prefijo del nombre
//! - `!texto`       exclusión (el nombre no debe contenerlo)
//! - `ext:rs;toml`  filtra por extensión final (lista `;` o `,`)
//! - `dir:`         solo directorios
//! - `kind:pdf`     familia por tipo (`imagen`, `texto`, `documento`, `video`,
//!   `audio`, `carpeta`, `app`, `otros`; alias `dir`/`doc`/`image`...)
//! - `size:>1mb`    tamaño (`>`, `>=`, `<`, `<=`, `=`, o rango `1mb..5mb`)
//! - `fecha:2025`   fecha de modificación (año, `YYYY-MM`, `YYYY-MM-DD`, con
//!   `>`, `>=`, `<`, `<=`, `=` opcionales)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pdf,
    Imagen,
    Texto,
    Documento,
    Video,
    Audio,
    Carpeta,
    App,
    Otros,
}

impl Kind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pdf" => Some(Self::Pdf),
            "imagen" | "image" | "photo" | "foto" => Some(Self::Imagen),
            "texto" | "text" => Some(Self::Texto),
            "documento" | "doc" => Some(Self::Documento),
            "video" => Some(Self::Video),
            "audio" => Some(Self::Audio),
            "carpeta" | "dir" | "folder" => Some(Self::Carpeta),
            "app" | "aplicacion" | "application" => Some(Self::App),
            "otros" | "other" => Some(Self::Otros),
            _ => None,
        }
    }

    fn extension_matches(self, ext: &str) -> bool {
        match self {
            Self::Pdf => ext == "pdf",
            Self::Imagen => matches!(ext, "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "svg"),
            Self::Texto => matches!(
                ext,
                "txt"
                    | "md"
                    | "rs"
                    | "py"
                    | "toml"
                    | "json"
                    | "html"
                    | "css"
                    | "js"
                    | "ts"
                    | "bat"
                    | "sh"
                    | "yaml"
                    | "yml"
            ),
            Self::Documento => {
                matches!(
                    ext,
                    "doc" | "docx" | "odt" | "rtf" | "xls" | "xlsx" | "ppt" | "pptx"
                )
            }
            Self::Video => matches!(ext, "mp4" | "mkv" | "avi" | "mov" | "webm"),
            Self::Audio => matches!(ext, "mp3" | "wav" | "flac" | "ogg" | "m4a"),
            Self::Carpeta | Self::App | Self::Otros => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeCond {
    Greater(u64),
    GreaterEq(u64),
    Less(u64),
    LessEq(u64),
    Equal(u64),
    Range(u64, u64),
}

impl SizeCond {
    pub fn matches(self, size: u64) -> bool {
        match self {
            Self::Greater(v) => size > v,
            Self::GreaterEq(v) => size >= v,
            Self::Less(v) => size < v,
            Self::LessEq(v) => size <= v,
            Self::Equal(v) => size == v,
            Self::Range(lo, hi) => size >= lo && size <= hi,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateOp {
    Eq,
    Gt,
    Ge,
    Lt,
    Le,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateCond {
    pub op: DateOp,
    /// Primer día del rango en formato `YYYYMMDD` (inclusive).
    pub lo: i64,
    /// Último día del rango en formato `YYYYMMDD` (inclusive).
    pub hi: i64,
}

impl DateCond {
    pub fn matches(self, day: i64) -> bool {
        match self.op {
            DateOp::Eq => day >= self.lo && day <= self.hi,
            DateOp::Gt => day > self.hi,
            DateOp::Ge => day >= self.lo,
            DateOp::Lt => day < self.lo,
            DateOp::Le => day <= self.hi,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub terms: Vec<String>,
    pub literals: Vec<String>,
    pub prefixes: Vec<String>,
    pub excludes: Vec<String>,
    pub exts: Vec<String>,
    pub kinds: Vec<Kind>,
    pub sizes: Vec<SizeCond>,
    pub dates: Vec<DateCond>,
    pub dir_only: bool,
}

impl Query {
    /// Una query sin ningún término ni filtro.
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
            && self.literals.is_empty()
            && self.prefixes.is_empty()
            && self.excludes.is_empty()
            && self.exts.is_empty()
            && self.kinds.is_empty()
            && self.sizes.is_empty()
            && self.dates.is_empty()
            && !self.dir_only
    }
}

pub fn parse(input: &str) -> Query {
    let mut q = Query::default();
    for token in input.split_whitespace() {
        let lower = token.to_lowercase();
        if lower == "dir:" {
            q.dir_only = true;
            continue;
        }
        if let Some(rest) = lower.strip_prefix("ext:") {
            q.exts.extend(
                rest.split([';', ','])
                    .map(|e| e.trim_start_matches('.').to_string())
                    .filter(|e| !e.is_empty()),
            );
            continue;
        }
        if let Some(rest) = lower.strip_prefix("kind:") {
            if let Some(kind) = Kind::parse(rest) {
                q.kinds.push(kind);
                continue;
            }
            q.terms.push(lower);
            continue;
        }
        if let Some(rest) = lower.strip_prefix("size:") {
            if let Some(cond) = parse_size_cond(rest) {
                q.sizes.push(cond);
                continue;
            }
            q.terms.push(lower);
            continue;
        }
        if let Some(rest) = lower.strip_prefix("fecha:") {
            if let Some(cond) = parse_date_cond(rest) {
                q.dates.push(cond);
                continue;
            }
            q.terms.push(lower);
            continue;
        }
        if let Some(rest) = lower.strip_prefix('\'') {
            if !rest.is_empty() {
                q.literals.push(rest.to_string());
            }
            continue;
        }
        if let Some(rest) = lower.strip_prefix('^') {
            if !rest.is_empty() {
                q.prefixes.push(rest.to_string());
            }
            continue;
        }
        if let Some(rest) = lower.strip_prefix('!') {
            if !rest.is_empty() {
                q.excludes.push(rest.to_string());
            }
            continue;
        }
        q.terms.push(lower);
    }
    q
}

fn parse_size_unit(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (num, unit) = text.split_at(split);
    if num.is_empty() {
        return None;
    }
    let value: f64 = num.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let mult: f64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "kb" | "k" => 1024.0,
        "mb" | "m" => 1024.0 * 1024.0,
        "gb" | "g" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((value * mult) as u64)
}

fn parse_size_cond(rest: &str) -> Option<SizeCond> {
    let text = rest.trim();
    if let Some((a, b)) = text.split_once("..") {
        let lo = parse_size_unit(a)?;
        let hi = parse_size_unit(b)?;
        return Some(SizeCond::Range(lo.min(hi), lo.max(hi)));
    }
    let (op, num) = if let Some(v) = text.strip_prefix(">=") {
        (">=", v)
    } else if let Some(v) = text.strip_prefix("<=") {
        ("<=", v)
    } else if let Some(v) = text.strip_prefix('>') {
        (">", v)
    } else if let Some(v) = text.strip_prefix('<') {
        ("<", v)
    } else if let Some(v) = text.strip_prefix('=') {
        ("=", v)
    } else {
        ("=", text)
    };
    let value = parse_size_unit(num)?;
    Some(match op {
        ">=" => SizeCond::GreaterEq(value),
        "<=" => SizeCond::LessEq(value),
        ">" => SizeCond::Greater(value),
        "<" => SizeCond::Less(value),
        _ => SizeCond::Equal(value),
    })
}

fn parse_date_cond(rest: &str) -> Option<DateCond> {
    let text = rest.trim();
    let (op, date) = if let Some(v) = text.strip_prefix(">=") {
        (DateOp::Ge, v)
    } else if let Some(v) = text.strip_prefix("<=") {
        (DateOp::Le, v)
    } else if let Some(v) = text.strip_prefix('>') {
        (DateOp::Gt, v)
    } else if let Some(v) = text.strip_prefix('<') {
        (DateOp::Lt, v)
    } else if let Some(v) = text.strip_prefix('=') {
        (DateOp::Eq, v)
    } else {
        (DateOp::Eq, text)
    };
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    if !(1900..=9999).contains(&year) {
        return None;
    }
    let month_part = parts.next();
    let day_part = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let (lo, hi) = match (month_part, day_part) {
        (None, None) => (year * 10000 + 101, year * 10000 + 1231),
        (Some(m), None) => {
            let month: i64 = m.parse().ok()?;
            if !(1..=12).contains(&month) {
                return None;
            }
            (
                year * 10000 + month * 100 + 1,
                year * 10000 + month * 100 + 31,
            )
        }
        (Some(m), Some(d)) => {
            let month: i64 = m.parse().ok()?;
            let day: i64 = d.parse().ok()?;
            if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
                return None;
            }
            let key = year * 10000 + month * 100 + day;
            (key, key)
        }
        (None, Some(_)) => return None,
    };
    Some(DateCond { op, lo, hi })
}

/// Extensión final en minúsculas (sin el punto) de un nombre de archivo.
fn extension_of(name: &str) -> &str {
    match name.rfind('.') {
        Some(idx) if idx > 0 => &name[idx + 1..],
        _ => "",
    }
}

fn is_apps_folder_path(path: &str) -> bool {
    path.len() >= 16 && path[..16].eq_ignore_ascii_case("shell:AppsFolder")
}

fn extension_kind(ext: &str) -> Option<Kind> {
    [
        Kind::Pdf,
        Kind::Imagen,
        Kind::Texto,
        Kind::Documento,
        Kind::Video,
        Kind::Audio,
    ]
    .into_iter()
    .find(|kind| (*kind).extension_matches(ext))
}

/// Familia de una entrada según directorio/app/extensión (para `kind:`).
pub fn kind_of(is_dir: bool, name: &str, path: &str) -> Kind {
    if is_dir {
        return Kind::Carpeta;
    }
    if is_apps_folder_path(path) {
        return Kind::App;
    }
    let ext = extension_of(name).to_ascii_lowercase();
    extension_kind(&ext).unwrap_or(Kind::Otros)
}

/// Convierte segundos unix (UTC) a `YYYYMMDD`; `None` si es 0/desconocido.
pub fn unix_to_yyyymmdd(secs: u64) -> Option<i64> {
    if secs == 0 {
        return None;
    }
    let days = (secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    Some(year * 10000 + month * 100 + day)
}

/// Aplica los filtros de metadatos (`kind:`, `size:`, `fecha:`) de `query`.
/// No mira `exts`, `dir:` ni los términos de nombre (eso lo hace el índice).
pub fn matches_metadata(
    query: &Query,
    is_dir: bool,
    name: &str,
    path: &str,
    size: u64,
    mtime: u64,
) -> bool {
    if !query.kinds.is_empty() {
        let kind = kind_of(is_dir, name, path);
        if !query.kinds.contains(&kind) {
            return false;
        }
    }
    if !query.sizes.is_empty() {
        if is_dir {
            return false;
        }
        if !query.sizes.iter().all(|cond| cond.matches(size)) {
            return false;
        }
    }
    if !query.dates.is_empty() {
        let Some(day) = unix_to_yyyymmdd(mtime) else {
            return false;
        };
        if !query.dates.iter().all(|cond| cond.matches(day)) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kind_aliases_and_unknown_kind_becomes_term() {
        let q = parse("kind:PDF kind:image kind:doc kind:carpeta kind:foo");
        assert_eq!(
            q.kinds,
            vec![Kind::Pdf, Kind::Imagen, Kind::Documento, Kind::Carpeta]
        );
        assert_eq!(q.terms, vec!["kind:foo"]);
    }

    #[test]
    fn parses_size_units_operators_and_ranges() {
        let q = parse("size:>1mb size:<=300kb size:>=1gb size:<2KB size:1mb..5mb size:foo");
        assert_eq!(
            q.sizes,
            vec![
                SizeCond::Greater(1_048_576),
                SizeCond::LessEq(307_200),
                SizeCond::GreaterEq(1_073_741_824),
                SizeCond::Less(2_048),
                SizeCond::Range(1_048_576, 5_242_880),
            ]
        );
        assert_eq!(q.terms, vec!["size:foo"]);
    }

    #[test]
    fn parses_dates_year_month_day_and_ops() {
        let q = parse(
            "fecha:2025 fecha:>2025-03-01 fecha:<=2026-05 fecha:<2024 fecha:2025-12-31 fecha:nope",
        );
        assert_eq!(
            q.dates,
            vec![
                DateCond {
                    op: DateOp::Eq,
                    lo: 20250101,
                    hi: 20251231
                },
                DateCond {
                    op: DateOp::Gt,
                    lo: 20250301,
                    hi: 20250301
                },
                DateCond {
                    op: DateOp::Le,
                    lo: 20260501,
                    hi: 20260531
                },
                DateCond {
                    op: DateOp::Lt,
                    lo: 20240101,
                    hi: 20241231
                },
                DateCond {
                    op: DateOp::Eq,
                    lo: 20251231,
                    hi: 20251231
                },
            ]
        );
        assert_eq!(q.terms, vec!["fecha:nope"]);
    }

    #[test]
    fn kind_matching_covers_dir_app_and_extensions() {
        assert_eq!(
            kind_of(true, "Pagos ITTI", r"C:\docs\Pagos ITTI"),
            Kind::Carpeta
        );
        assert_eq!(
            kind_of(false, "Spotify", r"shell:AppsFolder\SpotifyAB!Spotify"),
            Kind::App
        );
        assert_eq!(kind_of(false, "foto.JPG", r"C:\foto.JPG"), Kind::Imagen);
        assert_eq!(kind_of(false, "notas.rs", r"C:\notas.rs"), Kind::Texto);
        assert_eq!(kind_of(false, "algo.bin", r"C:\algo.bin"), Kind::Otros);
    }

    #[test]
    fn metadata_filters_combine_kind_size_and_date() {
        let q = parse("kind:pdf size:>1mb fecha:2025");
        let mtime_2025 = 1_735_689_600; // 2025-01-01 UTC
        assert!(matches_metadata(
            &q,
            false,
            "factura.pdf",
            r"C:\factura.pdf",
            2_000_000,
            mtime_2025
        ));
        assert!(!matches_metadata(
            &q,
            false,
            "factura.pdf",
            r"C:\factura.pdf",
            500_000,
            mtime_2025
        ));
        assert!(!matches_metadata(
            &q,
            false,
            "factura.pdf",
            r"C:\factura.pdf",
            2_000_000,
            mtime_2025 + 400 * 86_400
        ));
        assert!(!matches_metadata(
            &q,
            true,
            "Pagos",
            r"C:\Pagos",
            2_000_000,
            mtime_2025
        ));
    }

    #[test]
    fn size_filter_rejects_dirs_and_date_unknown_mtime() {
        let q = parse("size:>1kb");
        assert!(!matches_metadata(
            &q,
            true,
            "dir",
            r"C:\dir",
            0,
            1_735_689_600
        ));
        let q = parse("fecha:>2020");
        assert!(!matches_metadata(&q, false, "x.txt", r"C:\x.txt", 1, 0));
    }

    #[test]
    fn unix_dates_convert_correctly() {
        assert_eq!(unix_to_yyyymmdd(0), None);
        assert_eq!(unix_to_yyyymmdd(1_735_689_600), Some(20250101));
        assert_eq!(unix_to_yyyymmdd(1_735_689_600 + 86_400), Some(20250102));
        assert_eq!(unix_to_yyyymmdd(1_756_684_800), Some(20250901));
    }

    #[test]
    fn is_empty_considers_metadata_filters() {
        assert!(parse("").is_empty());
        assert!(!parse("kind:pdf").is_empty());
        assert!(!parse("size:>1kb").is_empty());
        assert!(!parse("fecha:2025").is_empty());
    }
}
