use std::collections::BTreeMap;

use proptest::prelude::*;
use spotlite_core::delta::Delta;
use spotlite_core::entry::Entry;
use spotlite_core::query;
use spotlite_core::score::score;
use spotlite_index::Index;

const ROOTS: [&str; 2] = ["C:\\", "D:\\"];
const COMPONENTS: [&str; 10] = [
    "a",
    "b",
    "docs",
    "src",
    "report",
    "notes",
    "main.rs",
    "lib.rs",
    "data.txt",
    "README.md",
];
const QUERY_TOKENS: [&str; 12] = [
    "a",
    "doc",
    "report",
    "main",
    "'rep",
    "^m",
    "!x",
    "ext:rs",
    "dir:",
    "^lib",
    "'a.t",
    "notes.txt",
];

#[derive(Debug, Clone)]
enum Op {
    Upsert {
        path: String,
        is_dir: bool,
        size: u64,
        mtime: u64,
        file_id: u64,
    },
    Remove {
        file_id: u64,
    },
    Rename {
        file_id: u64,
        new_path: String,
    },
}

fn path_strategy() -> impl Strategy<Value = String> {
    (
        0..ROOTS.len(),
        prop::collection::vec(0..COMPONENTS.len(), 1..4),
    )
        .prop_map(|(root, comps)| {
            let joined = comps
                .iter()
                .map(|&i| COMPONENTS[i])
                .collect::<Vec<_>>()
                .join("\\");
            format!("{}{}", ROOTS[root], joined)
        })
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => (path_strategy(), any::<bool>(), 0u64..10_000, 0u64..1_000_000, 1u64..=8).prop_map(
            |(path, is_dir, size, mtime, file_id)| Op::Upsert {
                path,
                is_dir,
                size,
                mtime,
                file_id,
            }
        ),
        2 => (1u64..=8).prop_map(|file_id| Op::Remove { file_id }),
        2 => (1u64..=8, path_strategy())
            .prop_map(|(file_id, new_path)| Op::Rename { file_id, new_path }),
    ]
}

fn query_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(0..QUERY_TOKENS.len(), 0..4).prop_map(|tokens| {
        tokens
            .iter()
            .map(|&i| QUERY_TOKENS[i])
            .collect::<Vec<_>>()
            .join(" ")
    })
}

fn to_delta(op: &Op) -> Delta {
    match op {
        Op::Upsert {
            path,
            is_dir,
            size,
            mtime,
            file_id,
        } => Delta::Upsert(Entry::from_path(
            path.clone(),
            *is_dir,
            *size,
            *mtime,
            *file_id,
        )),
        Op::Remove { file_id } => Delta::Remove { file_id: *file_id },
        Op::Rename { file_id, new_path } => Delta::Rename {
            file_id: *file_id,
            new_path: new_path.clone(),
        },
    }
}

/// Modelo de referencia: solo entradas con `file_id != 0`.
#[derive(Default)]
struct Model {
    entries: BTreeMap<u64, Entry>,
}

impl Model {
    fn apply(&mut self, delta: &Delta) {
        match delta {
            Delta::Upsert(entry) => {
                // Unicidad de path: el índice actualiza la entrada existente en
                // ese path aunque tenga otro file_id.
                self.entries
                    .retain(|id, e| *id == entry.file_id || e.path != entry.path);
                self.entries.insert(entry.file_id, entry.clone());
            }
            Delta::Remove { file_id } => {
                if let Some(removed) = self.entries.remove(file_id)
                    && removed.is_dir
                {
                    self.entries
                        .retain(|_, e| !is_descendant(&e.path, &removed.path));
                }
            }
            Delta::Rename { file_id, new_path } => {
                let Some(old) = self.entries.get(file_id).cloned() else {
                    return;
                };
                let renamed = Entry::from_path(
                    new_path.clone(),
                    old.is_dir,
                    old.size,
                    old.mtime,
                    old.file_id,
                );
                self.entries.insert(*file_id, renamed.clone());
                if old.is_dir {
                    let affected: Vec<(u64, Entry)> = self
                        .entries
                        .iter()
                        .filter(|(id, e)| **id != *file_id && is_descendant(&e.path, &old.path))
                        .map(|(id, e)| (*id, e.clone()))
                        .collect();
                    for (id, child) in affected {
                        let new_child_path =
                            rewrite_child_path(&child.path, &old.path, &renamed.path);
                        let updated = Entry::from_path(
                            new_child_path,
                            child.is_dir,
                            child.size,
                            child.mtime,
                            child.file_id,
                        );
                        self.entries.insert(id, updated);
                    }
                }
            }
        }
    }

