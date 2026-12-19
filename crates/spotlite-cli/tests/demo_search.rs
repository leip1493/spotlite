use std::process::Command;

fn run(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_spotlite-cli"))
        .args(args)
        .output()
        .expect("spawn spotlite-cli");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn demo_search_prints_ranked_matches_one_per_line_score_tab_name() {
    let (ok, stdout, stderr) = run(&["search", "--demo", "spot"]);
    assert!(ok, "stderr: {stderr}");
    let names: Vec<&str> = stdout
        .lines()
        .map(|l| {
            let mut parts = l.splitn(2, '\t');
            let score = parts.next().unwrap_or_default();
            assert!(score.parse::<u64>().is_ok(), "expected numeric score: {l}");
            parts.next().unwrap_or_default()
        })
        .collect();

    assert_eq!(names.first(), Some(&"spotlite.exe"), "lines: {stdout}");
    let pos = |n: &str| names.iter().position(|x| *x == n).unwrap_or(usize::MAX);
    assert!(pos("my-spot-notes.md") < pos("sport_stats.csv"), "{stdout}");
    assert!(pos("sport_stats.csv") < usize::MAX, "{stdout}");
    assert!(!names.contains(&"my photo.jpg"), "{stdout}");
}

#[test]
fn missing_query_fails_with_usage() {
    let (ok, _stdout, stderr) = run(&["search", "--demo"]);
    assert!(!ok);
    assert!(stderr.to_lowercase().contains("usage"), "stderr: {stderr}");
}
