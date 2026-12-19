#![cfg(windows)]

use spotlite_config::{Category, ExclusionRules, ExclusionSettings};
use spotlite_walk::{WalkOptions, walk};
use std::fs;
use std::path::{Path, PathBuf};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let mut p = std::env::temp_dir();
        p.push(format!(
            "spotlite-walkrules-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> TempDir {
    let t = TempDir::new("rules");
    let r = t.path();
    fs::create_dir_all(r.join("src")).unwrap();
    fs::write(r.join("src").join("main.rs"), "fn main() {}").unwrap();
    fs::create_dir_all(r.join("node_modules").join("pkg")).unwrap();
    fs::write(r.join("node_modules").join("pkg").join("index.js"), "x").unwrap();
    fs::create_dir_all(r.join("dist")).unwrap();
    fs::write(r.join("dist").join("bundle.js"), "x").unwrap();
    fs::create_dir_all(r.join("tmp")).unwrap();
    fs::write(r.join("tmp").join("cache.bin"), "x").unwrap();
    fs::create_dir_all(r.join("logs")).unwrap();
    fs::write(r.join("logs").join("app.log"), "x").unwrap();
    fs::create_dir_all(r.join("lib")).unwrap();
    fs::write(r.join("lib").join("foo.dll"), "x").unwrap();
    fs::write(r.join("notes.txt"), "hola").unwrap();
    fs::write(r.join("data.zip"), "zip").unwrap();
    t
}

fn opts_with(rules: ExclusionRules) -> WalkOptions {
    WalkOptions {
        exclusion_rules: rules,
        ..WalkOptions::default()
    }
}

fn rel_paths(root: &Path, outcome: &spotlite_walk::WalkOutcome) -> Vec<String> {
    let root_str = root.to_string_lossy().replace('/', "\\");
    let prefix = format!("{}\\", root_str.trim_end_matches('\\'));
    let mut out: Vec<String> = outcome
        .entries
        .iter()
        .map(|e| e.path.strip_prefix(&prefix).unwrap_or(&e.path).to_string())
        .collect();
    out.sort();
    out
}

fn settings_with(
    disabled: &[Category],
    extra_dirs: &[&str],
    extra_suffixes: &[&str],
) -> ExclusionSettings {
    let mut s = ExclusionSettings::default();
    for c in disabled {
        s.set_enabled(*c, false);
    }
    s.extra_dirs = extra_dirs.iter().map(|s| s.to_string()).collect();
    s.extra_suffixes = extra_suffixes.iter().map(|s| s.to_string()).collect();
    s
}

#[test]
fn walk_excludes_default_categories_and_counts_them() {
    let t = fixture();
    let rules = ExclusionRules::from_settings(&ExclusionSettings::default());
    let outcome = walk(t.path(), &opts_with(rules));
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(
        rel_paths(t.path(), &outcome),
        vec![
            "data.zip".to_string(),
            "lib".to_string(),
            "logs".to_string(),
            "notes.txt".to_string(),
            r"src\main.rs".to_string(),
            "src".to_string(),
        ]
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
    );
    // node_modules, dist, tmp (dirs) + app.log + foo.dll
    assert_eq!(outcome.excluded, 5, "excluidos contados");
}

#[test]
fn walk_with_all_categories_disabled_includes_everything_again() {
    let t = fixture();
    let all_off: Vec<Category> = Category::ALL.to_vec();
    let rules = ExclusionRules::from_settings(&settings_with(&all_off, &[], &[]));
    let outcome = walk(t.path(), &opts_with(rules));
    assert!(outcome.errors.is_empty(), "{:?}", outcome.errors);
    assert_eq!(outcome.excluded, 0);
    assert_eq!(
        outcome.entries.len(),
        15,
        "{:?}",
        rel_paths(t.path(), &outcome)
    );
    let paths = rel_paths(t.path(), &outcome);
    assert!(paths.contains(&r"node_modules\pkg\index.js".to_string()));
    assert!(paths.contains(&r"dist\bundle.js".to_string()));
    assert!(paths.contains(&r"lib\foo.dll".to_string()));
}

#[test]
fn walk_respects_partial_toggles() {
    let t = fixture();
    // Solo destildamos dependencias: node_modules vuelve, el resto sigue excluido.
    let rules =
        ExclusionRules::from_settings(&settings_with(&[Category::DependencyTrees], &[], &[]));
    let outcome = walk(t.path(), &opts_with(rules));
    let paths = rel_paths(t.path(), &outcome);
    assert!(paths.contains(&"node_modules".to_string()), "{paths:?}");
    assert!(
        paths.contains(&r"node_modules\pkg\index.js".to_string()),
        "{paths:?}"
    );
    assert!(!paths.iter().any(|p| p.starts_with("dist")), "{paths:?}");
    assert!(!paths.iter().any(|p| p.starts_with("tmp")), "{paths:?}");
    assert!(!paths.iter().any(|p| p.ends_with("app.log")), "{paths:?}");
    assert!(!paths.iter().any(|p| p.ends_with("foo.dll")), "{paths:?}");
    // excluidos: dist, tmp, logs\app.log, lib\foo.dll
    assert_eq!(outcome.excluded, 4);
}

#[test]
fn walk_extra_dirs_and_suffixes_from_settings_are_applied() {
    let t = fixture();
    let rules = ExclusionRules::from_settings(&settings_with(&[], &["logs"], &[".zip"]));
    let outcome = walk(t.path(), &opts_with(rules));
    let paths = rel_paths(t.path(), &outcome);
    assert_eq!(
        paths,
        vec![
            "lib".to_string(),
            "notes.txt".to_string(),
            "src".to_string(),
            r"src\main.rs".to_string(),
        ]
    );
    // node_modules, dist, tmp, logs, data.zip, lib\foo.dll
    assert_eq!(outcome.excluded, 6);
}
