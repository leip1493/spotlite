//! Scoring y tiers de ranking.
//!
//! Formato del score (u64, mayor es mejor):
//! `[tier_sum: bits 63..40][fuzzy_sum: bits 39..10][tie por longitud: bits 9..0]`
//!
//! Cada término libre aporta, de mayor a menor:
//! - nombre exacto (`TIER_NAME_EXACT = 5`), prefijo (`4`), subcadena (`3`);
//! - si no aparece literalmente en el nombre pero sí en el directorio padre
//!   relativo a la raíz indexada: prefijo de componente (`TIER_PATH_PREFIX = 2`)
//!   o subcadena (`TIER_PATH_SUBSTRING = 1`);
//! - fuzzy sobre el nombre (`TIER_FUZZY = 0`), que además suma su score de
//!   nucleo-matcher en `fuzzy_sum`.
//!
//! Un literal de path siempre gana a un fuzzy de nombre, y cualquier match de
//! nombre gana a un match de path. Los operadores (`'`, `^`, `!`, `ext:` y
//! `dir:`) miran solo el nombre.

use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::query::Query;

pub const TIER_FUZZY: u8 = 0;
pub const TIER_PATH_SUBSTRING: u8 = 1;
pub const TIER_PATH_PREFIX: u8 = 2;
pub const TIER_NAME_SUBSTRING: u8 = 3;
pub const TIER_NAME_PREFIX: u8 = 4;
pub const TIER_NAME_EXACT: u8 = 5;

/// Si el término (minúsculas) aparece literalmente en el nombre (minúsculas),
/// devuelve su tier de nombre; `None` significa que no hay match literal.
pub fn literal_tier(term_lower: &str, name_lower: &str) -> Option<u8> {
    if name_lower == term_lower {
        Some(TIER_NAME_EXACT)
    } else if name_lower.starts_with(term_lower) {
        Some(TIER_NAME_PREFIX)
    } else if name_lower.contains(term_lower) {
        Some(TIER_NAME_SUBSTRING)
    } else {
        None
    }
}

/// Tier de un término contra el path relativo del directorio padre
/// (`parent_rel_lower`, minúsculas, separador `\` o `/`).
pub fn path_tier(term_lower: &str, parent_rel_lower: &str) -> Option<u8> {
    if term_lower.is_empty() || parent_rel_lower.is_empty() {
        return None;
    }
    if component_starts_with(parent_rel_lower, term_lower) {
        Some(TIER_PATH_PREFIX)
    } else if parent_rel_lower.contains(term_lower) {
        Some(TIER_PATH_SUBSTRING)
    } else {
        None
    }
}

/// ¿Algún componente de `haystack` empieza con `needle`?
fn component_starts_with(haystack: &str, needle: &str) -> bool {
    if haystack.starts_with(needle) {
        return true;
    }
    let bytes = haystack.as_bytes();
    let mut from = 0usize;
    while let Some(pos) = haystack[from..].find(needle) {
        let abs = from + pos;
        if abs > 0
            && let Some(prev) = abs.checked_sub(1)
            && (bytes[prev] == b'\\' || bytes[prev] == b'/')
        {
            return true;
        }
        from = abs + 1;
        while from < haystack.len() && !haystack.is_char_boundary(from) {
            from += 1;
        }
        if from >= haystack.len() {
            break;
        }
    }
    false
}

/// Puntúa `name` contra `query`; `None` si no cumple todos los términos/filtros.
/// Una query vacía matchea todo con score 0.
pub fn score(query: &Query, name: &str, is_dir: bool) -> Option<u64> {
    score_in(query, name, None, is_dir)
}

/// Como [`score`], pero un término libre que no aparece en el nombre puede
/// matchear el path relativo del directorio padre (`parent_rel_lower`, ya en
/// minúsculas y sin la raíz indexada). `None` = sin información de path.
pub fn score_in(
    query: &Query,
    name: &str,
    parent_rel_lower: Option<&str>,
    is_dir: bool,
) -> Option<u64> {
    if query.is_empty() {
        return Some(0);
    }
    if query.dir_only && !is_dir {
        return None;
    }
    let name_lower = name.to_lowercase();
    if !query.exts.is_empty() {
        if is_dir {
            return None;
        }
        let ext = extension_of(&name_lower)?;
        if !query.exts.iter().any(|e| e == ext) {
            return None;
        }
    }
    for x in &query.excludes {
        if name_lower.contains(x.as_str()) {
            return None;
        }
    }
    for l in &query.literals {
        if !name_lower.contains(l.as_str()) {
            return None;
        }
    }
    for p in &query.prefixes {
        if !name_lower.starts_with(p.as_str()) {
            return None;
        }
    }

    let mut tier_sum: u64 = 0;
    let mut fuzzy_sum: u64 = 0;
    if !query.terms.is_empty() {
        let mut matcher = Matcher::new(Config::DEFAULT);
        let mut buf = Vec::new();
        for t in &query.terms {
            if let Some(tier) = literal_tier(t, &name_lower) {
                tier_sum += tier as u64;
                continue;
            }
            if let Some(parent) = parent_rel_lower
                && let Some(tier) = path_tier(t, parent)
            {
                tier_sum += tier as u64;
                continue;
            }
            let pat = Pattern::parse(t, CaseMatching::Ignore, Normalization::Never);
            let s = pat.score(Utf32Str::new(name, &mut buf), &mut matcher)?;
            fuzzy_sum = fuzzy_sum.saturating_add(s as u64);
        }
    }

    let tie = 1023 - (name.chars().count().min(1023) as u64);
    let fuzzy = fuzzy_sum.min((1 << 30) - 1);
    Some((tier_sum << 40) | (fuzzy << 10) | tie)
}

fn extension_of(name_lower: &str) -> Option<&str> {
    let i = name_lower.rfind('.')?;
    if i == 0 {
        return None;
    }
    Some(&name_lower[i + 1..])
}
