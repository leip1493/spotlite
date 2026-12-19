use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use spotlite_store::{Snapshot, SnapshotMeta, write_atomic};
use spotlite_walk::{WalkOptions, walk};

/// Snapshot por defecto: `%LOCALAPPDATA%\spotlite\index\default.bin`.
pub fn default_snapshot_path(local_app_data: Option<&str>) -> PathBuf {
    match local_app_data {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir)
            .join("spotlite")
            .join("index")
            .join("default.bin"),
        _ => PathBuf::from("spotlite-index.bin"),
    }
}

pub fn run_index(
    root: &str,
    out: &str,
    with_apps: bool,
    settings: &spotlite_config::ExclusionSettings,
) -> Result<String, String> {
    let root_path = Path::new(root);
    if !root_path.is_dir() {
        return Err(format!("root is not a directory: {root}"));
    }
    let started = Instant::now();
    let rules = spotlite_config::ExclusionRules::from_settings(settings);
    let opts = WalkOptions {
        exclusion_rules: rules,
        ..WalkOptions::default()
    };
    let outcome = walk(root_path, &opts);
    let mut entries = outcome.entries;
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
            roots: vec![root.to_string()],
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
    write_atomic(out_path, &snapshot).map_err(|e| format!("cannot write snapshot {out}: {e}"))?;
    Ok(format!(
        "indexed {count} entries ({app_count} apps, {} excluded, {} errors) in {} ms -> {out}",
        outcome.excluded,
        outcome.errors.len(),
        started.elapsed().as_millis()
    ))
}

#[cfg(test)]
mod tests {
    use super::default_snapshot_path;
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
}
