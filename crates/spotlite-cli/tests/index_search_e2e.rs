use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let mut p = std::env::temp_dir();
        p.push(format!("spotlite-cli-{tag}-{}-{nanos}", std::process::id()));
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

fn run(args: &[&str]) -> (bool, i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_spotlite-cli"))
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

fn make_fixture(tmp: &TempDir) -> PathBuf {
    let root = tmp.path().join("fixture");
    fs::create_dir_all(root.join("sub").join("deep")).unwrap();
    fs::write(root.join("plan-2026.md"), "hola").unwrap();
    fs::write(root.join("notes.txt"), "notas").unwrap();
    fs::write(root.join("sub").join("spotlite-notes.md"), "spot").unwrap();
    fs::write(root.join("sub").join("deep").join("sport_stats.csv"), "a,b").unwrap();
    fs::write(root.join("sub").join("deep").join("readme.toml"), "k=1").unwrap();
    root
}

#[test]
fn index_then_search_ranks_the_snapshot() {
    let tmp = TempDir::new("e2e");
    let root = make_fixture(&tmp);
    let snap = tmp.path().join("idx").join("default.bin");

    let (ok, _code, stdout, stderr) = run(&[
        "index",
        root.to_str().unwrap(),
        "--out",
        snap.to_str().unwrap(),
    ]);
    assert!(ok, "index failed: {stderr}");
    assert!(stdout.contains("indexed 7 entries"), "stdout: {stdout}");
    assert!(snap.is_file(), "snapshot not written");
    assert!(fs::metadata(&snap).unwrap().len() > 0);

    // búsqueda fuzzy con ranking: prefijo/subcadena antes que fuzzy
    let (ok, _code, stdout, stderr) =
        run(&["search", "--snapshot", snap.to_str().unwrap(), "spot"]);
    assert!(ok, "search failed: {stderr}");
    let paths: Vec<&str> = stdout
        .lines()
        .map(|l| l.split_once('\t').map(|x| x.1).unwrap_or_default())
        .collect();
    assert_eq!(paths.len(), 2, "stdout: {stdout}");
    assert!(paths[0].ends_with("spotlite-notes.md"), "stdout: {stdout}");
    assert!(paths[1].ends_with("sport_stats.csv"), "stdout: {stdout}");

    // filtro por extensión + límite
    let (ok, _code, stdout, stderr) = run(&[
        "search",
        "--snapshot",
        snap.to_str().unwrap(),
        "--limit",
        "1",
        "ext:md",
    ]);
    assert!(ok, "search ext failed: {stderr}");
    assert_eq!(stdout.lines().count(), 1, "stdout: {stdout}");
    assert!(
        stdout.contains("plan-2026.md") || stdout.contains("spotlite-notes.md"),
        "stdout: {stdout}"
    );

    // filtro que no matchea nada → sin salida, exit 0
    let (ok, _code, stdout, _stderr) =
        run(&["search", "--snapshot", snap.to_str().unwrap(), "zzzzqqq"]);
    assert!(ok);
    assert!(stdout.trim().is_empty());
}

#[test]
fn default_snapshot_path_roundtrips_without_explicit_flags() {
    let tmp = TempDir::new("defaults");
    let root = make_fixture(&tmp);
    let run_with_localappdata = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_spotlite-cli"))
            .env("LOCALAPPDATA", tmp.path())
            .args(args)
            .output()
            .expect("spawn spotlite-cli");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    let (ok, stdout, stderr) = run_with_localappdata(&["index", root.to_str().unwrap()]);
    assert!(ok, "index failed: {stderr}");
    assert!(stdout.contains("indexed 7 entries"), "stdout: {stdout}");
    assert!(
        tmp.path()
            .join("spotlite")
            .join("index")
            .join("default.bin")
            .is_file(),
        "default snapshot missing"
    );

    let (ok, stdout, stderr) = run_with_localappdata(&["search", "plan"]);
    assert!(ok, "search failed: {stderr}");
    assert!(stdout.contains("plan-2026.md"), "stdout: {stdout}");
}

#[test]
fn index_with_apps_includes_system_applications() {
    let tmp = TempDir::new("withapps");
    let root = make_fixture(&tmp);
    let snap = tmp.path().join("apps.bin");
    let (ok, code, stdout, stderr) = run(&[
        "index",
        root.to_str().unwrap(),
        "--out",
        snap.to_str().unwrap(),
        "--with-apps",
    ]);
    assert!(ok, "index --with-apps failed: {stderr}");
    assert_ne!(code, 101, "panicked: {stderr}");
    let line = stdout.lines().next().unwrap_or_default();
    let count: usize = line
        .split_whitespace()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    assert!(count > 50, "expected fixture + system apps, got: {stdout}");
    assert!(line.contains(" apps"), "{stdout}");
    let (ok, _c, out, err) = run(&["search", "--snapshot", snap.to_str().unwrap(), "'plan-2026"]);
    assert!(ok, "{err}");
    assert!(out.contains("plan-2026.md"), "{out}");
}

#[test]
fn index_without_progress_keeps_stdout_free_of_progress_lines() {
    let tmp = TempDir::new("noprogress");
    let root = make_fixture(&tmp);
    let snap = tmp.path().join("plain.bin");
    let (ok, _code, stdout, stderr) = run(&[
        "index",
        root.to_str().unwrap(),
        "--out",
        snap.to_str().unwrap(),
    ]);
    assert!(ok, "index failed: {stderr}");
    assert!(
        !stdout.contains("[PROGRESS]"),
        "sin --progress no debe emitir progreso: {stdout}"
    );
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "stdout: {stdout}");
    assert!(
        lines[0].starts_with("indexed 7 entries"),
        "stdout: {stdout}"
    );
}

