use std::path::Path;

use spotlite_core::query::parse;
use spotlite_core::score::score;
use spotlite_index::{Hit, Index};
use spotlite_store as store;

/// Fixture fija del modo demo (VS1): nombres tal como se muestran.
const DEMO_FIXTURE: &[(&str, bool)] = &[
    ("spotlite.exe", false),
    ("my-spot-notes.md", false),
    ("sport_stats.csv", false),
    ("my photo.jpg", false),
    ("plan-2026.md", false),
    ("Documents", true),
];

pub struct DemoHit {
    pub score: u64,
    pub name: String,
}

pub fn demo_search(query: &str) -> Vec<DemoHit> {
    let q = parse(query);
    let mut hits: Vec<DemoHit> = DEMO_FIXTURE
        .iter()
        .filter_map(|(name, is_dir)| {
            score(&q, name, *is_dir).map(|s| DemoHit {
                score: s,
                name: (*name).to_string(),
            })
        })
        .collect();
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.name.cmp(&b.name)));
    hits
}

/// Carga un snapshot de disco y busca en él con el motor real.
pub fn snapshot_search(snapshot: &str, query: &str, limit: usize) -> Result<Vec<Hit>, String> {
    let snap = store::read(Path::new(snapshot))
        .map_err(|e| format!("cannot load snapshot {snapshot}: {e}"))?;
    let roots = snap.meta.roots;
    let index = Index::from_entries(snap.entries).with_roots(roots);
    Ok(index.search(query, limit))
}
