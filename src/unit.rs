//! `monolit unit`: a log of named pieces of work on uncommitted branches.
//!
//! A unit is opened before a piece of work and closed after it. Each end is a
//! snapshot of every repo, and the unit records what differs between the two:
//! the files, and one patch per repo. The patch is the difference between the
//! snapshots, not against `HEAD`, so a second unit over the same uncommitted
//! file records only what the second unit did. Pull requests can be cut along
//! those lines later.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::git::{self, Tree, git};
use crate::manifest::{Mode, Workspace};
use crate::snapshot::{self, Outcome, Snapshot};
use crate::sync::print_table;

/// Where closed units live, relative to the workspace root.
const DIR: &str = ".monolit/units";
/// The unit being worked on, if any.
const OPEN: &str = ".monolit/unit-open.json";
const RECORD: &str = "unit.json";

/// A repo at one end of a unit.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct RepoState {
    commit: String,
    branch: String,
    /// The snapshot holding its uncommitted work; `None` when it had none.
    snapshot: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Open {
    pub name: String,
    /// Seconds since 1970.
    pub started: u64,
    before: BTreeMap<String, RepoState>,
}

#[derive(Serialize, Deserialize)]
struct Unit {
    name: String,
    started: u64,
    closed: u64,
    before: BTreeMap<String, RepoState>,
    after: BTreeMap<String, RepoState>,
    /// The files that differ between the two ends, per repo that has any.
    files: BTreeMap<String, Vec<String>>,
}

impl Unit {
    fn file_count(&self) -> usize {
        self.files.values().map(Vec::len).sum()
    }
}