#[test]
fn index_with_progress_streams_phases_in_order_and_writes_snapshot() {
    let tmp = TempDir::new("progress");
    let root = make_fixture(&tmp);
    let snap = tmp.path().join("progress.bin");
    let (ok, code, stdout, stderr) = run(&[
        "index",
        root.to_str().unwrap(),
        "--out",
        snap.to_str().unwrap(),
        "--progress",
    ]);
    assert!(ok, "index --progress failed: {stderr}");
    assert_ne!(code, 101, "panicked: {stderr}");

    let lines: Vec<&str> = stdout.lines().collect();
    let last = lines.last().copied().unwrap_or_default();
    assert!(
        last.starts_with("indexed 7 entries"),
        "la última línea debe seguir siendo el resumen habitual: {stdout}"
    );

    let progress: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.starts_with("[PROGRESS] "))
        .collect();
    let scans: Vec<usize> = progress
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with("[PROGRESS] phase=scan "))
        .map(|(i, _)| i)
        .collect();
    assert!(!scans.is_empty(), "falta phase=scan: {stdout}");
    let apps = progress
        .iter()
        .position(|l| *l == "[PROGRESS] phase=apps")
        .unwrap_or_else(|| panic!("falta phase=apps: {stdout}"));
    let write = progress
        .iter()
        .position(|l| *l == "[PROGRESS] phase=write entries=7")
        .unwrap_or_else(|| panic!("falta phase=write: {stdout}"));
    let done = progress
        .iter()
        .position(|l| l.starts_with("[PROGRESS] phase=done entries=7 apps=0 excluded=0 ms="))
        .unwrap_or_else(|| panic!("falta phase=done: {stdout}"));
    assert!(
        scans.iter().all(|&i| i < apps),
        "phase=scan debe ir antes de phase=apps: {stdout}"
    );
    assert!(
        apps < write && write < done,
        "orden esperado apps → write → done: {stdout}"
    );
    assert_eq!(
        done,
        progress.len() - 1,
        "phase=done debe ser el último evento: {stdout}"
    );

    let first_scan = progress[scans[0]];
    assert!(
        first_scan.contains(&format!("root={}", root.display())),
        "scan sin root: {first_scan}"
    );
    for campo in ["dirs=", "entries=", "excluded=", "current="] {
        assert!(first_scan.contains(campo), "scan sin {campo}: {first_scan}");
    }

    let snap_plain = tmp.path().join("plain-compare.bin");
    let (ok, _c, _o, err) = run(&[
        "index",
        root.to_str().unwrap(),
        "--out",
        snap_plain.to_str().unwrap(),
    ]);
    assert!(ok, "index sin --progress falló: {err}");
    let with_progress = spotlite_store::read(&snap).expect("snapshot con --progress válido");
    let without_progress =
        spotlite_store::read(&snap_plain).expect("snapshot sin --progress válido");
    assert_eq!(with_progress.entries.len(), 7);
    assert_eq!(with_progress.entries.len(), without_progress.entries.len());
    let mut a: Vec<String> = with_progress
        .entries
        .iter()
        .map(|e| e.path.to_lowercase())
        .collect();
    let mut b: Vec<String> = without_progress
        .entries
        .iter()
        .map(|e| e.path.to_lowercase())
        .collect();
    a.sort();
    b.sort();
    assert_eq!(
        a, b,
        "el snapshot con --progress debe tener las mismas rutas"
    );
}

