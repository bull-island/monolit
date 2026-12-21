//! `monolit sync` and `monolit status`: keeping every clone current with its upstream.

use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::check::FILES;
use crate::git::{self, git, git_ok};
use crate::hold;
use crate::hook::quote;
use crate::ide;
use crate::manifest::{self, LockEntry, RepoSpec, Workspace};
use crate::quiet;
use crate::snapshot;
use crate::testing;
use crate::text::{listed, print_table};
use crate::usage;
use crate::worktree;

const MAX_PARALLEL_REPOS: usize = 8;

/// How far a sync may go past fetching.
#[derive(Clone, Copy)]
pub struct Moves {
    pub rebase: bool,
    /// Leave every checkout where it is: fetch and record only.
    pub still: bool,
    /// Before each checkout moves, ask again whether the workspace is still quiet. Off for a sync
    /// a person started, and for one held longer than `[sync] max_hold_hours`.
    pub automatic: bool,
}

/// How the last sync of each repo went, for `next` and the page: a failed fetch is otherwise only
/// a line in a log that has scrolled on.
const LAST: &str = ".monolit/last-sync.json";

#[derive(Default, Serialize, Deserialize)]
pub struct LastSync {
    /// When a sync last ran, in seconds since 1970; 0 if none has.
    pub at: u64,
    /// Why that sync moved no checkout, if it was held.
    #[serde(default)]
    pub held: Option<String>,
    /// No repo could be fetched.
    #[serde(default)]
    pub offline: bool,
    #[serde(default)]
    pub repos: BTreeMap<String, RepoResult>,
}

#[derive(Serialize, Deserialize)]
pub struct RepoResult {
    pub at: u64,
    pub failed: bool,
    /// The repo's row in the sync's table.
    pub result: String,
}

pub fn last(ws: &Workspace) -> LastSync {
    fs::read_to_string(ws.root.join(LAST))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// One repo failing does not stop the others. Whether all succeeded. `held` is why this sync was
/// told to move no checkout, for the record.
pub fn sync(ws: &Workspace, moves: Moves, only: &[String], held: Option<&str>) -> Result<bool> {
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
                .map(|(name, spec)| scope.spawn(move || sync_repo(ws, name, spec, moves)))
                .collect();
            running
                .into_iter()
                .map(|thread| {
                    thread
                        .join()
                        .unwrap_or_else(|_| Err(anyhow!("the sync crashed").into()))
                })
                .collect::<Vec<_>>()
        }));
    }

    // One repo that cannot be fetched is that repo's trouble. All of them at once is the network,
    // and is noted once: a laptop that wakes offline would otherwise count every repo as failed.
    let offline = outcomes.len() > 1
        && outcomes
            .iter()
            .all(|outcome| matches!(outcome, Err(failed) if failed.fetching));
    if offline {
        usage::did("offline: no repo could be fetched");
    }
    let mut rows = Vec::new();
    let mut all_ok = true;
    let now = snapshot::now();
    let mut record = last(ws);
    let mut worktrees = BTreeMap::new();
    let found_before = worktree::last(ws);
    // A sync of the repos named says nothing of the others: when the workspace was last synced,
    // what held it and whether it was offline stay as the last sync of all of them left them.
    if only.is_empty() {
        record.at = now;
        record.held = held.map(str::to_string);
        record.offline = offline;
    }
    record
        .repos
        .retain(|name, _| ws.manifest.repos.contains_key(name));
    for ((name, _), outcome) in repos.into_iter().zip(outcomes) {
        let (commit, failed, result) = match outcome {
            Ok((entry, summary)) => {
                let commit = git::short(&entry.commit).to_string();
                lock.repos.insert(name.clone(), entry);
                // After the fetch, so each is measured against what its base is now.
                let before = found_before.get(name).map_or(&[][..], Vec::as_slice);
                if let Some(found) = worktree::check(&ws.root.join(name), before) {
                    worktrees.insert(name.clone(), found);
                }
                (commit, false, summary)
            }
            Err(Failed { error, .. }) => {
                all_ok = false;
                if !offline {
                    usage::did("repo failed to sync");
                }
                ("-".to_string(), true, format!("FAILED: {error:#}"))
            }
        };
        rows.push([name.clone(), commit, result.clone()]);
        let at = now;
        record
            .repos
            .insert(name.clone(), RepoResult { at, failed, result });
    }
    // Losing the record loses nothing a sync does, so it never fails one.
    if let Ok(text) = serde_json::to_string_pretty(&record) {
        let _ = fs::write(ws.root.join(LAST), text + "\n");
    }
    worktree::record(ws, worktrees);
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
    if offline {
        println!(
            "no repo could be fetched, so this machine looks offline; each keeps the commit it was last locked at"
        );
    } else if !all_ok {
        println!(
            "a repo that FAILED keeps the commit it was last locked at; `monolit sync <repo>` tries it again"
        );
    }
    Ok(all_ok)
}

