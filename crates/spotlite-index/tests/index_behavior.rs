use spotlite_core::entry::Entry;
use spotlite_index::{Hit, Index};

fn e(path: &str, is_dir: bool, file_id: u64) -> Entry {
    Entry::from_path(path, is_dir, if is_dir { 0 } else { 10 }, 100, file_id)
}

#[test]
fn empty_index_has_no_entries_and_no_hits() {
    let idx = Index::new();
    assert_eq!(idx.len(), 0);
    assert!(idx.is_empty());
    assert!(idx.entries().is_empty());
    let hits: Vec<Hit> = idx.search("anything", 10);
    assert!(hits.is_empty());
    assert_eq!(Index::default().len(), 0);
}

#[test]
fn upsert_then_search_orders_by_tier() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\docs\\report", false, 1));
    idx.upsert(e("C:\\docs\\report_2024.pdf", false, 2));
    idx.upsert(e("C:\\docs\\my_report.txt", false, 3));
    idx.upsert(e("C:\\docs\\r_e_p_o_r_t.txt", false, 4));
    idx.upsert(e("C:\\docs\\zzz.txt", false, 5));
    assert_eq!(idx.len(), 5);
    assert!(!idx.is_empty());

    let hits = idx.search("report", 10);
    let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "report",
            "report_2024.pdf",
            "my_report.txt",
            "r_e_p_o_r_t.txt"
        ]
    );
    assert!(hits.windows(2).all(|w| w[0].score > w[1].score));
    assert_eq!(hits[0].path, "C:\\docs\\report");
    assert_eq!(hits[0].file_id, 1);
    assert!(!hits[0].is_dir);

    let paths: Vec<String> = idx.entries().into_iter().map(|en| en.path).collect();
    assert_eq!(
        paths,
        [
            "C:\\docs\\my_report.txt",
            "C:\\docs\\r_e_p_o_r_t.txt",
            "C:\\docs\\report",
            "C:\\docs\\report_2024.pdf",
            "C:\\docs\\zzz.txt",
        ]
    );
}

#[test]
fn search_respects_limit_and_breaks_ties_by_path() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\b\\alpha.txt", false, 1));
    idx.upsert(e("C:\\a\\alpha.txt", false, 2));
    idx.upsert(e("C:\\c\\alpha.txt", false, 3));
    idx.upsert(e("C:\\a\\topic_alpha.md", false, 4));
    idx.upsert(e("C:\\a\\beta.txt", false, 5));

    let hits = idx.search("alpha", 2);
    let paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
    assert_eq!(paths, ["C:\\a\\alpha.txt", "C:\\b\\alpha.txt"]);

    let all = idx.search("alpha", 10);
    let paths: Vec<&str> = all.iter().map(|h| h.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "C:\\a\\alpha.txt",
            "C:\\b\\alpha.txt",
            "C:\\c\\alpha.txt",
            "C:\\a\\topic_alpha.md",
        ]
    );
    assert_eq!(all[0].score, all[1].score);

    assert!(idx.search("alpha", 0).is_empty());

    let everything = idx.search("", 10);
    assert_eq!(everything.len(), 5);
    assert!(everything.iter().all(|h| h.score == 0));
    let mut sorted = everything
        .iter()
        .map(|h| h.path.clone())
        .collect::<Vec<_>>();
    sorted.sort();
    let got: Vec<String> = everything.into_iter().map(|h| h.path).collect();
    assert_eq!(got, sorted);
    assert_eq!(idx.search("", 2).len(), 2);
}

#[test]
fn upsert_with_same_file_id_updates_entry_in_place() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\docs\\oldname.txt", false, 42));
    idx.upsert(e("C:\\docs\\newname.txt", false, 42));
    assert_eq!(idx.len(), 1);
    assert!(idx.search("oldname", 10).is_empty());
    let hits = idx.search("newname", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "C:\\docs\\newname.txt");
    assert_eq!(hits[0].name, "newname.txt");
    assert_eq!(hits[0].file_id, 42);

    let updated = Entry::from_path("C:\\docs\\newname.txt", false, 999, 555, 42);
    idx.upsert(updated.clone());
    assert_eq!(idx.len(), 1);
    assert_eq!(idx.entries(), vec![updated]);
}

#[test]
fn upsert_with_file_id_zero_dedupes_by_path() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\docs\\a.txt", false, 0));
    idx.upsert(Entry::from_path("C:\\docs\\a.txt", false, 77, 20, 0));
    assert_eq!(idx.len(), 1);
    let entries = idx.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].size, 77);
    assert_eq!(entries[0].file_id, 0);

    idx.upsert(e("C:\\docs\\b.txt", false, 0));
    assert_eq!(idx.len(), 2);
}

