//! `monolit sync` and `monolit status`: keeping every clone current with its upstream.

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::check::FILES;
use crate::git::{self, git, git_ok};
use crate::hold;
use crate::hook::quote;
use crate::ide;
use crate::manifest::{self, LockEntry, RepoSpec, Workspace};

/// How many repos are cloned or fetched at the same time.
const MAX_PARALLEL_REPOS: usize = 8;

/// How far a sync may go past fetching.
#[derive(Clone, Copy)]
pub struct Moves {
    /// Rebase a branch that has fallen behind.
    pub rebase: bool,
    /// Leave every checkout where it is: fetch and record only.
    pub still: bool,
}

/// What one repo's sync may do, decided before the threads start.
#[derive(Clone)]
struct RepoMoves {
    rebase: bool,
    still: bool,
    merge_default: bool,
    /// The repo's check, which a merge of the default branch must pass to stay.
    check: Option<String>,
}

/// Clone or fetch every repo, or only those named in `only`, and record the
/// upstream commits in the lock. One repo failing does not stop the others;
/// returns whether all succeeded.
pub fn sync(ws: &Workspace, moves: Moves, only: &[String]) -> Result<bool> {
    for name in only {
        if !ws.manifest.repos.contains_key(name) {
            let known: Vec<&str> = ws.manifest.repos.keys().map(String::as_str).collect();
            bail!(
                "{name} is not a repo in this workspace; it has: {}",
                known.join(", ")
            );
        }
    }
    let _lock = lock_workspace(&ws.root)?;
    // Also repairs workspaces whose repos were added to the manifest by hand,
    // or by a version that left the clones invisible to search tools.
    let names: Vec<String> = ws.manifest.repos.keys().cloned().collect();
    manifest::ignore_clones(&ws.root, &names)?;

    let mut lock = ws.lock()?;
    lock.repos
        .retain(|name, _| ws.manifest.repos.contains_key(name));

    // Repos do not affect one another, and the time goes on the network, so
    // several are synced at once.
    let (repos, others): (Vec<_>, Vec<_>) = ws
        .manifest
        .repos
        .iter()
        .partition(|(name, _)| only.is_empty() || only.contains(name));
    let mut outcomes = Vec::new();
    for batch in repos.chunks(MAX_PARALLEL_REPOS) {
        outcomes.extend(std::thread::scope(|scope| {
            let running: Vec<_> = batch
                .iter()
                .map(|(name, spec)| {
                    let repo = RepoMoves {
                        rebase: moves.rebase,
                        // A held repo is being changed; nothing moves under it.
                        still: moves.still || hold::is_held(ws, name),
                        merge_default: ws.manifest.sync.merge_default,
                        check: spec.check.clone(),
                    };
                    scope.spawn(move || sync_repo(&ws.root, name, spec, repo))
                })
                .collect();
            running
                .into_iter()
                .map(|thread| thread.join().unwrap_or_else(|_| bail!("the sync crashed")))
                .collect::<Vec<_>>()
        }));
    }

    let mut rows = Vec::new();
    let mut all_ok = true;
    for ((name, _), outcome) in repos.into_iter().zip(outcomes) {
        match outcome {
            Ok((entry, summary)) => {
                rows.push([name.clone(), git::short(&entry.commit).to_string(), summary]);
                lock.repos.insert(name.clone(), entry);
            }
            Err(error) => {
                all_ok = false;
                rows.push([name.clone(), "-".to_string(), format!("FAILED: {error:#}")]);
            }
        }
    }
    // The repos that were not asked for are locked at what their clones
    // already know of upstream: nothing is fetched and no checkout moves.
    for (name, spec) in others {
        let known = lock.repos.get(name).map(|entry| entry.branch.clone());
        if let Some(entry) = known_upstream(&ws.root.join(name), spec, known) {
            lock.repos.insert(name.clone(), entry);
        }
    }
    let ide_change = ide::sync_roots(ws, &mut lock)?;
    ws.write_lock(&lock)?;
    print_table(["repo", "upstream", "result"], &rows);
    if let Some(change) = ide_change {
        println!("{change}");
    }
    if !all_ok {
        println!(
            "a repo that FAILED keeps the commit it was last locked at; `monolit sync <repo>` tries it again"
        );
    }
    Ok(all_ok)
}

