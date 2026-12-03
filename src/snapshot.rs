//! `monolit snapshot`: copies of uncommitted work, kept outside the repos.
//!
//! Work that exists only as uncommitted changes is one bad command away from
//! being lost. A snapshot is three files under
//! `.monolit/snapshots/<repo>/<UTC timestamp>/`:
//!
//! - `base`: the commit and branch the work sits on, and a digest of the rest;
//! - `tracked.patch`: `git diff --binary HEAD`, staged and unstaged together;
//! - `untracked.tar`: the untracked files that are not git-ignored.
//!
//! Nothing is written into a clone to make one: no stash, no ref, no object.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::git::{self, git, git_bytes};
use crate::hook::quote;
use crate::manifest::{SnapshotSpec, Workspace};
use crate::sync::print_table;

/// Where snapshots live, relative to the workspace root.
pub const DIR: &str = ".monolit/snapshots";
const BASE: &str = "base";
const PATCH: &str = "tracked.patch";
const TAR: &str = "untracked.tar";
/// The paths a snapshot covers, one per line: `M <path>` changed, `? <path>` untracked.
const FILES: &str = "files";
/// Untracked files too large to copy every time something changes, by name.
const LEFT_OUT: &str = "left-out";
/// Stands for a repo's most recent snapshot wherever an id is asked for.
const LATEST: &str = "latest";

/// The flags that make a patch mean the same whatever the user's git configuration.
const DIFF_FLAGS: [&str; 11] = [
    "-c",
    "core.quotepath=off",
    "diff",
    "--binary",
    "--full-index",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// What a snapshot run found in one repo.
pub struct State {
    pub repo: String,
    /// `HEAD` when the run looked.
    pub commit: String,
    pub branch: String,
    /// The snapshot that holds the repo's uncommitted work; `None` when it has none.
    pub snapshot: Option<String>,
    pub outcome: Outcome,
}

pub enum Outcome {
    /// Nothing uncommitted and nothing untracked.
    Clean,
    Saved {
        changed: usize,
        untracked: usize,
        left_out: usize,
    },
    /// The work is identical to what the latest snapshot holds.
    Unchanged,
    Failed(String),
}

/// A snapshot on disk.
pub struct Snapshot {
    pub id: String,
    pub dir: PathBuf,
    pub commit: String,
    pub branch: String,
    digest: String,
}

impl Snapshot {
    pub fn patch(&self) -> PathBuf {
        self.dir.join(PATCH)
    }

    pub fn tar(&self) -> PathBuf {
        self.dir.join(TAR)
    }

    /// The paths the snapshot covers: those changed from its commit, and those untracked.
    pub fn files(&self) -> (Vec<String>, Vec<String>) {
        let listing = fs::read_to_string(self.dir.join(FILES)).unwrap_or_default();
        let of = |mark: &str| {
            listing
                .lines()
                .filter_map(|line| line.strip_prefix(mark))
                .map(str::to_string)
                .collect()
        };
        (of("M "), of("? "))
    }

    /// Identifies the work the snapshot holds; see `digest`.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    fn size(&self) -> u64 {
        [BASE, PATCH, TAR, FILES, LEFT_OUT]
            .iter()
            .filter_map(|file| fs::metadata(self.dir.join(file)).ok())
            .map(|meta| meta.len())
            .sum()
    }
}

// ---- Time, without a date library ----

/// Seconds since 1970, or what a test says they are.
pub fn now() -> u64 {
    std::env::var("MONOLIT_NOW")
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs())
        })
}