#[test]
fn remove_file_id_removes_entry_and_reports_whether_it_existed() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\docs\\a.txt", false, 1));
    idx.upsert(e("C:\\docs\\b.txt", false, 2));
    assert!(idx.remove_file_id(1));
    assert_eq!(idx.len(), 1);
    assert!(!idx.is_empty());
    assert!(!idx.remove_file_id(1));
    assert!(!idx.remove_file_id(999));
    assert!(!idx.remove_file_id(0));
    assert!(idx.search("a.txt", 10).is_empty());
    let left = idx.entries();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].path, "C:\\docs\\b.txt");
    assert_eq!(left[0].file_id, 2);
    assert!(idx.remove_file_id(2));
    assert!(idx.is_empty());
    assert!(idx.entries().is_empty());
}

#[test]
fn remove_directory_id_removes_its_descendants_only() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\docs", true, 10));
    idx.upsert(e("C:\\docs\\a.txt", false, 11));
    idx.upsert(e("C:\\docs\\sub", true, 12));
    idx.upsert(e("C:\\docs\\sub\\b.txt", false, 13));
    idx.upsert(e("C:\\docs\\unknown.dat", false, 0));
    idx.upsert(e("C:\\docs2\\c.txt", false, 14));
    idx.upsert(e("C:\\file.txt", false, 15));
    assert_eq!(idx.len(), 7);

    assert!(idx.remove_file_id(10));
    assert_eq!(idx.len(), 2);
    let paths: Vec<String> = idx.entries().into_iter().map(|x| x.path).collect();
    assert_eq!(paths, ["C:\\docs2\\c.txt", "C:\\file.txt"]);
    assert!(!idx.remove_file_id(11));
    assert!(!idx.remove_file_id(12));
    assert!(!idx.remove_file_id(13));
}

#[test]
fn rename_file_id_updates_path_and_name() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\docs\\old.txt", false, 7));
    idx.upsert(e("C:\\docs\\other.txt", false, 8));

    assert!(idx.rename_file_id(7, "C:\\docs\\new.md"));
    assert_eq!(idx.len(), 2);
    assert!(idx.search("old", 10).is_empty());
    let hits = idx.search("new.md", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "C:\\docs\\new.md");
    assert_eq!(hits[0].name, "new.md");
    assert_eq!(hits[0].file_id, 7);

    assert!(!idx.rename_file_id(999, "C:\\x"));
    assert!(!idx.rename_file_id(0, "C:\\x"));

    let entries = idx.entries();
    let paths: Vec<&str> = entries.iter().map(|x| x.path.as_str()).collect();
    assert_eq!(paths, ["C:\\docs\\new.md", "C:\\docs\\other.txt"]);

    // La ruta nueva se normaliza (sin separador final).
    assert!(idx.rename_file_id(7, "C:\\docs\\renamed.txt\\"));
    let hits = idx.search("renamed", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "C:\\docs\\renamed.txt");
    assert_eq!(hits[0].name, "renamed.txt");
    let stored = idx.entries().into_iter().find(|x| x.file_id == 7).unwrap();
    assert_eq!(stored.name, "renamed.txt");
    assert_eq!(stored.size, 10);
}

#[test]
fn rename_directory_id_rewrites_descendant_paths() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\docs", true, 10));
    idx.upsert(e("C:\\docs\\a.txt", false, 11));
    idx.upsert(e("C:\\docs\\sub", true, 12));
    idx.upsert(e("C:\\docs\\sub\\b.txt", false, 13));
    idx.upsert(e("C:\\docs\\loose.dat", false, 0));
    idx.upsert(e("C:\\docs2\\c.txt", false, 14));

    assert!(idx.rename_file_id(10, "C:\\archive"));
    let entries = idx.entries();
    let pairs: Vec<(&str, &str)> = entries
        .iter()
        .map(|x| (x.path.as_str(), x.name.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("C:\\archive", "archive"),
            ("C:\\archive\\a.txt", "a.txt"),
            ("C:\\archive\\loose.dat", "loose.dat"),
            ("C:\\archive\\sub", "sub"),
            ("C:\\archive\\sub\\b.txt", "b.txt"),
            ("C:\\docs2\\c.txt", "c.txt"),
        ]
    );
    assert_eq!(idx.len(), 6);

    let hits = idx.search("loose", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "C:\\archive\\loose.dat");

    let b_hits = idx.search("b.txt", 10);
    assert!(
        b_hits
            .iter()
            .any(|h| h.file_id == 13 && h.path == "C:\\archive\\sub\\b.txt")
    );

    // El descendiente sin file_id sigue deduplicando por su path nuevo.
    idx.upsert(Entry::from_path("C:\\archive\\loose.dat", false, 500, 1, 0));
    assert_eq!(idx.len(), 6);
    assert_eq!(
        idx.entries()
            .into_iter()
            .find(|x| x.file_id == 0)
            .unwrap()
            .size,
        500
    );
    // La ruta vieja ya no deduplica.
    idx.upsert(e("C:\\docs\\loose.dat", false, 0));
    assert_eq!(idx.len(), 7);

    let dirs = idx.search("dir: archive", 10);
    assert_eq!(dirs.len(), 1);
    assert!(dirs[0].is_dir);
}

