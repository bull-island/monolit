//! `usage --report`: what a workspace did with monolit over some days, as counts fit to leave the
//! machine. Nothing in it is read from a repo: no name, branch, path or word typed. Repos are
//! letters, and which repo a letter stands for stays in `.monolit/`.
//!
//! The timer writes one a week, so that looking at what is used does not rest on anyone
//! remembering to.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::feature;
use crate::git;
use crate::manifest::Workspace;
use crate::map;
use crate::snapshot;
use crate::status;
use crate::sync;
use crate::text::counted;
use crate::timings;
use crate::usage::{self, CALLERS};

/// Which letter stands for which repo. It names repos, so it is kept and never printed.
const LETTERS: &str = ".monolit/report-letters.json";
const DIR: &str = ".monolit/reports";
pub const DAYS: u64 = 7;

#[derive(Default)]
struct Tally {
    by_caller: BTreeMap<String, usize>,
    failed: usize,
    errors: usize,
    did: BTreeMap<String, usize>,
}

/// `A` to `Z`, then `AA`, `AB` and on.
fn letter(mut index: usize) -> String {
    let mut letters = Vec::new();
    loop {
        letters.push(b'A' + (index % 26) as u8);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    letters.reverse();
    String::from_utf8(letters).unwrap_or_default()
}

/// A repo keeps its letter from one report to the next, so that weeks can be set side by side.
/// New repos take the next letters, in the order given.
fn letters_for(root: &Path, repos: &[String]) -> Result<BTreeMap<String, String>> {
    let path = root.join(LETTERS);
    let mut known: BTreeMap<String, String> = fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let before = known.len();
    for repo in repos {
        if !known.contains_key(repo) {
            known.insert(repo.clone(), letter(known.len()));
        }
    }
    if known.len() > before {
        fs::create_dir_all(root.join(".monolit"))?;
        fs::write(&path, serde_json::to_string_pretty(&known)? + "\n")
            .with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(known)
}

fn table(head: &[&str], rows: &[Vec<String>]) -> String {
    let line = |cells: Vec<String>| format!("| {} |\n", cells.join(" | "));
    let mut text = line(head.iter().map(|cell| cell.to_string()).collect());
    text.push_str(&line(head.iter().map(|_| "---".to_string()).collect()));
    for row in rows {
        text.push_str(&line(row.clone()));
    }
    text
}

fn runs_section(tallies: &BTreeMap<String, Tally>, never: &[String]) -> String {
    let total = |tally: &Tally| tally.by_caller.values().sum::<usize>();
    let mut commands: Vec<(&String, &Tally)> = tallies.iter().collect();
    commands.sort_by_key(|(name, tally)| (std::cmp::Reverse(total(tally)), *name));

    let by = |caller: &str| -> usize {
        tallies
            .values()
            .filter_map(|tally| tally.by_caller.get(caller))
            .sum()
    };
    let callers: Vec<String> = CALLERS
        .iter()
        .map(|caller| format!("{} by {caller}", by(caller)))
        .collect();
    let all: usize = tallies.values().map(total).sum();
    let mut text = format!(
        "## Runs\n\n{}: {}.\n\n",
        counted(all, "run"),
        callers.join(", ")
    );

    let rows: Vec<Vec<String>> = commands
        .iter()
        .map(|(name, tally)| {
            let mut row = vec![format!("`{name}`")];
            row.extend(CALLERS.iter().map(|caller| {
                tally
                    .by_caller
                    .get(*caller)
                    .map_or("-".to_string(), usize::to_string)
            }));
            row.push(tally.failed.to_string());
            row.push(tally.errors.to_string());
            row
        })
        .collect();
    let mut head = vec!["command"];
    head.extend(CALLERS);
    head.extend(["failed", "of them errors"]);
    text.push_str(&table(&head, &rows));
    if !never.is_empty() {
        text.push_str(&format!("\nNever run: {}.\n", never.join(", ")));
    }

    let did: Vec<Vec<String>> = commands
        .iter()
        .flat_map(|(name, tally)| {
            tally.did.iter().map(move |(what, times)| {
                vec![format!("`{name}`"), what.clone(), times.to_string()]
            })
        })
        .collect();
    if !did.is_empty() {
        text.push_str("\n## What the runs did\n\n");
        text.push_str(&table(&["command", "what", "times"], &did));
    }
    text
}

fn checks_section(ws: &Workspace, from: u64) -> Result<String> {
    let mut runs = timings::since(ws, from);
    if runs.is_empty() {
        return Ok(String::new());
    }
    // The busiest repo first, so that a first report gives it `A`.
    let mut per_repo: BTreeMap<&str, usize> = BTreeMap::new();
    for run in &runs {
        *per_repo.entry(&run.repo).or_default() += run.runs;
    }
    let mut order: Vec<String> = per_repo.keys().map(|repo| repo.to_string()).collect();
    order.sort_by_key(|repo| (std::cmp::Reverse(per_repo[repo.as_str()]), repo.clone()));
    let letters = letters_for(&ws.root, &order)?;

    runs.sort_by_key(|run| {
        (
            letters[&run.repo].len(),
            letters[&run.repo].clone(),
            run.kind,
        )
    });
    let rows: Vec<Vec<String>> = runs
        .iter()
        .map(|run| {
            vec![
                letters[&run.repo].clone(),
                run.kind.to_string(),
                run.runs.to_string(),
                run.failed.to_string(),
                run.median.map_or("-".to_string(), timings::duration),
            ]
        })
        .collect();
    Ok(format!(
        "\n## Checks and tests that ran, by repo\n\n{}",
        table(&["repo", "kind", "runs", "failed", "median"], &rows)
    ))
}

/// The workspace as it stands: what a count of runs cannot show.
fn now_section(ws: &Workspace) -> String {
    let (mut clones, mut dirty_clones) = (0, 0);
    let (mut worktrees, mut with_worktrees, mut dirty_worktrees) = (0, 0, 0);
    let (mut made, made_in) = (0, fs::canonicalize(ws.root.join(feature::WORKTREES)).ok());
    let mut snapshots = 0;
    let (mut behind, mut refused, mut refused_since) = (0, 0, None::<u64>);
    let lock = ws.lock().unwrap_or_default();
    for repo in ws.manifest.repos.keys() {
        let dir = ws.root.join(repo);
        if !git::is_repo(&dir) {
            continue;
        }
        clones += 1;
        dirty_clones += usize::from(git::is_dirty(&dir).unwrap_or(false));
        // Against what the last fetch saw: a report fetches nothing.
        let is_behind = ws
            .tracked_branch(&lock, repo)
            .and_then(|branch| git::ahead_behind(&dir, &format!("origin/{branch}")))
            .is_ok_and(|(_, behind)| behind > 0);
        behind += usize::from(is_behind);
        if let Some(refusal) = sync::merge_refused(ws, repo) {
            refused += 1;
            refused_since = match (refused_since, refusal.since) {
                (Some(oldest), Some(since)) => Some(oldest.min(since)),
                (oldest, since) => oldest.or(since),
            };
        }
        let linked = status::extra_worktrees(&dir).unwrap_or_default();
        with_worktrees += usize::from(!linked.is_empty());
        worktrees += linked.len();
        made += linked
            .iter()
            .filter(|path| {
                made_in
                    .as_ref()
                    .is_some_and(|dir| Path::new(path).starts_with(dir))
            })
            .count();
        dirty_worktrees += linked
            .iter()
            .filter(|path| git::is_dirty(Path::new(path)).unwrap_or(false))
            .count();
        snapshots += snapshot::of_repo(ws, repo).len();
    }
    let block = match map::block_bytes(&ws.root) {
        Some(bytes) => format!("{bytes} bytes"),
        None => "none".to_string(),
    };
    let oldest = match refused_since {
        Some(since) => format!(
            "; the oldest has stood for {}",
            counted(
                (snapshot::now().saturating_sub(since) / 86_400) as usize,
                "day"
            )
        ),
        None => String::new(),
    };
    format!(
        "\n## The workspace now\n\n\
         - Repos: {}, of them cloned: {clones}.\n\
         - Clones behind their upstream: {behind}.\n\
         - Merges of the default branch refused: {refused}{oldest}.\n\
         - Clones with uncommitted changes: {dirty_clones}.\n\
         - Linked worktrees: {worktrees}, in {}; made by `feature start`: {made}; with uncommitted changes: {dirty_worktrees}.\n\
         - Snapshots kept: {snapshots}.\n\
         - The generated block: {block}.\n",
        ws.manifest.repos.len(),
        counted(with_worktrees, "repo"),
    )
}

pub fn report(ws: &Workspace, definition: &clap::Command, days: u64) -> Result<String> {
    let now = snapshot::now();
    let from = now.saturating_sub(days.saturating_mul(86_400));
    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();
    for run in usage::read(ws).into_iter().filter(|run| run.at >= from) {
        let tally = tallies.entry(run.command).or_default();
        *tally.by_caller.entry(run.caller).or_default() += 1;
        tally.failed += usize::from(!run.ok);
        tally.errors += usize::from(run.error);
        for (what, times) in run.did {
            *tally.did.entry(what).or_default() += times;
        }
    }
    let never = usage::never_run(definition, |name| tallies.contains_key(name));

    let mut text = format!(
        "# monolit in use: the {} to {}\n\n\
         Counts only. No repo's name, branch, path or typed word is in this report; repos are \
         letters, the same from one report to the next.\n\n",
        counted(days as usize, "day"),
        &snapshot::readable(now)[..10]
    );
    text.push_str(&runs_section(&tallies, &never));
    text.push_str(&checks_section(ws, from)?);
    text.push_str(&now_section(ws));
    Ok(text)
}

/// The week in a few numbers, for the page.
#[derive(Default)]
pub struct Week {
    pub runs: usize,
    pub by_agent: usize,
    pub fast_forwarded: usize,
    /// Merges of a default branch that went through, and that were refused.
    pub merged: usize,
    pub refused: usize,
    /// Runs, and how many failed.
    pub checks: (usize, usize),
    pub tests: (usize, usize),
}

pub fn week(ws: &Workspace) -> Week {
    let from = snapshot::now().saturating_sub(DAYS * 86_400);
    let mut week = Week::default();
    for run in usage::read(ws).into_iter().filter(|run| run.at >= from) {
        week.runs += 1;
        week.by_agent += usize::from(run.caller == "agent");
        for (what, times) in run.did {
            match what.as_str() {
                "fast-forwarded" => week.fast_forwarded += times,
                "default branch merged" => week.merged += times,
                "default branch not merged: conflict"
                | "default branch not merged: git refused"
                | "default branch not merged: the check failed"
                | "default branch not merged: the install failed" => week.refused += times,
                _ => {}
            }
        }
    }
    for run in timings::since(ws, from) {
        let tally = match run.kind {
            "check" => &mut week.checks,
            _ => &mut week.tests,
        };
        tally.0 += run.runs;
        tally.1 += run.failed;
    }
    week
}

/// When the newest report in `DIR` was written, from its name.
fn newest(dir: &Path) -> Option<u64> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|name| {
            let date = name.strip_suffix(".md")?.replace('-', "");
            snapshot::epoch_of(&format!("{date}T000000Z"))
        })
        .max()
}

/// What the timer runs: a report of the last week, once a week. Whether one was written.
pub fn weekly(ws: &Workspace, definition: &clap::Command) -> Result<bool> {
    let dir = ws.root.join(DIR);
    let now = snapshot::now();
    if newest(&dir).is_some_and(|at| now.saturating_sub(at) < DAYS * 86_400) {
        return Ok(false);
    }
    snapshot::keep_out_of_git(&dir)?;
    let path = dir.join(format!("{}.md", &snapshot::readable(now)[..10]));
    fs::write(&path, report(ws, definition, DAYS)?)
        .with_context(|| format!("cannot write {}", path.display()))?;
    println!(
        "report: the week's usage is in {DIR}/{}",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_go_on_past_z() {
        let letters: Vec<String> = [0, 1, 25, 26, 27, 51, 52, 701, 702]
            .into_iter()
            .map(letter)
            .collect();
        assert_eq!(
            letters,
            ["A", "B", "Z", "AA", "AB", "AZ", "BA", "ZZ", "AAA"]
        );
    }
}