/// The upstream commit a clone last fetched, without touching the network.
fn known_upstream(dir: &Path, spec: &RepoSpec, locked: Option<String>) -> Option<LockEntry> {
    if !git::is_repo(dir) {
        return None;
    }
    let branch = spec.branch.clone().or(locked).or_else(|| {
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
        Some(head.strip_prefix("origin/").unwrap_or(&head).to_string())
    })?;
    let commit = git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("origin/{branch}^{{commit}}"),
        ],
    )
    .ok()?;
    Some(LockEntry { branch, commit })
}

/// What a sync generates in the top-level repo: the lock, the map (the index in
/// CLAUDE.md and one rule file per repo), and the ignore files it keeps current.
const GENERATED: [&str; 5] = [
    manifest::LOCK,
    "CLAUDE.md",
    ".gitignore",
    ".ignore",
    ".claude/rules/monolit-*.md",
];

/// Fail unless the workspace root is a git repository, so `sync --commit` can
/// say so before it spends time fetching.
pub fn require_repo(ws: &Workspace) -> Result<()> {
    if !git::is_repo(&ws.root) {
        bail!(
            "{} is not a git repository, so there is nowhere to commit; run `git init` there",
            ws.root.display()
        );
    }
    Ok(())
}

/// Commit the generated files that changed, and nothing else: whatever else is
/// staged or modified in the top-level repo stays exactly as it was.
pub fn commit_generated(ws: &Workspace) -> Result<()> {
    let mut args = vec![
        "status",
        "--porcelain",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--",
    ];
    args.extend(GENERATED);
    let changed = git(&ws.root, &args)?;
    // Each entry is "XY <path>"; -z leaves paths unquoted.
    let paths: Vec<&str> = changed
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        .filter(|path| !path.is_empty())
        .collect();
    if paths.is_empty() {
        println!("commit: the generated files are unchanged; nothing to commit");
        return Ok(());
    }

    let message = "Update monolit.lock and the workspace map";
    let mut add = vec!["add", "--"];
    add.extend(&paths);
    git(&ws.root, &add)?;
    let mut commit = vec!["commit", "--quiet", "--message", message, "--"];
    commit.extend(&paths);
    git(&ws.root, &commit)?;
    let head = git(&ws.root, &["rev-parse", "HEAD"])?;
    println!(
        "commit: {} {message} ({} file(s))",
        git::short(&head),
        paths.len()
    );
    Ok(())
}

/// Hold the workspace's sync lock until the returned file is dropped, so a
/// scheduled and a manual sync cannot overlap. The operating system releases
/// it if the process dies, so a crash never leaves the workspace locked.
fn lock_workspace(root: &Path) -> Result<File> {
    let path = root.join(".monolit/sync.lock");
    fs::create_dir_all(root.join(".monolit"))?;
    let file = File::create(&path).with_context(|| format!("cannot open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            bail!("another sync is running in this workspace; try again when it finishes")
        }
        Err(TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("cannot lock {}", path.display()))
        }
    }
}

fn sync_repo(
    root: &Path,
    name: &str,
    spec: &RepoSpec,
    moves: RepoMoves,
) -> Result<(LockEntry, String)> {
    let dir = root.join(name);
    let cloned = !dir.exists();
    if cloned {
        clone(root, name, spec)?;
    } else if git::is_repo(&dir) {
        git(&dir, &["fetch", "--prune", "--quiet", "origin"])?;
    } else {
        bail!("{name}/ exists but is not a git repository");
    }

    let branch = match &spec.branch {
        Some(branch) => branch.clone(),
        None => git::default_branch(&dir)?,
    };
    let upstream = format!("origin/{branch}");
    let commit = git(
        &dir,
        &["rev-parse", "--verify", &format!("{upstream}^{{commit}}")],
    )
    .with_context(|| format!("origin has no branch {branch}"))?;
    let summary = if cloned {
        "cloned".to_string()
    } else if moves.still {
        "fetched; checkout not moved".to_string()
    } else {
        let mut summary = update_checkout(&dir, &branch, &upstream, moves.rebase)?;
        let check = moves.check.as_deref().map(|command| MergeCheck {
            command,
            log: root.join(MERGE_LOGS).join(format!("{name}.log")),
        });
        if moves.merge_default
            && let Some(merged) = merge_default_branch(&dir, &branch, check.as_ref())?
        {
            summary = format!("{summary}; {merged}");
        }
        summary
    };
    Ok((LockEntry { branch, commit }, summary))
}

