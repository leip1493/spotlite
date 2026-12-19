//! Herramienta de diagnóstico: estadísticas de profundidad, diff de
//! exclusiones y benchmark de búsquedas sobre un snapshot de Spotlite.
//!
//! Uso:
//!   snapshot_stats stats <snapshot> <root>
//!   snapshot_stats diff <snapshot_con_exclusiones> <snapshot_sin_exclusiones> <root>
//!   snapshot_stats bench <snapshot> <iteraciones> <limit> <query>...
//!
//! No forma parte del binario; se corre con:
//!   cargo run --release -p spotlite-cli --example snapshot_stats -- <args>

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::Instant;

use spotlite_index::Index;
use spotlite_store::{Snapshot, read};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("stats") if args.len() == 3 => stats(&args[1], &args[2]),
        Some("diff") if args.len() == 4 => diff(&args[1], &args[2], &args[3]),
        Some("bench") if args.len() >= 5 => {
            let iters: usize = args[2].parse().unwrap_or(5);
            let limit: usize = args[3].parse().unwrap_or(8);
            bench(&args[1], iters, limit, &args[4..])
        }
        _ => Err(
            "uso:\n  snapshot_stats stats <snapshot> <root>\n  snapshot_stats diff <con_exclusiones> <sin_exclusiones> <root>\n  snapshot_stats bench <snapshot> <iters> <limit> <query>..."
                .to_string(),
        ),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(2);
    }
}

fn normalize_root(root: &str) -> String {
    let s = root.replace('/', "\\");
    if s.len() > 3 {
        s.trim_end_matches('\\').to_string()
    } else {
        s
    }
}

fn load(path: &str) -> Result<Snapshot, String> {
    read(Path::new(path)).map_err(|e| format!("no se pudo leer {path}: {e}"))
}

/// `Some(relativo)` si el path cuelga del root; `None` si está fuera.
fn relative_to<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    let prefix = format!("{root}\\");
    path.strip_prefix(&prefix)
        .or_else(|| (path == root).then_some(""))
}

/// Nivel relativo al root: hijo directo = 1.
fn level_of(relative: &str) -> usize {
    if relative.is_empty() {
        0
    } else {
        relative.matches('\\').count() + 1
    }
}

fn stats(snapshot_path: &str, root_arg: &str) -> Result<(), String> {
    let snap = load(snapshot_path)?;
    let root = normalize_root(root_arg);
    let total = snap.entries.len();
    let mut in_root = 0usize;
    let mut dirs = 0usize;
    let mut files = 0usize;
    let mut shell_apps = 0usize;
    let mut lnk_outside = 0usize;
    let mut other_outside = 0usize;
    let mut histogram: BTreeMap<usize, usize> = BTreeMap::new();
    let mut dirs_histogram: BTreeMap<usize, usize> = BTreeMap::new();
    let mut deepest_dir: Option<(usize, String)> = None;
    let mut deepest_file: Option<(usize, String)> = None;
    for e in &snap.entries {
        match relative_to(&e.path, &root) {
            Some(rel) => {
                in_root += 1;
                let level = level_of(rel);
                *histogram.entry(level).or_default() += 1;
                if e.is_dir {
                    dirs += 1;
                    *dirs_histogram.entry(level).or_default() += 1;
                    if deepest_dir.as_ref().is_none_or(|(d, _)| level > *d) {
                        deepest_dir = Some((level, e.path.clone()));
                    }
                } else {
                    files += 1;
                    if deepest_file.as_ref().is_none_or(|(d, _)| level > *d) {
                        deepest_file = Some((level, e.path.clone()));
                    }
                }
            }
            None => {
                if e.path.starts_with("shell:AppsFolder") {
                    shell_apps += 1;
                } else if e.path.to_ascii_lowercase().ends_with(".lnk") {
                    lnk_outside += 1;
                } else {
                    other_outside += 1;
                }
            }
        }
    }
    let max_level = histogram.keys().next_back().copied().unwrap_or(0);
    let max_dir_level = dirs_histogram.keys().next_back().copied().unwrap_or(0);
    println!("snapshot: {snapshot_path}");
    println!("root indexado: {root}");
    println!("entradas totales: {total}");
    println!("  dentro del root: {in_root} (dirs={dirs}, archivos={files})");
    println!(
        "  fuera del root: {} (apps shell:AppsFolder={shell_apps}, accesos .lnk={lnk_outside}, otros={other_outside})",
        total - in_root
    );
    println!("nivel maximo (archivos y dirs): {max_level}");
    println!("nivel maximo (solo dirs): {max_dir_level}");
    println!("distribucion de entradas por nivel (hijo directo del root = nivel 1):");
    for level in 0..=max_level {
        let count = histogram.get(&level).copied().unwrap_or(0);
        let dcount = dirs_histogram.get(&level).copied().unwrap_or(0);
        println!("  nivel {level:>2}: {count:>7} entradas ({dcount:>6} dirs)");
    }
    if let Some((lvl, p)) = &deepest_dir {
        println!("dir mas profunda: nivel {lvl} -> {p}");
    }
    if let Some((lvl, p)) = &deepest_file {
        println!("archivo mas profundo: nivel {lvl} -> {p}");
    }
    Ok(())
}

