use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let mut p = std::env::temp_dir();
        p.push(format!(
            "spotlite-excl-{tag}-{}-{nanos}",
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

/// Ejecuta el CLI con LOCALAPPDATA apuntando a `home` (config y snapshot
/// por defecto herméticos).
fn run_in(home: &Path, args: &[&str]) -> (bool, i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_spotlite-cli"))
        .env("LOCALAPPDATA", home)
        .args(args)
        .output()
        .expect("spawn spotlite-cli");
    (
        out.status.success(),
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn make_fixture(home: &TempDir) -> PathBuf {
    let root = home.path().join("tree");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src").join("main.rs"), "fn main() {}").unwrap();
    fs::create_dir_all(root.join("node_modules").join("pkg")).unwrap();
    fs::write(root.join("node_modules").join("pkg").join("index.js"), "x").unwrap();
    fs::create_dir_all(root.join("dist")).unwrap();
    fs::write(root.join("dist").join("bundle.js"), "x").unwrap();
    fs::create_dir_all(root.join("logs")).unwrap();
    fs::write(root.join("logs").join("app.log"), "x").unwrap();
    fs::write(root.join("old.zip"), "zip").unwrap();
    fs::write(root.join("notes.txt"), "hola").unwrap();
    fs::write(root.join("cache.tmp"), "tmp").unwrap();
    root
}

#[test]
fn index_applies_default_exclusions_and_reports_excluded_count() {
    let home = TempDir::new("defaults");
    let root = make_fixture(&home);
    let snap = home.path().join("snap.bin");

    let (ok, _c, stdout, stderr) = run_in(
        home.path(),
        &[
            "index",
            root.to_str().unwrap(),
            "--out",
            snap.to_str().unwrap(),
        ],
    );
    assert!(ok, "index failed: {stderr}");
    // entries: src, src\main.rs, logs (dir; app.log excluido), old.zip, notes.txt
    // excluidos: node_modules, dist, app.log, cache.tmp, y (app.log ya dentro de logs)
    assert!(stdout.contains("indexed 5 entries"), "{stdout}");
    assert!(stdout.contains("4 excluded"), "{stdout}");

    let (ok, _c, out, err) = run_in(
        home.path(),
        &["search", "--snapshot", snap.to_str().unwrap(), "'index.js"],
    );
    assert!(ok, "{err}");
    assert!(
        out.trim().is_empty(),
        "index.js no debería estar indexado: {out}"
    );

    let (ok, _c, out, _) = run_in(
        home.path(),
        &["search", "--snapshot", snap.to_str().unwrap(), "'notes.txt"],
    );
    assert!(ok);
    assert!(out.contains("notes.txt"), "{out}");
}

#[test]
fn exclusions_list_and_set_toggle_persist_and_change_the_index() {
    let home = TempDir::new("toggle");
    let root = make_fixture(&home);
    let snap = home.path().join("snap.bin");

    let (ok, _c, stdout, stderr) = run_in(home.path(), &["exclusions", "list"]);
    assert!(ok, "exclusions list failed: {stderr}");
    for cat in ["build", "deps", "temp", "bins"] {
        assert!(stdout.contains(&format!("[x] {cat}")), "{stdout}");
    }
    assert!(
        stdout.to_lowercase().contains("exclusions.json"),
        "{stdout}"
    );

    // destildar dependencias
    let (ok, _c, stdout, stderr) = run_in(home.path(), &["exclusions", "set", "deps=off"]);
    assert!(ok, "exclusions set failed: {stderr}");
    assert!(stdout.contains("deps=off"), "{stdout}");
    assert!(
        home.path()
            .join("spotlite")
            .join("exclusions.json")
            .is_file(),
        "config no persistida"
    );

    let (ok, _c, stdout, _) = run_in(home.path(), &["exclusions", "list"]);
    assert!(ok);
    assert!(stdout.contains("[ ] deps"), "{stdout}");
    assert!(stdout.contains("[x] build"), "{stdout}");

    // ahora node_modules se indexa; dist y cache.tmp siguen excluidos
    let (ok, _c, stdout, stderr) = run_in(
        home.path(),
        &[
            "index",
            root.to_str().unwrap(),
            "--out",
            snap.to_str().unwrap(),
        ],
    );
    assert!(ok, "index failed: {stderr}");
    // entries: src, main.rs, logs, old.zip, notes.txt, node_modules, node_modules\pkg, index.js = 8
    assert!(stdout.contains("indexed 8 entries"), "{stdout}");
    // excluidos: dist + app.log + cache.tmp = 3
    assert!(stdout.contains("3 excluded"), "{stdout}");
    let (ok, _c, out, _) = run_in(
        home.path(),
        &["search", "--snapshot", snap.to_str().unwrap(), "'index.js"],
    );
    assert!(ok);
    assert!(out.contains("index.js"), "{out}");

    // volver a tildar
    let (ok, _c, _, _) = run_in(home.path(), &["exclusions", "set", "deps=on"]);
    assert!(ok);
    let (ok, _c, stdout, _) = run_in(home.path(), &["exclusions", "list"]);
    assert!(ok);
    assert!(stdout.contains("[x] deps"), "{stdout}");
}

#[test]
fn exclusions_set_rejects_unknown_category_and_bad_values() {
    let home = TempDir::new("bad");
    let (ok, code, _stdout, stderr) = run_in(home.path(), &["exclusions", "set", "nope=off"]);
    assert!(!ok);
    assert_eq!(code, 2, "stderr: {stderr}");
    assert!(!stderr.is_empty());
    assert!(!stderr.contains("panicked"), "{stderr}");

    let (ok, code, _stdout, _stderr) = run_in(home.path(), &["exclusions", "set", "deps=quizas"]);
    assert!(!ok);
    assert_eq!(code, 2);

    let (ok, code, _stdout, _stderr) = run_in(home.path(), &["exclusions", "set", "deps"]);
    assert!(!ok);
    assert_eq!(code, 2);
}

#[test]
fn index_honors_custom_exclusions_file_with_extras() {
    let home = TempDir::new("custom");
    let root = make_fixture(&home);
    let snap = home.path().join("snap.bin");
    let cfg = home.path().join("custom-exclusions.json");
    fs::write(
        &cfg,
        r#"{
  "version": 1,
  "disabled": ["build", "deps", "temp", "bins"],
  "extra_dirs": ["logs"],
  "extra_suffixes": [".zip"]
}"#,
    )
    .unwrap();

    let (ok, _c, stdout, stderr) = run_in(
        home.path(),
        &[
            "index",
            root.to_str().unwrap(),
            "--out",
            snap.to_str().unwrap(),
            "--exclusions",
            cfg.to_str().unwrap(),
        ],
    );
    assert!(ok, "index failed: {stderr}");
    // todo incluido salvo logs (dir) y old.zip → excluidos 2
    assert!(stdout.contains("2 excluded"), "{stdout}");
    let (ok, _c, out, _) = run_in(
        home.path(),
        &["search", "--snapshot", snap.to_str().unwrap(), "'index.js"],
    );
    assert!(ok);
    assert!(out.contains("index.js"), "{out}");
    let (ok, _c, out, _) = run_in(
        home.path(),
        &["search", "--snapshot", snap.to_str().unwrap(), "'old.zip"],
    );
    assert!(ok);
    assert!(out.trim().is_empty(), "old.zip no debería estar: {out}");
    let (ok, _c, out, _) = run_in(
        home.path(),
        &["search", "--snapshot", snap.to_str().unwrap(), "'app.log"],
    );
    assert!(ok);
    assert!(out.trim().is_empty(), "app.log no debería estar: {out}");
}

#[test]
fn watch_ignores_changes_inside_excluded_paths() {
    let home = TempDir::new("watch");
    let root = home.path().join("tree");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("keep.txt"), "k").unwrap();
    let snap = home.path().join("snap.bin");

    let (ok, _c, _out, err) = run_in(
        home.path(),
        &[
            "index",
            root.to_str().unwrap(),
            "--out",
            snap.to_str().unwrap(),
        ],
    );
    assert!(ok, "index failed: {err}");

    let mut child = Command::new(env!("CARGO_BIN_EXE_spotlite-cli"))
        .env("LOCALAPPDATA", home.path())
        .args([
            "watch",
            root.to_str().unwrap(),
            "--snapshot",
            snap.to_str().unwrap(),
            "--seconds",
            "4",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn watch");

    std::thread::sleep(Duration::from_millis(900));
    fs::create_dir_all(root.join("node_modules").join("pkg")).unwrap();
    fs::write(root.join("node_modules").join("pkg").join("index.js"), "x").unwrap();
    fs::write(root.join("nuevo.tmp"), "tmp").unwrap();
    fs::write(root.join("visible.txt"), "v").unwrap();

    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("watch no terminó a tiempo");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(status.success(), "watch falló");

    let (ok, _c, out, _) = run_in(
        home.path(),
        &[
            "search",
            "--snapshot",
            snap.to_str().unwrap(),
            "'visible.txt",
        ],
    );
    assert!(ok);
    assert!(
        out.contains("visible.txt"),
        "visible.txt debería estar: {out}"
    );

    let (ok, _c, out, _) = run_in(
        home.path(),
        &[
            "search",
            "--snapshot",
            snap.to_str().unwrap(),
            "dir: node_modules",
        ],
    );
    assert!(ok);
    assert!(
        out.trim().is_empty(),
        "node_modules no debería indexarse: {out}"
    );
    let (ok, _c, out, _) = run_in(
        home.path(),
        &["search", "--snapshot", snap.to_str().unwrap(), "'nuevo.tmp"],
    );
    assert!(ok);
    assert!(
        out.trim().is_empty(),
        "nuevo.tmp no debería indexarse: {out}"
    );
}
