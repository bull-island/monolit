//! Thin wrappers over the `git` command line.
//!
//! Shelling out (rather than linking a git library) means clones and fetches use
//! the caller's own credentials, SSH agent and git configuration.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use anyhow::{Context, Result, bail};

/// A git command's exit status and both its streams, whether or not it succeeded.
pub fn run(dir: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .with_context(|| format!("failed to run git {}", args.join(" ")))
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = run(dir, args)?;
    if !output.status.success() {
        bail!(
            "git {} failed in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string())
}

/// Optional locks are off, so git does not refresh the clone's index as a side effect of looking at
/// it.
pub fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .with_context(|| format!("failed to run git {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "git {} failed in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

pub fn git_ok(dir: &Path, args: &[&str]) -> bool {
    run(dir, args).is_ok_and(|output| output.status.success())
}

pub fn is_repo(dir: &Path) -> bool {
    dir.join(".git").exists()
}

pub fn has_branch(dir: &Path, branch: &str) -> bool {
    let local = format!("refs/heads/{branch}");
    git_ok(dir, &["show-ref", "--verify", "--quiet", &local])
}

/// Git's hash of whatever `write` sends it: stable across versions of monolit.
pub fn hash(dir: &Path, write: impl FnOnce(&mut ChildStdin) -> Result<()>) -> Result<String> {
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
        write(&mut input)?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!("git hash-object failed");
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// `None` on a detached HEAD.
pub fn current_branch(dir: &Path) -> Option<String> {
    git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]).ok()
}

pub fn default_branch(dir: &Path) -> Result<String> {
    let origin_head = [
        "symbolic-ref",
        "--quiet",
        "--short",
        "refs/remotes/origin/HEAD",
    ];
    let head = git(dir, &origin_head).or_else(|_| {
        // Clones made by other tools may never have recorded origin/HEAD.
        git(dir, &["remote", "set-head", "origin", "--auto"])?;
        git(dir, &origin_head)
    })?;
    Ok(head.strip_prefix("origin/").unwrap_or(&head).to_string())
}

/// The clone's linked worktrees that have a branch checked out: where each is, and its branch.
/// The clone's own checkout is not among them.
pub fn worktrees(dir: &Path) -> Vec<(PathBuf, String)> {
    linked_worktrees(dir)
        .into_iter()
        .filter_map(|(path, branch)| Some((path, branch?)))
        .collect()
}

/// Every linked worktree of the clone: where it is, and its branch, `None` on a detached HEAD.
pub fn linked_worktrees(dir: &Path) -> Vec<(PathBuf, Option<String>)> {
    let listing = git(dir, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    listing
        .split("\n\n")
        .skip(1)
        .filter_map(|entry| {
            let field = |name: &str| entry.lines().find_map(|line| line.strip_prefix(name));
            let path = PathBuf::from(field("worktree ")?);
            let branch = field("branch refs/heads/").map(str::to_string);
            path.is_dir().then_some((path, branch))
        })
        .collect()
}

/// What a branch is measured against: its own branch on the remote, or the remote's default
/// branch while it has none there.
pub fn branch_upstream(dir: &Path, branch: &str) -> Result<String> {
    let own = format!("origin/{branch}");
    let own_ref = format!("refs/remotes/{own}");
    if git_ok(dir, &["rev-parse", "--verify", "--quiet", &own_ref]) {
        return Ok(own);
    }
    Ok(format!("origin/{}", default_branch(dir)?))
}

/// Untracked files do not count.
pub fn is_dirty(dir: &Path) -> Result<bool> {
    Ok(!git(dir, &["status", "--porcelain", "--untracked-files=no"])?.is_empty())
}

/// Commits on HEAD that `upstream` lacks, and commits on `upstream` that HEAD lacks.
pub fn ahead_behind(dir: &Path, upstream: &str) -> Result<(u32, u32)> {
    let counts = git(
        dir,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("HEAD...{upstream}"),
        ],
    )?;
    let mut numbers = counts.split_whitespace().map(str::parse::<u32>);
    match (numbers.next(), numbers.next()) {
        (Some(Ok(ahead)), Some(Ok(behind))) => Ok((ahead, behind)),
        _ => bail!("unexpected output from git rev-list: {counts:?}"),
    }
}

/// Tracked changes since `commit`, committed or not, plus untracked files that are not ignored.
pub fn changed_since(dir: &Path, commit: &str) -> Result<Vec<String>> {
    let tracked = git(
        dir,
        &["diff", "--name-only", "--no-renames", "-z", commit, "--"],
    )?;
    let untracked = git(dir, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    Ok(tracked
        .split('\0')
        .chain(untracked.split('\0'))
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect())
}

pub fn short(commit: &str) -> &str {
    &commit[..commit.len().min(7)]
}

/// The files of one commit, read straight from the object store so the working
/// tree (and whatever branch is checked out in it) does not matter.
pub struct Tree {
    files: BTreeMap<String, String>,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Tree {
    pub fn open(dir: &Path, commit: &str) -> Result<Self> {
        let listing = git(dir, &["ls-tree", "-r", "-z", commit])?;
        let files = listing.split('\0').filter_map(parse_tree_entry).collect();
        let mut child = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("failed to start git cat-file")?;
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().context("git cat-file has no stdout")?);
        Ok(Self {
            files,
            child,
            stdin,
            stdout,
        })
    }

    /// Path to blob hash.
    pub fn files(&self) -> &BTreeMap<String, String> {
        &self.files
    }

    pub fn has(&self, path: &str) -> bool {
        self.files.contains_key(path)
    }

    pub fn read_blob(&mut self, blob: &str) -> Result<Vec<u8>> {
        let stdin = self.stdin.as_mut().context("git cat-file has no stdin")?;
        writeln!(stdin, "{blob}")?;
        stdin.flush()?;
        // The reply is "<hash> blob <size>\n<content>\n".
        let mut header = String::new();
        self.stdout.read_line(&mut header)?;
        let size: usize = header
            .split_whitespace()
            .nth(2)
            .and_then(|size| size.parse().ok())
            .with_context(|| format!("cannot read blob {blob}: {}", header.trim()))?;
        let mut content = vec![0; size + 1];
        self.stdout.read_exact(&mut content)?;
        content.pop();
        Ok(content)
    }

    pub fn read_text(&mut self, path: &str) -> Option<String> {
        let blob = self.files.get(path)?.clone();
        String::from_utf8(self.read_blob(&blob).ok()?).ok()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        // Closing stdin lets cat-file exit; then reap it.
        self.stdin.take();
        let _ = self.child.wait();
    }
}

/// Parse one `git ls-tree -r -z` entry: "<mode> <type> <hash>\t<path>".
/// Submodules and symlinks are skipped; neither has file content to map.
fn parse_tree_entry(entry: &str) -> Option<(String, String)> {
    let (meta, path) = entry.split_once('\t')?;
    let mut fields = meta.split(' ');
    match (fields.next()?, fields.next()?, fields.next()?) {
        ("120000", _, _) => None,
        (_, "blob", hash) => Some((path.to_string(), hash.to_string())),
        _ => None,
    }
}
