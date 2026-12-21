//! `monolit status`: where every clone stands, without fetching and without
//! writing anything.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Result;

use crate::check;
use crate::git::{self, git};
use crate::guard;
use crate::hold;
use crate::ide;
use crate::links;
use crate::manifest::{Mode, Workspace};
use crate::snapshot;
use crate::sync;
use crate::text::{counted, print_table};
use crate::unit;

/// A snapshot this old no longer covers work that is still going on.
pub const STALE_SNAPSHOT_SECONDS: u64 = 3_600;

pub struct RepoStatus {
    pub name: String,
    /// `None` on a detached HEAD.
    pub branch: Option<String>,
    pub upstream: String,
    pub ahead: u32,
    pub behind: u32,
    pub dirty: bool,
    /// Seconds since the latest snapshot, when there is uncommitted or untracked
    /// work for one to hold; `Some(None)` if that work was never snapshotted.
    pub snapshot_age: Option<Option<u64>>,
    /// Paths of worktrees other than the clone itself.
    pub worktrees: Vec<String>,
    /// Local branches other than the tracked one and the checked-out one. The
    /// remote's default branch is left out while it holds no commits of its own.
    pub branches: Vec<String>,
    /// The branch `monolit.lock` records, when it is not the one tracked: the
    /// lock and the map then describe another branch than the one worked on.
    pub locked_branch: Option<String>,
    /// Files changed both upstream and locally since the two parted: where a
    /// rebase or merge could conflict. A forecast from file names alone.
    pub both_sides: Vec<String>,
    /// For a working branch other than the remote's default: that default, and how many of its
    /// commits the branch lacks. Its own upstream can be level while this grows for days.
    pub behind_default: Option<(String, u32)>,
    /// The refusal standing against a merge of the default branch into the working branch.
    pub merge_refused: Option<sync::Refusal>,
    pub guarded: usize,
    /// The IDE project at the top level does not list the clone as a git root,
    /// and monolit has not been asked to keep that list.
    pub not_an_ide_root: bool,
}

impl RepoStatus {
    pub fn snapshot_is_stale(&self) -> bool {
        matches!(self.snapshot_age, Some(age) if age.is_none_or(|age| age > STALE_SNAPSHOT_SECONDS))
    }

    /// Everything worth saying about the clone, as `status` words it; none when it is clean and
    /// level with its upstream.
    pub fn parts(&self) -> Vec<String> {
        let upstream = &self.upstream;
        let mut parts = Vec::new();
        if self.ahead > 0 {
            parts.push(format!("{} ahead of {upstream}", self.ahead));
        }
        if self.behind > 0 {
            parts.push(format!("{} behind {upstream}", self.behind));
        }
        if let Some((default, behind)) = &self.behind_default {
            parts.push(format!("{behind} behind origin/{default}"));
        }
        if let Some(refusal) = &self.merge_refused {
            parts.push(format!("last merge refused: {}", refusal.reason));
        }
        if self.dirty {
            parts.push("uncommitted changes".to_string());
        }
        if !self.both_sides.is_empty() {
            parts.push(format!(
                "{} changed on both sides",
                counted(self.both_sides.len(), "file")
            ));
        }
        if self.snapshot_is_stale() {
            parts.push(match self.snapshot_age.flatten() {
                Some(age) => format!("last snapshot {} ago", snapshot::age(age)),
                None => "never snapshotted".to_string(),
            });
        }
        if !self.worktrees.is_empty() {
            parts.push(counted(self.worktrees.len(), "extra worktree"));
        }
        if !self.branches.is_empty() {
            parts.push(format!(
                "{} extra local branch{}",
                self.branches.len(),
                if self.branches.len() == 1 { "" } else { "es" }
            ));
        }
        if let Some(locked) = &self.locked_branch {
            parts.push(format!("monolit.lock records {locked}"));
        }
        if self.guarded > 0 {
            parts.push(format!("{} in the diff", guard::counted(self.guarded)));
        }
        if self.not_an_ide_root {
            parts.push("not a git root in the IDE".to_string());
        }
        parts
    }
}