fn clone(root: &Path, name: &str, spec: &RepoSpec) -> Result<()> {
    let mut args = vec!["clone", "--quiet"];
    if let Some(branch) = &spec.branch {
        args.extend(["--branch", branch]);
    }
    // `--` stops a hostile manifest URL from being read as a git option.
    args.extend(["--", &spec.url, name]);
    git(root, &args).map(drop)
}

/// Bring the working copy up to date with `upstream` where that is safe, and
/// describe the result. Nothing here discards or rewrites local work unless
/// `rebase` was asked for, and a rebase that conflicts is rolled back.
fn update_checkout(dir: &Path, branch: &str, upstream: &str, rebase: bool) -> Result<String> {
    let current = git::current_branch(dir);
    let on_tracked = current.as_deref() == Some(branch);
    if !on_tracked {
        fast_forward_local_branch(dir, branch, upstream);
    }

    let (ahead, behind) = git::ahead_behind(dir, upstream)?;
    let state = if behind == 0 {
        match ahead {
            0 => "up to date".to_string(),
            _ => format!("up to date, {ahead} ahead of {upstream}"),
        }
    } else if on_tracked && ahead == 0 {
        fast_forward(dir, upstream, behind)
    } else if rebase && current.is_some() {
        rebase_onto(dir, upstream, behind)?
    } else {
        format!("{behind} behind {upstream}, {ahead} ahead; `monolit sync --rebase` rebases it")
    };

    Ok(match current {
        Some(_) if on_tracked => state,
        Some(name) => format!("on {name}: {state}"),
        None => format!("detached HEAD: {state}"),
    })
}

fn fast_forward(dir: &Path, upstream: &str, behind: u32) -> String {
    match git(dir, &["merge", "--ff-only", "--quiet", upstream]) {
        Ok(_) => format!("fast-forwarded {behind} commit(s)"),
        // Git refuses when the update would overwrite modified or untracked local files.
        Err(_) => format!("{behind} behind {upstream}; local changes block the fast-forward"),
    }
}

fn rebase_onto(dir: &Path, upstream: &str, behind: u32) -> Result<String> {
    if git::is_dirty(dir)? {
        return Ok(format!(
            "{behind} behind {upstream}; not rebased because of uncommitted changes"
        ));
    }
    if git(dir, &["rebase", "--quiet", upstream]).is_ok() {
        return Ok(format!(
            "rebased onto {behind} new commit(s) from {upstream}"
        ));
    }
    git(dir, &["rebase", "--abort"])?;
    Ok(format!(
        "{behind} behind {upstream}; rebase conflicted and was rolled back"
    ))
}

