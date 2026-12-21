//! `monolit next`: what to do now, most urgent first.
//!
//! It prints nothing when all is well, so it can run at the start of every session without adding
//! standing text. The page shows the same findings, each beside the repo it is about.

use anyhow::Result;

use crate::artifact;
use crate::check;
use crate::guard;
use crate::hold;
use crate::manifest::{Mode, Workspace};
use crate::snapshot;
use crate::status::{self, RepoStatus};
use crate::sync;
use crate::text::{counted, counted_as, listed, names};
use crate::unit;
use crate::worktree;

/// A working branch this far behind the default branch is drifting: CI on it tests old code.
const DRIFT_COMMITS: u32 = 5;

/// More than this is a list nobody reads.
const MAX_LINES: usize = 8;

/// How much a finding matters to someone glancing at the page.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Worth a look when there is a moment.
    Orange,
    /// Stays wrong until someone acts: a merge refused, a sync that failed.
    Red,
}

/// One thing that needs attention: the line `next` prints, and what the page needs besides.
pub struct Item {
    pub level: Level,
    /// A fixed word for the kind of finding, which with the repos says whether it is new.
    pub kind: &'static str,
    /// The repos it is about; none for one about the workspace.
    pub repos: Vec<String>,
    /// What in those repos it is about, where a repo can have several of the kind: a branch.
    pub subject: Option<String>,
    pub text: String,
    /// It comes and goes with an agent's work or the network, and asks nothing of a person.
    pub passing: bool,
}

impl Item {
    fn new(kind: &'static str, repos: &[&str], text: String) -> Self {
        Self {
            level: Level::Orange,
            kind,
            repos: repos.iter().map(|repo| repo.to_string()).collect(),
            subject: None,
            text,
            passing: false,
        }
    }

    fn about(mut self, subject: &str) -> Self {
        self.subject = Some(subject.to_string());
        self
    }

    fn passing(mut self) -> Self {
        self.passing = true;
        self
    }

    fn red(mut self) -> Self {
        self.level = Level::Red;
        self
    }
}

