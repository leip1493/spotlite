use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use spotlite_store::{Snapshot, SnapshotMeta, write_atomic};
use spotlite_walk::{WalkOptions, walk, walk_with_progress};

/// Intervalo mínimo entre líneas `[PROGRESS] phase=scan` consecutivas.
const PROGRESS_THROTTLE: Duration = Duration::from_millis(150);

/// Destino de las líneas `[PROGRESS]`: cualquier `Write` seguro de enviar entre
/// hilos (el callback del walk exige `Send`). Se escribe y se hace `flush()` por
/// línea para que el consumidor vea el progreso de inmediato.
pub type ProgressSink = Arc<Mutex<Box<dyn Write + Send>>>;

/// Construye un [`ProgressSink`] a partir de un `Write` (p. ej. `std::io::stdout()`).
pub fn progress_sink<W: Write + Send + 'static>(writer: W) -> ProgressSink {
    Arc::new(Mutex::new(Box::new(writer) as Box<dyn Write + Send>))
}

/// Sustituye `\r` y `\n` por espacios: cada evento debe ocupar una sola línea
/// aunque una ruta de NTFS contenga saltos de línea.
fn sanitize_field(value: &str) -> String {
    value
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect()
}

/// Línea legible por máquina del evento de escaneo.
fn scan_line(root: &str, dirs: u64, entries: u64, excluded: u64, current_dir: &str) -> String {
    format!(
        "[PROGRESS] phase=scan root={} dirs={dirs} entries={entries} excluded={excluded} current={}",
        sanitize_field(root),
        sanitize_field(current_dir)
    )
}

/// Escribe una línea `[PROGRESS]` y hace `flush()` inmediato. Un fallo de
/// escritura (p. ej. stdout cerrado) no debe abortar el indexado.
fn write_progress_line(sink: &ProgressSink, line: &str) {
    let mut guard = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _ = writeln!(guard, "{line}");
    let _ = guard.flush();
}

/// Snapshot por defecto: `%LOCALAPPDATA%\spotlite\index\default.bin`.
pub fn default_snapshot_path(local_app_data: Option<&str>) -> PathBuf {
    match local_app_data {
        Some(dir) if !dir.is_empty() => spotlite_config::data_dir_from(Some(dir))
            .join("index")
            .join("default.bin"),
        _ => PathBuf::from("spotlite-index.bin"),
    }
}

/// ¿Hace falta deduplicar rutas al recorrer varias raíces?
///
/// Con una sola raíz `walk` ya garantiza rutas únicas y reservar el conjunto
/// sería memoria de sobra; con cero raíces `run_index` falla antes de llegar
/// al recorrido.
fn needs_cross_root_dedup(root_count: usize) -> bool {
    root_count > 1
}

pub fn run_index(
    roots: &[String],
    out: &str,
    with_apps: bool,
    settings: &spotlite_config::ExclusionSettings,
) -> Result<String, String> {
    run_index_with_progress(roots, out, with_apps, settings, None)
}

