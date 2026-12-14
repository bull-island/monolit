//! How long each repo's checks and tests take.
//!
//! Every run that actually executes appends one line to `.monolit/timings.jsonl`; `monolit timings`
//! reads them back as a table.

use std::fs;
use std::io::Write;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::git;
use crate::manifest::Workspace;
use crate::snapshot;
use crate::testing::{self, Kind};
use crate::text::print_table;

const FILE: &str = ".monolit/timings.jsonl";
/// How far back the figures look, in runs of the current command.
const WINDOW: usize = 30;

#[derive(Serialize, Deserialize)]
struct Run {
    repo: String,
    /// `check` or `test`.
    kind: String,
    /// A hash of the command, so a changed command starts a history of its own.
    command: String,
    /// Seconds since 1970.
    start: u64,
    seconds: f64,
    passed: bool,
}

#[derive(Serialize)]
struct Row {
    repo: String,
    kind: &'static str,
    runs: usize,
    average: Option<f64>,
    median: Option<f64>,
    slowest: Option<f64>,
    last: Option<f64>,
    /// Seconds since 1970.
    last_run: Option<u64>,
}

/// FNV-1a, in hex: stable across versions and machines, and no process to start.
pub fn stable_hash(command: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in command.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub fn append(
    ws: &Workspace,
    repo: &str,
    kind: Kind,
    command: &str,
    start: u64,
    seconds: f64,
    passed: bool,
) -> Result<()> {
    let run = Run {
        repo: repo.to_string(),
        kind: kind.label().to_string(),
        command: stable_hash(command),
        start,
        seconds,
        passed,
    };
    let path = ws.root.join(FILE);
    fs::create_dir_all(ws.root.join(".monolit"))?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    // One write per line, so runs that finish together cannot interleave.
    file.write_all((serde_json::to_string(&run)? + "\n").as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))
}

