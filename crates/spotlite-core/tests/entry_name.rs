use spotlite_core::entry::Entry;

#[test]
fn from_path_derives_the_final_component_as_name() {
    let e = Entry::from_path("C:\\Users\\User\\notes.txt", false, 10, 1_700_000_000, 42);
    assert_eq!(e.name, "notes.txt");
    assert_eq!(e.path, "C:\\Users\\User\\notes.txt");
    assert!(!e.is_dir);
    assert_eq!(e.size, 10);
    assert_eq!(e.mtime, 1_700_000_000);
    assert_eq!(e.file_id, 42);
}

#[test]
fn from_path_handles_directories_and_trailing_separators() {
    let a = Entry::from_path("C:\\Users\\User\\docs", true, 0, 0, 7);
    assert_eq!(a.name, "docs");
    let b = Entry::from_path("C:\\Users\\User\\docs\\", true, 0, 0, 7);
    assert_eq!(b.name, "docs");
    assert_eq!(b.path, "C:\\Users\\User\\docs");
}

#[test]
fn from_path_handles_unix_separators_and_bare_names() {
    let a = Entry::from_path("/home/user/file.rs", false, 1, 0, 0);
    assert_eq!(a.name, "file.rs");
    let b = Entry::from_path("file.rs", false, 1, 0, 0);
    assert_eq!(b.name, "file.rs");
    assert_eq!(b.path, "file.rs");
}