/// Why a repo did not sync, and whether it got no further than its fetch.
struct Failed {
    error: anyhow::Error,
    fetching: bool,
}

impl From<anyhow::Error> for Failed {
    fn from(error: anyhow::Error) -> Self {
        Self {
            error,
            fetching: false,
        }
    }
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

/// So `sync --commit` can say so before it spends time fetching.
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
    ws: &Workspace,
    name: &str,
    spec: &RepoSpec,
    moves: Moves,
) -> Result<(LockEntry, String), Failed> {
    let root = &ws.root;
    let dir = root.join(name);
    let cloned = !dir.exists();
    if cloned {
        clone(root, name, spec)?;
    } else if git::is_repo(&dir) {
        git(&dir, &["fetch", "--prune", "--quiet", "origin"]).map_err(|error| Failed {
            error,
            fetching: true,
        })?;
    } else {
        return Err(anyhow!("{name}/ exists but is not a git repository").into());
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
        usage::did("cloned");
        "cloned".to_string()
    } else if moves.still || must_stay(ws, name, moves.automatic) {
        usage::did("fetched, checkout not moved");
        "fetched; checkout not moved".to_string()
    } else if let Some(port) = held_by_own_port(ws, name, moves.automatic) {
        format!(
            "fetched; checkout not moved: port {port} is listening, in its `hold_while_listening`"
        )
    } else {
        let mut summary = update_checkout(&dir, &branch, &upstream, moves.rebase)?;
        let after = AfterMerge {
            name,
            check: spec.check.as_deref(),
            install: spec.install.as_deref(),
            log: merge_log(ws, name),
            workspace: &ws.root,
            automatic: moves.automatic,
        };
        if ws.manifest.sync.merge_default
            && let Some(merged) = merge_default_branch(&dir, &branch, &after)?
        {
            summary = format!("{summary}; {merged}");
        }
        summary
    };
    Ok((LockEntry { branch, commit }, summary))
}

/// Asked after the fetch, which can take a while, and just before anything moves. A held repo is
/// being changed, so nothing moves under it whoever asked; only an automatic sync waits for quiet.
fn must_stay(ws: &Workspace, name: &str, automatic: bool) -> bool {
    hold::is_held(ws, name) || (automatic && quiet::reason_to_wait(ws).is_some())
}

