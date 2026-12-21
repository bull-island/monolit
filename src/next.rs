//! `monolit next`: what to do now, most urgent first.
//!
//! It prints nothing when all is well, so it can run at the start of every session without adding
//! standing text.

use anyhow::Result;

use crate::artifact;
use crate::check;
use crate::guard;
use crate::hold;
use crate::manifest::{Mode, Workspace};
use crate::snapshot;
use crate::status::{self, RepoStatus};
use crate::text::{counted, counted_as};
use crate::unit;

/// A working branch this far behind the default branch is drifting: CI on it tests old code.
const DRIFT_COMMITS: u32 = 5;

/// More than this is a list nobody reads.
const MAX_LINES: usize = 8;

/// "backend", "backend and frontend", "backend, frontend and web".
fn names(repos: &[&str]) -> String {
    match repos {
        [] => String::new(),
        [only] => only.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn everything(ws: &Workspace) -> Result<Vec<String>> {
    let repos = status::inspect(ws)?;
    let cloned: Vec<&RepoStatus> = repos
        .iter()
        .filter_map(|(_, status)| status.as_ref())
        .collect();
    let prototype = ws.manifest.workspace.mode == Mode::Prototype;
    let mut lines = Vec::new();

    // Words that would leak into a shared repo: wrong the moment they are committed.
    let guarded: Vec<&str> = cloned
        .iter()
        .filter(|status| status.guarded > 0)
        .map(|status| status.name.as_str())
        .collect();
    if !guarded.is_empty() {
        let count = cloned.iter().map(|status| status.guarded).sum();
        lines.push(format!(
            "{} in what {} would gain: `monolit guard` lists them, to take out before committing",
            guard::counted(count),
            names(&guarded)
        ));
    }
    lines.extend(check::background_lines(ws));
    lines.extend(hold::lines(ws));

    // Work that exists nowhere else.
    let unsaved: Vec<&str> = cloned
        .iter()
        .filter(|status| status.snapshot_is_stale())
        .map(|status| status.name.as_str())
        .collect();
    if !unsaved.is_empty() {
        lines.push(format!(
            "{}: uncommitted work with no snapshot in the last hour: `monolit snapshot`",
            names(&unsaved)
        ));
    }
    if let Some(line) = unit::status_line(ws)?.filter(|line| line.starts_with("no unit open")) {
        lines.push(line);
    }
    let stale = artifact::stale_file_copies(ws);
    if !stale.is_empty() {
        let copies: Vec<&str> = stale.iter().map(String::as_str).collect();
        lines.push(format!(
            "{} out of date with the file {} copied from: `monolit artifact update`",
            names(&copies),
            if copies.len() == 1 {
                "it is"
            } else {
                "they are"
            }
        ));
    }
    let relocked: Vec<&str> = cloned
        .iter()
        .filter(|status| status.locked_branch.is_some())
        .map(|status| status.name.as_str())
        .collect();
    if !relocked.is_empty() {
        lines.push(format!(
            "{}: monolit.lock and the map describe another branch than monolit.toml names: `monolit sync {} --commit`",
            names(&relocked),
            relocked.join(" ")
        ));
    }
    for status in &cloned {
        let Some((default, behind)) = &status.behind_default else {
            continue;
        };
        if let Some(refusal) = &status.merge_refused {
            let since = refusal
                .since
                .map(|since| format!(" since {}", snapshot::readable(since)))
                .unwrap_or_default();
            lines.push(format!(
                "{}: {behind} behind origin/{default}, its merge refused{since} ({}): {}",
                status.name,
                refusal.reason,
                refusal.remedy(&status.name, default)
            ));
        } else if *behind >= DRIFT_COMMITS {
            let remedy = if ws.manifest.sync.merge_default {
                format!("`monolit sync {}` merges it", status.name)
            } else {
                format!("`git merge origin/{default}` in the repo merges it")
            };
            lines.push(format!(
                "{}: {behind} behind origin/{default}: {remedy}",
                status.name
            ));
        }
    }
    for status in &cloned {
        if !status.both_sides.is_empty() {
            lines.push(format!(
                "{}: {} behind {} with {} changed on both sides: `monolit status --verbose` lists them, to look at before rebasing",
                status.name,
                status.behind,
                status.upstream,
                counted(status.both_sides.len(), "file")
            ));
        }
    }
    // Only prototype mode treats a second branch or worktree as work gone astray.
    for status in cloned.iter().filter(|_| prototype) {
        let mut extras = Vec::new();
        if !status.worktrees.is_empty() {
            extras.push(counted(status.worktrees.len(), "extra worktree"));
        }
        if !status.branches.is_empty() {
            extras.push(counted_as(
                status.branches.len(),
                "extra local branch",
                "extra local branches",
            ));
        }
        if !extras.is_empty() {
            lines.push(format!(
                "{}: {} in prototype mode: `monolit status --verbose` names them",
                status.name,
                extras.join(" and ")
            ));
        }
    }
    lines.extend(check::outdated_confirmations(ws));
    let missing: Vec<&str> = repos
        .iter()
        .filter(|(_, status)| status.is_none())
        .map(|(name, _)| name.as_str())
        .collect();
    if !missing.is_empty() {
        lines.push(format!(
            "{} not cloned: `monolit sync {}`",
            names(&missing),
            missing.join(" ")
        ));
    }
    Ok(lines)
}

fn capped(mut lines: Vec<String>) -> Vec<String> {
    if lines.len() > MAX_LINES {
        let left_out = lines.len() - (MAX_LINES - 1);
        lines.truncate(MAX_LINES - 1);
        lines.push(format!("... and {left_out} more: `monolit status`"));
    }
    lines
}

pub fn next(ws: &Workspace) -> Result<()> {
    for line in capped(everything(ws)?) {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_most_eight_lines_and_the_rest_are_counted() {
        let lines = |count: usize| (1..=count).map(|n| format!("line {n}")).collect::<Vec<_>>();
        assert_eq!(capped(lines(8)), lines(8));
        let many = capped(lines(11));
        assert_eq!(many.len(), 8);
        assert_eq!(many[6], "line 7");
        assert_eq!(many[7], "... and 4 more: `monolit status`");
    }

    #[test]
    fn repos_are_named_as_a_person_would() {
        assert_eq!(names(&["a"]), "a");
        assert_eq!(names(&["a", "b"]), "a and b");
        assert_eq!(names(&["a", "b", "c"]), "a, b and c");
    }
}
