//! Lógica pura del panel de filtros de exclusiones (sin egui).
//!
//! Contiene las operaciones testeables que la UI usa para tildar/destildar
//! categorías, armar el resumen del reindexado y elegir la raíz a recorrer a
//! partir del snapshot vigente.

use std::path::PathBuf;

use spotlite_config::{Category, ExclusionSettings};
use spotlite_store::Snapshot;

/// Aplica `on` a la categoría y devuelve `true` sólo si el estado cambió.
pub fn toggle(settings: &mut ExclusionSettings, category: Category, on: bool) -> bool {
    if settings.is_enabled(category) == on {
        return false;
    }
    settings.set_enabled(category, on);
    true
}

/// Resumen legible para el status del footer tras un reindexado.
///
/// `entries` es el total de entradas del índice nuevo (incluye apps),
/// `apps` cuántas de esas entradas provienen de aplicaciones y `excluded`
/// cuántos directorios/archivos saltearon las reglas de exclusión.
pub fn reindex_summary(entries: usize, apps: usize, excluded: usize, ms: u128) -> String {
    format!("Reindexado: {entries} entradas ({excluded} excluidas, {apps} apps) en {ms} ms")
}

/// Todas las raíces existentes de `snapshot.meta.roots`, en orden.
pub fn reindex_roots(snapshot: &Snapshot) -> Vec<PathBuf> {
    snapshot
        .meta
        .roots
        .iter()
        .map(PathBuf::from)
        .filter(|root| !root.as_os_str().is_empty() && root.is_dir())
        .collect()
}

/// Primera raíz de `snapshot.meta.roots` que existe como directorio.
#[cfg(test)]
pub fn reindex_root(snapshot: &Snapshot) -> Option<PathBuf> {
    reindex_roots(snapshot).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use spotlite_store::SnapshotMeta;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn toggle_disables_enabled_category_and_reports_change() {
        let mut settings = ExclusionSettings::default();
        assert!(settings.is_enabled(Category::TempFiles));
        assert!(toggle(&mut settings, Category::TempFiles, false));
        assert!(!settings.is_enabled(Category::TempFiles));
        assert_eq!(settings.disabled, vec![Category::TempFiles]);
        assert!(settings.is_enabled(Category::BuildArtifacts));
    }

    #[test]
    fn toggle_reenables_disabled_category_and_reports_change() {
        let mut settings = ExclusionSettings::default();
        settings.set_enabled(Category::BuildArtifacts, false);
        assert!(toggle(&mut settings, Category::BuildArtifacts, true));
        assert!(settings.is_enabled(Category::BuildArtifacts));
        assert!(settings.disabled.is_empty());
    }

    #[test]
    fn toggle_with_same_state_is_noop_and_returns_false() {
        let mut settings = ExclusionSettings::default();
        assert!(!toggle(&mut settings, Category::DependencyTrees, true));
        assert!(settings.disabled.is_empty());

        settings.set_enabled(Category::LibraryBinaries, false);
        let snapshot = settings.clone();
        assert!(!toggle(&mut settings, Category::LibraryBinaries, false));
        assert_eq!(settings, snapshot);
    }

    #[test]
    fn toggle_preserves_other_categories_and_extras() {
        let mut settings = ExclusionSettings {
            disabled: vec![Category::TempFiles],
            extra_dirs: vec!["micache".into()],
            extra_suffixes: vec![".zip".into()],
        };
        assert!(toggle(&mut settings, Category::LibraryBinaries, false));
        assert!(!settings.is_enabled(Category::TempFiles));
        assert!(!settings.is_enabled(Category::LibraryBinaries));
        assert!(settings.is_enabled(Category::BuildArtifacts));
        assert_eq!(settings.extra_dirs, vec!["micache".to_string()]);
        assert_eq!(settings.extra_suffixes, vec![".zip".to_string()]);
    }

    #[test]
    fn reindex_summary_matches_expected_format() {
        let text = reindex_summary(1234, 500, 12, 345);
        assert_eq!(
            text,
            "Reindexado: 1234 entradas (12 excluidas, 500 apps) en 345 ms"
        );
    }

    #[test]
    fn reindex_summary_handles_zeroes() {
        assert_eq!(
            reindex_summary(0, 0, 0, 0),
            "Reindexado: 0 entradas (0 excluidas, 0 apps) en 0 ms"
        );
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "spotlite-filters-test-{tag}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn snapshot_with_roots(roots: &[&str]) -> Snapshot {
        Snapshot {
            meta: SnapshotMeta {
                roots: roots.iter().map(|r| r.to_string()).collect(),
                ..Default::default()
            },
            entries: Vec::new(),
        }
    }

    #[test]
    fn reindex_root_returns_none_for_empty_roots() {
        assert_eq!(reindex_root(&snapshot_with_roots(&[])), None);
    }

    #[test]
    fn reindex_root_returns_first_existing_directory() {
        let first = TempDir::new("r1");
        let second = TempDir::new("r2");
        let missing = first.0.join("no-existe");
        let missing_s = missing.to_string_lossy().into_owned();
        let first_s = first.0.to_string_lossy().into_owned();
        let second_s = second.0.to_string_lossy().into_owned();
        let snap = snapshot_with_roots(&[&missing_s, &first_s, &second_s]);
        assert_eq!(reindex_root(&snap), Some(first.0.clone()));
    }

    #[test]
    fn reindex_root_skips_files_and_returns_none_when_nothing_matches() {
        let dir = TempDir::new("file");
        let file = dir.0.join("archivo.txt");
        std::fs::write(&file, b"x").unwrap();
        let file_s = file.to_string_lossy().into_owned();
        let snap = snapshot_with_roots(&[file_s.as_str()]);
        assert_eq!(reindex_root(&snap), None);

        let missing = dir.0.join("tampoco").to_string_lossy().into_owned();
        let snap = snapshot_with_roots(&[missing.as_str()]);
        assert_eq!(reindex_root(&snap), None);
    }

    #[test]
    fn reindex_root_accepts_existing_root_path() {
        let dir = TempDir::new("root");
        let snap = snapshot_with_roots(&[dir.0.to_string_lossy().as_ref()]);
        let found = reindex_root(&snap).expect("debe encontrar el root existente");
        assert!(Path::new(&found).is_dir());
        assert_eq!(found, dir.0);
    }

    #[test]
    fn reindex_roots_returns_all_existing_directories_in_order() {
        let first = TempDir::new("m1");
        let second = TempDir::new("m2");
        let missing = first.0.join("no-existe");
        let roots = [
            missing.to_string_lossy().into_owned(),
            first.0.to_string_lossy().into_owned(),
            second.0.to_string_lossy().into_owned(),
        ];
        let refs: Vec<&str> = roots.iter().map(String::as_str).collect();
        let snap = snapshot_with_roots(&refs);
        assert_eq!(
            reindex_roots(&snap),
            vec![first.0.clone(), second.0.clone()]
        );
    }
}