/// Only an automatic sync waits for a repo's server, as only an automatic sync waits for quiet.
fn held_by_own_port(ws: &Workspace, name: &str, automatic: bool) -> Option<u16> {
    automatic
        .then(|| quiet::own_port_holding(ws, name))
        .flatten()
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

/// Nothing here discards or rewrites local work unless `rebase` was asked for, and a rebase that
/// conflicts is rolled back.
fn update_checkout(dir: &Path, branch: &str, upstream: &str, rebase: bool) -> Result<String> {
    let current = git::current_branch(dir);
    let on_tracked = current.as_deref() == Some(branch);
    if !on_tracked {
        fast_forward_local_branch(dir, branch, upstream);
    }

    let (ahead, behind) = git::ahead_behind(dir, upstream)?;
    let state = if behind == 0 {
        usage::did("up to date");
        match ahead {
            0 => "up to date".to_string(),
            _ => format!("up to date, {ahead} ahead of {upstream}"),
        }
    } else if on_tracked && ahead == 0 {
        fast_forward(dir, upstream, behind)
    } else if rebase && current.is_some() {
        rebase_onto(dir, upstream, behind)?
    } else {
        usage::did("behind with work of its own, left alone");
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
        Ok(_) => {
            usage::did("fast-forwarded");
            format!("fast-forwarded {behind} commit(s)")
        }
        // Git refuses when the update would overwrite modified or untracked local files.
        Err(_) => {
            usage::did("fast-forward blocked by local changes");
            format!("{behind} behind {upstream}; local changes block the fast-forward")
        }
    }
}

fn rebase_onto(dir: &Path, upstream: &str, behind: u32) -> Result<String> {
    if git::is_dirty(dir)? {
        usage::did("not rebased: uncommitted changes");
        return Ok(format!(
            "{behind} behind {upstream}; not rebased because of uncommitted changes"
        ));
    }
    if git(dir, &["rebase", "--quiet", upstream]).is_ok() {
        usage::did("rebased");
        return Ok(format!(
            "rebased onto {behind} new commit(s) from {upstream}"
        ));
    }
    usage::did("rebase conflicted, rolled back");
    git(dir, &["rebase", "--abort"])?;
    Ok(format!(
        "{behind} behind {upstream}; rebase conflicted and was rolled back"
    ))
}

/// `None` when the tracked branch is the default or already holds all of it. A merge, not a rebase,
/// as the tracked branch may be pushed. One that would conflict is not begun, one that fails the
/// check is taken back where that costs no work done since, and nothing is pushed. A refusal is
/// kept beside the check's log, for `status`, `next` and the page, and an automatic sync does not
/// try the same merge again until one of the two branches has moved.
fn merge_default_branch(dir: &Path, branch: &str, after: &AfterMerge) -> Result<Option<String>> {
    let default = git::default_branch(dir)?;
    if default == branch {
        after.clear_refusal();
        return Ok(None);
    }
    let upstream = format!("origin/{default}");
    fast_forward_local_branch(dir, &default, &upstream);
    let new = git(dir, &["rev-list", "--count", &format!("HEAD..{upstream}")])?;
    if new == "0" {
        after.clear_refusal();
        return Ok(None);
    }
    if git::current_branch(dir).as_deref() != Some(branch) {
        usage::did("default branch not merged: another branch checked out");
        return Ok(Some(format!(
            "{new} new on {upstream}, not merged: {branch} is not checked out"
        )));
    }
    if git::is_dirty(dir)? {
        usage::did("default branch not merged: uncommitted changes");
        return Ok(Some(format!(
            "{new} new on {upstream}, not merged because of uncommitted changes"
        )));
    }
    let before = git(dir, &["rev-parse", "HEAD"])?;
    let theirs = git(dir, &["rev-parse", &upstream])?;
    let inputs = after.inputs(dir, &before, &theirs)?;
    // What git refuses before it begins is refused for something in the working tree, an
    // untracked file in the way, which can go without either branch moving. That is tried again.
    if after.automatic
        && let Some(refusal) = after.refusal()
        && refusal.kind != Kind::Git
        && refusal.inputs.as_deref() == Some(inputs.as_str())
    {
        usage::did("default branch not merged: refused before, and nothing has moved");
        return Ok(Some(format!(
            "{new} new on {upstream}, not merged: {} at an earlier sync, and neither branch has \
             moved since; `monolit sync {}` tries it again",
            refusal.reason, after.name
        )));
    }
    if let Some(trial) = trial_merge(dir, &upstream)? {
        let mut log = after.open_log()?;
        writeln!(
            log,
            "$ git merge-tree --write-tree --name-only HEAD {upstream}"
        )?;
        log.write_all(&trial.output)?;
        usage::did("default branch not merged: conflict");
        let reason = format!("conflict in {}", listed(trial.conflicted));
        after.record_refusal(Kind::Conflict, branch, &reason, &inputs, None)?;
        return Ok(Some(format!(
            "{new} new on {upstream}, not merged: {reason}; {}",
            after.log.display()
        )));
    }
    let message = format!("Merge {upstream} into {branch}");
    let merge = git::run(
        dir,
        &["merge", "--no-edit", "--quiet", "-m", &message, &upstream],
    )?;
    if !merge.status.success() {
        let conflicted = git(dir, &["diff", "--name-only", "--diff-filter=U"])?;
        let mut log = after.open_log()?;
        writeln!(log, "$ git merge {upstream}")?;
        log.write_all(&merge.stdout)?;
        log.write_all(&merge.stderr)?;
        // A merge refused before it began (untracked files in the way) leaves no MERGE_HEAD.
        if git_ok(dir, &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"]) {
            git(dir, &["merge", "--abort"])?;
        }
        let (kind, reason, undone) = if conflicted.is_empty() {
            usage::did("default branch not merged: git refused");
            (Kind::Git, "git refused the merge".to_string(), "")
        } else {
            usage::did("default branch not merged: conflict");
            let files = listed(conflicted.lines().map(str::to_string));
            let undone = ", so it was rolled back";
            (Kind::Conflict, format!("conflict in {files}"), undone)
        };
        after.record_refusal(kind, branch, &reason, &inputs, None)?;
        return Ok(Some(format!(
            "{new} new on {upstream}, not merged: {reason}{undone}; {}",
            after.log.display()
        )));
    }
    let merged = git(dir, &["rev-parse", "HEAD"])?;
    let brought_in = changed_between(dir, &before, &merged)?;
    let dependencies: Vec<String> = brought_in
        .iter()
        .filter(|path| is_dependency_file(path))
        .cloned()
        .collect();
    let install = after.install.filter(|_| !dependencies.is_empty());
    if after.check.is_none() && install.is_none() {
        after.clear_refusal();
        usage::did("default branch merged");
        return Ok(Some(format!(
            "merged {new} commit(s) from {upstream}, not pushed"
        )));
    }
    let mut log = after.open_log()?;
    let failed = if let Some(install) = install
        && !run_logged(after.workspace, dir, install, &mut log)?
    {
        "installing its dependencies"
    } else if let Some(check) = after.check
        && !passes(after.workspace, dir, check, &brought_in, &mut log)?
    {
        "the check"
    } else {
        after.clear_refusal();
        let installed = if install.is_some() {
            ", dependencies installed"
        } else {
            ""
        };
        let checked = if after.check.is_some() {
            ", check passed"
        } else {
            ""
        };
        usage::did("default branch merged");
        return Ok(Some(format!(
            "merged {new} commit(s) from {upstream}{installed}{checked}, not pushed"
        )));
    };
    usage::did(match failed {
        "the check" => "default branch not merged: the check failed",
        _ => "default branch not merged: the install failed",
    });
    let no_install = (after.install.is_none() && !dependencies.is_empty()).then(|| {
        format!(
            "it changed {}, and the repo has no `install` to run before its check",
            listed(dependencies)
        )
    });
    after.record_refusal(
        Kind::Check,
        branch,
        &format!("{failed} failed after the merge"),
        &inputs,
        no_install.as_deref(),
    )?;
    let mut summary = match undo_merge(dir, branch, &before, &merged) {
        None => {
            if let Some(install) = install {
                // The dependencies go back with the code, or every later run fails on them.
                run_logged(after.workspace, dir, install, &mut log)?;
            }
            format!(
                "{new} new on {upstream}; merged, but {failed} failed, so the merge was rolled back"
            )
        }
        Some(in_the_way) => format!(
            "{new} new on {upstream}; merged, but {failed} failed, and the merge was kept: \
             {in_the_way}; `git reset --keep {}` in the repo undoes it",
            git::short(&before)
        ),
    };
    if let Some(no_install) = no_install {
        summary.push_str(&format!("; {no_install}"));
    }
    Ok(Some(format!("{summary}; {}", after.log.display())))
}

/// What a merge of `upstream` into HEAD would conflict in, found without touching the checkout or
/// the index. `None` when it would merge cleanly, and when git cannot say: `merge-tree
/// --write-tree` came with git 2.38, and an older git is left to find out by merging.
fn trial_merge(dir: &Path, upstream: &str) -> Result<Option<Trial>> {
    trial_merge_into(dir, "HEAD", upstream)
}

/// The files a merge of `theirs` into `ours` would conflict in; none when it would merge
/// cleanly, and when git cannot say.
pub fn would_conflict(dir: &Path, ours: &str, theirs: &str) -> Vec<String> {
    trial_merge_into(dir, ours, theirs)
        .ok()
        .flatten()
        .map(|trial| trial.conflicted)
        .unwrap_or_default()
}

fn trial_merge_into(dir: &Path, ours: &str, upstream: &str) -> Result<Option<Trial>> {
    let merge = git::run(
        dir,
        &[
            // Or a name outside ASCII comes back quoted, in octal.
            "-c",
            "core.quotePath=false",
            "merge-tree",
            "--write-tree",
            "--name-only",
            ours,
            upstream,
        ],
    )?;
    // 0 is a clean merge and 1 a conflict; anything else is git failing to answer.
    if merge.status.code() != Some(1) {
        return Ok(None);
    }
    // The merged tree's name, the conflicted files one a line, a blank line, then git's messages.
    let text = String::from_utf8_lossy(&merge.stdout);
    let conflicted: Vec<String> = text
        .lines()
        .skip(1)
        .take_while(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    if conflicted.is_empty() {
        return Ok(None);
    }
    Ok(Some(Trial {
        conflicted,
        output: merge.stdout,
    }))
}

struct Trial {
    conflicted: Vec<String>,
    output: Vec<u8>,
}

/// Files whose change means the installed dependencies no longer match the code. Lockfiles, and the
/// manifests that tools without one install from.
fn is_dependency_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(
        name,
        "Cargo.lock"
            | "package.json"
            | "package-lock.json"
            | "npm-shrinkwrap.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "bun.lock"
            | "bun.lockb"
            | "pyproject.toml"
            | "uv.lock"
            | "poetry.lock"
            | "Pipfile.lock"
            | "go.sum"
            | "Gemfile.lock"
    ) || (name.starts_with("requirements") && name.ends_with(".txt"))
}

/// Takes back the merge monolit has just made, unless that would cost work done since: a check can
/// run for minutes. Returns what was in the way, if the merge had to stay.
fn undo_merge(dir: &Path, branch: &str, before: &str, merged: &str) -> Option<String> {
    // Only the merge itself is taken back. A branch that has gained a commit,
    // or been left for another, is no longer where the merge left it.
    let untouched = git::current_branch(dir).as_deref() == Some(branch)
        && git(dir, &["rev-parse", "HEAD"]).is_ok_and(|head| head == merged);
    if !untouched {
        return Some(format!("{branch} has moved on since"));
    }
    // `--keep` puts back the files the merge changed and leaves every other
    // edit as it is. Where one of the merge's own files has been edited since,
    // it refuses and changes nothing.
    if git_ok(dir, &["reset", "--quiet", "--keep", before]) {
        return None;
    }
    let edited = edited_since_merge(dir, before, merged);
    Some(match edited.as_slice() {
        [] => "git could not undo it without touching other work".to_string(),
        [file] => format!("a file it changed has been edited since ({file})"),
        files => format!(
            "{} files it changed have been edited since ({})",
            files.len(),
            listed(files.to_vec())
        ),
    })
}

fn edited_since_merge(dir: &Path, before: &str, merged: &str) -> Vec<String> {
    let brought_in = git(
        dir,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            before,
            merged,
            "--",
        ],
    )
    .unwrap_or_default();
    let brought_in: Vec<&str> = brought_in.split('\0').collect();
    git::changed_since(dir, merged)
        .unwrap_or_default()
        .into_iter()
        .filter(|path| brought_in.contains(&path.as_str()))
        .collect()
}

