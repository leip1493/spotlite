use spotlite_core::query::parse;
use spotlite_core::score::score;

#[test]
fn empty_query_matches_everything_with_zero_score() {
    let q = parse("");
    assert_eq!(score(&q, "anything.txt", false), Some(0));
    assert_eq!(score(&q, "carpeta", true), Some(0));
}

#[test]
fn every_free_term_must_fuzzy_match_the_name() {
    let q = parse("spot lit");
    assert!(score(&q, "spotlite.exe", false).is_some());
    assert!(score(&parse("spot zzz"), "spotlite.exe", false).is_none());
    // fuzzy es subsecuencia, no requiere contigüidad
    assert!(score(&parse("sptlt"), "spotlite.exe", false).is_some());
}

#[test]
fn literal_requires_contiguous_substring() {
    let q = parse("'spot");
    assert!(score(&q, "My-Spot-Notes.txt", false).is_some());
    assert!(score(&q, "s p o t.txt", false).is_none());
}

#[test]
fn prefix_requires_name_to_start_with_it() {
    let q = parse("^plan");
    assert!(score(&q, "plan-2026.md", false).is_some());
    assert!(score(&q, "my-plan.md", false).is_none());
}

#[test]
fn ext_filter_checks_final_extension_case_insensitively_and_rejects_dirs() {
    let q = parse("ext:rs");
    assert!(score(&q, "main.RS", false).is_some());
    assert!(score(&q, "lib.tar.rs", false).is_some());
    assert!(score(&q, "main.rs.bak", false).is_none());
    assert!(score(&q, "Makefile", false).is_none());
    assert!(score(&q, "src", true).is_none());
}

#[test]
fn exclusion_rejects_any_name_containing_it() {
    let q = parse("!old");
    assert!(score(&q, "new.txt", false).is_some());
    assert!(score(&q, "OLD-notes.txt", false).is_none());
}

#[test]
fn dir_only_accepts_only_directories() {
    let q = parse("dir:");
    assert!(score(&q, "src", true).is_some());
    assert!(score(&q, "src.rs", false).is_none());
}

#[test]
fn dir_only_combines_with_free_terms() {
    let q = parse("dir: doc");
    assert!(score(&q, "documents", true).is_some());
    assert!(score(&q, "documents", false).is_none());
}

#[test]
fn ranking_tiers_exact_over_prefix_over_substring_over_fuzzy() {
    let q = parse("spot");
    let exact = score(&q, "spot", false).expect("exact");
    let prefix = score(&q, "spotlite", false).expect("prefix");
    let substring = score(&q, "my-spot-notes.txt", false).expect("substring");
    let fuzzy = score(&q, "sport", false).expect("fuzzy");
    assert!(exact > prefix, "exact={exact} prefix={prefix}");
    assert!(prefix > substring, "prefix={prefix} substring={substring}");
    assert!(substring > fuzzy, "substring={substring} fuzzy={fuzzy}");
}

#[test]
fn within_same_tier_shorter_name_wins_the_tie() {
    let q = parse("spot");
    let tight = score(&q, "my-spot", false).expect("tight");
    let loose = score(&q, "my-very-long-spot-file.txt", false).expect("loose");
    assert!(tight > loose, "tight={tight} loose={loose}");
}

#[test]
fn filters_combined_must_all_hold() {
    let q = parse("ext:md 'plan !draft");
    assert!(score(&q, "plan-2026.md", false).is_some());
    assert!(score(&q, "plan-draft.md", false).is_none());
    assert!(score(&q, "plan-2026.txt", false).is_none());
    assert!(score(&q, "other.md", false).is_none());
}
