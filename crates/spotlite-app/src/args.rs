//! Parser de argumentos de línea de comando de `spotlite`.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Args {
    pub snapshot: Option<PathBuf>,
    pub frecency: Option<PathBuf>,
    pub exclusions: Option<PathBuf>,
    pub selftest: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgsError {
    MissingSnapshotPath,
    MissingFrecencyPath,
    MissingExclusionsPath,
    UnknownArgument(String),
}

impl std::fmt::Display for ArgsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ArgsError::MissingSnapshotPath => write!(f, "falta el valor de --snapshot"),
            ArgsError::MissingFrecencyPath => write!(f, "falta el valor de --frecency"),
            ArgsError::MissingExclusionsPath => write!(f, "falta el valor de --exclusions"),
            ArgsError::UnknownArgument(a) => write!(f, "argumento desconocido: {a}"),
        }
    }
}

impl std::error::Error for ArgsError {}

pub fn parse_args<I, S>(args: I) -> Result<Args, ArgsError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = Args::default();
    let mut iter = args.into_iter();
    while let Some(raw) = iter.next() {
        let arg = raw.as_ref();
        match arg {
            "--selftest" => out.selftest = true,
            "--snapshot" => {
                let value = iter.next().ok_or(ArgsError::MissingSnapshotPath)?;
                let value = value.as_ref();
                if value.is_empty() {
                    return Err(ArgsError::MissingSnapshotPath);
                }
                out.snapshot = Some(PathBuf::from(value));
            }
            "--frecency" => {
                let value = iter.next().ok_or(ArgsError::MissingFrecencyPath)?;
                let value = value.as_ref();
                if value.is_empty() {
                    return Err(ArgsError::MissingFrecencyPath);
                }
                out.frecency = Some(PathBuf::from(value));
            }
            "--exclusions" => {
                let value = iter.next().ok_or(ArgsError::MissingExclusionsPath)?;
                let value = value.as_ref();
                if value.is_empty() {
                    return Err(ArgsError::MissingExclusionsPath);
                }
                out.exclusions = Some(PathBuf::from(value));
            }
            _ => {
                if let Some(value) = arg.strip_prefix("--snapshot=") {
                    if value.is_empty() {
                        return Err(ArgsError::MissingSnapshotPath);
                    }
                    out.snapshot = Some(PathBuf::from(value));
                } else if let Some(value) = arg.strip_prefix("--frecency=") {
                    if value.is_empty() {
                        return Err(ArgsError::MissingFrecencyPath);
                    }
                    out.frecency = Some(PathBuf::from(value));
                } else if let Some(value) = arg.strip_prefix("--exclusions=") {
                    if value.is_empty() {
                        return Err(ArgsError::MissingExclusionsPath);
                    }
                    out.exclusions = Some(PathBuf::from(value));
                } else {
                    return Err(ArgsError::UnknownArgument(arg.to_string()));
                }
            }
        }
    }
    Ok(out)
}

pub fn default_snapshot_path_from(local_app_data: Option<&Path>) -> PathBuf {
    match local_app_data {
        Some(base) => spotlite_config::data_dir_from(base.to_str())
            .join("index")
            .join("default.bin"),
        None => PathBuf::from("spotlite-index").join("default.bin"),
    }
}

pub fn default_snapshot_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    default_snapshot_path_from(base.as_deref())
}

pub fn default_frecency_path_from(local_app_data: Option<&Path>) -> PathBuf {
    match local_app_data {
        Some(base) => spotlite_config::data_dir_from(base.to_str()).join("frecency.bin"),
        None => PathBuf::from("spotlite-frecency.bin"),
    }
}

pub fn default_frecency_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    default_frecency_path_from(base.as_deref())
}

pub fn default_exclusions_path_from(local_app_data: Option<&Path>) -> PathBuf {
    match local_app_data {
        Some(base) => spotlite_config::data_dir_from(base.to_str()).join("exclusions.json"),
        None => PathBuf::from("spotlite-exclusions.json"),
    }
}