/// `20261203T201500Z` for a moment in seconds since 1970. Sorts as time does.
fn stamp(epoch: u64) -> String {
    let (days, rest) = ((epoch / 86_400) as i64, epoch % 86_400);
    // Days to a civil date, after Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// `2026-12-03 20:15` for a moment in seconds since 1970, in UTC.
pub fn readable(epoch: u64) -> String {
    let id = stamp(epoch);
    format!(
        "{}-{}-{} {}:{}",
        &id[0..4],
        &id[4..6],
        &id[6..8],
        &id[9..11],
        &id[11..13]
    )
}

/// The moment a snapshot id names, in seconds since 1970.
pub fn epoch_of(id: &str) -> Option<u64> {
    let digits = |range: std::ops::Range<usize>| id.get(range)?.parse::<i64>().ok();
    if id.as_bytes().get(8) != Some(&b'T') || id.as_bytes().get(15) != Some(&b'Z') {
        return None;
    }
    let (year, month, day) = (digits(0..4)?, digits(4..6)?, digits(6..8)?);
    let (hour, minute, second) = (digits(9..11)?, digits(11..13)?, digits(13..15)?);
    // A civil date to days, after Howard Hinnant's `days_from_civil`.
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    u64::try_from(days * 86_400 + hour * 3_600 + minute * 60 + second).ok()
}

/// "5 minutes", "3 hours", "2 days": how long ago, to one unit.
pub fn age(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..60 => (seconds, "second"),
        60..3_600 => (seconds / 60, "minute"),
        3_600..86_400 => (seconds / 3_600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.1} KB", bytes as f64 / 1e3),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

// ---- Reading what is on disk ----

fn repo_dir(ws: &Workspace, repo: &str) -> PathBuf {
    ws.root.join(DIR).join(repo)
}

fn read(dir: PathBuf, id: &str) -> Option<Snapshot> {
    let base = fs::read_to_string(dir.join(BASE)).ok()?;
    let field = |name: &str| {
        base.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
            .map(str::to_string)
    };
    Some(Snapshot {
        id: id.to_string(),
        commit: field("commit")?,
        branch: field("branch")?,
        digest: field("digest")?,
        dir,
    })
}

/// A repo's snapshots, oldest first. Anything half-written or foreign is passed over.
pub fn of_repo(ws: &Workspace, repo: &str) -> Vec<Snapshot> {
    let dir = repo_dir(ws, repo);
    let mut ids: Vec<String> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|id| epoch_of(id).is_some())
        .collect();
    ids.sort();
    ids.iter().filter_map(|id| read(dir.join(id), id)).collect()
}

pub fn latest(ws: &Workspace, repo: &str) -> Option<Snapshot> {
    of_repo(ws, repo).pop()
}

/// The snapshot `id` names, where `latest` is the most recent one.
pub fn open(ws: &Workspace, repo: &str, id: &str) -> Result<Snapshot> {
    require_repo(ws, repo)?;
    let found = if id == LATEST {
        latest(ws, repo)
    } else {
        epoch_of(id).and_then(|_| read(repo_dir(ws, repo).join(id), id))
    };
    found.with_context(|| {
        format!("{repo} has no snapshot {id}; `monolit snapshot list {repo}` shows what it has")
    })
}

fn require_repo(ws: &Workspace, repo: &str) -> Result<()> {
    if !ws.manifest.repos.contains_key(repo) {
        bail!("{repo} is not a repo in this workspace");
    }
    Ok(())
}

// ---- Taking snapshots ----

/// Whatever the top-level `.gitignore` says, nothing under here can be committed
/// to the workspace repo without forcing it.
pub fn keep_out_of_git(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        fs::write(&ignore, "*\n").with_context(|| format!("cannot write {}", ignore.display()))?;
    }
    Ok(())
}

/// Snapshot every repo with uncommitted or untracked work, then drop the
/// snapshots that have aged out, keeping every id in `keep`. One repo failing
/// does not stop the others.
pub fn take(ws: &Workspace, keep: &BTreeSet<(String, String)>) -> Result<Vec<State>> {
    keep_out_of_git(&ws.root.join(DIR))?;
    let now = now();
    let mut states = Vec::new();
    for repo in ws.manifest.repos.keys() {
        let dir = ws.root.join(repo);
        if !git::is_repo(&dir) {
            continue;
        }
        let state = take_one(ws, repo, &dir, now).unwrap_or_else(|error| State {
            repo: repo.clone(),
            commit: String::new(),
            branch: String::new(),
            snapshot: None,
            outcome: Outcome::Failed(format!("{error:#}")),
        });
        prune(ws, repo, now, keep)?;
        states.push(state);
    }
    Ok(states)
}

/// A repo's uncommitted work, as read from its working tree.
struct Work {
    commit: String,
    branch: String,
    patch: Vec<u8>,
    /// Tracked paths that differ from `HEAD`.
    changed: Vec<String>,
    /// Untracked paths that would be archived, and those too large to be.
    untracked: Vec<String>,
    left_out: Vec<String>,
}

