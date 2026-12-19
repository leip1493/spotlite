use std::path::Path;

use spotlite_config::{Category, ExclusionRules, ExclusionSettings, default_config_path};

#[test]
fn default_settings_enable_all_categories() {
    let s = ExclusionSettings::default();
    for c in Category::ALL {
        assert!(s.is_enabled(c), "{c:?} debería estar activa por defecto");
    }
    assert!(s.disabled.is_empty());
    assert!(s.extra_dirs.is_empty());
    assert!(s.extra_suffixes.is_empty());
}

#[test]
fn set_enabled_toggles_disabled_list_idempotently() {
    let mut s = ExclusionSettings::default();
    s.set_enabled(Category::TempFiles, false);
    assert!(!s.is_enabled(Category::TempFiles));
    s.set_enabled(Category::TempFiles, false);
    assert_eq!(s.disabled, vec![Category::TempFiles]);
    s.set_enabled(Category::TempFiles, true);
    assert!(s.is_enabled(Category::TempFiles));
    assert!(s.disabled.is_empty());
}

#[test]
fn category_ids_roundtrip_case_insensitively_and_have_labels() {
    for c in Category::ALL {
        assert_eq!(Category::from_id(c.id()), Some(c));
        assert_eq!(Category::from_id(&c.id().to_uppercase()), Some(c));
        assert!(!c.label().is_empty());
        assert!(!c.description().is_empty());
        assert!(!c.dir_names().is_empty() || !c.file_suffixes().is_empty());
    }
    assert_eq!(Category::from_id("nope"), None);
    assert_eq!(Category::from_id("deps"), Some(Category::DependencyTrees));
    assert_eq!(Category::from_id("build"), Some(Category::BuildArtifacts));
    assert_eq!(Category::from_id("temp"), Some(Category::TempFiles));
    assert_eq!(Category::from_id("bins"), Some(Category::LibraryBinaries));
}

#[test]
fn rules_exclude_dependency_dirs_case_insensitively() {
    let rules = ExclusionRules::from_settings(&ExclusionSettings::default());
    for d in [
        "node_modules",
        "NODE_MODULES",
        ".venv",
        "vendor",
        ".gradle",
        "Pods",
        "bower_components",
    ] {
        assert!(rules.is_excluded_dir(d), "{d} debería estar excluido");
    }
    assert!(!rules.is_excluded_dir("src"));
    assert!(!rules.is_excluded_dir("crates"));
}

#[test]
fn rules_exclude_build_and_temp_dirs_and_temp_files() {
    let rules = ExclusionRules::from_settings(&ExclusionSettings::default());
    for d in [
        "dist",
        "build",
        "target",
        "out",
        "__pycache__",
        ".next",
        ".cache",
        "temp",
        "tmp",
    ] {
        assert!(rules.is_excluded_dir(d), "{d} debería estar excluido");
    }
    for f in [
        "x.tmp",
        "a.log",
        "b.bak",
        "c.old",
        "d.crdownload",
        "x.part",
        "e.orig",
    ] {
        assert!(rules.is_excluded_file(f), "{f} debería estar excluido");
    }
    assert!(!rules.is_excluded_file("important.txt"));
    assert!(!rules.is_excluded_file("main.rs"));
}

#[test]
fn rules_exclude_library_binary_files() {
    let rules = ExclusionRules::from_settings(&ExclusionSettings::default());
    for f in [
        "foo.dll",
        "Foo.DLL",
        "bar.lib",
        "app.pdb",
        "libx.rlib",
        "x.rmeta",
        "main.obj",
        "a.o",
        "m.pyc",
        "Foo.class",
        "libx.a",
        "libx.so",
        "libx.dylib",
        "mod.wasm",
    ] {
        assert!(rules.is_excluded_file(f), "{f} debería estar excluido");
    }
    assert!(!rules.is_excluded_file("main.rs"));
    assert!(!rules.is_excluded_file("doc.pdf"));
    assert!(!rules.is_excluded_file("archive.zip"));
}

#[test]
fn disabling_a_category_stops_excluding_it() {
    let mut s = ExclusionSettings::default();
    s.set_enabled(Category::DependencyTrees, false);
    s.set_enabled(Category::LibraryBinaries, false);
    let rules = ExclusionRules::from_settings(&s);
    assert!(!rules.is_excluded_dir("node_modules"));
    assert!(!rules.is_excluded_file("foo.dll"));
    assert!(rules.is_excluded_dir("dist"));
    assert!(rules.is_excluded_file("x.tmp"));
}

