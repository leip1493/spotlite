use std::path::Path;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use spotlite_core::entry::Entry;
use spotlite_index::Index;
use spotlite_store::{Snapshot, SnapshotMeta, write_atomic};
use spotlite_walk::{WalkOptions, walk};
use spotlite_watch::{WatchEvent, WatchKind, WatchMessage, Watcher};

/// Aplica un evento del watcher al índice y describe la mutación realizada.
/// `None` si el evento no cambió nada (p. ej. borrado de algo no indexado).
///
/// Los renombres llegan como `RenameOld` + `RenameNew`: el primero se trata
/// como baja (de subárbol si es directorio) y el segundo como alta con
/// re-indexado del subárbol, así no hace falta emparejar eventos.
pub fn apply_event(index: &mut Index, ev: &WatchEvent) -> Option<&'static str> {
    let path = ev.path.to_str()?;
    match ev.kind {
        WatchKind::Added | WatchKind::RenameNew => add_or_update(index, path),
        WatchKind::Modified => {
            if Path::new(path).exists() {
                add_or_update(index, path)
            } else {
                index.remove_by_path(path).then_some("removed")
            }
        }
        WatchKind::Removed | WatchKind::RenameOld => {
            index.remove_by_path(path).then_some("removed")
        }
    }
}

fn add_or_update(index: &mut Index, path: &str) -> Option<&'static str> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        // Mismo criterio que el walker: los reparse points no se indexan.
        return None;
    }
    let is_dir = meta.is_dir();
    let existed = index.find_by_path(path).is_some();
    let size = if is_dir { 0 } else { meta.len() };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    index.upsert(Entry::from_path(path, is_dir, size, mtime, 0));
    if is_dir {
        // Un directorio recién agregado/movido al árbol puede traer hijos que
        // el watcher no va a reportar (p. ej. movido desde fuera del root).
        let outcome = walk(Path::new(path), &WalkOptions::default());
        for entry in outcome.entries {
            index.upsert(entry);
        }
    }
    Some(if existed { "updated" } else { "added" })
}