/// Every repo in the manifest: its status, or `None` if it is not cloned.
pub fn inspect(ws: &Workspace) -> Result<Vec<(String, Option<RepoStatus>)>> {
    let lock = ws.lock()?;
    let now = snapshot::now();
    let outside_ide = if ws.manifest.ide.intellij {
        BTreeSet::new()
    } else {
        ide::unmapped(ws)
    };
    let mut repos = Vec::new();
    for name in ws.manifest.repos.keys() {
        let dir = ws.root.join(name);
        if !git::is_repo(&dir) {
            repos.push((name.clone(), None));
            continue;
        }
        let tracked = ws.tracked_branch(&lock, name)?;
        let locked_branch = lock
            .repos
            .get(name)
            .map(|entry| entry.branch.clone())
            .filter(|locked| *locked != tracked);
        let upstream = format!("origin/{tracked}");
        let branch = git::current_branch(&dir);
        let (ahead, behind) = git::ahead_behind(&dir, &upstream)?;
        let pending = git(&dir, &["status", "--porcelain", "--untracked-files=all"])?;
        let has_work = !pending.is_empty();
        let snapshot_age =
            has_work.then(|| Some(now.saturating_sub(snapshot::covered_at(ws, name)?)));
        let behind_default = remote_default(&dir)
            .filter(|default| *default != tracked && branch.as_deref() == Some(tracked.as_str()))
            .and_then(|default| {
                let count = git(
                    &dir,
                    &["rev-list", "--count", &format!("HEAD..origin/{default}")],
                )
                .ok()?;
                Some((default, count.parse().ok()?))
            })
            .filter(|(_, behind)| *behind > 0);
        let both_sides = if behind > 0 {
            both_sides(&dir, &upstream)?
        } else {
            Vec::new()
        };
        repos.push((
            name.clone(),
            Some(RepoStatus {
                name: name.clone(),
                upstream: upstream.clone(),
                ahead,
                behind,
                dirty: git::is_dirty(&dir)?,
                snapshot_age,
                worktrees: extra_worktrees(&dir)?,
                branches: extra_branches(&dir, &tracked, branch.as_deref())?,
                locked_branch,
                both_sides,
                behind_default,
                merge_refused: sync::merge_refused(ws, name),
                guarded: guard::count(ws, name, &upstream)?,
                not_an_ide_root: outside_ide.contains(name),
                branch,
            }),
        ));
    }
    Ok(repos)
}

/// The worktrees git lists after the first, which is the clone itself.
pub fn extra_worktrees(dir: &Path) -> Result<Vec<String>> {
    let listing = git(dir, &["worktree", "list", "--porcelain"])?;
    Ok(listing
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .skip(1)
        .map(str::to_string)
        .collect())
}

fn extra_branches(dir: &Path, tracked: &str, current: Option<&str>) -> Result<Vec<String>> {
    let branches = git(
        dir,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )?;
    let idle_default = idle_default_branch(dir);
    Ok(branches
        .lines()
        .filter(|branch| *branch != tracked && Some(*branch) != current)
        .filter(|branch| Some(*branch) != idle_default.as_deref())
        .map(str::to_string)
        .collect())
}

/// The remote's default branch, when a local copy of it holds no commit that
/// the remote's lacks: a clone keeps it from being made, and it holds no work.
fn idle_default_branch(dir: &Path) -> Option<String> {
    let default = remote_default(dir)?;
    let own = git(
        dir,
        &[
            "rev-list",
            "--count",
            &format!("origin/{default}..{default}"),
        ],
    )
    .ok()?;
    (own == "0").then_some(default)
}

/// Read only, so unlike `git::default_branch` it never records `origin/HEAD`.
pub fn remote_default(dir: &Path) -> Option<String> {
    let head = git(
        dir,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    )
    .ok()?;
    Some(head.strip_prefix("origin/")?.to_string())
}