const MERGE_LOGS: &str = ".monolit/logs/merge-check";

fn merge_log(ws: &Workspace, name: &str) -> PathBuf {
    ws.root.join(MERGE_LOGS).join(format!("{name}.log"))
}

/// What stopped a merge of the default branch.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// The two branches changed the same lines: only a person can settle it.
    Conflict,
    /// Git would not begin, as with an untracked file in the way.
    Git,
    /// The repo's `install` or `check` failed on the merged code.
    Check,
}

impl Kind {
    const ALL: [(Kind, &str); 3] = [
        (Kind::Conflict, "conflict"),
        (Kind::Git, "git"),
        (Kind::Check, "check"),
    ];
}

/// A merge of the default branch that sync refused, kept until one goes through.
pub struct Refusal {
    pub reason: String,
    pub kind: Kind,
    /// When this branch's merge was first refused, in seconds since 1970. `None` in a record
    /// written before monolit kept it.
    pub since: Option<u64>,
    /// What would let the merge through that the reason does not say.
    pub hint: Option<String>,
    /// The refused merge's output, relative to the workspace.
    pub log: PathBuf,
    /// The two commits and the commands the refusal was of.
    inputs: Option<String>,
    /// The working branch the merge was into.
    branch: Option<String>,
}

impl Refusal {
    /// The record is the reason on its first line, which is all an older monolit wrote, then a
    /// `key value` line for each thing known besides.
    fn parse(text: &str, log: PathBuf) -> Option<Self> {
        let mut lines = text.lines();
        let reason = lines.next()?.trim().to_string();
        let fields: Vec<(&str, &str)> = lines.filter_map(|line| line.split_once(' ')).collect();
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.to_string())
        };
        let kind = field("kind")
            .and_then(|word| Kind::ALL.iter().find(|(_, name)| *name == word))
            .map(|(kind, _)| *kind);
        Some(Self {
            // A record with no kind is an older one: its conflicts said so in the reason.
            kind: kind.unwrap_or(if reason.contains("conflict") {
                Kind::Conflict
            } else {
                Kind::Check
            }),
            since: field("since").and_then(|since| since.parse().ok()),
            hint: field("hint"),
            inputs: field("inputs"),
            branch: field("branch"),
            reason,
            log,
        })
    }
}

