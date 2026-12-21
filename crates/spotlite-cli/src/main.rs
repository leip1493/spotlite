mod exclusions_cmd;
mod index_cmd;
mod search;
mod watch_cmd;

use std::process::ExitCode;

const USAGE: &str = "usage:
  spotlite-cli search --demo <query>
  spotlite-cli index <root>... [--out <snapshot>] [--with-apps] [--exclusions <file>] [--progress]
  spotlite-cli search [--snapshot <snapshot>] [--limit <n>] <query...>
  spotlite-cli watch <root> [--snapshot <snapshot>] [--seconds <n>] [--exclusions <file>]
  spotlite-cli exclusions list [--exclusions <file>]
  spotlite-cli exclusions set <cat>=on|off ... [--exclusions <file>]";

#[derive(Debug, PartialEq, Eq)]
enum CliError {
    Usage,
    Runtime(String),
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Usage) => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
        Err(CliError::Runtime(msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(1)
        }
    }
}

fn run(args: &[String]) -> Result<(), CliError> {
    match args.first().map(String::as_str) {
        Some("search") => run_search(&args[1..]),
        Some("index") => run_index(&args[1..]),
        Some("watch") => run_watch_cmd(&args[1..]),
        Some("exclusions") => run_exclusions(&args[1..]),
        _ => Err(CliError::Usage),
    }
}

fn run_exclusions(args: &[String]) -> Result<(), CliError> {
    let mut file: Option<String> = None;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--exclusions" => {
                i += 1;
                file = Some(args.get(i).ok_or(CliError::Usage)?.clone());
            }
            other if other.starts_with("--") => return Err(CliError::Usage),
            other => rest.push(other.to_string()),
        }
        i += 1;
    }
    let path = file.unwrap_or_else(exclusions_cmd::default_path);
    match rest.first().map(String::as_str) {
        Some("list") if rest.len() == 1 => {
            let text = exclusions_cmd::list(&path).map_err(CliError::Runtime)?;
            println!("{text}");
            Ok(())
        }
        Some("set") if rest.len() >= 2 => match exclusions_cmd::set(&rest[1..], &path) {
            Ok(message) => {
                println!("{message}");
                Ok(())
            }
            Err(exclusions_cmd::ExclusionsError::Usage(message)) => {
                eprintln!("error: {message}");
                Err(CliError::Usage)
            }
            Err(exclusions_cmd::ExclusionsError::Runtime(message)) => {
                Err(CliError::Runtime(message))
            }
        },
        _ => Err(CliError::Usage),
    }
}

fn run_watch_cmd(args: &[String]) -> Result<(), CliError> {
    let mut root: Option<String> = None;
    let mut snapshot: Option<String> = None;
    let mut seconds: Option<u64> = None;
    let mut exclusions: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--snapshot" => {
                i += 1;
                snapshot = Some(args.get(i).ok_or(CliError::Usage)?.clone());
            }
            "--seconds" => {
                i += 1;
                let v = args.get(i).ok_or(CliError::Usage)?;
                seconds = Some(v.parse().map_err(|_| CliError::Usage)?);
            }
            "--exclusions" => {
                i += 1;
                exclusions = Some(args.get(i).ok_or(CliError::Usage)?.clone());
            }
            other if other.starts_with("--") => return Err(CliError::Usage),
            other => {
                if root.is_some() {
                    return Err(CliError::Usage);
                }
                root = Some(other.to_string());
            }
        }
        i += 1;
    }
    let Some(root) = root else {
        return Err(CliError::Usage);
    };
    let snapshot = snapshot.unwrap_or_else(|| {
        index_cmd::default_snapshot_path(std::env::var("LOCALAPPDATA").ok().as_deref())
            .to_string_lossy()
            .into_owned()
    });
    let exclusions_path = exclusions.unwrap_or_else(exclusions_cmd::default_path);
    let settings =
        spotlite_config::ExclusionSettings::load_or_default(std::path::Path::new(&exclusions_path));
    let summary =
        watch_cmd::run_watch(&root, &snapshot, seconds, &settings).map_err(CliError::Runtime)?;
    println!("{summary}");
    Ok(())
}