/// Everything that needs attention, most urgent first.
pub fn items(ws: &Workspace) -> Result<Vec<Item>> {
    let repos = status::inspect(ws)?;
    let cloned: Vec<&RepoStatus> = repos
        .iter()
        .filter_map(|(_, status)| status.as_ref())
        .collect();
    let prototype = ws.manifest.workspace.mode == Mode::Prototype;
    let mut items = Vec::new();

    // Words that would leak into a shared repo: wrong the moment they are committed.
    let guarded: Vec<&str> = cloned
        .iter()
        .filter(|status| status.guarded > 0)
        .map(|status| status.name.as_str())
        .collect();
    if !guarded.is_empty() {
        let count = cloned.iter().map(|status| status.guarded).sum();
        items.push(Item::new(
            "guarded words",
            &guarded,
            format!(
                "{} in what {} would gain: `monolit guard` lists them, to take out before committing",
                guard::counted(count),
                names(&guarded)
            ),
        ));
    }
    items.extend(
        check::background_lines(ws)
            .into_iter()
            .map(|line| Item::new("background check", &[], line).passing()),
    );
    items.extend(
        hold::lines(ws)
            .into_iter()
            .map(|line| Item::new("checks held", &[], line).passing()),
    );

    // Work that exists nowhere else.
    let unsaved: Vec<&str> = cloned
        .iter()
        .filter(|status| status.snapshot_is_stale())
        .map(|status| status.name.as_str())
        .collect();
    if !unsaved.is_empty() {
        items.push(
            Item::new(
                "no snapshot",
                &unsaved,
                format!(
                    "{}: uncommitted work with no snapshot in the last hour: `monolit snapshot`",
                    names(&unsaved)
                ),
            )
            .passing(),
        );
    }
    if let Some(line) = unit::status_line(ws)?.filter(|line| line.starts_with("no unit open")) {
        items.push(Item::new("no unit", &[], line).passing());
    }
    let stale = artifact::stale_file_copies(ws);
    if !stale.is_empty() {
        let copies: Vec<&str> = stale.iter().map(String::as_str).collect();
        items.push(Item::new(
            "stale copy",
            &[],
            format!(
                "{} out of date with the file {} copied from: `monolit artifact update`",
                names(&copies),
                if copies.len() == 1 {
                    "it is"
                } else {
                    "they are"
                }
            ),
        ));
    }
    items.extend(sync_failures(ws));
    let relocked: Vec<&str> = cloned
        .iter()
        .filter(|status| status.locked_branch.is_some())
        .map(|status| status.name.as_str())
        .collect();
    if !relocked.is_empty() {
        items.push(Item::new(
            "lock on another branch",
            &relocked,
            format!(
                "{}: monolit.lock and the map describe another branch than monolit.toml names: `monolit sync {} --commit`",
                names(&relocked),
                relocked.join(" ")
            ),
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
            items.push(
                Item::new(
                    "merge refused",
                    &[&status.name],
                    format!(
                        "{}: {behind} behind origin/{default}, its merge refused{since} ({}): {}",
                        status.name,
                        refusal.reason,
                        refusal.remedy(&status.name, default)
                    ),
                )
                .red(),
            );
        } else if *behind >= DRIFT_COMMITS {
            let remedy = if ws.manifest.sync.merge_default {
                format!("`monolit sync {}` merges it", status.name)
            } else {
                format!("`git merge origin/{default}` in the repo merges it")
            };
            items.push(Item::new(
                "behind the default branch",
                &[&status.name],
                format!(
                    "{}: {behind} behind origin/{default}: {remedy}",
                    status.name
                ),
            ));
        }
    }
    // A branch a pull request is opened from. Nothing moves it but its owner, so it is said
    // while there is still time to settle it there.
    for (repo, worktrees) in worktree::last(ws) {
        for found in &worktrees {
            let guessed = match found.base_from.as_str() {
                worktree::GUESSED => " (its base is a guess: it has no open pull request)",
                _ => "",
            };
            if !found.conflicts.is_empty() {
                items.push(
                    Item::new(
                        "worktree would conflict",
                        &[&repo],
                        format!(
                            "{repo}: the worktree on {} would conflict with {} in {}{guessed}: \
                             settle it in the worktree; monolit does not move one",
                            found.branch,
                            found.base,
                            listed(found.conflicts.iter().cloned())
                        ),
                    )
                    .about(&found.branch),
                );
            } else if found.stacked && found.behind > 0 {
                items.push(
                    Item::new(
                        "worktree behind its base",
                        &[&repo],
                        format!(
                            "{repo}: the worktree on {} is {} behind {}, the branch it is built \
                             on{guessed}: replay it onto that branch",
                            found.branch,
                            counted(found.behind as usize, "commit"),
                            found.base
                        ),
                    )
                    .about(&found.branch),
                );
            }
        }
    }
    for status in &cloned {
        if !status.both_sides.is_empty() {
            items.push(Item::new(
                "changed on both sides",
                &[&status.name],
                format!(
                    "{}: {} behind {} with {} changed on both sides: `monolit status --verbose` lists them, to look at before rebasing",
                    status.name,
                    status.behind,
                    status.upstream,
                    counted(status.both_sides.len(), "file")
                ),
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
            items.push(Item::new(
                "extra branches",
                &[&status.name],
                format!(
                    "{}: {} in prototype mode: `monolit status --verbose` names them",
                    status.name,
                    extras.join(" and ")
                ),
            ));
        }
    }
    items.extend(
        check::outdated_confirmations(ws)
            .into_iter()
            .map(|line| Item::new("check confirmed long ago", &[], line)),
    );
    let missing: Vec<&str> = repos
        .iter()
        .filter(|(_, status)| status.is_none())
        .map(|(name, _)| name.as_str())
        .collect();
    if !missing.is_empty() {
        items.push(Item::new(
            "not cloned",
            &missing,
            format!(
                "{} not cloned: `monolit sync {}`",
                names(&missing),
                missing.join(" ")
            ),
        ));
    }
    Ok(items)
}

/// What the last sync could not do. One line for a machine that was offline, not one a repo.
fn sync_failures(ws: &Workspace) -> Option<Item> {
    let last = sync::last(ws);
    let ago = snapshot::age(snapshot::now().saturating_sub(last.at));
    if last.offline {
        let text = format!(
            "no repo could be fetched at the last sync, {ago} ago: this machine looked offline"
        );
        return Some(Item::new("offline", &[], text).passing());
    }
    let failed: Vec<&str> = last
        .repos
        .iter()
        .filter(|(name, result)| result.failed && ws.manifest.repos.contains_key(*name))
        .map(|(name, _)| name.as_str())
        .collect();
    if failed.is_empty() {
        return None;
    }
    let text = format!(
        "{}: the last sync failed: `monolit sync {}` tries again and says why",
        names(&failed),
        failed.join(" ")
    );
    Some(Item::new("sync failed", &failed, text).red())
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
    let mut items = items(ws)?;
    // What stays wrong until someone acts is not what the cap cuts.
    items.sort_by_key(|item| std::cmp::Reverse(item.level));
    let lines = items.into_iter().map(|item| item.text).collect();
    for line in capped(lines) {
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
}