#[test]
fn all_disabled_without_extras_gives_empty_rules() {
    let mut s = ExclusionSettings::default();
    for c in Category::ALL {
        s.set_enabled(c, false);
    }
    let rules = ExclusionRules::from_settings(&s);
    assert!(rules.is_empty());
    assert!(!rules.is_excluded_dir("node_modules"));
    assert!(!rules.is_excluded_file("x.tmp"));
}

#[test]
fn extra_dirs_and_suffixes_extend_rules_and_are_normalized() {
    let mut s = ExclusionSettings::default();
    s.set_enabled(Category::BuildArtifacts, false);
    s.set_enabled(Category::DependencyTrees, false);
    s.set_enabled(Category::TempFiles, false);
    s.set_enabled(Category::LibraryBinaries, false);
    s.extra_dirs = vec!["  MiCache ".into(), "otro".into(), "".into()];
    s.extra_suffixes = vec!["LOG".into(), ".zip".into(), "  ".into()];
    let rules = ExclusionRules::from_settings(&s);
    assert!(rules.is_excluded_dir("micache"));
    assert!(rules.is_excluded_dir("OTRO"));
    assert!(!rules.is_excluded_dir(""));
    assert!(rules.is_excluded_file("a.log"));
    assert!(rules.is_excluded_file("b.ZIP"));
    assert!(!rules.is_excluded_file("c.txt"));
}

#[test]
fn is_excluded_path_checks_every_component_and_file_suffix() {
    let rules = ExclusionRules::from_settings(&ExclusionSettings::default());
    assert!(rules.is_excluded_path(Path::new(r"C:\proj\node_modules\pkg\index.js")));
    assert!(rules.is_excluded_path(Path::new(r"C:\proj\target\debug\app.dll")));
    assert!(rules.is_excluded_path(Path::new(r"C:\proj\logs\app.log")));
    assert!(rules.is_excluded_path(Path::new(r"C:\proj\dist")));
    assert!(!rules.is_excluded_path(Path::new(r"C:\proj\src\main.rs")));
    assert!(!rules.is_excluded_path(Path::new(r"C:\proj\notes.txt")));
}

#[test]
fn json_roundtrip_is_stable_and_human_readable() {
    let mut s = ExclusionSettings::default();
    s.set_enabled(Category::BuildArtifacts, false);
    s.extra_dirs.push("micache".into());
    s.extra_suffixes.push(".log".into());
    let json = s.to_json();
    assert!(json.contains("\"version\""), "{json}");
    assert!(json.contains("\"disabled\""), "{json}");
    assert!(json.contains("\"build\""), "{json}");
    assert!(json.contains("micache"), "{json}");
    let back = ExclusionSettings::from_json(&json).expect("roundtrip");
    assert_eq!(back, s);
}

