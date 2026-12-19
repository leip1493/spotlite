use spotlite_core::query::{Query, parse};

#[test]
fn empty_or_blank_input_is_an_empty_query() {
    assert!(parse("").is_empty());
    assert!(parse("   \t ").is_empty());
    assert_eq!(parse(""), Query::default());
}

#[test]
fn plain_words_become_lowercase_fuzzy_terms() {
    let q = parse("  Repo  SPOT ");
    assert_eq!(q.terms, vec!["repo", "spot"]);
    assert!(!q.is_empty());
}

#[test]
fn ext_filter_takes_lists_and_strips_leading_dots() {
    let q = parse("ext:.RS;toml,md");
    assert_eq!(q.exts, vec!["rs", "toml", "md"]);
    assert!(q.terms.is_empty());
}

#[test]
fn literal_and_prefix_operators_are_recognized() {
    let q = parse("'Spot ^Plan");
    assert_eq!(q.literals, vec!["spot"]);
    assert_eq!(q.prefixes, vec!["plan"]);
}

#[test]
fn bang_prefix_becomes_exclusion() {
    let q = parse("Factura !Old");
    assert_eq!(q.terms, vec!["factura"]);
    assert_eq!(q.excludes, vec!["old"]);
}

#[test]
fn dir_flag_is_parsed() {
    assert!(parse("dir:").dir_only);
    assert!(!parse("carpeta").dir_only);
}

#[test]
fn bare_operators_contribute_nothing() {
    let q = parse("ext: ' ^ !");
    assert!(q.terms.is_empty());
    assert!(q.exts.is_empty());
    assert!(q.literals.is_empty());
    assert!(q.prefixes.is_empty());
    assert!(q.excludes.is_empty());
    assert!(!q.dir_only);
    assert!(q.is_empty());
    // dir: solo ya filtra, por lo tanto la query no está vacía
    assert!(!parse("dir:").is_empty());
}

#[test]
fn operator_prefixes_and_extensions_are_lowercased() {
    let q = parse("EXT:RS 'Lit ^Pre !EX");
    assert_eq!(q.exts, vec!["rs"]);
    assert_eq!(q.literals, vec!["lit"]);
    assert_eq!(q.prefixes, vec!["pre"]);
    assert_eq!(q.excludes, vec!["ex"]);
}