fn both_sides(dir: &Path, upstream: &str) -> Result<Vec<String>> {
    let names = |args: &[&str]| -> Result<BTreeSet<String>> {
        Ok(git(dir, args)?
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect())
    };
    let theirs = names(&[
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        &format!("HEAD...{upstream}"),
        "--",
    ])?;
    if theirs.is_empty() {
        return Ok(Vec::new());
    }
    let mut ours = names(&[
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        &format!("{upstream}...HEAD"),
        "--",
    ])?;
    ours.extend(git::changed_since(dir, "HEAD")?);
    Ok(theirs.intersection(&ours).cloned().collect())
}

pub fn status(ws: &Workspace, verbose: bool) -> Result<()> {
    let repos = inspect(ws)?;
    let mut rows = Vec::new();
    for (name, status) in &repos {
        rows.push(match status {
            None => [
                name.clone(),
                "-".to_string(),
                format!("not cloned; run `monolit sync {name}`"),
            ],
            Some(status) => {
                let parts = status.parts();
                let state = if parts.is_empty() {
                    format!("clean, level with {}", status.upstream)
                } else {
                    parts.join(", ")
                };
                let branch = status.branch.clone();
                [
                    name.clone(),
                    branch.unwrap_or_else(|| "detached HEAD".to_string()),
                    state,
                ]
            }
        });
    }
    print_table(["repo", "branch", "state (as of last sync)"], &rows);

    let cloned: Vec<&RepoStatus> = repos
        .iter()
        .filter_map(|(_, status)| status.as_ref())
        .collect();
    let mut details = Vec::new();
    for status in &cloned {
        for (what, names) in [
            ("changed on both sides", &status.both_sides),
            ("extra worktrees", &status.worktrees),
            ("extra local branches", &status.branches),
        ] {
            if !names.is_empty() {
                details.push(format!("{}: {what}: {}", status.name, names.join(", ")));
            }
        }
    }
    if verbose {
        for detail in &details {
            println!("{detail}");
        }
    } else if !details.is_empty() {
        println!(
            "`monolit status --verbose` names the files, worktrees and branches counted above"
        );
    }
    let duplicates = cloned
        .iter()
        .any(|status| !status.worktrees.is_empty() || !status.branches.is_empty());
    if duplicates && ws.manifest.workspace.mode == Mode::Prototype {
        println!(
            "prototype mode keeps one branch per repo: extra worktrees and branches are where \
             work gets duplicated; remove them once nothing in them is needed"
        );
    }
    let relocked: Vec<&str> = cloned
        .iter()
        .filter(|status| status.locked_branch.is_some())
        .map(|status| status.name.as_str())
        .collect();
    if !relocked.is_empty() {
        println!(
            "monolit.lock and the map describe another branch than monolit.toml names: \
             `monolit sync {} --commit` records the right one",
            relocked.join(" ")
        );
    }
    if cloned.iter().any(|status| !status.both_sides.is_empty()) {
        println!(
            "files changed on both sides are where a rebase could conflict; \
             this goes by file names only"
        );
    }
    for status in &cloned {
        if let Some(refusal) = &status.merge_refused {
            println!(
                "{}: the refused merge's output is in {}",
                status.name,
                refusal.log.display()
            );
        }
    }
    if cloned.iter().any(|status| status.snapshot_is_stale()) {
        println!("`monolit snapshot` saves the uncommitted work now");
    }
    if let Some(line) = unit::status_line(ws)? {
        println!("{line}");
    }
    for line in check::background_lines(ws)
        .into_iter()
        .chain(hold::lines(ws))
        .chain(check::outdated_confirmations(ws))
    {
        println!("{line}");
    }
    if links::is_linked(ws) {
        println!("local linking is on: Rust consumers build against the sibling clones");
    }
    if cloned.iter().any(|status| status.guarded > 0) {
        println!("`monolit guard` lists the guarded words, by file and line");
    }
    if cloned.iter().any(|status| status.not_an_ide_root) {
        println!(
            "with `[ide]` and `intellij = true` in monolit.toml, `monolit sync` keeps the IDE's git roots in step"
        );
    }
    Ok(())
}