impl Refusal {
    /// What gets the merge through, for whoever reads of the refusal.
    pub fn remedy(&self, name: &str, default: &str) -> String {
        let log = self.log.display();
        match self.kind {
            Kind::Conflict => {
                format!("`git merge origin/{default}` in {name}/ and settle it by hand, once")
            }
            Kind::Git => format!("{log} has git's reason, and the next sync tries it again"),
            Kind::Check => {
                let hint = self
                    .hint
                    .as_ref()
                    .map(|hint| format!("{hint}; "))
                    .unwrap_or_default();
                format!("{hint}{log} has the output, and `monolit sync {name}` tries it again")
            }
        }
    }
}

/// The refusal standing against `name`'s merge of its default branch, if there is one.
pub fn merge_refused(ws: &Workspace, name: &str) -> Option<Refusal> {
    let log = Path::new(MERGE_LOGS).join(format!("{name}.log"));
    let text = fs::read_to_string(ws.root.join(&log).with_extension("refused")).ok()?;
    Refusal::parse(&text, log)
}

/// What runs once the default branch has merged.
struct AfterMerge<'a> {
    name: &'a str,
    check: Option<&'a str>,
    install: Option<&'a str>,
    log: PathBuf,
    workspace: &'a Path,
    /// Whether this sync started by itself, and so leaves alone a merge it has refused before.
    automatic: bool,
}