fn read(ws: &Workspace) -> Vec<Run> {
    fs::read_to_string(ws.root.join(FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// The latest runs of `command` in `repo`, oldest first.
fn history<'a>(runs: &'a [Run], repo: &str, kind: Kind, command: &str) -> Vec<&'a Run> {
    let hash = stable_hash(command);
    let mut matching: Vec<&Run> = runs
        .iter()
        .filter(|run| run.repo == repo && run.kind == kind.label() && run.command == hash)
        .collect();
    let surplus = matching.len().saturating_sub(WINDOW);
    matching.drain(..surplus);
    matching
}

fn median(seconds: &mut [f64]) -> Option<f64> {
    seconds.sort_by(f64::total_cmp);
    let middle = seconds.len() / 2;
    match seconds.len() {
        0 => None,
        count if count % 2 == 1 => Some(seconds[middle]),
        _ => Some((seconds[middle - 1] + seconds[middle]) / 2.0),
    }
}

/// The runs of one kind in one repo over some time.
pub struct Summary {
    pub repo: String,
    pub kind: &'static str,
    pub runs: usize,
    pub failed: usize,
    /// In seconds.
    pub median: Option<f64>,
}

/// What ran since `from`, in seconds since 1970, per repo and kind.
pub fn since(ws: &Workspace, from: u64) -> Vec<Summary> {
    let mut grouped: std::collections::BTreeMap<(String, &'static str), Vec<Run>> =
        Default::default();
    for run in read(ws).into_iter().filter(|run| run.start >= from) {
        let kind = [Kind::Check, Kind::Test]
            .into_iter()
            .find(|kind| kind.label() == run.kind);
        if let Some(kind) = kind {
            grouped
                .entry((run.repo.clone(), kind.label()))
                .or_default()
                .push(run);
        }
    }
    grouped
        .into_iter()
        .map(|((repo, kind), runs)| {
            let mut seconds: Vec<f64> = runs.iter().map(|run| run.seconds).collect();
            Summary {
                repo,
                kind,
                runs: runs.len(),
                failed: runs.iter().filter(|run| !run.passed).count(),
                median: median(&mut seconds),
            }
        })
        .collect()
}

/// How many timed runs `command` has in `repo`, and their median in seconds.
pub fn typical(ws: &Workspace, repo: &str, kind: Kind, command: &str) -> Option<(usize, f64)> {
    let runs = read(ws);
    let mut seconds: Vec<f64> = history(&runs, repo, kind, command)
        .iter()
        .map(|run| run.seconds)
        .collect();
    Some((seconds.len(), median(&mut seconds)?))
}

/// `36s`, `1m37s`, `1h05m`.
pub fn duration(seconds: f64) -> String {
    let whole = seconds.round() as u64;
    match whole {
        0 if seconds < 0.5 => "<1s".to_string(),
        0..60 => format!("{whole}s"),
        60..3_600 => format!("{}m{:02}s", whole / 60, whole % 60),
        _ => format!("{}h{:02}m", whole / 3_600, whole % 3_600 / 60),
    }
}

fn row(runs: &[Run], repo: &str, kind: Kind, command: &str) -> Row {
    let history = history(runs, repo, kind, command);
    let mut seconds: Vec<f64> = history.iter().map(|run| run.seconds).collect();
    let count = seconds.len();
    Row {
        repo: repo.to_string(),
        kind: kind.label(),
        runs: count,
        average: (count > 0).then(|| seconds.iter().sum::<f64>() / count as f64),
        slowest: seconds.iter().copied().max_by(f64::total_cmp),
        last: history.last().map(|run| run.seconds),
        last_run: history.last().map(|run| run.start),
        median: median(&mut seconds),
    }
}

pub fn timings(ws: &Workspace, json: bool) -> Result<()> {
    let runs = read(ws);
    let mut rows = Vec::new();
    for (name, spec) in &ws.manifest.repos {
        if !git::is_repo(&ws.root.join(name)) {
            continue;
        }
        if let Some(check) = &spec.check {
            rows.push(row(&runs, name, Kind::Check, check));
        }
        if let Some(test) = testing::test_command(ws, name)? {
            rows.push(row(&runs, name, Kind::Test, &test));
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("no repo has a check or a test command to time");
        return Ok(());
    }
    let now = snapshot::now();
    let shown = |seconds: Option<f64>| seconds.map_or("-".to_string(), duration);
    let table: Vec<[String; 8]> = rows
        .iter()
        .map(|row| {
            [
                row.repo.clone(),
                row.kind.to_string(),
                row.runs.to_string(),
                shown(row.average),
                shown(row.median),
                shown(row.slowest),
                shown(row.last),
                row.last_run.map_or("never".to_string(), |start| {
                    format!("{} ago", snapshot::age(now.saturating_sub(start)))
                }),
            ]
        })
        .collect();
    print_table(
        [
            "repo", "kind", "runs", "average", "median", "slowest", "last", "last run",
        ],
        &table,
    );
    if rows.iter().all(|row| row.runs == 0) {
        println!(
            "nothing timed yet; `monolit check` and `monolit test` record every run they make"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_like_a_stopwatch() {
        for (seconds, text) in [
            (0.2, "<1s"),
            (0.7, "1s"),
            (36.4, "36s"),
            (70.0, "1m10s"),
            (125.0, "2m05s"),
            (3_900.0, "1h05m"),
        ] {
            assert_eq!(duration(seconds), text);
        }
    }

    #[test]
    fn the_median_is_the_middle_run() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), Some(2.5));
    }

    #[test]
    fn history_is_of_one_command_and_of_its_latest_runs() {
        let run = |command: &str, seconds: f64| Run {
            repo: "api".to_string(),
            kind: "check".to_string(),
            command: stable_hash(command),
            start: 0,
            seconds,
            passed: true,
        };
        let mut runs = vec![run("old lint", 500.0)];
        runs.extend((0..40).map(|index| run("lint", f64::from(index))));
        let latest = history(&runs, "api", Kind::Check, "lint");
        assert_eq!(latest.len(), WINDOW);
        assert_eq!(latest[0].seconds, 10.0);
        assert!(history(&runs, "api", Kind::Test, "lint").is_empty());
        assert_eq!(history(&runs, "api", Kind::Check, "old lint").len(), 1);
    }
}