fn run_search(args: &[String]) -> Result<(), CliError> {
    let mut demo = false;
    let mut snapshot: Option<String> = None;
    let mut limit: usize = 20;
    let mut parts: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--demo" => demo = true,
            "--snapshot" => {
                i += 1;
                snapshot = Some(args.get(i).ok_or(CliError::Usage)?.clone());
            }
            "--limit" => {
                i += 1;
                let v = args.get(i).ok_or(CliError::Usage)?;
                limit = v.parse().map_err(|_| CliError::Usage)?;
            }
            other if other.starts_with("--") => return Err(CliError::Usage),
            other => parts.push(other.to_string()),
        }
        i += 1;
    }
    let query = parts.join(" ");
    if query.is_empty() {
        return Err(CliError::Usage);
    }
    if demo {
        for hit in search::demo_search(&query) {
            println!("{}\t{}", hit.score, hit.name);
        }
        return Ok(());
    }
    let snapshot = snapshot.unwrap_or_else(|| {
        index_cmd::default_snapshot_path(std::env::var("LOCALAPPDATA").ok().as_deref())
            .to_string_lossy()
            .into_owned()
    });
    let hits = search::snapshot_search(&snapshot, &query, limit).map_err(CliError::Runtime)?;
    for hit in hits {
        println!("{}\t{}", hit.score, hit.path);
    }
    Ok(())
}

/// Argumentos ya validados del subcomando `index`.
#[derive(Debug, Default, PartialEq, Eq)]
struct IndexArgs {
    roots: Vec<String>,
    out: Option<String>,
    with_apps: bool,
    exclusions: Option<String>,
    progress: bool,
}

/// Parsea los argumentos de `index`. `--progress` es opcional y está apagado
/// por defecto para conservar intacta la salida histórica.
fn parse_index_args(args: &[String]) -> Result<IndexArgs, CliError> {
    let mut parsed = IndexArgs::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                parsed.out = Some(args.get(i).ok_or(CliError::Usage)?.clone());
            }
            "--with-apps" => parsed.with_apps = true,
            "--exclusions" => {
                i += 1;
                parsed.exclusions = Some(args.get(i).ok_or(CliError::Usage)?.clone());
            }
            "--progress" => parsed.progress = true,
            other if other.starts_with("--") => return Err(CliError::Usage),
            other => parsed.roots.push(other.to_string()),
        }
        i += 1;
    }
    if parsed.roots.is_empty() {
        return Err(CliError::Usage);
    }
    Ok(parsed)
}

fn run_index(args: &[String]) -> Result<(), CliError> {
    let parsed = parse_index_args(args)?;
    let out = parsed.out.unwrap_or_else(|| {
        index_cmd::default_snapshot_path(std::env::var("LOCALAPPDATA").ok().as_deref())
            .to_string_lossy()
            .into_owned()
    });
    let exclusions_path = parsed
        .exclusions
        .unwrap_or_else(exclusions_cmd::default_path);
    let settings =
        spotlite_config::ExclusionSettings::load_or_default(std::path::Path::new(&exclusions_path));
    let summary = if parsed.progress {
        let sink = index_cmd::progress_sink(std::io::stdout());
        index_cmd::run_index_with_progress(
            &parsed.roots,
            &out,
            parsed.with_apps,
            &settings,
            Some(sink),
        )
        .map_err(CliError::Runtime)?
    } else {
        index_cmd::run_index(&parsed.roots, &out, parsed.with_apps, &settings)
            .map_err(CliError::Runtime)?
    };
    println!("{summary}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CliError, parse_index_args};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn index_parsea_sin_progress_por_defecto() {
        let parsed = parse_index_args(&args(&["C:\\docs", "--out", "snap.bin"])).expect("args");
        assert!(
            !parsed.progress,
            "--progress debe estar apagado por defecto"
        );
        assert_eq!(parsed.roots, vec!["C:\\docs".to_string()]);
        assert_eq!(parsed.out.as_deref(), Some("snap.bin"));
        assert!(!parsed.with_apps);
        assert!(parsed.exclusions.is_none());
    }

    #[test]
    fn index_parsea_flag_progress() {
        let parsed = parse_index_args(&args(&[
            "--progress",
            "C:\\docs",
            "--with-apps",
            "--exclusions",
            "ex.json",
        ]))
        .expect("args");
        assert!(parsed.progress, "--progress debe activarse");
        assert!(parsed.with_apps);
        assert_eq!(parsed.exclusions.as_deref(), Some("ex.json"));
        assert_eq!(parsed.roots, vec!["C:\\docs".to_string()]);
    }

    #[test]
    fn index_rechaza_flags_desconocidas_y_raices_vacias() {
        assert_eq!(
            parse_index_args(&args(&["--progress", "--raro", "C:\\docs"])),
            Err(CliError::Usage)
        );
        assert_eq!(
            parse_index_args(&args(&["--progress"])),
            Err(CliError::Usage)
        );
        assert_eq!(parse_index_args(&args(&["--out"])), Err(CliError::Usage));
        assert_eq!(parse_index_args(&args(&[])), Err(CliError::Usage));
    }
}