/// Bring the default branch up to date from origin, then merge it into the
/// tracked branch where that is safe, and say what happened; `None` when the
/// tracked branch is the default or already holds all of it. A merge, not a
/// rebase, as the tracked branch may be pushed. One that conflicts is rolled
/// back, and nothing is pushed.
fn merge_default_branch(
    dir: &Path,
    branch: &str,
    check: Option<&MergeCheck>,
) -> Result<Option<String>> {
    let default = git::default_branch(dir)?;
    if default == branch {
        return Ok(None);
    }
    let upstream = format!("origin/{default}");
    fast_forward_local_branch(dir, &default, &upstream);
    let new = git(dir, &["rev-list", "--count", &format!("HEAD..{upstream}")])?;
    if new == "0" {
        return Ok(None);
    }
    if git::current_branch(dir).as_deref() != Some(branch) {
        return Ok(Some(format!(
            "{new} new on {upstream}, not merged: {branch} is not checked out"
        )));
    }
    if git::is_dirty(dir)? {
        return Ok(Some(format!(
            "{new} new on {upstream}, not merged because of uncommitted changes"
        )));
    }
    let before = git(dir, &["rev-parse", "HEAD"])?;
    let message = format!("Merge {upstream} into {branch}");
    if git_ok(
        dir,
        &["merge", "--no-edit", "--quiet", "-m", &message, &upstream],
    ) {
        let Some(check) = check else {
            return Ok(Some(format!(
                "merged {new} commit(s) from {upstream}, not pushed"
            )));
        };
        if check.passes(dir, &before)? {
            return Ok(Some(format!(
                "merged {new} commit(s) from {upstream}, check passed, not pushed"
            )));
        }
        // The tree was clean before the merge, so this loses nothing but the merge.
        git(dir, &["reset", "--quiet", "--hard", &before])?;
        return Ok(Some(format!(
            "{new} new on {upstream}; merged, but the check failed, so the merge was rolled back; {}",
            check.log.display()
        )));
    }
    // A merge refused before it began (untracked files in the way) leaves no MERGE_HEAD.
    if git_ok(dir, &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"]) {
        git(dir, &["merge", "--abort"])?;
    }
    Ok(Some(format!(
        "{new} new on {upstream}; merging conflicted and was rolled back"
    )))
}

/// Where the check of each merge of the default branch writes its output.
const MERGE_LOGS: &str = ".monolit/logs/merge-check";

/// A repo's check, run on what a merge changed.
struct MergeCheck<'a> {
    command: &'a str,
    log: PathBuf,
}

impl MergeCheck<'_> {
    /// Run the check in the repo, on the files the merge since `before`
    /// changed where it takes `{files}`, and say whether it passed.
    fn passes(&self, dir: &Path, before: &str) -> Result<bool> {
        let command = if self.command.contains(FILES) {
            // Only what the merge brought in: untracked files are not its doing.
            let changed = git(
                dir,
                &[
                    "diff",
                    "--name-only",
                    "--no-renames",
                    "-z",
                    before,
                    "HEAD",
                    "--",
                ],
            )?;
            let files: Vec<String> = changed
                .split('\0')
                .filter(|path| !path.is_empty() && dir.join(path).is_file())
                .map(quote)
                .collect();
            if files.is_empty() {
                return Ok(true);
            }
            self.command.replace(FILES, &files.join(" "))
        } else {
            self.command.to_string()
        };
        if let Some(logs) = self.log.parent() {
            fs::create_dir_all(logs)?;
        }
        let log = File::create(&self.log)
            .with_context(|| format!("cannot write {}", self.log.display()))?;
        let status = Command::new("sh")
            .args(["-c", &command])
            .current_dir(dir)
            .stdout(log.try_clone()?)
            .stderr(log)
            .status()
            .with_context(|| format!("cannot run {command:?}"))?;
        Ok(status.success())
    }
}

/// Keep the local copy of the tracked branch current while another branch is checked out.
fn fast_forward_local_branch(dir: &Path, branch: &str, upstream: &str) {
    let local = format!("refs/heads/{branch}");
    if git::has_branch(dir, branch) {
        // Fetching from "." only moves the ref when that is a fast-forward, so local
        // commits on the tracked branch are never lost. Failure just leaves it as is.
        git_ok(
            dir,
            &[
                "fetch",
                "--quiet",
                ".",
                &format!("refs/remotes/{upstream}:{local}"),
            ],
        );
    }
}

/// Print rows under headers with aligned columns.
pub fn print_table<const N: usize>(headers: [&str; N], rows: &[[String; N]]) {
    let widths: [usize; N] = std::array::from_fn(|column| {
        rows.iter()
            .map(|row| row[column].len())
            .chain([headers[column].len()])
            .max()
            .unwrap_or(0)
    });
    let print_row = |cells: [&str; N]| {
        let padded: Vec<String> = cells
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{cell:width$}"))
            .collect();
        println!("{}", padded.join("  ").trim_end());
    };
    print_row(headers);
    for row in rows {
        print_row(row.each_ref().map(String::as_str));
    }
}