#[test]
fn apply_dispatches_delta_variants() {
    use spotlite_core::delta::Delta;
    let mut idx = Index::new();
    assert!(idx.apply(&Delta::Upsert(e("C:\\a\\one.txt", false, 1))));
    assert!(idx.apply(&Delta::Upsert(e("C:\\a\\two.txt", false, 2))));
    assert_eq!(idx.len(), 2);

    assert!(idx.apply(&Delta::Rename {
        file_id: 1,
        new_path: "C:\\a\\uno.txt".into(),
    }));
    let hits = idx.search("uno", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].file_id, 1);

    assert!(idx.apply(&Delta::Remove { file_id: 2 }));
    assert_eq!(idx.len(), 1);
    assert!(!idx.apply(&Delta::Remove { file_id: 2 }));
    assert!(!idx.apply(&Delta::Rename {
        file_id: 2,
        new_path: "C:\\a\\missing.txt".into(),
    }));

    assert!(idx.apply(&Delta::Upsert(e("C:\\a\\uno2.txt", false, 1))));
    assert_eq!(idx.len(), 1);
    let hits = idx.search("uno2", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "uno2.txt");
    assert_eq!(hits[0].path, "C:\\a\\uno2.txt");
}

#[test]
fn from_entries_round_trips_sorted_and_dedupes() {
    let entries = vec![
        e("C:\\b\\beta.txt", false, 2),
        Entry::from_path("C:\\a\\alpha.txt", false, 123, 456, 1),
        e("C:\\a", true, 3),
        e("C:\\b\\beta.txt", false, 2),
    ];
    let idx = Index::from_entries(entries);
    assert_eq!(idx.len(), 3);
    let out = idx.entries();
    let paths: Vec<&str> = out.iter().map(|x| x.path.as_str()).collect();
    assert_eq!(paths, ["C:\\a", "C:\\a\\alpha.txt", "C:\\b\\beta.txt"]);
    assert_eq!(out[1].size, 123);
    assert_eq!(out[1].mtime, 456);
    assert!(out[0].is_dir);
    assert_eq!(idx.search("alpha", 10)[0].file_id, 1);

    let idx2 = Index::from_entries(idx.entries());
    assert_eq!(idx2.entries(), idx.entries());
}

#[test]
fn search_supports_query_syntax_filters() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\p\\main.rs", false, 1));
    idx.upsert(e("C:\\p\\lib.rs", false, 2));
    idx.upsert(e("C:\\p\\README.md", false, 3));
    idx.upsert(e("C:\\p\\src", true, 4));
    idx.upsert(e("C:\\p\\src\\notes.txt", false, 5));
    idx.upsert(e("C:\\p\\resume.txt", false, 6));

    let names = |q: &str, limit: usize| -> Vec<String> {
        idx.search(q, limit).into_iter().map(|h| h.name).collect()
    };

    assert_eq!(names("ext:rs", 10), ["lib.rs", "main.rs"]);
    // Sin términos, el score es el desempate por longitud del nombre
    // (README.md y notes.txt empatan en 9 y se ordenan por path).
    assert_eq!(
        names("ext:txt;md", 10),
        ["README.md", "notes.txt", "resume.txt"]
    );
    assert_eq!(names("ext:rs 'main", 10), ["main.rs"]);
    assert_eq!(names("ext:rs !lib", 10), ["main.rs"]);
    assert_eq!(names("^main", 10), ["main.rs"]);
    assert_eq!(names("^READ", 10), ["README.md"]);
    assert_eq!(names("dir: src", 10), ["src"]);
    assert_eq!(names("'ume", 10), ["resume.txt"]);
    assert_eq!(names("main rs", 10), ["main.rs"]);
    assert_eq!(names("MAIN", 10), ["main.rs"]);
    assert!(names("ext:rs !rs", 10).is_empty());
    assert!(names("'main !a", 10).is_empty());
}

#[test]
fn unicode_names_round_trip_through_arena_and_search() {
    let mut idx = Index::new();
    idx.upsert(e("C:\\p\\Ñandú.txt", false, 7));
    let hits = idx.search("ñandú", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "Ñandú.txt");
    assert_eq!(hits[0].path, "C:\\p\\Ñandú.txt");

    assert!(idx.rename_file_id(7, "C:\\p\\ÑANDÚ.txt"));
    assert_eq!(idx.entries()[0].name, "ÑANDÚ.txt");
    let hits = idx.search("ñandú", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "C:\\p\\ÑANDÚ.txt");

    // Mezcla ASCII/unicode en el mismo índice.
    idx.upsert(e("C:\\p\\ascii.txt", false, 8));
    assert_eq!(idx.len(), 2);
    assert_eq!(idx.search("ascii", 10)[0].name, "ascii.txt");
    assert_eq!(idx.search("ñandú", 10)[0].file_id, 7);
}
