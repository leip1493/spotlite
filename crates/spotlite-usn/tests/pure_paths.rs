mod common;

use spotlite_core::entry::Entry;
use spotlite_usn::{MftRecord, resolve_paths};

const MTIME: u64 = 1_704_067_200;

fn rec(id: u64, parent: u64, name: &str, is_dir: bool) -> MftRecord {
    MftRecord {
        file_id: id,
        parent_id: parent,
        name: name.to_string(),
        is_dir,
        size: 0,
        mtime: MTIME,
    }
}

fn hierarchy() -> Vec<MftRecord> {
    vec![
        rec(5, 5, ".", true),
        rec(10, 5, "Users", true),
        rec(11, 10, "Docs", true),
        rec(12, 11, "nota.txt", false),
        rec(13, 11, "b.txt", false),
    ]
}

#[test]
fn resolve_paths_builds_three_level_hierarchy_with_prefix() {
    let entries = resolve_paths(&hierarchy(), "C:");
    let expected = vec![
        Entry::from_path("C:\\Users", true, 0, MTIME, 10),
        Entry::from_path("C:\\Users\\Docs", true, 0, MTIME, 11),
        Entry::from_path("C:\\Users\\Docs\\b.txt", false, 0, MTIME, 13),
        Entry::from_path("C:\\Users\\Docs\\nota.txt", false, 0, MTIME, 12),
    ];
    assert_eq!(entries, expected);
    assert!(entries.iter().all(|e| e.path.starts_with("C:\\")));
    assert!(entries.iter().all(|e| e.file_id != 5));
    assert_eq!(entries[0].name, "Users");
    assert_eq!(entries[3].name, "nota.txt");
}

#[test]
fn resolve_paths_normalizes_root_prefix_variants() {
    let a = resolve_paths(&hierarchy(), "C:");
    let b = resolve_paths(&hierarchy(), "C:\\");
    let c = resolve_paths(&hierarchy(), "C:/");
    assert_eq!(a, b);
    assert_eq!(a, c);
    let d = resolve_paths(&hierarchy(), "D:");
    assert_eq!(d[0].path, "D:\\Users");
    assert_eq!(d[3].path, "D:\\Users\\Docs\\nota.txt");
}

#[test]
fn resolve_paths_ignores_orphans_and_cuts_cycles_without_hanging() {
    let mut records = hierarchy();
    records.push(rec(20, 999, "huerfano", false));
    records.push(rec(21, 20, "hijo-huerfano", false));
    // Ciclo A -> B -> A y un hijo colgado del ciclo.
    records.push(rec(30, 31, "A", true));
    records.push(rec(31, 30, "B", true));
    records.push(rec(32, 30, "C", false));
    let entries = resolve_paths(&records, "C:");
    let expected = resolve_paths(&hierarchy(), "C:");
    assert_eq!(entries, expected);
    assert!(
        entries
            .iter()
            .all(|e| !e.name.contains("huerfano") && e.path != "C:\\A" && e.path != "C:\\B")
    );
}

#[test]
fn resolve_paths_supports_zero_parent_root_and_skips_root_records() {
    let records = vec![
        rec(7, 0, ".", true),
        rec(8, 7, "Windows", true),
        rec(9, 8, "notepad.exe", false),
    ];
    let entries = resolve_paths(&records, "C:");
    assert_eq!(
        entries,
        vec![
            Entry::from_path("C:\\Windows", true, 0, MTIME, 8),
            Entry::from_path("C:\\Windows\\notepad.exe", false, 0, MTIME, 9),
        ]
    );
}

#[test]
fn resolve_paths_is_deterministic_regardless_of_input_order() {
    let mut shuffled = hierarchy();
    shuffled.reverse();
    assert_eq!(
        resolve_paths(&shuffled, "C:"),
        resolve_paths(&hierarchy(), "C:")
    );
    // Llamadas repetidas dan exactamente lo mismo.
    assert_eq!(
        resolve_paths(&shuffled, "C:"),
        resolve_paths(&shuffled, "C:")
    );
}

#[test]
fn resolve_paths_handles_empty_input() {
    assert_eq!(resolve_paths(&[], "C:"), Vec::new());
}