pub fn open(ws: &Workspace) -> Option<Open> {
    let text = fs::read_to_string(ws.root.join(OPEN)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Closed units, in the order they were closed.
fn closed(ws: &Workspace) -> Vec<Unit> {
    let mut units: Vec<Unit> = fs::read_dir(ws.root.join(DIR))
        .into_iter()
        .flatten()
        .filter_map(|entry| fs::read_to_string(entry.ok()?.path().join(RECORD)).ok())
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect();
    units.sort_by(|a: &Unit, b: &Unit| (a.closed, &a.name).cmp(&(b.closed, &b.name)));
    units
}

/// The snapshots an open unit starts from; they must outlive the usual retention.
pub fn kept_snapshots(ws: &Workspace) -> BTreeSet<(String, String)> {
    open(ws)
        .into_iter()
        .flat_map(|open| open.before)
        .filter_map(|(repo, state)| Some((repo, state.snapshot?)))
        .collect()
}

/// Snapshot every repo and describe where each one stands.
fn states(ws: &Workspace) -> Result<BTreeMap<String, RepoState>> {
    let mut states = BTreeMap::new();
    for state in snapshot::take(ws, &kept_snapshots(ws))? {
        if let Outcome::Failed(error) = &state.outcome {
            bail!("cannot snapshot {}: {error}", state.repo);
        }
        states.insert(
            state.repo,
            RepoState {
                commit: state.commit,
                branch: state.branch,
                snapshot: state.snapshot,
            },
        );
    }
    Ok(states)
}

/// A unit's name is a directory name, so it must be a single safe path component.
fn validate_name(name: &str) -> Result<()> {
    let safe = !name.is_empty()
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !safe {
        bail!("invalid unit name {name:?}: use letters, digits, '-', '_' and '.'");
    }
    Ok(())
}

fn describe_open(open: &Open) -> String {
    format!(
        "unit {} is open, started {} ago; `monolit unit done` closes it",
        open.name,
        snapshot::age(snapshot::now().saturating_sub(open.started))
    )
}

/// `monolit unit start <name>`.
pub fn start(ws: &Workspace, name: &str) -> Result<()> {
    validate_name(name)?;
    if let Some(open) = open(ws) {
        bail!("{}", describe_open(&open));
    }
    if ws.root.join(DIR).join(name).exists() {
        bail!("a unit named {name} is already recorded; choose another name");
    }
    let before = states(ws)?;
    let open = Open {
        name: name.to_string(),
        started: snapshot::now(),
        before,
    };
    fs::write(
        ws.root.join(OPEN),
        serde_json::to_string_pretty(&open)? + "\n",
    )
    .with_context(|| format!("cannot write {OPEN}"))?;
    println!(
        "opened unit {name}; work as usual, then `monolit unit done` records which files it touched"
    );
    Ok(())
}

/// `monolit unit done`.
pub fn done(ws: &Workspace) -> Result<()> {
    let Some(open) = open(ws) else {
        bail!("no unit is open; `monolit unit start <name>` opens one");
    };
    let after = states(ws)?;
    let dir = ws.root.join(DIR);
    snapshot::keep_out_of_git(&dir)?;
    let unit_dir = dir.join(&open.name);
    fs::create_dir_all(&unit_dir)?;

    let mut files = BTreeMap::new();
    let mut rows = Vec::new();
    for (repo, now) in &after {
        // A repo cloned during the unit has no "before": everything uncommitted in it is new.
        let clean = RepoState {
            snapshot: None,
            ..now.clone()
        };
        let then = open.before.get(repo).unwrap_or(&clean);
        let (changed, patch) =
            difference(ws, repo, then, now).with_context(|| format!("cannot compare {repo}"))?;
        if changed.is_empty() {
            continue;
        }
        let patch_path = unit_dir.join(format!("{repo}.patch"));
        fs::write(&patch_path, patch)
            .with_context(|| format!("cannot write {}", patch_path.display()))?;
        rows.push([
            repo.clone(),
            changed.len().to_string(),
            format!("{DIR}/{}/{repo}.patch", open.name),
        ]);
        files.insert(repo.clone(), changed);
    }
    let unit = Unit {
        name: open.name,
        started: open.started,
        closed: snapshot::now(),
        before: open.before,
        after,
        files,
    };
    fs::write(
        unit_dir.join(RECORD),
        serde_json::to_string_pretty(&unit)? + "\n",
    )?;
    fs::remove_file(ws.root.join(OPEN)).with_context(|| format!("cannot remove {OPEN}"))?;

    if rows.is_empty() {
        println!("closed unit {}: nothing changed in any repo", unit.name);
        return Ok(());
    }
    println!(
        "closed unit {}: {} in {}",
        unit.name,
        plural(unit.file_count(), "file"),
        plural(rows.len(), "repo")
    );
    print_table(["repo", "files", "patch"], &rows);
    println!(
        "`monolit unit list` shows every unit and the files more than one touched; \
         `monolit unit log` prints them as a Markdown table"
    );
    Ok(())
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// The files that differ between two states of a repo, and the patch from one to the other.
fn difference(
    ws: &Workspace,
    repo: &str,
    before: &RepoState,
    after: &RepoState,
) -> Result<(Vec<String>, Vec<u8>)> {
    if before.commit == after.commit && before.snapshot == after.snapshot {
        return Ok((Vec::new(), Vec::new()));
    }
    let dir = ws.root.join(repo);
    let load = |state: &RepoState| {
        state
            .snapshot
            .as_deref()
            .map(|id| snapshot::open(ws, repo, id))
            .transpose()
    };
    let (snapshot_before, snapshot_after) = (load(before)?, load(after)?);

    // Only paths that either end touched can differ.
    let mut paths = BTreeSet::new();
    for snapshot in [&snapshot_before, &snapshot_after].into_iter().flatten() {
        let (changed, untracked) = snapshot.files();
        paths.extend(changed);
        paths.extend(untracked);
    }
    if before.commit != after.commit {
        let moved = git(
            &dir,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "-z",
                &before.commit,
                &after.commit,
                "--",
            ],
        )?;
        paths.extend(
            moved
                .split('\0')
                .filter(|path| !path.is_empty())
                .map(str::to_string),
        );
    }

    // Both ends are rebuilt side by side, outside the repo, and compared there.
    let scratch = Scratch::new()?;
    let (a, b) = (scratch.0.join("a"), scratch.0.join("b"));
    materialize(&dir, before, snapshot_before.as_ref(), &paths, &a)?;
    materialize(&dir, after, snapshot_after.as_ref(), &paths, &b)?;
    let changed: Vec<String> = paths
        .into_iter()
        .filter(|path| content(&a.join(path)) != content(&b.join(path)))
        .collect();
    if changed.is_empty() {
        return Ok((changed, Vec::new()));
    }
    let output = Command::new("git")
        .current_dir(&scratch.0)
        .args([
            "-c",
            "core.quotepath=off",
            "diff",
            "--no-index",
            "--binary",
            "--full-index",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--src-prefix=",
            "--dst-prefix=",
            "a",
            "b",
        ])
        .output()
        .context("failed to run git diff")?;
    // Exit status 1 only says that the two sides differ.
    if !matches!(output.status.code(), Some(0 | 1)) {
        bail!(
            "git diff failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok((changed, conventional_headers(&output.stdout)))
}

/// Comparing two directories, git names a file that exists on one side only
/// after that side twice (`diff --git b/new b/new`). Put the usual `a/` and
/// `b/` back, so the patch reads and applies like any other.
fn conventional_headers(patch: &[u8]) -> Vec<u8> {
    const HEADER: &[u8] = b"diff --git ";
    let mut fixed = Vec::with_capacity(patch.len());
    for line in patch.split_inclusive(|byte| *byte == b'\n') {
        let names = line
            .strip_prefix(HEADER)
            .map(|names| names.trim_ascii_end());
        // Without renames both names are the same path, so the line splits in the middle.
        match names.filter(|names| names.len() % 2 == 1 && names[names.len() / 2] == b' ') {
            Some(names) if names[1] == b'/' && names[names.len() / 2 + 2] == b'/' => {
                let path = &names[2..names.len() / 2];
                fixed.extend_from_slice(HEADER);
                fixed.extend_from_slice(b"a/");
                fixed.extend_from_slice(path);
                fixed.extend_from_slice(b" b/");
                fixed.extend_from_slice(path);
                fixed.push(b'\n');
            }
            _ => fixed.extend_from_slice(line),
        }
    }
    fixed
}

/// What is at a path, for telling two trees apart: a file's bytes, a link's
/// target, or nothing.
fn content(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.is_symlink() {
        return Some(
            fs::read_link(path)
                .ok()?
                .to_string_lossy()
                .into_owned()
                .into_bytes(),
        );
    }
    fs::read(path).ok()
}

/// A directory of its own under the system's temporary directory, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let dir = std::env::temp_dir().join(format!("monolit-unit-{}-{nanos}", std::process::id()));
        fs::create_dir_all(dir.join("a"))?;
        fs::create_dir_all(dir.join("b"))?;
        Ok(Self(dir.canonicalize()?))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Write `paths` into `dest` as they were in `state`: the commit's files, with
/// the snapshot's patch applied and its untracked files unpacked on top.
fn materialize(
    repo_dir: &Path,
    state: &RepoState,
    snapshot: Option<&Snapshot>,
    paths: &BTreeSet<String>,
    dest: &Path,
) -> Result<()> {
    let mut tree = Tree::open(repo_dir, &state.commit)?;
    for path in paths {
        let Some(blob) = tree.files().get(path).cloned() else {
            continue;
        };
        let file = dest.join(path);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&file, tree.read_blob(&blob)?)?;
    }
    let Some(snapshot) = snapshot else {
        return Ok(());
    };
    if fs::metadata(snapshot.patch()).is_ok_and(|meta| meta.len() > 0) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dest)
            .args(["apply", "--whitespace=nowarn"])
            .arg(snapshot.patch())
            // Never mistake a repository above the scratch directory for this tree's.
            .env("GIT_CEILING_DIRECTORIES", dest.parent().unwrap_or(dest))
            .output()
            .context("failed to run git apply")?;
        if !output.status.success() {
            bail!(
                "the snapshot {} does not apply to its own commit: {}",
                snapshot.id,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
    }
    snapshot::unpack(snapshot, dest)
}

/// Each file more than one unit touched, as `repo/path`, with those units in order.
fn shared(units: &[Unit]) -> BTreeMap<String, Vec<&str>> {
    let mut touched: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for unit in units {
        for (repo, files) in &unit.files {
            for file in files {
                touched
                    .entry(format!("{repo}/{file}"))
                    .or_default()
                    .push(&unit.name);
            }
        }
    }
    touched.retain(|_, units| units.len() > 1);
    touched
}

/// `monolit unit list`.
pub fn list(ws: &Workspace) -> Result<()> {
    let units = closed(ws);
    let open = open(ws);
    if units.is_empty() && open.is_none() {
        println!("no units yet; `monolit unit start <name>` opens one");
        return Ok(());
    }
    let shared = shared(&units);
    for unit in &units {
        if unit.files.is_empty() {
            println!("{}  nothing changed", unit.name);
            continue;
        }
        println!(
            "{}  {}, {}",
            unit.name,
            plural(unit.files.len(), "repo"),
            plural(unit.file_count(), "file")
        );
        for (repo, files) in &unit.files {
            for file in files {
                let path = format!("{repo}/{file}");
                let mark = if shared.contains_key(&path) {
                    "  *"
                } else {
                    ""
                };
                println!("  {path}{mark}");
            }
        }
    }
    for (path, units) in &shared {
        println!("* {path} was touched by {}", units.join(", "));
    }
    if let Some(open) = &open {
        println!("{}", describe_open(open));
    } else if !shared.is_empty() {
        println!("each unit's own change to a shared file is in {DIR}/<unit>/<repo>.patch");
    }
    Ok(())
}

/// `monolit unit log`: the same as a Markdown table, for a progress log kept elsewhere.
pub fn log(ws: &Workspace) -> Result<()> {
    let units = closed(ws);
    let shared = shared(&units);
    println!("| # | Unit | Closed (UTC) | Repo | Files | Also touched by |");
    println!("|---|---|---|---|---|---|");
    for (index, unit) in units.iter().enumerate() {
        let closed = snapshot::readable(unit.closed);
        let number = index + 1;
        if unit.files.is_empty() {
            println!("| {number} | {} | {closed} | - | none | |", unit.name);
        }
        for (repo, files) in &unit.files {
            let listed: Vec<String> = files.iter().map(|file| format!("`{file}`")).collect();
            let also: Vec<String> = files
                .iter()
                .filter_map(|file| {
                    let others: Vec<&str> = shared
                        .get(&format!("{repo}/{file}"))?
                        .iter()
                        .copied()
                        .filter(|other| *other != unit.name)
                        .collect();
                    Some(format!("`{file}`: {}", others.join(", ")))
                })
                .collect();
            println!(
                "| {number} | {} | {closed} | {repo} | {} | {} |",
                unit.name,
                listed.join(", "),
                also.join("; ")
            );
        }
    }
    Ok(())
}

/// What `status` says about units: the open one, or, in prototype mode, that
/// work is going on outside any unit. Nothing is written to find out.
pub fn status_line(ws: &Workspace) -> Result<Option<String>> {
    if let Some(open) = open(ws) {
        return Ok(Some(describe_open(&open)));
    }
    // Only prototype mode logs its work in units; elsewhere their absence is not news.
    if ws.manifest.workspace.mode != Mode::Prototype {
        return Ok(None);
    }
    let repos = |count: usize, one: &str, many: &str| match count {
        1 => format!("1 repo {one}"),
        count => format!("{count} repos {many}"),
    };
    let what = match closed(ws).pop() {
        Some(last) => {
            let changed = changed_since(ws, &last.after)?;
            (changed > 0).then(|| {
                format!(
                    "{} changed since {} closed",
                    repos(changed, "has", "have"),
                    last.name
                )
            })
        }
        None => {
            let working = changed_since(ws, &BTreeMap::new())?;
            (working > 0).then(|| format!("{} uncommitted work", repos(working, "holds", "hold")))
        }
    };
    Ok(what.map(|what| format!("no unit open, and {what}; `monolit unit start <name>` opens one")))
}

/// How many repos no longer match the states a unit ended on.
fn changed_since(ws: &Workspace, states: &BTreeMap<String, RepoState>) -> Result<usize> {
    let mut changed = 0;
    for repo in ws.manifest.repos.keys() {
        let dir = ws.root.join(repo);
        if !git::is_repo(&dir) {
            continue;
        }
        let (commit, digest) = snapshot::current(ws, repo)?;
        let same = states.get(repo).is_some_and(|state| {
            let held = state
                .snapshot
                .as_deref()
                .and_then(|id| snapshot::open(ws, repo, id).ok())
                .map(|snapshot| snapshot.digest().to_string());
            // A snapshot that has aged out can no longer vouch for the tree.
            state.commit == commit && state.snapshot.is_some() == held.is_some() && held == digest
        });
        // A repo the unit never saw counts once it holds work.
        if !same && (states.contains_key(repo) || digest.is_some()) {
            changed += 1;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_sided_files_get_the_usual_header() {
        let patch = b"diff --git b/new file.txt b/new file.txt\nnew file mode 100644\n\
            diff --git a/gone.rs a/gone.rs\ndeleted file mode 100644\n\
            diff --git a/both.rs b/both.rs\n+diff --git b/x b/x\n";
        assert_eq!(
            String::from_utf8(conventional_headers(patch)).unwrap(),
            "diff --git a/new file.txt b/new file.txt\nnew file mode 100644\n\
             diff --git a/gone.rs b/gone.rs\ndeleted file mode 100644\n\
             diff --git a/both.rs b/both.rs\n+diff --git b/x b/x\n"
        );
    }
}
