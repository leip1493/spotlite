//! Cálculo puro de caracteres a resaltar en el nombre de un resultado.

/// Devuelve los índices de `char` (ordenados y sin repetir) de `name` que
/// coinciden con `query` como subsecuencia case-insensitive por término.
/// Se ignoran modificadores de query (`ext:`, `size:`, `!`, `>`, etc.) y se
/// aceptan prefijos de operador (`'` substring, `^` prefijo) sin el operador.
pub fn match_indices(name: &str, query: &str) -> Vec<usize> {
    let lower: Vec<char> = name
        .chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect();
    let mut matched = vec![false; lower.len()];

    for raw in query.split_whitespace() {
        if raw.contains(':') || raw.starts_with(['!', '>']) {
            continue;
        }
        let term = raw.trim_start_matches(['\'', '^']);
        if term.is_empty() {
            continue;
        }
        let mut cursor = 0usize;
        let mut positions = Vec::new();
        let mut all_found = true;
        for tc in term.chars() {
            let wanted = tc.to_lowercase().next().unwrap_or(tc);
            let mut found = false;
            while cursor < lower.len() {
                let current = lower[cursor];
                cursor += 1;
                if current == wanted {
                    positions.push(cursor - 1);
                    found = true;
                    break;
                }
            }
            if !found {
                all_found = false;
                break;
            }
        }
        if all_found {
            for p in positions {
                matched[p] = true;
            }
        }
    }

    matched
        .iter()
        .enumerate()
        .filter_map(|(i, &m)| m.then_some(i))
        .collect()
}

/// Devuelve la parte "padre" de `path` para mostrarla debajo del nombre.
/// Para rutas en la raíz de unidad conserva la barra (`C:\`), y para un
/// nombre sin separadores devuelve cadena vacía.
pub fn parent_dir(path: &str) -> &str {
    match path.rfind(['\\', '/']) {
        Some(i) => {
            let dir = &path[..i];
            if dir.is_empty() || dir.ends_with(':') {
                &path[..=i]
            } else {
                dir
            }
        }
        None => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_query_matches_nothing() {
        assert!(match_indices("main.rs", "").is_empty());
        assert!(match_indices("main.rs", "   ").is_empty());
    }

    #[test]
    fn contiguous_prefix_matches_leading_chars() {
        assert_eq!(match_indices("main.rs", "main"), vec![0, 1, 2, 3]);
    }

    #[test]
    fn fuzzy_subsequence_matches_non_contiguous_chars() {
        assert_eq!(match_indices("main.rs", "mrs"), vec![0, 5, 6]);
    }

    #[test]
    fn matching_is_case_insensitive() {
        assert_eq!(match_indices("Main.RS", "mr"), vec![0, 5]);
    }

    #[test]
    fn multiple_terms_accumulate_sorted_unique_indices() {
        assert_eq!(match_indices("main.rs", "main rs"), vec![0, 1, 2, 3, 5, 6]);
    }

    #[test]
    fn unmatched_term_contributes_nothing() {
        assert!(match_indices("main.rs", "zzz").is_empty());
        assert_eq!(match_indices("main.rs", "zzz ma"), vec![0, 1]);
    }

    #[test]
    fn unicode_names_match_by_char_index() {
        assert_eq!(match_indices("año.txt", "ñ"), vec![1]);
        assert_eq!(match_indices("AÑO.TXT", "ño"), vec![1, 2]);
    }

    #[test]
    fn query_modifiers_are_ignored_for_highlighting() {
        assert!(match_indices("main.rs", "ext:rs").is_empty());
        assert!(match_indices("main.rs", "!main").is_empty());
        assert_eq!(match_indices("main.rs", "'main"), vec![0, 1, 2, 3]);
        assert_eq!(match_indices("main.rs", "^ma"), vec![0, 1]);
    }

    #[test]
    fn repeated_chars_and_duplicate_terms_are_deduplicated() {
        assert_eq!(match_indices("banana", "aa"), vec![1, 3]);
        assert_eq!(match_indices("banana", "a aa"), vec![1, 3]);
    }

    #[test]
    fn parent_dir_extracts_directory_part() {
        assert_eq!(
            parent_dir(r"C:\Users\User\proyecto\main.rs"),
            r"C:\Users\User\proyecto"
        );
        assert_eq!(parent_dir("C:/a/b.txt"), "C:/a");
        assert_eq!(parent_dir(r"C:\main.rs"), r"C:\");
        assert_eq!(parent_dir(r"C:\"), r"C:\");
        assert_eq!(parent_dir("archivo.txt"), "");
    }
}