#[test]
fn from_json_rejects_garbage_unknown_categories_and_versions() {
    assert!(ExclusionSettings::from_json("not json").is_err());
    assert!(ExclusionSettings::from_json("[]").is_err());
    assert!(ExclusionSettings::from_json(r#"{"version":99,"disabled":[]}"#).is_err());
    assert!(ExclusionSettings::from_json(r#"{"version":1,"disabled":["nope"]}"#).is_err());
}

#[test]
fn json_with_missing_fields_uses_defaults() {
    let s = ExclusionSettings::from_json(r#"{"version":1}"#).expect("defaults");
    assert_eq!(s, ExclusionSettings::default());
    let s2 =
        ExclusionSettings::from_json(r#"{"version":1,"disabled":["temp"]}"#).expect("temp off");
    assert!(!s2.is_enabled(Category::TempFiles));
    assert!(s2.is_enabled(Category::DependencyTrees));
    // duplicados en disabled se deduplican
    let s3 = ExclusionSettings::from_json(r#"{"version":1,"disabled":["temp","temp","build"]}"#)
        .unwrap();
    assert_eq!(s3.disabled.len(), 2);
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let mut p = std::env::temp_dir();
        p.push(format!("spotlite-cfg-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn save_atomic_and_load_roundtrip_and_missing_file_gives_default() {
    let tmp = TempDir::new("roundtrip");
    let cfg = tmp.0.join("nested").join("exclusions.json");

    let missing = ExclusionSettings::load_or_default(&cfg);
    assert_eq!(missing, ExclusionSettings::default());

    let mut s = ExclusionSettings::default();
    s.set_enabled(Category::DependencyTrees, false);
    s.extra_dirs.push("micache".into());
    s.save_atomic(&cfg).expect("save");
    assert!(cfg.is_file());
    assert_eq!(ExclusionSettings::load_or_default(&cfg), s);
    // sin temporales residuales en el directorio (solo el json)
    let leftovers: Vec<_> = std::fs::read_dir(cfg.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name() != "exclusions.json")
        .collect();
    assert!(leftovers.is_empty(), "temporales residuales: {leftovers:?}");
}

#[test]
fn save_atomic_replaces_existing_and_load_rejects_corruption() {
    let tmp = TempDir::new("replace");
    let cfg = tmp.0.join("exclusions.json");
    let mut s = ExclusionSettings::default();
    s.extra_dirs.push("uno".into());
    s.save_atomic(&cfg).unwrap();
    s.extra_dirs.push("dos".into());
    s.save_atomic(&cfg).unwrap();
    assert_eq!(ExclusionSettings::load_or_default(&cfg), s);

    std::fs::write(&cfg, "{ roto").unwrap();
    let fallback = ExclusionSettings::load_or_default(&cfg);
    assert_eq!(fallback, ExclusionSettings::default());
}

fn backup_files_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("exclusions.json.corrupt.") && n.ends_with(".bak"))
        })
        .collect();
    found.sort();
    found
}

#[test]
fn load_or_default_checked_missing_file_gives_default_without_warning() {
    let tmp = TempDir::new("checked-missing");
    let cfg = tmp.0.join("nested").join("exclusions.json");
    let (settings, warning) = ExclusionSettings::load_or_default_checked(&cfg);
    assert_eq!(settings, ExclusionSettings::default());
    assert!(warning.is_none(), "sin warning esperado: {warning:?}");
    assert!(!cfg.exists());
    assert!(backup_files_in(&tmp.0).is_empty());
}

#[test]
fn load_or_default_checked_valid_file_gives_settings_without_warning_or_backup() {
    let tmp = TempDir::new("checked-valid");
    let cfg = tmp.0.join("exclusions.json");
    let mut expected = ExclusionSettings::default();
    expected.set_enabled(Category::TempFiles, false);
    expected.extra_dirs.push("micache".into());
    expected.extra_suffixes.push(".zip".into());
    expected.save_atomic(&cfg).unwrap();

    let (settings, warning) = ExclusionSettings::load_or_default_checked(&cfg);
    assert_eq!(settings, expected);
    assert!(warning.is_none(), "sin warning esperado: {warning:?}");
    assert!(backup_files_in(&tmp.0).is_empty());
}

#[test]
fn load_or_default_checked_corrupt_json_warns_backs_up_and_keeps_original() {
    let tmp = TempDir::new("checked-corrupt");
    let cfg = tmp.0.join("exclusions.json");
    let original = b"{ roto";
    std::fs::write(&cfg, original).unwrap();

    let (settings, warning) = ExclusionSettings::load_or_default_checked(&cfg);
    assert_eq!(settings, ExclusionSettings::default());
    let msg = warning.expect("debe devolver warning");
    assert!(
        msg.to_lowercase().contains("config") || msg.to_lowercase().contains("inválid"),
        "mensaje poco claro: {msg}"
    );

    // el original queda intacto
    assert_eq!(std::fs::read(&cfg).unwrap(), original);

    // se creó exactamente un backup con los bytes originales en el mismo directorio
    let backups = backup_files_in(&tmp.0);
    assert_eq!(backups.len(), 1, "backups: {backups:?}");
    assert_eq!(backups[0].parent().unwrap(), tmp.0.as_path());
    assert_eq!(std::fs::read(&backups[0]).unwrap(), original);

    // load_or_default delega y sigue devolviendo el default
    assert_eq!(
        ExclusionSettings::load_or_default(&cfg),
        ExclusionSettings::default()
    );
}

#[test]
fn load_or_default_checked_unknown_version_warns_and_backs_up() {
    let tmp = TempDir::new("checked-version");
    let cfg = tmp.0.join("exclusions.json");
    let original = br#"{"version":99,"disabled":["temp"]}"#;
    std::fs::write(&cfg, original).unwrap();

    let (settings, warning) = ExclusionSettings::load_or_default_checked(&cfg);
    assert_eq!(settings, ExclusionSettings::default());
    let msg = warning.expect("debe devolver warning");
    assert!(
        msg.to_lowercase().contains("versión") || msg.to_lowercase().contains("version"),
        "mensaje sin versión: {msg}"
    );
    assert_eq!(std::fs::read(&cfg).unwrap(), original);
    let backups = backup_files_in(&tmp.0);
    assert_eq!(backups.len(), 1, "backups: {backups:?}");
    assert_eq!(std::fs::read(&backups[0]).unwrap(), original);
}

#[test]
fn backups_do_not_overwrite_previous_backups() {
    let tmp = TempDir::new("checked-backup-unique");
    let cfg = tmp.0.join("exclusions.json");

    let first = b"{\"version\":1,"; // corrupto
    std::fs::write(&cfg, first).unwrap();
    let (_, w1) = ExclusionSettings::load_or_default_checked(&cfg);
    assert!(w1.is_some());

    let second = b"otra basura corrupta";
    std::fs::write(&cfg, second).unwrap();
    let (_, w2) = ExclusionSettings::load_or_default_checked(&cfg);
    assert!(w2.is_some());

    assert_eq!(std::fs::read(&cfg).unwrap(), second);
    let backups = backup_files_in(&tmp.0);
    assert_eq!(backups.len(), 2, "backups: {backups:?}");
    assert_ne!(backups[0], backups[1]);
    let contents: Vec<Vec<u8>> = backups.iter().map(|p| std::fs::read(p).unwrap()).collect();
    assert!(
        contents.contains(&first.to_vec()),
        "contenidos: {contents:?}"
    );
    assert!(
        contents.contains(&second.to_vec()),
        "contenidos: {contents:?}"
    );
}

#[test]
fn from_json_rejects_too_many_extra_entries() {
    let max = 512;
    let ok_dirs: Vec<String> = (0..max).map(|i| format!("\"d{i}\"")).collect();
    let ok_json = format!(
        r#"{{"version":1,"extra_dirs":[{}],"extra_suffixes":[{}]}}"#,
        ok_dirs.join(","),
        ok_dirs.join(",")
    );
    assert!(ExclusionSettings::from_json(&ok_json).is_ok());

    let too_many_dirs: Vec<String> = (0..=max).map(|i| format!("\"d{i}\"")).collect();
    let bad_dirs = format!(
        r#"{{"version":1,"extra_dirs":[{}]}}"#,
        too_many_dirs.join(",")
    );
    let err = ExclusionSettings::from_json(&bad_dirs).expect_err("extra_dirs excedido");
    let msg = err.to_string();
    assert!(
        msg.contains("extra_dirs") && msg.contains("512"),
        "mensaje: {msg}"
    );

    let bad_suffixes = format!(
        r#"{{"version":1,"extra_suffixes":[{}]}}"#,
        too_many_dirs.join(",")
    );
    let err = ExclusionSettings::from_json(&bad_suffixes).expect_err("extra_suffixes excedido");
    let msg = err.to_string();
    assert!(
        msg.contains("extra_suffixes") && msg.contains("512"),
        "mensaje: {msg}"
    );
}

#[test]
fn from_json_rejects_extra_entries_that_are_too_long() {
    let max = 256;
    let ok_entry = "a".repeat(max);
    let ok_json =
        format!(r#"{{"version":1,"extra_dirs":["{ok_entry}"],"extra_suffixes":["{ok_entry}"]}}"#);
    assert!(ExclusionSettings::from_json(&ok_json).is_ok());

    let bad_entry = "a".repeat(max + 1);
    let bad_dirs = format!(r#"{{"version":1,"extra_dirs":["{bad_entry}"]}}"#);
    let err = ExclusionSettings::from_json(&bad_dirs).expect_err("extra_dirs largo");
    let msg = err.to_string();
    assert!(
        msg.contains("extra_dirs") && msg.contains("256"),
        "mensaje: {msg}"
    );

    let bad_suffixes = format!(r#"{{"version":1,"extra_suffixes":["{bad_entry}"]}}"#);
    let err = ExclusionSettings::from_json(&bad_suffixes).expect_err("extra_suffixes largo");
    let msg = err.to_string();
    assert!(
        msg.contains("extra_suffixes") && msg.contains("256"),
        "mensaje: {msg}"
    );
}

#[test]
fn default_config_path_lives_under_localappdata_spotlite() {
    let p = default_config_path(Some(r"C:\Users\x\AppData\Local"));
    assert_eq!(
        p,
        std::path::PathBuf::from(r"C:\Users\x\AppData\Local\spotlite\exclusions.json")
    );
    assert_eq!(
        default_config_path(None),
        std::path::PathBuf::from("spotlite-exclusions.json")
    );
    assert_eq!(
        default_config_path(Some("")),
        std::path::PathBuf::from("spotlite-exclusions.json")
    );
}
