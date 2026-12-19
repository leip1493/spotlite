use std::time::Instant;

use spotlite_core::entry::Entry;
use spotlite_index::Index;

const QUERIES: [&str; 12] = [
    "report",
    "config.toml",
    "ext:rs main",
    "'invoice",
    "^rep",
    "!tmp data",
    "dir: src",
    "rp",
    "budget.xlsx",
    "ext:pdf 'q4",
    "",
    "zzqx",
];

fn build_synthetic_index(n: usize) -> Index {
    let dirs = [
        "Windows",
        "Users",
        "Program Files",
        "src",
        "docs",
        "node_modules",
        "target",
        "assets",
        "reports",
        "config",
    ];
    let stems = [
        "main",
        "lib",
        "index",
        "report",
        "config",
        "readme",
        "notes",
        "invoice",
        "photo",
        "video",
        "data",
        "backup",
        "screenshot",
        "presentation",
        "budget",
        "q4_summary",
    ];
    let exts = [
        "rs", "txt", "md", "pdf", "png", "jpg", "json", "toml", "docx", "xlsx", "zip", "mp4",
        "log", "csv", "html",
    ];
    let mut idx = Index::new();
    for i in 0..n {
        let depth = 2 + (i % 3);
        let mut path = String::from("C:\\");
        for d in 0..depth {
            path.push_str(dirs[(i * 7 + d * 3) % dirs.len()]);
            path.push('\\');
        }
        let stem = stems[(i * 13 + 5) % stems.len()];
        let ext = exts[(i * 7 + 3) % exts.len()];
        let name = format!("{}_{}_{}.{}", stem, i % 97, (i / 97) % 13, ext);
        path.push_str(&name);
        let is_dir = i % 25 == 0;
        let entry = Entry::from_path(
            path,
            is_dir,
            (i as u64 * 37) % 1_000_000,
            1_700_000_000 + i as u64,
            i as u64 + 1,
        );
        idx.upsert(entry);
    }
    idx
}

/// Benchmark de búsqueda sobre 200_000 entradas sintéticas.
/// Correr en release: `cargo test -p spotlite-index --release -- --ignored --nocapture`
#[test]
#[ignore = "benchmark de performance (usar --release --ignored --nocapture)"]
fn perf_search_200k_p95() {
    let n = 200_000;
    let idx = build_synthetic_index(n);
    assert_eq!(idx.len(), n);

    // Warm-up (llena la thread-pool de rayon y cachés).
    for q in QUERIES {
        let hits = idx.search(q, 20);
        std::hint::black_box(&hits);
    }

    let iterations = 30usize;
    let mut samples_ns: Vec<u64> = Vec::with_capacity(QUERIES.len() * iterations);
    for q in QUERIES {
        for _ in 0..iterations {
            let t = Instant::now();
            let hits = idx.search(q, 20);
            let elapsed = t.elapsed().as_nanos() as u64;
            std::hint::black_box(&hits);
            samples_ns.push(elapsed);
        }
    }
    samples_ns.sort_unstable();
    let pick = |p: usize| -> f64 {
        let i = (samples_ns.len() * p / 100).min(samples_ns.len() - 1);
        samples_ns[i] as f64 / 1e6
    };
    let p50 = pick(50);
    let p95 = pick(95);
    let p99 = pick(99);
    let max = *samples_ns.last().unwrap() as f64 / 1e6;

    // Desglose por consulta (mediana).
    for q in QUERIES {
        let mut per: Vec<u64> = Vec::with_capacity(iterations);
        for _ in 0..iterations {
            let t = Instant::now();
            let hits = idx.search(q, 20);
            per.push(t.elapsed().as_nanos() as u64);
            std::hint::black_box(&hits);
        }
        per.sort_unstable();
        println!(
            "  query {:?}: mediana {:.3}ms, hits={}",
            q,
            per[per.len() / 2] as f64 / 1e6,
            idx.search(q, 20).len()
        );
    }

    println!(
        "perf_search_200k: entradas={} muestras={} p50={:.3}ms p95={:.3}ms p99={:.3}ms max={:.3}ms",
        idx.len(),
        samples_ns.len(),
        p50,
        p95,
        p99,
        max
    );
    assert!(p95 < 50.0, "p95 demasiado alto: {:.3}ms", p95);
}