    fn expected_search(&self, q: &str) -> Vec<(u64, String, String, u64)> {
        let parsed = query::parse(q);
        let mut hits: Vec<(u64, String, String, u64)> = self
            .entries
            .values()
            .filter_map(|e| {
                let s = score(&parsed, &e.name, e.is_dir)?;
                Some((s, e.path.clone(), e.name.clone(), e.file_id))
            })
            .collect();
        hits.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.3.cmp(&b.3))
        });
        hits
    }
}

fn is_descendant(child: &str, dir: &str) -> bool {
    if child.len() <= dir.len() || !child.starts_with(dir) {
        return false;
    }
    let last = dir.as_bytes()[dir.len() - 1];
    if last == b'\\' || last == b'/' {
        return true;
    }
    let next = child.as_bytes()[dir.len()];
    next == b'\\' || next == b'/'
}

fn rewrite_child_path(child: &str, old_dir: &str, new_dir: &str) -> String {
    if old_dir.ends_with(['\\', '/']) {
        return format!("{new_dir}{}", &child[old_dir.len()..]);
    }
    let sep = &child[old_dir.len()..old_dir.len() + 1];
    format!("{new_dir}{sep}{}", &child[old_dir.len() + 1..])
}

proptest! {
    #[test]
    fn index_matches_reference_model(
        ops in prop::collection::vec(op_strategy(), 0..30),
        queries in prop::collection::vec(query_strategy(), 1..6),
    ) {
        let mut idx = Index::new();
        let mut model = Model::default();
        for op in &ops {
            let delta = to_delta(op);
            let applied = idx.apply(&delta);
            let expected_applied = match &delta {
                Delta::Upsert(_) => true,
                Delta::Remove { file_id } => model.entries.contains_key(file_id),
                Delta::Rename { file_id, new_path } => {
                    // el rename tarda verdadero; se calcula antes de aplicar al modelo
                    let existed = model.entries.contains_key(file_id);
                    // renombrar un directorio cuyos descendientes colisionen no falla
                    let _ = new_path;
                    existed
                }
            };
            model.apply(&delta);
            prop_assert_eq!(applied, expected_applied);
            prop_assert_eq!(idx.len(), model.entries.len());
        }

        let mut expected_entries: Vec<Entry> = model.entries.values().cloned().collect();
        expected_entries.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.file_id.cmp(&b.file_id)));
        prop_assert_eq!(idx.entries(), expected_entries);

        for q in &queries {
            let expected = model.expected_search(q);
            let mut got: Vec<(u64, String, String, u64)> = idx
                .search(q, 10_000)
                .into_iter()
                .map(|h| (h.score, h.path, h.name, h.file_id))
                .collect();
            got.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.3.cmp(&b.3))
            });
            prop_assert_eq!(&got, &expected, "query completa {:?}", q);

            // Con límite: mismo prefijo (score, path) y tamaño acotado.
            let limited = idx.search(q, 3);
            let want_len = expected.len().min(3);
            prop_assert_eq!(limited.len(), want_len, "limit len {:?}", q);
            let mut exp_prefix = expected.clone();
            exp_prefix.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let limit_exp = limited.len();
            let mut got_limited: Vec<(u64, String)> = limited
                .iter()
                .map(|h| (h.score, h.path.clone()))
                .collect();
            got_limited.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            for i in 0..limit_exp {
                prop_assert_eq!(
                    (got_limited[i].0, got_limited[i].1.clone()),
                    (exp_prefix[i].0, exp_prefix[i].1.clone()),
                    "limit {:?} idx {}", q, i
                );
            }
        }
    }
}
