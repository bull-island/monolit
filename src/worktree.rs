//! Linked worktrees: whether each would still merge with the branch it is built on.
//!
//! A worktree is where a pull request's branch is worked on, so monolit never moves one: a merge
//! or a rebase there is a push to an open pull request, and a run of its CI, that nobody chose.
//! What a sync does instead is ask git whether the branch below would still merge cleanly, and
//! say so on the page while there is time to settle it.
//!
//! Pull requests are stacked. One built on another is measured against that one, not against the
//! default branch, so that the default branch moving flags the bottom of a stack and not every
//! branch above it. The branch below is read from the open pull request where there is one, and
//! otherwise guessed from the history.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::forge;
use crate::git::{self, git, git_ok};
use crate::manifest::Workspace;
use crate::sync;
use crate::usage;

/// What the last sync found for each repo's worktrees.
const FILE: &str = ".monolit/worktrees.json";

/// Set to nothing, a sync does not ask `gh` for a pull request's base, and guesses it instead.
/// The tests set it so; so can a machine where `gh` is slow or not logged in.
pub const GH: &str = "MONOLIT_GH";

/// How a worktree's base was found.
pub const FROM_PULL_REQUEST: &str = "pull request";
pub const GUESSED: &str = "guessed";
pub const DEFAULT: &str = "default";

#[derive(Clone, Serialize, Deserialize)]
pub struct Checked {
    /// Where the worktree is.
    pub path: String,
    pub branch: String,
    /// What it is measured against: `origin/main`, or the branch below it in a stack.
    pub base: String,
    /// One of `FROM_PULL_REQUEST`, `GUESSED` and `DEFAULT`.
    pub base_from: String,
    /// The base is another branch of a stack, not the default branch.
    pub stacked: bool,
    /// Commits on the base that the branch does not have.
    pub behind: u32,
    /// The files a merge of the base would conflict in.
    pub conflicts: Vec<String>,
    /// Files changed and not committed.
    pub uncommitted: usize,
    /// Commits its branch on the remote does not have; `None` while it has no branch there.
    pub unpushed: Option<u32>,
}

type Record = BTreeMap<String, Vec<Checked>>;