const MARKER_DIRS: &[&str] = &[
    "node_modules",
    ".venv",
    "venv",
    ".virtualenv",
    "vendor",
    ".gradle",
    ".pnpm-store",
    "bower_components",
    "pods",
    "site-packages",
    ".yarn",
    ".npm",
    "dist",
    "build",
    "out",
    "target",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".output",
    "coverage",
    ".parcel-cache",
    ".turbo",
    ".vercel",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "cmake-build-debug",
    "cmake-build-release",
    "tmp",
    "temp",
    ".tmp",
    ".cache",
    "tempfiles",
];

fn diff(enabled_path: &str, disabled_path: &str, root_arg: &str) -> Result<(), String> {
    let enabled = load(enabled_path)?;
    let disabled = load(disabled_path)?;
    let root = normalize_root(root_arg);
    let enabled_paths: BTreeSet<&str> = enabled.entries.iter().map(|e| e.path.as_str()).collect();
    let disabled_paths: BTreeSet<&str> = disabled.entries.iter().map(|e| e.path.as_str()).collect();
    let only_disabled: Vec<&str> = disabled_paths
        .difference(&enabled_paths)
        .copied()
        .filter(|p| relative_to(p, &root).is_some())
        .collect();
    let only_enabled: Vec<&str> = enabled_paths
        .difference(&disabled_paths)
        .copied()
        .filter(|p| relative_to(p, &root).is_some())
        .collect();
    println!("entradas con exclusiones: {}", enabled.entries.len());
    println!("entradas sin exclusiones: {}", disabled.entries.len());
    println!(
        "excluidas dentro del root: {} (solo con exclusiones: {})",
        only_disabled.len(),
        only_enabled.len()
    );

    let mut by_marker: HashMap<&str, (usize, Vec<&str>)> = HashMap::new();
    let mut by_suffix: HashMap<String, (usize, Vec<&str>)> = HashMap::new();
    for path in &only_disabled {
        let rel = relative_to(path, &root).unwrap_or(path);
        let components: Vec<&str> = rel.split('\\').collect();
        // último componente que coincide con un directorio marcador excluido
        let marker = components[..components.len().saturating_sub(1)]
            .iter()
            .rev()
            .find(|c| MARKER_DIRS.contains(&c.to_ascii_lowercase().as_str()))
            .map(|c| c.to_ascii_lowercase());
        match marker {
            Some(m) => {
                let key: &str = MARKER_DIRS
                    .iter()
                    .find(|d| **d == m.as_str())
                    .copied()
                    .unwrap_or("otro");
                let entry = by_marker.entry(key).or_default();
                entry.0 += 1;
                if entry.1.len() < 3 {
                    entry.1.push(path);
                }
            }
            None => {
                let name = components.last().copied().unwrap_or(rel);
                let suffix = name
                    .rsplit_once('.')
                    .map(|(_, ext)| format!(".{}", ext.to_ascii_lowercase()))
                    .unwrap_or_else(|| name.to_string());
                let entry = by_suffix.entry(suffix).or_default();
                entry.0 += 1;
                if entry.1.len() < 3 {
                    entry.1.push(path);
                }
            }
        }
    }
    let mut markers: Vec<(&str, usize, Vec<&str>)> = by_marker
        .into_iter()
        .map(|(k, (n, ex))| (k, n, ex))
        .collect();
    markers.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut suffixes: Vec<(String, usize, Vec<&str>)> = by_suffix
        .into_iter()
        .map(|(k, (n, ex))| (k, n, ex))
        .collect();
    suffixes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    println!("excluidas por directorio (top):");
    for (name, count, _ex) in markers.iter().take(15) {
        println!("  {count:>7}  {name}");
    }
    println!("excluidas por nombre/sufijo de archivo (top):");
    for (name, count, _ex) in suffixes.iter().take(10) {
        println!("  {count:>7}  {name}");
    }
    println!("ejemplos de rutas excluidas:");
    for (name, _count, examples) in markers.iter().take(8) {
        for ex in examples {
            println!("  [{name}] {ex}");
        }
    }
    for (name, _count, examples) in suffixes.iter().take(5) {
        for ex in examples {
            println!("  [{name}] {ex}");
        }
    }
    Ok(())
}

fn bench(
    snapshot_path: &str,
    iters: usize,
    limit: usize,
    queries: &[String],
) -> Result<(), String> {
    let snap = load(snapshot_path)?;
    let t0 = Instant::now();
    let roots = snap.meta.roots;
    let index = Index::from_entries(snap.entries).with_roots(roots);
    println!(
        "indice cargado: {} entradas en {:.1} ms",
        index.len(),
        t0.elapsed().as_secs_f64() * 1000.0
    );
    for query in queries {
        let _ = index.search(query, limit);
        let mut samples: Vec<f64> = Vec::with_capacity(iters);
        let mut last = Vec::new();
        for _ in 0..iters {
            let started = Instant::now();
            last = index.search(query, limit);
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = samples[samples.len() / 2];
        println!(
            "\nquery: {query:?}  -> {} resultados (limit {limit}), latencia mediana {:.2} ms (min {:.2}, max {:.2}, {} iters)",
            last.len(),
            median,
            samples.first().copied().unwrap_or(0.0),
            samples.last().copied().unwrap_or(0.0),
            iters
        );
        for (i, hit) in last.iter().enumerate() {
            let kind = if hit.is_dir { "dir" } else { "file" };
            println!(
                "  {:>2}. [{}] score={} {}",
                i + 1,
                kind,
                hit.score,
                hit.path
            );
        }
    }
    Ok(())
}