#[test]
fn search_with_missing_snapshot_fails_cleanly() {
    let tmp = TempDir::new("missing");
    let missing = tmp.path().join("nope.bin");
    let (ok, code, _stdout, stderr) =
        run(&["search", "--snapshot", missing.to_str().unwrap(), "x"]);
    assert!(!ok);
    assert_ne!(code, 101, "panicked: {stderr}");
    assert!(
        stderr.to_lowercase().contains("snapshot"),
        "stderr: {stderr}"
    );
}

#[test]
fn search_with_corrupt_snapshot_fails_cleanly() {
    let tmp = TempDir::new("corrupt");
    let bad = tmp.path().join("bad.bin");
    fs::write(&bad, b"this is not a spotlite snapshot at all").unwrap();
    let (ok, code, _stdout, stderr) = run(&["search", "--snapshot", bad.to_str().unwrap(), "x"]);
    assert!(!ok);
    assert_ne!(code, 101, "panicked: {stderr}");
    assert!(
        stderr.to_lowercase().contains("snapshot"),
        "stderr: {stderr}"
    );
}

#[test]
fn index_with_missing_root_fails_cleanly() {
    let tmp = TempDir::new("noroot");
    let root = tmp.path().join("does-not-exist");
    let snap = tmp.path().join("snap.bin");
    let (ok, code, _stdout, stderr) = run(&[
        "index",
        root.to_str().unwrap(),
        "--out",
        snap.to_str().unwrap(),
    ]);
    assert!(!ok);
    assert_ne!(code, 101, "panicked: {stderr}");
    assert!(!stderr.is_empty());
    assert!(!snap.exists(), "snapshot should not be written");
}

#[test]
fn search_matches_parent_folders_relative_to_the_indexed_root() {
    let tmp = TempDir::new("pathmatch");
    let root = tmp.path().join("docs");
    fs::create_dir_all(root.join("Pagos ITTI")).unwrap();
    fs::create_dir_all(root.join("Otros")).unwrap();
    fs::write(root.join("Pagos ITTI").join("luis_abril.pdf"), "x").unwrap();
    fs::write(root.join("Otros").join("gastos.pdf"), "x").unwrap();
    let snap = tmp.path().join("idx.bin");
    let (ok, _code, _stdout, stderr) = run(&[
        "index",
        root.to_str().unwrap(),
        "--out",
        snap.to_str().unwrap(),
    ]);
    assert!(ok, "index failed: {stderr}");

    // 'itti' no está en el nombre del pdf pero sí en su carpeta padre
    let (ok, _code, stdout, stderr) =
        run(&["search", "--snapshot", snap.to_str().unwrap(), "itti"]);
    assert!(ok, "search failed: {stderr}");
    assert!(
        stdout.contains("luis_abril.pdf"),
        "el pdf dentro de 'Pagos ITTI' debe aparecer: {stdout}"
    );
    assert!(
        !stdout.contains("gastos.pdf"),
        "gastos.pdf no tiene 'itti' ni en nombre ni en carpeta: {stdout}"
    );

    // términos repartidos entre carpeta padre y nombre, con filtro de extensión
    let (ok, _code, stdout, stderr) = run(&[
        "search",
        "--snapshot",
        snap.to_str().unwrap(),
        "ext:pdf pagos luis",
    ]);
    assert!(ok, "search split failed: {stderr}");
    let first = stdout.lines().next().unwrap_or_default();
    assert!(
        first.ends_with("luis_abril.pdf"),
        "primer resultado debe ser el pdf de Luis bajo Pagos ITTI: {stdout}"
    );

    // un componente del path temporal (ancestro por encima del root) no matchea
    let root_component = root
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("pathmatch");
    let token: String = root_component.chars().take(18).collect();
    let (ok, _code, stdout, stderr) =
        run(&["search", "--snapshot", snap.to_str().unwrap(), &token]);
    assert!(ok, "search ancestor failed: {stderr}");
    assert!(
        stdout.trim().is_empty(),
        "un componente ancestro ({token}) no debe matchear archivos: {stdout}"
    );
}
