use spotlite_watch::{WatchEvent, WatchKind, WatchMessage, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(3);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "spotlite-watch-it-{}-{}-{}",
            std::process::id(),
            n,
            tag
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn events(messages: &[WatchMessage]) -> Vec<WatchEvent> {
    messages
        .iter()
        .filter_map(|message| match message {
            WatchMessage::Event(event) => Some(event.clone()),
            WatchMessage::Overflow => None,
        })
        .collect()
}

fn collect_until<F>(rx: &Receiver<WatchMessage>, mut done: F) -> Vec<WatchMessage>
where
    F: FnMut(&[WatchMessage]) -> bool,
{
    let deadline = Instant::now() + TIMEOUT;
    let mut messages = Vec::new();
    while !done(&messages) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(message) => messages.push(message),
            Err(_) => break,
        }
    }
    messages
}

#[test]
fn spawn_with_missing_root_returns_error() {
    let tmp = TempDir::new("missing");
    let missing = tmp.path().join("no-existe");
    let err = match Watcher::spawn(&missing, false) {
        Ok(_) => panic!("spawn debió fallar con root inexistente"),
        Err(err) => err,
    };
    let _: &dyn std::error::Error = &err;
    assert!(!err.to_string().is_empty());
}

#[test]
fn create_file_emits_added() {
    let tmp = TempDir::new("create");
    let (watcher, rx) = Watcher::spawn(tmp.path(), false).unwrap();
    let target = tmp.path().join("nuevo.txt");

    std::fs::write(&target, b"hola").unwrap();

    let messages = collect_until(&rx, |messages| {
        events(messages)
            .iter()
            .any(|event| event.path == target && event.kind == WatchKind::Added && !event.is_dir)
    });
    let seen = events(&messages);
    assert!(
        seen.iter()
            .any(|event| event.path == target && event.kind == WatchKind::Added && !event.is_dir),
        "no llegó Added para {target:?}; eventos: {seen:?}"
    );
    drop(watcher);
}

#[test]
fn drop_watcher_disconnects_channel_within_3s() {
    let tmp = TempDir::new("drop");
    let (watcher, rx) = Watcher::spawn(tmp.path(), true).unwrap();
    let start = Instant::now();
    drop(watcher);

    let deadline = start + TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            panic!("el canal no se desconectó dentro de 3s tras drop");
        }
        match rx.recv_timeout(remaining) {
            Ok(_) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                panic!("el canal no se desconectó dentro de 3s tras drop")
            }
        }
    }
    assert!(start.elapsed() < TIMEOUT);
}

#[test]
fn write_content_emits_modified() {
    let tmp = TempDir::new("modified");
    let target = tmp.path().join("doc.txt");
    std::fs::write(&target, b"inicial").unwrap();
    let (watcher, rx) = Watcher::spawn(tmp.path(), false).unwrap();

    std::fs::write(&target, b"contenido nuevo").unwrap();

    let messages = collect_until(&rx, |messages| {
        events(messages)
            .iter()
            .any(|event| event.path == target && event.kind == WatchKind::Modified)
    });
    let seen = events(&messages);
    assert!(
        seen.iter()
            .any(|event| event.path == target && event.kind == WatchKind::Modified),
        "no llegó Modified para {target:?}; eventos: {seen:?}"
    );
    drop(watcher);
}

#[test]
fn rename_emits_rename_old_and_rename_new() {
    let tmp = TempDir::new("rename");
    let old = tmp.path().join("viejo.txt");
    let new = tmp.path().join("nuevo.txt");
    std::fs::write(&old, b"x").unwrap();
    let (watcher, rx) = Watcher::spawn(tmp.path(), false).unwrap();

    std::fs::rename(&old, &new).unwrap();

    let messages = collect_until(&rx, |messages| {
        let seen = events(messages);
        seen.iter()
            .any(|event| event.path == old && event.kind == WatchKind::RenameOld)
            && seen
                .iter()
                .any(|event| event.path == new && event.kind == WatchKind::RenameNew)
    });
    let seen = events(&messages);
    assert!(
        seen.iter()
            .any(|event| event.path == old && event.kind == WatchKind::RenameOld),
        "no llegó RenameOld para {old:?}; eventos: {seen:?}"
    );
    assert!(
        seen.iter()
            .any(|event| event.path == new && event.kind == WatchKind::RenameNew),
        "no llegó RenameNew para {new:?}; eventos: {seen:?}"
    );
    drop(watcher);
}