impl AfterMerge<'_> {
    fn open_log(&self) -> Result<File> {
        if let Some(logs) = self.log.parent() {
            fs::create_dir_all(logs)?;
        }
        File::create(&self.log).with_context(|| format!("cannot write {}", self.log.display()))
    }

    fn refusal(&self) -> Option<Refusal> {
        let text = fs::read_to_string(self.log.with_extension("refused")).ok()?;
        Refusal::parse(&text, self.log.clone())
    }

    /// What a refusal is a refusal of: the two commits, and the commands that judged the merge.
    /// While none of them changes, merging again can only be refused again.
    fn inputs(&self, dir: &Path, ours: &str, theirs: &str) -> Result<String> {
        let commands = git::hash(dir, |input| {
            write!(
                input,
                "{}\0{}",
                self.check.unwrap_or_default(),
                self.install.unwrap_or_default()
            )?;
            Ok(())
        })?;
        Ok(format!("{ours} {theirs} {commands}"))
    }

    /// `since` stays as first written while one refusal of a branch follows another, so that it
    /// says how long that branch has gone without its default branch.
    fn record_refusal(
        &self,
        kind: Kind,
        branch: &str,
        reason: &str,
        inputs: &str,
        hint: Option<&str>,
    ) -> Result<()> {
        if let Some(logs) = self.log.parent() {
            fs::create_dir_all(logs)?;
        }
        let since = self
            .refusal()
            .filter(|earlier| earlier.branch.as_deref() == Some(branch))
            .and_then(|earlier| earlier.since)
            .unwrap_or_else(snapshot::now);
        let word = Kind::ALL
            .iter()
            .find(|(known, _)| *known == kind)
            .map_or("check", |(_, word)| word);
        let mut record =
            format!("{reason}\nkind {word}\nbranch {branch}\nsince {since}\ninputs {inputs}\n");
        if let Some(hint) = hint {
            record.push_str(&format!("hint {hint}\n"));
        }
        let path = self.log.with_extension("refused");
        fs::write(&path, record).with_context(|| format!("cannot write {}", path.display()))
    }

    fn clear_refusal(&self) {
        let _ = fs::remove_file(self.log.with_extension("refused"));
    }
}