/// Igual que [`run_index`], pero si `progress` es `Some` emite líneas
/// `[PROGRESS]` legibles por máquina con `flush()` inmediato mientras indexa.
pub fn run_index_with_progress(
    roots: &[String],
    out: &str,
    with_apps: bool,
    settings: &spotlite_config::ExclusionSettings,
    progress: Option<ProgressSink>,
) -> Result<String, String> {
    if roots.is_empty() {
        return Err("no se indico ninguna carpeta para indexar".to_string());
    }
    let mut root_paths: Vec<PathBuf> = Vec::with_capacity(roots.len());
    for root in roots {
        let path = PathBuf::from(root);
        if !path.is_dir() {
            return Err(format!("root is not a directory: {root}"));
        }
        root_paths.push(path);
    }
    let started = Instant::now();
    let rules = spotlite_config::ExclusionRules::from_settings(settings);
    let opts = WalkOptions {
        exclusion_rules: rules,
        ..WalkOptions::default()
    };
    let mut entries = Vec::new();
    let mut excluded = 0usize;
    let mut error_count = 0usize;
    {
        // El `HashSet` de deduplicación solo se reserva con varias raíces y se
        // libera al cerrar este bloque, apenas termina el recorrido: así no
        // queda vivo durante la enumeración de apps ni al escribir el snapshot.
        let mut seen: Option<HashSet<String>> =
            needs_cross_root_dedup(root_paths.len()).then(HashSet::new);
        for (index, root_path) in root_paths.iter().enumerate() {
            let outcome = match progress.as_ref() {
                Some(sink) => {
                    let root_label = roots[index].as_str();
                    let mut last_emit: Option<Instant> = None;
                    let mut last_written: Option<String> = None;
                    let mut pending: Option<String> = None;
                    let outcome = walk_with_progress(root_path, &opts, |event| {
                        let line = scan_line(
                            root_label,
                            event.dirs_scanned,
                            event.entries_found,
                            event.excluded,
                            &event.current_dir,
                        );
                        let now = Instant::now();
                        let due =
                            last_emit.is_none_or(|t| now.duration_since(t) >= PROGRESS_THROTTLE);
                        if due {
                            if last_written.as_deref() != Some(line.as_str()) {
                                write_progress_line(sink, &line);
                                last_written = Some(line);
                            }
                            last_emit = Some(now);
                            pending = None;
                        } else {
                            pending = Some(line);
                        }
                    });
                    // El throttling no debe ocultar el último evento del walk
                    // (si no repite exactamente la línea ya emitida).
                    if let Some(line) = pending
                        && last_written.as_deref() != Some(line.as_str())
                    {
                        write_progress_line(sink, &line);
                    }
                    outcome
                }
                None => walk(root_path, &opts),
            };
            excluded += outcome.excluded;
            error_count += outcome.errors.len();
            for entry in outcome.entries {
                let fresh = match seen.as_mut() {
                    Some(seen) => seen.insert(entry.path.to_lowercase()),
                    None => true,
                };
                if fresh {
                    entries.push(entry);
                }
            }
        }
    }
    if let Some(sink) = &progress {
        write_progress_line(sink, "[PROGRESS] phase=apps");
    }
    let mut app_count = 0usize;
    if with_apps {
        let shortcuts =
            spotlite_apps::enumerate_shortcut_apps(&spotlite_apps::default_shortcut_roots());
        app_count += shortcuts.len();
        entries.extend(shortcuts.iter().map(|a| a.to_entry()));
        let uwp = spotlite_apps::enumerate_uwp_apps();
        app_count += uwp.len();
        entries.extend(uwp.iter().map(|a| a.to_entry()));
    }
    let count = entries.len();
    let created_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let snapshot = Snapshot {
        meta: SnapshotMeta {
            created_unix,
            journal_id: None,
            last_usn: None,
            roots: roots.to_vec(),
        },
        entries,
    };
    let out_path = Path::new(out);
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    if let Some(sink) = &progress {
        write_progress_line(sink, &format!("[PROGRESS] phase=write entries={count}"));
    }
    write_atomic(out_path, &snapshot).map_err(|e| format!("cannot write snapshot {out}: {e}"))?;
    let elapsed_ms = started.elapsed().as_millis();
    if let Some(sink) = &progress {
        write_progress_line(
            sink,
            &format!(
                "[PROGRESS] phase=done entries={count} apps={app_count} excluded={excluded} ms={elapsed_ms}"
            ),
        );
    }
    Ok(format!(
        "indexed {count} entries ({app_count} apps, {excluded} excluded, {error_count} errors) in {elapsed_ms} ms -> {out}"
    ))
}

#[cfg(test)]
mod tests {
    use super::{default_snapshot_path, needs_cross_root_dedup};
    use std::path::PathBuf;

    #[test]
    fn default_snapshot_lives_under_local_app_data() {
        assert_eq!(
            default_snapshot_path(Some("C:\\Users\\x\\AppData\\Local")),
            PathBuf::from("C:\\Users\\x\\AppData\\Local")
                .join("spotlite")
                .join("index")
                .join("default.bin")
        );
    }

    #[test]
    fn default_snapshot_falls_back_when_local_app_data_is_missing_or_empty() {
        assert_eq!(
            default_snapshot_path(None),
            PathBuf::from("spotlite-index.bin")
        );
        assert_eq!(
            default_snapshot_path(Some("")),
            PathBuf::from("spotlite-index.bin")
        );
    }