impl Work {
    fn is_none(&self) -> bool {
        self.patch.is_empty() && self.untracked.is_empty() && self.left_out.is_empty()
    }

    fn digest(&self, dir: &Path) -> Result<String> {
        digest(
            dir,
            &self.commit,
            &self.branch,
            &self.patch,
            &self.untracked,
            &self.left_out,
        )
    }
}

/// Read a repo's uncommitted work. Nothing is written anywhere.
fn gather(ws: &Workspace, dir: &Path) -> Result<Work> {
    let commit = git(dir, &["rev-parse", "HEAD"])?;
    let branch = git::current_branch(dir).unwrap_or_else(|| "(detached)".to_string());
    let mut diff = DIFF_FLAGS.to_vec();
    diff.extend(["HEAD", "--"]);
    let patch = git_bytes(dir, &diff)?;
    let changed = nul_list(&git(
        dir,
        &["diff", "--name-only", "--no-renames", "-z", "HEAD", "--"],
    )?);
    // A nested repository shows as `dir/`; it is its own repo's business.
    let mut untracked = nul_list(&git(
        dir,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?);
    untracked.retain(|path| !path.ends_with('/'));
    let limit = ws.manifest.snapshots.max_file_mb.saturating_mul(1 << 20);
    let (untracked, left_out) = untracked.into_iter().partition(|path| {
        fs::symlink_metadata(dir.join(path))
            .is_ok_and(|meta| !meta.is_file() || meta.len() <= limit)
    });
    Ok(Work {
        commit,
        branch,
        patch,
        changed,
        untracked,
        left_out,
    })
}

/// A repo's `HEAD`, and the digest a snapshot of its uncommitted work would
/// have now; `None` when it has none. Nothing is written to find out.
pub fn current(ws: &Workspace, repo: &str) -> Result<(String, Option<String>)> {
    let dir = ws.root.join(repo);
    let work = gather(ws, &dir)?;
    let digest = if work.is_none() {
        None
    } else {
        Some(work.digest(&dir)?)
    };
    Ok((work.commit, digest))
}

fn take_one(ws: &Workspace, repo: &str, dir: &Path, now: u64) -> Result<State> {
    let work = gather(ws, dir)?;
    let state = |snapshot, outcome| State {
        repo: repo.to_string(),
        commit: work.commit.clone(),
        branch: work.branch.clone(),
        snapshot,
        outcome,
    };
    if work.is_none() {
        return Ok(state(None, Outcome::Clean));
    }
    let digest = work.digest(dir)?;
    if let Some(latest) = latest(ws, repo).filter(|latest| latest.digest == digest) {
        return Ok(state(Some(latest.id), Outcome::Unchanged));
    }
    let Work {
        commit,
        branch,
        patch,
        changed,
        untracked: kept,
        left_out,
    } = &work;

    // Written under another name and renamed, so a snapshot is whole or absent.
    let repo_dir = repo_dir(ws, repo);
    fs::create_dir_all(&repo_dir)?;
    let mut id = stamp(now);
    while repo_dir.join(&id).exists() {
        // Two in one second: the next free second keeps the ids in order.
        id = stamp(epoch_of(&id).unwrap_or(now) + 1);
    }
    let partial = repo_dir.join(format!("{id}.partial"));
    let _ = fs::remove_dir_all(&partial);
    fs::create_dir_all(&partial)?;
    fs::write(
        partial.join(BASE),
        format!("commit {commit}\nbranch {branch}\ndigest {digest}\n"),
    )?;
    fs::write(partial.join(PATCH), patch)?;
    let listing: String = changed
        .iter()
        .map(|path| format!("M {path}\n"))
        .chain(kept.iter().map(|path| format!("? {path}\n")))
        .collect();
    fs::write(partial.join(FILES), listing)?;
    if !kept.is_empty() {
        write_tar(dir, kept, &partial.join(TAR))?;
    }
    if !left_out.is_empty() {
        fs::write(partial.join(LEFT_OUT), left_out.join("\n") + "\n")?;
    }
    fs::rename(&partial, repo_dir.join(&id))
        .with_context(|| format!("cannot finish the snapshot {id} of {repo}"))?;
    Ok(state(
        Some(id),
        Outcome::Saved {
            changed: changed.len(),
            untracked: kept.len(),
            left_out: left_out.len(),
        },
    ))
}

fn nul_list(text: &str) -> Vec<String> {
    text.split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect()
}

/// Git's hash of everything a snapshot would hold, so an unchanged tree is
/// recognised without comparing archives (whose bytes vary with file times).
fn digest(
    dir: &Path,
    commit: &str,
    branch: &str,
    patch: &[u8],
    untracked: &[String],
    left_out: &[String],
) -> Result<String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("failed to run git hash-object")?;
    {
        let mut input = child.stdin.take().context("git hash-object has no stdin")?;
        write!(input, "{commit}\n{branch}\n{}\n", patch.len())?;
        input.write_all(patch)?;
        for path in untracked {
            let full = dir.join(path);
            let meta = fs::symlink_metadata(&full)?;
            let content = if meta.is_symlink() {
                fs::read_link(&full)?
                    .to_string_lossy()
                    .into_owned()
                    .into_bytes()
            } else {
                fs::read(&full).with_context(|| format!("cannot read {}", full.display()))?
            };
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o111 != 0
            };
            write!(input, "\n{path}\0{executable} {}\n", content.len())?;
            input.write_all(&content)?;
        }
        for path in left_out {
            let length = fs::metadata(dir.join(path)).map_or(0, |meta| meta.len());
            write!(input, "\nleft out {path}\0{length}")?;
        }
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!("git hash-object failed");
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Archive `paths` of `dir`. Each is given as `./path`, so a name that starts
/// with `-` or `@` is never read as an option or an archive to include.
fn write_tar(dir: &Path, paths: &[String], tar: &Path) -> Result<()> {
    let mut child = Command::new("tar")
        // Keeps macOS from adding `._` entries for extended attributes.
        .env("COPYFILE_DISABLE", "1")
        .arg("-cf")
        .arg(tar)
        .arg("-C")
        .arg(dir)
        .args(["--null", "-T", "-"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to run tar")?;
    {
        let mut input = child.stdin.take().context("tar has no stdin")?;
        for path in paths {
            write!(input, "./{path}\0")?;
        }
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!(
            "tar could not archive the untracked files: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Unpack a snapshot's untracked files into `into`, if it has any.
pub fn unpack(snapshot: &Snapshot, into: &Path) -> Result<()> {
    if !snapshot.tar().exists() {
        return Ok(());
    }
    let output = Command::new("tar")
        .arg("-xf")
        .arg(snapshot.tar())
        .arg("-C")
        .arg(into)
        .output()
        .context("failed to run tar")?;
    if !output.status.success() {
        bail!(
            "tar could not unpack {}: {}",
            snapshot.tar().display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Apply a snapshot's patch to the files in `dir`, which need not be a repository.
pub fn apply(snapshot: &Snapshot, dir: &Path, check_only: bool) -> Result<()> {
    if fs::metadata(snapshot.patch()).map_or(0, |meta| meta.len()) == 0 {
        return Ok(());
    }
    let patch = snapshot.patch();
    let patch = patch.to_string_lossy();
    let mut args = vec!["apply", "--whitespace=nowarn"];
    if check_only {
        args.push("--check");
    }
    args.push(&patch);
    git(dir, &args).map(drop)
}

/// Keep every snapshot from the last `keep_all_hours`, then the last of each
/// day for `keep_days`. The latest always stays, however old: a tree that has
/// not changed for a month is still only held there.
fn prune(ws: &Workspace, repo: &str, now: u64, keep: &BTreeSet<(String, String)>) -> Result<()> {
    let SnapshotSpec {
        keep_all_hours,
        keep_days,
        ..
    } = ws.manifest.snapshots;
    let snapshots = of_repo(ws, repo);
    let day = |snapshot: &Snapshot| epoch_of(&snapshot.id).unwrap_or(0) / 86_400;
    for (index, snapshot) in snapshots.iter().enumerate() {
        let next = snapshots.get(index + 1);
        let age = now.saturating_sub(epoch_of(&snapshot.id).unwrap_or(now));
        let stays = next.is_none()
            || keep.contains(&(repo.to_string(), snapshot.id.clone()))
            || age <= keep_all_hours.saturating_mul(3_600)
            || (age <= keep_days.saturating_mul(86_400)
                && next.is_some_and(|next| day(next) != day(snapshot)));
        if !stays {
            fs::remove_dir_all(&snapshot.dir)
                .with_context(|| format!("cannot remove {}", snapshot.dir.display()))?;
        }
    }
    Ok(())
}

// ---- Commands ----

fn describe(outcome: &Outcome, snapshot: Option<&str>) -> [String; 2] {
    let id = snapshot.unwrap_or("-").to_string();
    let what = match outcome {
        Outcome::Clean => "nothing uncommitted".to_string(),
        Outcome::Unchanged => "unchanged since then".to_string(),
        Outcome::Failed(error) => format!("FAILED: {error}"),
        Outcome::Saved {
            changed,
            untracked,
            left_out,
        } => {
            let mut what = format!("{changed} changed, {untracked} untracked");
            if *left_out > 0 {
                what.push_str(&format!(
                    "; {left_out} large untracked file(s) left out, named in `{LEFT_OUT}`"
                ));
            }
            what
        }
    };
    [id, what]
}

fn failed(states: &[State]) -> bool {
    states
        .iter()
        .any(|state| matches!(state.outcome, Outcome::Failed(_)))
}

/// `monolit snapshot`. Returns whether every repo could be snapshotted.
pub fn snapshot(ws: &Workspace, keep: &BTreeSet<(String, String)>) -> Result<bool> {
    let states = take(ws, keep)?;
    let rows: Vec<[String; 3]> = states
        .iter()
        .filter(|state| !matches!(state.outcome, Outcome::Clean))
        .map(|state| {
            let [id, what] = describe(&state.outcome, state.snapshot.as_deref());
            [state.repo.clone(), id, what]
        })
        .collect();
    if rows.is_empty() {
        println!("no repo has uncommitted or untracked work; nothing to snapshot");
        return Ok(true);
    }
    print_table(["repo", "snapshot", "saved"], &rows);
    println!(
        "kept in {DIR}/; `monolit snapshot restore <repo> latest` brings one back, \
         `monolit snapshot list` shows them all"
    );
    Ok(!failed(&states))
}

/// One line for the log of a scheduled run. Returns whether every repo could be snapshotted.
pub fn scheduled(ws: &Workspace, keep: &BTreeSet<(String, String)>) -> Result<bool> {
    let states = take(ws, keep)?;
    let count =
        |wanted: fn(&Outcome) -> bool| states.iter().filter(|state| wanted(&state.outcome)).count();
    let saved = count(|outcome| matches!(outcome, Outcome::Saved { .. }));
    let unchanged = count(|outcome| matches!(outcome, Outcome::Unchanged));
    println!("snapshot: {saved} repo(s) saved, {unchanged} unchanged since the last one");
    for state in &states {
        if let Outcome::Failed(error) = &state.outcome {
            println!("snapshot: {} FAILED: {error}", state.repo);
        }
    }
    Ok(!failed(&states))
}

/// `monolit snapshot list [repo]`.
pub fn list(ws: &Workspace, repo: Option<&str>) -> Result<()> {
    if let Some(repo) = repo {
        require_repo(ws, repo)?;
    }
    let mut rows = Vec::new();
    for name in ws.manifest.repos.keys() {
        if repo.is_some_and(|repo| repo != name) {
            continue;
        }
        for snapshot in of_repo(ws, name) {
            let taken = now().saturating_sub(epoch_of(&snapshot.id).unwrap_or(0));
            rows.push([
                name.clone(),
                snapshot.id.clone(),
                format!("{} ago", age(taken)),
                format!("{} on {}", git::short(&snapshot.commit), snapshot.branch),
                size(snapshot.size()),
            ]);
        }
    }
    if rows.is_empty() {
        println!(
            "no snapshots yet; `monolit snapshot` takes one of every repo with uncommitted work"
        );
        return Ok(());
    }
    print_table(["repo", "snapshot", "taken", "base", "size"], &rows);
    println!(
        "`monolit snapshot show <repo> <snapshot>` prints its patch; \
         `monolit snapshot restore <repo> <snapshot>` brings it back (`{LATEST}` names the newest)"
    );
    Ok(())
}

/// `monolit snapshot show <repo> <id>`: the patch on stdout, so it can be piped.
pub fn show(ws: &Workspace, repo: &str, id: &str) -> Result<()> {
    let snapshot = open(ws, repo, id)?;
    let patch = fs::read(snapshot.patch()).unwrap_or_default();
    std::io::stdout().write_all(&patch)?;
    let (_, untracked) = snapshot.files();
    if !untracked.is_empty() {
        eprintln!(
            "{} untracked file(s) are in {}",
            untracked.len(),
            snapshot.tar().display()
        );
    }
    Ok(())
}

/// `monolit snapshot restore <repo> <id>`. Returns whether the work was put back.
/// Only a clean tree at the snapshot's own commit is restored into; anything
/// else gets the commands to do it by hand, and is left exactly as it was.
pub fn restore(ws: &Workspace, repo: &str, id: &str) -> Result<bool> {
    let snapshot = open(ws, repo, id)?;
    let dir = ws.root.join(repo);
    if !git::is_repo(&dir) {
        bail!("{repo} is not cloned; run `monolit sync {repo}`");
    }
    let head = git(&dir, &["rev-parse", "HEAD"])?;
    let pending = git(&dir, &["status", "--porcelain", "--untracked-files=all"])?;
    let refusal = if !pending.is_empty() {
        Some(format!(
            "{repo} has uncommitted or untracked work of its own ({} path(s)), \
             which restoring could overwrite",
            pending.lines().count()
        ))
    } else if head != snapshot.commit {
        Some(format!(
            "{repo} is at {}, and the snapshot was taken at {} on {}",
            git::short(&head),
            git::short(&snapshot.commit),
            snapshot.branch
        ))
    } else {
        apply(&snapshot, &dir, true)
            .err()
            .map(|error| format!("the patch does not apply: {error:#}"))
    };

    let (changed, untracked) = snapshot.files();
    let Some(refusal) = refusal else {
        apply(&snapshot, &dir, false)?;
        unpack(&snapshot, &dir)?;
        println!(
            "restored {repo} to its snapshot {}: {} changed, {} untracked",
            snapshot.id,
            changed.len(),
            untracked.len()
        );
        return Ok(true);
    };

    let quoted = |path: &Path| quote(&path.to_string_lossy());
    println!("not restored: {refusal}");
    println!("monolit restores only into a clean tree at the snapshot's own commit, and never");
    println!("resets, checks out or stashes to get one. To do it by hand:");
    println!(
        "  git -C {} status                # what is in the way",
        quoted(&dir)
    );
    if head != snapshot.commit {
        println!(
            "  git -C {} switch --detach {}   # once that work is safe",
            quoted(&dir),
            git::short(&snapshot.commit)
        );
    }
    if !changed.is_empty() {
        println!(
            "  git -C {} apply --whitespace=nowarn {}",
            quoted(&dir),
            quoted(&snapshot.patch())
        );
    }
    if !untracked.is_empty() {
        println!("  tar -xf {} -C {}", quoted(&snapshot.tar()), quoted(&dir));
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_and_epochs_agree() {
        for (epoch, id) in [
            (0, "19700101T000000Z"),
            (951_782_400, "20000229T000000Z"),
            (1_796_328_900, "20261203T201500Z"),
            (4_102_444_799, "20991231T235959Z"),
        ] {
            assert_eq!(stamp(epoch), id);
            assert_eq!(epoch_of(id), Some(epoch), "{id}");
        }
        for not_an_id in ["", "latest", "20261203T201500", "2026-12-03T20:15:00Z"] {
            assert_eq!(epoch_of(not_an_id), None, "{not_an_id}");
        }
    }

    #[test]
    fn ages_and_sizes_read_naturally() {
        assert_eq!(age(1), "1 second");
        assert_eq!(age(150), "2 minutes");
        assert_eq!(age(7_200), "2 hours");
        assert_eq!(age(86_400), "1 day");
        assert_eq!(size(812), "812 B");
        assert_eq!(size(12_400), "12.4 KB");
        assert_eq!(size(3_100_000), "3.1 MB");
    }
}