pub fn default_exclusions_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    default_exclusions_path_from(base.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn no_args_defaults_to_normal_mode_without_snapshot_override() {
        let a = parse_args(std::iter::empty::<&str>()).unwrap();
        assert!(!a.selftest);
        assert_eq!(a.snapshot, None);
        assert_eq!(a.frecency, None);
    }

    #[test]
    fn selftest_flag_is_recognized() {
        let a = parse_args(["--selftest"]).unwrap();
        assert!(a.selftest);
        assert_eq!(a.snapshot, None);
    }

    #[test]
    fn snapshot_takes_a_path_value() {
        let a = parse_args(["--snapshot", r"D:\idx\custom.bin"]).unwrap();
        assert_eq!(a.snapshot, Some(PathBuf::from(r"D:\idx\custom.bin")));
        assert!(!a.selftest);
    }

    #[test]
    fn selftest_and_snapshot_combine_in_any_order() {
        let a = parse_args(["--selftest", "--snapshot", "C:/tmp/s.bin"]).unwrap();
        assert!(a.selftest);
        assert_eq!(a.snapshot, Some(PathBuf::from("C:/tmp/s.bin")));

        let b = parse_args(["--snapshot", "C:/tmp/s.bin", "--selftest"]).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn snapshot_equals_form_is_accepted() {
        let a = parse_args(["--snapshot=C:/tmp/s.bin"]).unwrap();
        assert_eq!(a.snapshot, Some(PathBuf::from("C:/tmp/s.bin")));
    }

    #[test]
    fn snapshot_without_value_is_an_error() {
        assert_eq!(
            parse_args(["--snapshot"]),
            Err(ArgsError::MissingSnapshotPath)
        );
        assert_eq!(
            parse_args(["--selftest", "--snapshot"]),
            Err(ArgsError::MissingSnapshotPath)
        );
    }

    #[test]
    fn empty_snapshot_value_is_an_error() {
        assert_eq!(
            parse_args(["--snapshot", ""]),
            Err(ArgsError::MissingSnapshotPath)
        );
        assert_eq!(
            parse_args(["--snapshot="]),
            Err(ArgsError::MissingSnapshotPath)
        );
    }

    #[test]
    fn unknown_argument_is_an_error() {
        assert_eq!(
            parse_args(["--nope"]),
            Err(ArgsError::UnknownArgument("--nope".into()))
        );
    }

    #[test]
    fn default_snapshot_path_uses_localappdata() {
        let base = Path::new(r"C:\Users\User\AppData\Local");
        assert_eq!(
            default_snapshot_path_from(Some(base)),
            base.join("spotlite").join("index").join("default.bin")
        );
    }

    #[test]
    fn default_snapshot_path_without_localappdata_is_relative_fallback() {
        assert_eq!(
            default_snapshot_path_from(None),
            PathBuf::from("spotlite-index").join("default.bin")
        );
    }

    #[test]
    fn frecency_takes_a_path_value_in_both_forms() {
        let a = parse_args(["--frecency", r"D:\state\fr.bin"]).unwrap();
        assert_eq!(a.frecency, Some(PathBuf::from(r"D:\state\fr.bin")));
        let b = parse_args(["--frecency=C:/tmp/fr.bin"]).unwrap();
        assert_eq!(b.frecency, Some(PathBuf::from("C:/tmp/fr.bin")));
    }

    #[test]
    fn frecency_combines_with_selftest_and_snapshot_in_any_order() {
        let a = parse_args([
            "--selftest",
            "--frecency",
            "C:/tmp/fr.bin",
            "--snapshot",
            "C:/tmp/s.bin",
        ])
        .unwrap();
        let b = parse_args([
            "--snapshot=C:/tmp/s.bin",
            "--frecency=C:/tmp/fr.bin",
            "--selftest",
        ])
        .unwrap();
        assert_eq!(a, b);
        assert!(a.selftest);
    }

    #[test]
    fn frecency_missing_or_empty_value_is_an_error() {
        assert_eq!(
            parse_args(["--frecency"]),
            Err(ArgsError::MissingFrecencyPath)
        );
        assert_eq!(
            parse_args(["--frecency", ""]),
            Err(ArgsError::MissingFrecencyPath)
        );
        assert_eq!(
            parse_args(["--frecency="]),
            Err(ArgsError::MissingFrecencyPath)
        );
        assert_eq!(
            parse_args(["--selftest", "--snapshot", "C:/tmp/s.bin", "--frecency"]),
            Err(ArgsError::MissingFrecencyPath)
        );
    }

    #[test]
    fn default_frecency_path_uses_localappdata() {
        let base = Path::new(r"C:\Users\User\AppData\Local");
        assert_eq!(
            default_frecency_path_from(Some(base)),
            base.join("spotlite").join("frecency.bin")
        );
    }

    #[test]
    fn default_frecency_path_without_localappdata_is_relative_fallback() {
        assert_eq!(
            default_frecency_path_from(None),
            PathBuf::from("spotlite-frecency.bin")
        );
    }

    #[test]
    fn error_display_is_informative() {
        let unknown = ArgsError::UnknownArgument("--x".into());
        assert!(unknown.to_string().contains("--x"));
        let missing = ArgsError::MissingSnapshotPath;
        assert!(missing.to_string().contains("--snapshot"));
        let missing_fr = ArgsError::MissingFrecencyPath;
        assert!(missing_fr.to_string().contains("--frecency"));
        let missing_ex = ArgsError::MissingExclusionsPath;
        assert!(missing_ex.to_string().contains("--exclusions"));
    }

    #[test]
    fn no_args_leaves_exclusions_unset() {
        let a = parse_args(std::iter::empty::<&str>()).unwrap();
        assert_eq!(a.exclusions, None);
    }

    #[test]
    fn exclusions_takes_a_path_value_in_both_forms() {
        let a = parse_args(["--exclusions", r"D:\cfg\exclusions.json"]).unwrap();
        assert_eq!(a.exclusions, Some(PathBuf::from(r"D:\cfg\exclusions.json")));
        let b = parse_args(["--exclusions=C:/tmp/exclusions.json"]).unwrap();
        assert_eq!(b.exclusions, Some(PathBuf::from("C:/tmp/exclusions.json")));
    }

    #[test]
    fn exclusions_combines_with_selftest_snapshot_and_frecency_in_any_order() {
        let a = parse_args([
            "--selftest",
            "--exclusions",
            "C:/tmp/ex.json",
            "--frecency",
            "C:/tmp/fr.bin",
            "--snapshot",
            "C:/tmp/s.bin",
        ])
        .unwrap();
        let b = parse_args([
            "--snapshot=C:/tmp/s.bin",
            "--exclusions=C:/tmp/ex.json",
            "--frecency=C:/tmp/fr.bin",
            "--selftest",
        ])
        .unwrap();
        assert_eq!(a, b);
        assert!(a.selftest);
        assert_eq!(a.exclusions, Some(PathBuf::from("C:/tmp/ex.json")));
    }

    #[test]
    fn exclusions_missing_or_empty_value_is_an_error() {
        assert_eq!(
            parse_args(["--exclusions"]),
            Err(ArgsError::MissingExclusionsPath)
        );
        assert_eq!(
            parse_args(["--exclusions", ""]),
            Err(ArgsError::MissingExclusionsPath)
        );
        assert_eq!(
            parse_args(["--exclusions="]),
            Err(ArgsError::MissingExclusionsPath)
        );
        assert_eq!(
            parse_args(["--selftest", "--exclusions"]),
            Err(ArgsError::MissingExclusionsPath)
        );
    }

    #[test]
    fn default_exclusions_path_uses_localappdata() {
        let base = Path::new(r"C:\Users\User\AppData\Local");
        assert_eq!(
            default_exclusions_path_from(Some(base)),
            base.join("spotlite").join("exclusions.json")
        );
    }

    #[test]
    fn default_exclusions_path_without_localappdata_is_relative_fallback() {
        assert_eq!(
            default_exclusions_path_from(None),
            PathBuf::from("spotlite-exclusions.json")
        );
    }
}