#[test]
fn delete_emits_removed() {
    let tmp = TempDir::new("removed");
    let target = tmp.path().join("borrame.txt");
    std::fs::write(&target, b"x").unwrap();
    let (watcher, rx) = Watcher::spawn(tmp.path(), false).unwrap();

    std::fs::remove_file(&target).unwrap();

    let messages = collect_until(&rx, |messages| {
        events(messages)
            .iter()
            .any(|event| event.path == target && event.kind == WatchKind::Removed)
    });
    let seen = events(&messages);
    assert!(
        seen.iter()
            .any(|event| event.path == target && event.kind == WatchKind::Removed),
        "no llegó Removed para {target:?}; eventos: {seen:?}"
    );
    drop(watcher);
}

#[test]
fn create_directory_emits_added_with_is_dir() {
    let tmp = TempDir::new("mkdir");
    let target = tmp.path().join("carpeta");
    let (watcher, rx) = Watcher::spawn(tmp.path(), false).unwrap();

    std::fs::create_dir(&target).unwrap();

    let messages = collect_until(&rx, |messages| {
        events(messages)
            .iter()
            .any(|event| event.path == target && event.kind == WatchKind::Added && event.is_dir)
    });
    let seen = events(&messages);
    assert!(
        seen.iter()
            .any(|event| event.path == target && event.kind == WatchKind::Added && event.is_dir),
        "no llegó Added is_dir=true para {target:?}; eventos: {seen:?}"
    );
    drop(watcher);
}

#[test]
fn recursive_watcher_detects_subdirectory_change() {
    let tmp = TempDir::new("recursive");
    let sub = tmp.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let target = sub.join("dentro.txt");
    let (watcher, rx) = Watcher::spawn(tmp.path(), true).unwrap();

    std::fs::write(&target, b"x").unwrap();

    let messages = collect_until(&rx, |messages| {
        events(messages)
            .iter()
            .any(|event| event.path == target && event.kind == WatchKind::Added)
    });
    let seen = events(&messages);
    assert!(
        seen.iter()
            .any(|event| event.path == target && event.kind == WatchKind::Added),
        "watcher recursivo no detectó {target:?}; eventos: {seen:?}"
    );
    drop(watcher);
}

#[test]
fn non_recursive_watcher_ignores_subdirectory_change() {
    let tmp = TempDir::new("nonrecursive");
    let sub = tmp.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let nested = sub.join("dentro.txt");
    let (watcher, rx) = Watcher::spawn(tmp.path(), false).unwrap();

    std::fs::write(&nested, b"x").unwrap();

    let deadline = Instant::now() + Duration::from_millis(600);
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(remaining) {
            Ok(message) => {
                if let WatchMessage::Event(event) = message {
                    assert!(
                        !event.path.starts_with(&sub),
                        "watcher no recursivo emitió evento de subdirectorio: {event:?}"
                    );
                }
            }
            Err(_) => break,
        }
    }

    // El watcher sigue vivo para cambios directos en la raíz.
    let top = tmp.path().join("arriba.txt");
    std::fs::write(&top, b"x").unwrap();
    let messages = collect_until(&rx, |messages| {
        events(messages)
            .iter()
            .any(|event| event.path == top && event.kind == WatchKind::Added)
    });
    let seen = events(&messages);
    assert!(
        seen.iter()
            .any(|event| event.path == top && event.kind == WatchKind::Added),
        "watcher no recursivo no vio cambio en la raíz; eventos: {seen:?}"
    );
    drop(watcher);
}

#[test]
fn duplicate_modified_events_are_tolerated() {
    let tmp = TempDir::new("dupes");
    let target = tmp.path().join("dup.txt");
    std::fs::write(&target, b"0").unwrap();
    let (watcher, rx) = Watcher::spawn(tmp.path(), false).unwrap();

    std::fs::write(&target, b"1").unwrap();
    std::fs::write(&target, b"22").unwrap();

    let messages = collect_until(&rx, |messages| {
        events(messages)
            .iter()
            .any(|event| event.path == target && event.kind == WatchKind::Modified)
    });
    let seen = events(&messages);
    let modified = seen
        .iter()
        .filter(|event| event.path == target && event.kind == WatchKind::Modified)
        .count();
    assert!(
        modified >= 1,
        "se esperaba al menos un Modified para {target:?}; eventos: {seen:?}"
    );
    drop(watcher);
}