    #[test]
    fn run_index_supports_multiple_roots_in_snapshot_meta() {
        let base = std::env::temp_dir().join(format!("spotlite-cli-multi-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root_a = base.join("a");
        let root_b = base.join("b");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        std::fs::write(root_a.join("uno.txt"), b"1").unwrap();
        std::fs::write(root_b.join("dos.txt"), b"2").unwrap();
        let out = base.join("snap.bin");
        let settings = spotlite_config::ExclusionSettings::default();
        let roots = vec![
            root_a.to_string_lossy().into_owned(),
            root_b.to_string_lossy().into_owned(),
        ];
        let summary = super::run_index(&roots, out.to_string_lossy().as_ref(), false, &settings)
            .expect("index multi-root");
        assert!(summary.contains("indexed"));
        let snap = spotlite_store::read(&out).unwrap();
        assert_eq!(snap.meta.roots.len(), 2);
        assert!(snap.entries.iter().any(|e| e.path.ends_with("uno.txt")));
        assert!(snap.entries.iter().any(|e| e.path.ends_with("dos.txt")));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cross_root_dedup_only_applies_with_multiple_roots() {
        assert!(!needs_cross_root_dedup(0));
        assert!(
            !needs_cross_root_dedup(1),
            "una sola raíz no debe reservar el HashSet de deduplicación"
        );
        assert!(needs_cross_root_dedup(2));
    }

    #[test]
    fn run_index_single_root_keeps_every_entry() {
        let base = std::env::temp_dir().join(format!("spotlite-cli-single-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join("uno.txt"), b"1").unwrap();
        std::fs::write(sub.join("dos.txt"), b"2").unwrap();
        let out = base.join("snap.bin");
        let settings = spotlite_config::ExclusionSettings::default();
        let roots = vec![root.to_string_lossy().into_owned()];
        let summary = super::run_index(&roots, out.to_string_lossy().as_ref(), false, &settings)
            .expect("index single-root");
        assert!(summary.contains("indexed"));
        let snap = spotlite_store::read(&out).unwrap();
        assert_eq!(snap.meta.roots, roots);
        assert_eq!(
            snap.entries
                .iter()
                .filter(|e| e.path.ends_with("uno.txt"))
                .count(),
            1
        );
        assert_eq!(
            snap.entries
                .iter()
                .filter(|e| e.path.ends_with("dos.txt"))
                .count(),
            1
        );
        let mut keys: Vec<String> = snap.entries.iter().map(|e| e.path.to_lowercase()).collect();
        let total = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(
            keys.len(),
            total,
            "con una sola raíz no debe haber rutas repetidas"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn run_index_multi_root_dedupes_paths_repeated_across_roots() {
        let base =
            std::env::temp_dir().join(format!("spotlite-cli-overlap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root_a = base.join("a");
        let root_b = root_a.join("sub");
        std::fs::create_dir_all(&root_b).unwrap();
        std::fs::write(root_a.join("solo_a.txt"), b"a").unwrap();
        std::fs::write(root_b.join("repetido.txt"), b"r").unwrap();
        let out = base.join("snap.bin");
        let settings = spotlite_config::ExclusionSettings::default();
        let roots = vec![
            root_a.to_string_lossy().into_owned(),
            root_b.to_string_lossy().into_owned(),
        ];
        super::run_index(&roots, out.to_string_lossy().as_ref(), false, &settings)
            .expect("index multi-root solapado");
        let snap = spotlite_store::read(&out).unwrap();
        assert_eq!(snap.meta.roots, roots);
        assert_eq!(
            snap.entries
                .iter()
                .filter(|e| e.path.ends_with("repetido.txt"))
                .count(),
            1,
            "la ruta presente en ambas raíces debe deduplicarse"
        );
        assert_eq!(
            snap.entries
                .iter()
                .filter(|e| e.path.ends_with("solo_a.txt"))
                .count(),
            1
        );
        let mut keys: Vec<String> = snap.entries.iter().map(|e| e.path.to_lowercase()).collect();
        let total = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(
            keys.len(),
            total,
            "con varias raíces no debe quedar ninguna ruta repetida"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Buffer compartido para inspeccionar lo que `run_index_with_progress`
    /// escribe como líneas `[PROGRESS]` sin tocar la stdout real.
    #[derive(Clone, Default)]
    struct SharedSink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl SharedSink {
        fn contents(&self) -> String {
            let guard = self.0.lock().unwrap();
            String::from_utf8_lossy(&guard).into_owned()
        }
    }

    impl std::io::Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn temp_base(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base =
            std::env::temp_dir().join(format!("spotlite-cli-{tag}-{}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn lineas_de_progreso_sanitizan_saltos_de_linea() {
        let line = super::scan_line(
            "C:\\raiz\nrara",
            3,
            7,
            2,
            "C:\\rojo\\con\nsalto\r\ny retorno",
        );
        assert!(
            !line.contains('\n'),
            "la línea no debe contener \\n: {line:?}"
        );
        assert!(
            !line.contains('\r'),
            "la línea no debe contener \\r: {line:?}"
        );
        assert!(
            line.starts_with("[PROGRESS] phase=scan root=C:\\raiz rara dirs=3 entries=7 excluded=2 current=C:\\rojo\\con salto"),
            "línea inesperada: {line:?}"
        );
    }

    #[test]
    fn run_index_sin_progreso_no_escribe_lineas() {
        let base = temp_base("noprogress-unit");
        let root = base.join("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("uno.txt"), b"1").unwrap();
        let out = base.join("snap.bin");
        let settings = spotlite_config::ExclusionSettings::default();
        let roots = vec![root.to_string_lossy().into_owned()];
        let buffer = SharedSink::default();
        let sink = super::progress_sink(buffer.clone());
        let summary = super::run_index_with_progress(
            &roots,
            out.to_string_lossy().as_ref(),
            false,
            &settings,
            None,
        )
        .expect("index sin progreso");
        assert!(summary.starts_with("indexed "), "{summary}");
        assert!(
            buffer.contents().is_empty(),
            "sin sink de progreso no se escribe nada: {:?}",
            buffer.contents()
        );
        // El sink real solo escribe cuando se pasa explícitamente.
        let summary = super::run_index_with_progress(
            &roots,
            out.to_string_lossy().as_ref(),
            false,
            &settings,
            Some(sink),
        )
        .expect("index con progreso");
        assert!(summary.starts_with("indexed "), "{summary}");
        assert!(!buffer.contents().is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn run_index_con_progreso_emite_fases_en_orden_y_mismo_snapshot() {
        let base = temp_base("progress-unit");
        let root = base.join("root");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("uno.txt"), b"1").unwrap();
        std::fs::write(root.join("sub").join("dos.txt"), b"2").unwrap();
        let out_plain = base.join("plain.bin");
        let out_progress = base.join("progress.bin");
        let settings = spotlite_config::ExclusionSettings::default();
        let roots = vec![root.to_string_lossy().into_owned()];

        let plain_summary = super::run_index(
            &roots,
            out_plain.to_string_lossy().as_ref(),
            false,
            &settings,
        )
        .expect("index sin progreso");
        let buffer = SharedSink::default();
        let sink = super::progress_sink(buffer.clone());
        let progress_summary = super::run_index_with_progress(
            &roots,
            out_progress.to_string_lossy().as_ref(),
            false,
            &settings,
            Some(sink),
        )
        .expect("index con progreso");

        assert!(plain_summary.starts_with("indexed "), "{plain_summary}");
        assert!(
            progress_summary.starts_with("indexed "),
            "{progress_summary}"
        );

        let text = buffer.contents();
        let lines: Vec<&str> = text.lines().collect();
        assert!(!lines.is_empty(), "debe emitir líneas de progreso");
        assert!(
            lines.iter().all(|l| l.starts_with("[PROGRESS] ")),
            "solo líneas [PROGRESS]: {text}"
        );

        let scans: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.starts_with("[PROGRESS] phase=scan "))
            .map(|(i, _)| i)
            .collect();
        assert!(!scans.is_empty(), "falta phase=scan: {text}");
        let apps = lines
            .iter()
            .position(|l| *l == "[PROGRESS] phase=apps")
            .unwrap_or_else(|| panic!("falta phase=apps: {text}"));
        let write = lines
            .iter()
            .position(|l| *l == "[PROGRESS] phase=write entries=3")
            .unwrap_or_else(|| panic!("falta phase=write: {text}"));
        let done = lines
            .iter()
            .position(|l| l.starts_with("[PROGRESS] phase=done entries=3 apps=0 excluded=0 ms="))
            .unwrap_or_else(|| panic!("falta phase=done: {text}"));
        assert!(
            scans.iter().all(|&i| i < apps),
            "phase=scan debe ir antes de phase=apps: {text}"
        );
        assert!(
            apps < write,
            "phase=apps debe ir antes de phase=write: {text}"
        );
        assert!(
            write < done,
            "phase=write debe ir antes de phase=done: {text}"
        );
        assert_eq!(
            done,
            lines.len() - 1,
            "phase=done debe ser el último: {text}"
        );

        let scan = lines[scans[0]];
        assert!(scan.contains(&format!("root={}", root.display())), "{scan}");
        assert!(scan.contains("dirs="), "{scan}");
        assert!(scan.contains("entries="), "{scan}");
        assert!(scan.contains("excluded="), "{scan}");
        assert!(scan.contains("current="), "{scan}");

        let plain = spotlite_store::read(&out_plain).unwrap();
        let progress_snap = spotlite_store::read(&out_progress).unwrap();
        assert_eq!(plain.entries.len(), 3);
        assert_eq!(progress_snap.entries.len(), plain.entries.len());
        let mut plain_paths: Vec<String> = plain
            .entries
            .iter()
            .map(|e| e.path.to_lowercase())
            .collect();
        let mut progress_paths: Vec<String> = progress_snap
            .entries
            .iter()
            .map(|e| e.path.to_lowercase())
            .collect();
        plain_paths.sort();
        progress_paths.sort();
        assert_eq!(plain_paths, progress_paths);
        let _ = std::fs::remove_dir_all(&base);
    }
}
