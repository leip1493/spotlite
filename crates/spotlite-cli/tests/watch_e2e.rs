use std::fs;
use std::io::Read;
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
            "spotlite-watch-{tag}-{}-{nanos}",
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

fn run(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_spotlite-cli"))
        .args(args)
        .output()
        .expect("spawn spotlite-cli");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn watch_applies_live_changes_and_persists_the_snapshot() {
    let tmp = TempDir::new("e2e");
    let root = tmp.path().join("tree");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("a.md"), "uno").unwrap();
    fs::write(root.join("b.md"), "dos").unwrap();
    fs::write(root.join("sub").join("keep.md"), "tres").unwrap();
    let snap = tmp.path().join("snap.bin");

    let (ok, out, err) = run(&[
        "index",
        root.to_str().unwrap(),
        "--out",
        snap.to_str().unwrap(),
    ]);
    assert!(ok, "index failed: {err} {out}");

    let mut child = Command::new(env!("CARGO_BIN_EXE_spotlite-cli"))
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
    fs::write(root.join("c-nuevo.md"), "cuatro").unwrap();
    fs::rename(root.join("a.md"), root.join("a-renombrado.md")).unwrap();
    fs::remove_file(root.join("b.md")).unwrap();

    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("watch did not exit in time");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut stdout = String::new();
    let mut stderr = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    assert!(status.success(), "watch failed: {stderr}");
    assert!(stdout.contains("c-nuevo.md"), "stdout: {stdout}");
    assert!(stdout.contains("a-renombrado.md"), "stdout: {stdout}");
    assert!(stdout.contains("saved"), "summary missing: {stdout}");

    // El snapshot persistido refleja los cambios en vivo.
    let (ok, out, err) = run(&["search", "--snapshot", snap.to_str().unwrap(), "'c-nuevo"]);
    assert!(ok, "search failed: {err}");
    assert!(out.contains("c-nuevo.md"), "search c-nuevo: {out}");

    let (ok, out, _) = run(&[
        "search",
        "--snapshot",
        snap.to_str().unwrap(),
        "'a-renombrado",
    ]);
    assert!(ok);
    assert!(out.contains("a-renombrado.md"), "{out}");

    let (ok, out, _) = run(&["search", "--snapshot", snap.to_str().unwrap(), "'b.md"]);
    assert!(ok);
    assert!(!out.contains("b.md"), "b.md should be gone: {out}");

    let (ok, out, _) = run(&["search", "--snapshot", snap.to_str().unwrap(), "'a.md"]);
    assert!(ok);
    assert!(!out.contains("a.md"), "a.md should be gone: {out}");

    let (ok, out, _) = run(&["search", "--snapshot", snap.to_str().unwrap(), "'keep.md"]);
    assert!(ok);
    assert!(out.contains("keep.md"), "keep.md should survive: {out}");
}