fn changed_between(dir: &Path, from: &str, to: &str) -> Result<Vec<String>> {
    let changed = git(
        dir,
        &["diff", "--name-only", "--no-renames", "-z", from, to, "--"],
    )?;
    Ok(changed
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect())
}

/// `{files}` in the check becomes what the merge brought in: untracked files are not its doing.
fn passes(
    workspace: &Path,
    dir: &Path,
    check: &str,
    brought_in: &[String],
    log: &mut File,
) -> Result<bool> {
    let command = if check.contains(FILES) {
        let files: Vec<String> = brought_in
            .iter()
            .filter(|path| dir.join(path).is_file())
            .map(|path| quote(path))
            .collect();
        if files.is_empty() {
            return Ok(true);
        }
        check.replace(FILES, &files.join(" "))
    } else {
        check.to_string()
    };
    run_logged(workspace, dir, &command, log)
}

fn run_logged(workspace: &Path, dir: &Path, command: &str, log: &mut File) -> Result<bool> {
    writeln!(log, "$ {command}")?;
    let status = Command::new("sh")
        .args(["-c", command])
        .current_dir(dir)
        .env(testing::WORKSPACE, workspace)
        .stdout(log.try_clone()?)
        .stderr(log.try_clone()?)
        .status()
        .with_context(|| format!("cannot run {command:?}"))?;
    Ok(status.success())
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_recorded_as_one_line_is_still_read_and_is_tried_again() {
        let log = PathBuf::from(".monolit/logs/merge-check/api.log");
        let old = Refusal::parse("merging conflicted in a.json\n", log.clone()).unwrap();
        assert_eq!(old.reason, "merging conflicted in a.json");
        assert!(old.kind == Kind::Conflict);
        assert!(old.since.is_none() && old.inputs.is_none() && old.hint.is_none());
        let old = Refusal::parse("the check failed after the merge\n", log.clone()).unwrap();
        assert!(old.kind == Kind::Check);

        let record = "the check failed after the merge\nkind check\nbranch dev\nsince 1800000000\n\
                      inputs aaa bbb ccc\nhint it changed uv.lock, and so on\n";
        let new = Refusal::parse(record, log).unwrap();
        assert!(new.kind == Kind::Check);
        assert_eq!(new.since, Some(1_800_000_000));
        assert_eq!(new.branch.as_deref(), Some("dev"));
        assert_eq!(new.inputs.as_deref(), Some("aaa bbb ccc"));
        assert_eq!(new.hint.as_deref(), Some("it changed uv.lock, and so on"));
        assert_eq!(
            new.remedy("api", "main"),
            "it changed uv.lock, and so on; .monolit/logs/merge-check/api.log has the output, \
             and `monolit sync api` tries it again"
        );
    }
}