/// Each repo's worktrees as the last sync left them, the bottom of each stack first. One removed
/// since is left out: there is nothing left there to settle.
pub fn last(ws: &Workspace) -> Record {
    let mut record: Record = fs::read_to_string(ws.root.join(FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    for worktrees in record.values_mut() {
        worktrees.retain(|found| Path::new(&found.path).join(".git").exists());
    }
    record
}

/// Keep what a sync found for the repos it synced. The others keep what was found before.
pub fn record(ws: &Workspace, found: Record) {
    let mut all = last(ws);
    all.retain(|name, _| ws.manifest.repos.contains_key(name));
    all.extend(found);
    all.retain(|_, worktrees| !worktrees.is_empty());
    // Losing this loses nothing a sync does, so it never fails one. Renamed into place, so that
    // `next` and the page never read half of it.
    let path = ws.root.join(FILE);
    let draft = path.with_extension(format!("json.{}.draft", std::process::id()));
    if let Ok(text) = serde_json::to_string_pretty(&all)
        && fs::write(&draft, text + "\n").is_ok()
    {
        let _ = fs::rename(&draft, &path);
    }
}

/// A branch or a remote's branch by its full name, so that a tag of the same name is not what
/// git takes it for.
fn full(name: &str) -> String {
    match name.strip_prefix("origin/") {
        Some(branch) => format!("refs/remotes/origin/{branch}"),
        None => format!("refs/heads/{name}"),
    }
}

/// Check every worktree of the clone at `dir` that has a branch. Nothing in a worktree is read
/// but its state, and nothing is changed. `before` is what the last sync found here. `None` when
/// the clone cannot be asked, which is not the same as its having no worktrees.
pub fn check(dir: &Path, before: &[Checked]) -> Option<Vec<Checked>> {
    let default = format!("origin/{}", git::default_branch(dir).ok()?);
    let worktrees = git::worktrees(dir);
    let branches: Vec<&str> = worktrees
        .iter()
        .map(|(_, branch)| branch.as_str())
        .collect();
    let mut checked: Vec<Checked> = worktrees
        .iter()
        .map(|(path, branch)| {
            let was = before.iter().find(|found| &found.branch == branch);
            let (base, base_from) = base_of(dir, branch, &branches, &default, was);
            usage::did(match base_from {
                FROM_PULL_REQUEST => "worktree's base read from its pull request",
                GUESSED => "worktree's base guessed from history",
                _ => "worktree measured against the default branch",
            });
            let conflicts = sync::would_conflict(dir, &full(branch), &full(&base));
            let behind = count(dir, branch, &base).unwrap_or(0);
            let stacked = base != default;
            if !conflicts.is_empty() {
                usage::did("worktree would conflict with its base");
            } else if behind > 0 && stacked {
                usage::did("worktree behind the branch it is stacked on");
            } else {
                usage::did("worktree would merge cleanly");
            }
            Checked {
                path: path.to_string_lossy().into_owned(),
                branch: branch.clone(),
                behind,
                conflicts,
                // `git_bytes` looks without refreshing the worktree's index, which would be a
                // write there and could collide with a commit being made in it.
                uncommitted: git::git_bytes(path, &["status", "--porcelain"]).map_or(
                    0,
                    |changed| {
                        changed
                            .split(|byte| *byte == b'\n')
                            .filter(|line| !line.is_empty())
                            .count()
                    },
                ),
                unpushed: count(dir, &format!("origin/{branch}"), branch),
                stacked,
                base,
                base_from: base_from.to_string(),
            }
        })
        .collect();
    in_stack_order(&mut checked);
    Some(checked)
}

/// How many commits `to` has that `from` has not.
fn count(dir: &Path, from: &str, to: &str) -> Option<u32> {
    let range = format!("{}..{}", full(from), full(to));
    git(dir, &["rev-list", "--count", &range])
        .ok()?
        .parse()
        .ok()
}

/// Once `gh` has failed or run out of time, the rest of this run does not ask it again: what
/// stopped it once (no login, no network) stops it every time, and a sync holds the workspace's
/// lock while it waits.
static FORGE_FAILED: AtomicBool = AtomicBool::new(false);

/// The base the branch's open pull request names; `Ok(None)` when it has none open, and an error
/// when `gh` could not be asked.
fn asked_base(dir: &Path, branch: &str) -> Result<Option<String>, ()> {
    if std::env::var(GH).is_ok_and(|program| program.is_empty()) {
        return Ok(None);
    }
    if FORGE_FAILED.load(Ordering::Relaxed) {
        return Err(());
    }
    forge::open_base(dir, branch).map_err(|_| {
        FORGE_FAILED.store(true, Ordering::Relaxed);
        usage::did("gh could not be asked for a worktree's pull request");
    })
}

/// The branch `branch` is built on, and how that was found. `was` is what the last sync found.
fn base_of(
    dir: &Path,
    branch: &str,
    others: &[&str],
    default: &str,
    was: Option<&Checked>,
) -> (String, &'static str) {
    let exists = |name: &str| git_ok(dir, &["rev-parse", "--verify", "--quiet", &full(name)]);
    match asked_base(dir, branch) {
        Ok(Some(base)) => {
            // The branch as it is here is what the one above will be replayed onto. One that is
            // not here is somebody else's, known only as the remote has it.
            let remote = format!("origin/{base}");
            let base = if remote != default && exists(&base) {
                base
            } else {
                remote
            };
            return (base, FROM_PULL_REQUEST);
        }
        Ok(None) => {}
        // A base read from a pull request at the last sync still stands when this one could not
        // ask: or a finding would go with the network and come back as if new.
        Err(()) => {
            if let Some(was) = was.filter(|was| was.base_from == FROM_PULL_REQUEST)
                && exists(&was.base)
            {
                return (was.base.clone(), FROM_PULL_REQUEST);
            }
        }
    }
    match guessed_base(dir, branch, others, default) {
        Some(base) => (base, GUESSED),
        None => (default.to_string(), DEFAULT),
    }
}

/// What a branch was cut from and when, as the oldest entry of its reflog has it. The reflog is
/// this clone's own and is kept for some months, so an old branch may have neither.
fn created(dir: &Path, branch: &str) -> (Option<String>, Option<u64>) {
    // With `--date=unix` the entry's name ends in the time it was written: `name@{1796828252}`.
    let reflog = git(
        dir,
        &[
            "reflog",
            "show",
            "--date=unix",
            "--format=%gd %gs",
            &full(branch),
        ],
    )
    .unwrap_or_default();
    let Some((entry, said)) = reflog
        .lines()
        .last()
        .and_then(|oldest| oldest.split_once(' '))
    else {
        return (None, None);
    };
    let at = entry
        .rsplit_once("@{")
        .and_then(|(_, at)| at.strip_suffix('}')?.parse().ok());
    let from = said
        .strip_prefix("branch: Created from ")
        .map(str::to_string);
    (from, at)
}

/// The other worktree's branch this one was cut from. History alone cannot always say: once the
/// branch below has gained a commit, each of the two has commits the other lacks. So the reflog
/// is asked first what the branch was created from, and a branch created later than this one, or
/// from it, is never its base. Of what is left, the base is the branch that leaves this one the
/// fewest commits of its own, where that is fewer than the default branch leaves it: two
/// branches cut from the default branch leave each other as many as it does. Between two that
/// leave it as many, one this branch holds all of is its base before one it has parted from: a
/// branch cut from the same base is the second kind.
fn guessed_base(dir: &Path, branch: &str, others: &[&str], default: &str) -> Option<String> {
    let own = count(dir, default, branch)?;
    let (from, at) = created(dir, branch);
    let left = |other: &str| count(dir, other, branch);
    let holds = |all_of: &str, in_: &str| {
        git_ok(
            dir,
            &["merge-base", "--is-ancestor", &full(all_of), &full(in_)],
        )
    };
    if let Some(from) = from.filter(|from| others.contains(&from.as_str()) && from != branch)
        && left(&from).is_some_and(|left| left < own)
    {
        return Some(from);
    }
    others
        .iter()
        .filter(|other| **other != branch)
        // One that holds all of this branch is built on it, not under it.
        .filter(|other| !holds(branch, other))
        .filter(|other| {
            let (their_from, their_at) = created(dir, other);
            their_from.as_deref() != Some(branch)
                && !matches!((at, their_at), (Some(at), Some(their_at)) if their_at > at)
        })
        .filter_map(|other| Some((left(other)?, !holds(other, branch), *other)))
        .filter(|(left, _, _)| *left < own)
        .min()
        .map(|(_, _, other)| other.to_string())
}

/// Each branch after the one it is built on, and a stack's branches together.
fn in_stack_order(checked: &mut Vec<Checked>) {
    fn place(base: &str, rest: &mut Vec<Checked>, placed: &mut Vec<Checked>) {
        let (mut above, others): (Vec<Checked>, Vec<Checked>) =
            rest.drain(..).partition(|worktree| worktree.base == base);
        *rest = others;
        above.sort_by(|a, b| a.branch.cmp(&b.branch));
        for worktree in above {
            let branch = worktree.branch.clone();
            placed.push(worktree);
            place(&branch, rest, placed);
        }
    }
    let mut rest = std::mem::take(checked);
    let mut placed = Vec::new();
    let mut bottoms: Vec<String> = rest
        .iter()
        .filter(|worktree| !rest.iter().any(|other| other.branch == worktree.base))
        .map(|worktree| worktree.base.clone())
        .collect();
    bottoms.sort();
    bottoms.dedup();
    for base in bottoms {
        place(&base, &mut rest, &mut placed);
    }
    // Two branches that name each other as base have no bottom; they are kept, last.
    rest.sort_by(|a, b| a.branch.cmp(&b.branch));
    placed.extend(rest);
    *checked = placed;
}

/// How many branches lie between a worktree and the bottom of its stack.
pub fn depth(worktree: &Checked, all: &[Checked]) -> usize {
    let mut depth = 0;
    let mut base = worktree.base.as_str();
    while let Some(below) = all.iter().find(|other| other.branch == base) {
        depth += 1;
        // A stack as deep as there are worktrees is two branches naming each other.
        if depth >= all.len() {
            break;
        }
        base = below.base.as_str();
    }
    depth
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(branch: &str, base: &str) -> Checked {
        Checked {
            path: String::new(),
            branch: branch.to_string(),
            base: base.to_string(),
            base_from: GUESSED.to_string(),
            stacked: base != "origin/main",
            behind: 0,
            conflicts: Vec::new(),
            uncommitted: 0,
            unpushed: None,
        }
    }

    #[test]
    fn a_stack_is_listed_from_its_bottom_up_and_stacks_stay_together() {
        let mut checked = vec![
            on("c", "b"),
            on("z", "origin/main"),
            on("b", "a"),
            on("a", "origin/main"),
            on("b2", "a"),
        ];
        in_stack_order(&mut checked);
        let order: Vec<&str> = checked.iter().map(|w| w.branch.as_str()).collect();
        assert_eq!(order, ["a", "b", "c", "b2", "z"]);
        let depths: Vec<usize> = checked.iter().map(|w| depth(w, &checked)).collect();
        assert_eq!(depths, [0, 1, 2, 1, 0]);
    }

    #[test]
    fn branches_that_name_each_other_as_base_are_still_listed() {
        let mut checked = vec![on("b", "a"), on("a", "b")];
        in_stack_order(&mut checked);
        assert_eq!(checked.len(), 2);
        assert!(depth(&checked[0], &checked) <= 2);
    }
}