/// Observa `root` (recursivo) aplicando los cambios al índice cargado desde
/// `snapshot_path`. Si `seconds` está presente, termina pasado ese tiempo.
/// Siempre persiste el snapshot actualizado al salir y devuelve un resumen.
pub fn run_watch(
    root: &str,
    snapshot_path: &str,
    seconds: Option<u64>,
    settings: &spotlite_config::ExclusionSettings,
) -> Result<String, String> {
    let root_path = Path::new(root);
    if !root_path.is_dir() {
        return Err(format!("root is not a directory: {root}"));
    }
    let rules = spotlite_config::ExclusionRules::from_settings(settings);
    let snap = spotlite_store::read(Path::new(snapshot_path))
        .map_err(|e| format!("cannot load snapshot {snapshot_path}: {e}"))?;
    let roots = snap.meta.roots;
    let mut index = Index::from_entries(snap.entries).with_roots(roots.clone());
    let (watcher, rx) =
        Watcher::spawn(root_path, true).map_err(|e| format!("cannot watch {root}: {e}"))?;
    let started = Instant::now();
    let deadline = seconds.map(|s| started + Duration::from_secs(s));
    let mut applied: usize = 0;
    let mut overflows: usize = 0;
    let mut skipped_excluded: usize = 0;
    loop {
        if let Some(deadline) = deadline
            && Instant::now() >= deadline
        {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(WatchMessage::Event(ev)) => {
                // Se evalúa relativo al root observado: los ancestros del root
                // (p. ej. ...\AppData\Local\Temp) no deben excluir todo.
                let rel = ev.path.strip_prefix(root_path).unwrap_or(&ev.path);
                if rules.is_excluded_path(rel) {
                    skipped_excluded += 1;
                    continue;
                }
                if let Some(what) = apply_event(&mut index, &ev) {
                    println!("{what}\t{}", ev.path.display());
                    applied += 1;
                }
            }
            Ok(WatchMessage::Overflow) => {
                overflows += 1;
                println!("overflow\t{root}: reindexando");
                let opts = WalkOptions {
                    exclusion_rules: rules.clone(),
                    ..WalkOptions::default()
                };
                let outcome = walk(root_path, &opts);
                index = Index::from_entries(outcome.entries).with_roots(roots.clone());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(watcher);
    let created_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let entries = index.entries();
    let count = entries.len();
    let snapshot = Snapshot {
        meta: SnapshotMeta {
            created_unix,
            journal_id: None,
            last_usn: None,
            roots: vec![root.to_string()],
        },
        entries,
    };
    write_atomic(Path::new(snapshot_path), &snapshot)
        .map_err(|e| format!("cannot write snapshot {snapshot_path}: {e}"))?;
    Ok(format!(
        "watched {applied} changes ({overflows} overflows, {skipped_excluded} excluded); saved {count} entries -> {snapshot_path}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use spotlite_core::entry::Entry;
    use spotlite_watch::WatchKind;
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
                "spotlite-watchcmd-{tag}-{}-{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn ev(path: &Path, kind: WatchKind, is_dir: bool) -> WatchEvent {
        WatchEvent {
            path: path.to_path_buf(),
            kind,
            is_dir,
        }
    }

    #[test]
    fn added_file_is_upserted_with_real_metadata() {
        let tmp = TempDir::new("added");
        let p = tmp.0.join("nuevo.txt");
        fs::write(&p, b"12345").unwrap();
        let mut idx = Index::new();
        assert_eq!(
            apply_event(&mut idx, &ev(&p, WatchKind::Added, false)),
            Some("added")
        );
        let e = idx.find_by_path(p.to_str().unwrap()).expect("entry");
        assert_eq!(e.size, 5);
        assert!(!e.is_dir);
        assert!(e.mtime > 0);
        assert_eq!(idx.search("nuevo", 10).len(), 1);
    }

    #[test]
    fn added_directory_also_indexes_the_subtree() {
        let tmp = TempDir::new("addir");
        let dir = tmp.0.join("nueva");
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("hijo.txt"), b"x").unwrap();
        fs::write(dir.join("sub").join("nieto.txt"), b"y").unwrap();
        let mut idx = Index::new();
        assert_eq!(
            apply_event(&mut idx, &ev(&dir, WatchKind::Added, true)),
            Some("added")
        );
        assert!(idx.find_by_path(dir.to_str().unwrap()).unwrap().is_dir);
        assert!(
            idx.find_by_path(dir.join("hijo.txt").to_str().unwrap())
                .is_some()
        );
        assert!(
            idx.find_by_path(dir.join("sub").join("nieto.txt").to_str().unwrap())
                .is_some()
        );
    }

    #[test]
    fn added_directory_counts_as_updated_when_it_was_already_indexed() {
        let tmp = TempDir::new("re-addir");
        let dir = tmp.0.join("existente");
        fs::create_dir_all(&dir).unwrap();
        let mut idx = Index::new();
        idx.upsert(Entry::from_path(dir.to_str().unwrap(), true, 0, 1, 42));
        assert_eq!(
            apply_event(&mut idx, &ev(&dir, WatchKind::Added, true)),
            Some("updated")
        );
        assert_eq!(idx.len(), 1);
        assert_eq!(idx.find_by_path(dir.to_str().unwrap()).unwrap().file_id, 42);
    }

    #[test]
    fn modified_file_updates_existing_entry_in_place_keeping_known_file_id() {
        let tmp = TempDir::new("mod");
        let p = tmp.0.join("doc.txt");
        fs::write(&p, b"v1").unwrap();
        let mut idx = Index::new();
        idx.upsert(Entry::from_path(p.to_str().unwrap(), false, 2, 1, 99));
        fs::write(&p, b"version dos").unwrap();
        assert_eq!(
            apply_event(&mut idx, &ev(&p, WatchKind::Modified, false)),
            Some("updated")
        );
        assert_eq!(idx.len(), 1);
        let e = idx.find_by_path(p.to_str().unwrap()).unwrap();
        assert_eq!(e.size, 11);
        assert_eq!(e.file_id, 99);
    }

    #[test]
    fn removed_file_is_dropped_and_unknown_remove_is_ignored() {
        let tmp = TempDir::new("rm");
        let p = tmp.0.join("viejo.txt");
        let mut idx = Index::new();
        idx.upsert(Entry::from_path(p.to_str().unwrap(), false, 1, 1, 7));
        assert_eq!(
            apply_event(&mut idx, &ev(&p, WatchKind::Removed, false)),
            Some("removed")
        );
        assert_eq!(idx.len(), 0);
        assert_eq!(
            apply_event(&mut idx, &ev(&p, WatchKind::Removed, false)),
            None
        );
    }

    #[test]
    fn rename_old_drops_subtree_and_rename_new_reindexes_it() {
        let tmp = TempDir::new("ren");
        let old = tmp.0.join("vieja");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("x.txt"), b"x").unwrap();
        let mut idx = Index::new();
        idx.upsert(Entry::from_path(old.to_str().unwrap(), true, 0, 1, 50));
        idx.upsert(Entry::from_path(
            old.join("x.txt").to_str().unwrap(),
            false,
            1,
            1,
            51,
        ));
        let new = tmp.0.join("nueva");
        fs::rename(&old, &new).unwrap();
        assert_eq!(
            apply_event(&mut idx, &ev(&old, WatchKind::RenameOld, true)),
            Some("removed")
        );
        assert_eq!(idx.len(), 0);
        let what = apply_event(&mut idx, &ev(&new, WatchKind::RenameNew, true));
        assert!(what == Some("added") || what == Some("updated"), "{what:?}");
        assert!(idx.find_by_path(new.to_str().unwrap()).unwrap().is_dir);
        assert!(
            idx.find_by_path(new.join("x.txt").to_str().unwrap())
                .is_some()
        );
        assert!(idx.find_by_path(old.to_str().unwrap()).is_none());
    }

    #[test]
    fn modified_event_for_vanished_path_removes_stale_entry() {
        let tmp = TempDir::new("stale");
        let p = tmp.0.join("fantasma.txt");
        let mut idx = Index::new();
        idx.upsert(Entry::from_path(p.to_str().unwrap(), false, 1, 1, 3));
        assert_eq!(
            apply_event(&mut idx, &ev(&p, WatchKind::Modified, false)),
            Some("removed")
        );
        assert_eq!(idx.len(), 0);
    }

    #[test]
    fn added_event_for_vanished_path_is_ignored() {
        let tmp = TempDir::new("race");
        let p = tmp.0.join("efimero.txt");
        let mut idx = Index::new();
        assert_eq!(
            apply_event(&mut idx, &ev(&p, WatchKind::Added, false)),
            None
        );
        assert_eq!(idx.len(), 0);
    }
}
