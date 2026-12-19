use spotlite_core::entry::Entry;
use spotlite_index::Index;

fn file(path: &str, id: u64) -> Entry {
    Entry::from_path(path, false, 10, 100, id)
}

fn dir(path: &str, id: u64) -> Entry {
    Entry::from_path(path, true, 0, 100, id)
}

#[test]
fn find_by_path_returns_entries_indexed_by_file_id_and_by_zero_id() {
    let mut idx = Index::new();
    idx.upsert(file("C:\\r\\a.txt", 11));
    idx.upsert(file("C:\\r\\b.txt", 0));
    let a = idx.find_by_path("C:\\r\\a.txt").expect("a.txt");
    assert_eq!(a.name, "a.txt");
    assert_eq!(a.file_id, 11);
    let b = idx.find_by_path("C:\\r\\b.txt").expect("b.txt");
    assert_eq!(b.file_id, 0);
    assert!(idx.find_by_path("C:\\r\\zzz.txt").is_none());
}

#[test]
fn remove_by_path_removes_files_and_reports_whether_they_existed() {
    let mut idx = Index::new();
    idx.upsert(file("C:\\r\\a.txt", 11));
    idx.upsert(file("C:\\r\\b.txt", 0));
    assert!(idx.remove_by_path("C:\\r\\a.txt"));
    assert!(!idx.remove_by_path("C:\\r\\a.txt"));
    assert!(idx.remove_by_path("C:\\r\\b.txt"));
    assert_eq!(idx.len(), 0);
    assert!(idx.search("a", 10).is_empty());
    assert!(idx.search("b", 10).is_empty());
}

#[test]
fn remove_by_path_on_directory_removes_descendants_but_not_siblings() {
    let mut idx = Index::new();
    idx.upsert(dir("C:\\r\\sub", 20));
    idx.upsert(file("C:\\r\\sub\\x.txt", 21));
    idx.upsert(file("C:\\r\\sub\\deep\\y.txt", 22));
    idx.upsert(file("C:\\r\\subs.txt", 23));
    assert!(idx.remove_by_path("C:\\r\\sub"));
    assert_eq!(idx.len(), 1);
    assert!(idx.find_by_path("C:\\r\\subs.txt").is_some());
    assert!(idx.find_by_path("C:\\r\\sub\\x.txt").is_none());
    assert!(idx.find_by_path("C:\\r\\sub\\deep\\y.txt").is_none());
    // reinsertar el mismo path no duplica
    idx.upsert(dir("C:\\r\\sub", 30));
    idx.upsert(file("C:\\r\\sub\\x.txt", 31));
    assert_eq!(idx.search("x.txt", 10).len(), 1);
}

#[test]
fn upsert_with_zero_id_updates_an_id_keyed_entry_at_the_same_path_in_place() {
    let mut idx = Index::new();
    idx.upsert(file("C:\\r\\a.txt", 11));
    idx.upsert(Entry::from_path("C:\\r\\a.txt", false, 999, 555, 0));
    assert_eq!(idx.len(), 1);
    let entries = idx.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].size, 999);
    assert_eq!(entries[0].mtime, 555);
    assert_eq!(idx.search("a", 10).len(), 1);
    // sigue siendo removible por su file_id original
    assert!(idx.remove_file_id(11));
    assert_eq!(idx.len(), 0);
}

#[test]
fn from_entries_is_linear_not_quadratic_on_large_inputs() {
    // Regresión: el fallback de unicidad por path hacía un scan lineal por
    // upsert, volviendo O(n²) la carga de un snapshot (277k entradas → 137 s).
    let entries: Vec<Entry> = (0..15_000u64)
        .map(|i| {
            Entry::from_path(
                format!("C:\\root\\dir{}\\file_{i:06}.txt", i % 64),
                false,
                i,
                1_700_000_000 + i,
                i + 1,
            )
        })
        .collect();
    let started = std::time::Instant::now();
    let mut idx = Index::from_entries(entries);
    let elapsed = started.elapsed();
    assert_eq!(idx.len(), 15_000);
    assert!(
        elapsed < std::time::Duration::from_millis(300),
        "from_entries tardó {elapsed:?} (¿O(n²)?)"
    );
    // y las búsquedas por path siguen andando después de la carga masiva
    assert!(
        idx.find_by_path("C:\\root\\dir5\\file_000005.txt")
            .is_some()
    );
    assert!(idx.remove_by_path("C:\\root\\dir5\\file_000005.txt"));
    assert!(
        idx.find_by_path("C:\\root\\dir5\\file_000005.txt")
            .is_none()
    );
}

#[test]
fn upsert_with_id_upgrades_a_zero_id_entry_at_the_same_path_in_place() {
    let mut idx = Index::new();
    idx.upsert(file("C:\\r\\a.txt", 0));
    idx.upsert(file("C:\\r\\a.txt", 77));
    assert_eq!(idx.len(), 1);
    assert_eq!(idx.find_by_path("C:\\r\\a.txt").unwrap().file_id, 77);
    assert!(idx.remove_file_id(77));
    assert_eq!(idx.len(), 0);
}

#[test]
fn upsert_evicts_all_slots_sharing_the_target_path_after_a_rename_collision() {
    let mut idx = Index::new();
    idx.upsert(file("C:\\a", 1));
    idx.upsert(file("C:\\b", 2));
    // Renombrar a un path ya ocupado deja dos slots vivos con el mismo path.
    assert!(idx.rename_file_id(1, "C:\\b"));
    assert_eq!(idx.len(), 2);
    idx.upsert(file("C:\\c", 3));
    assert_eq!(idx.len(), 3);
    // Un upsert en el path duplicado debe desalojar a todos los duplicados y
    // dejar una única entrada viva (invariante de unicidad por path).
    idx.upsert(file("C:\\b", 3));
    assert_eq!(idx.len(), 1);
    let entries = idx.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].file_id, 3);
    assert_eq!(entries[0].path, "C:\\b");
}
