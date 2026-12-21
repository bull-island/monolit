//! The workspace files: `monolit.toml` says which repos belong, `monolit.lock`
//! says which upstream commit each one was at when last synced.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::git::{self, git};

pub const MANIFEST: &str = "monolit.toml";
pub const LOCK: &str = "monolit.lock";

const MANIFEST_HEADER: &str = "\
# monolit workspace: every [repos.<name>] is an independent git repository
# cloned into ./<name>/. Optional keys per repo: branch, description, build, test, check.
";

const LOCK_HEADER: &str = "\
# Written by `monolit sync`: the upstream commit of each repo at the last sync.
# Commit this file; its history is the timeline of the whole workspace.

";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default)]
    pub repos: BTreeMap<String, RepoSpec>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactSpec>,
    #[serde(default)]
    pub guard: GuardSpec,
    #[serde(default)]
    pub snapshots: SnapshotSpec,
    #[serde(default)]
    pub ide: IdeSpec,
    #[serde(default)]
    pub checks: ChecksSpec,
    #[serde(default)]
    pub workspace: WorkspaceSpec,
    #[serde(default)]
    pub sync: SyncSpec,
    #[serde(default)]
    pub slices: BTreeMap<String, SliceSpec>,
    #[serde(default)]
    pub page: PageSpec,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PageSpec {
    /// Whether the timer posts a notification when the page gains something to fix or look at.
    pub notify: bool,
}

impl Default for PageSpec {
    fn default() -> Self {
        Self { notify: true }
    }
}

/// A piece of work that cuts through several repos, with a folder of its own, `slices/<name>/`,
/// beside the clones.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceSpec {
    pub repos: Vec<String>,
    /// The branch the slice's work is on in those repos, where they share one.
    pub branch: Option<String>,
}

pub const SLICES: &str = "slices";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SyncSpec {
    pub merge_default: bool,
    /// An automatic sync leaves checkouts alone while any of these local ports is listening.
    pub hold_while_listening: Vec<u16>,
    pub quiet_minutes: u64,
    /// After an automatic sync has been held this long without a break, it moves checkouts anyway.
    pub max_hold_hours: u64,
}

impl Default for SyncSpec {
    fn default() -> Self {
        Self {
            merge_default: false,
            hold_while_listening: Vec::new(),
            quiet_minutes: 15,
            max_hold_hours: 24,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSpec {
    #[serde(default)]
    pub mode: Mode,
    /// The slice being worked on, one of `[slices]`.
    pub slice: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// One large change built across several repos before any of it is
    /// reviewed: one branch per repo, everything uncommitted, units to log it.
    Prototype,
    /// Ordinary work: branches and worktrees are welcome, and a feature is how
    /// one change spans repos.
    #[default]
    Production,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Prototype => "prototype",
            Mode::Production => "production",
        }
    }

    pub fn rule(self) -> &'static str {
        match self {
            Mode::Prototype => {
                "one branch per repo and nothing committed: do not create branches or \
                 worktrees; mark off each piece of work with `monolit unit start <name>` \
                 and `monolit unit done`"
            }
            Mode::Production => {
                "branches and worktrees are fine; a change that spans repos is a feature \
                 (`monolit feature start <name> <repo>...`)"
            }
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ChecksSpec {
    pub slow_after_seconds: u64,
}

impl Default for ChecksSpec {
    fn default() -> Self {
        Self {
            slow_after_seconds: 120,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdeSpec {
    /// Give every clone a git mapping in `.idea/vcs.xml`.
    #[serde(default)]
    pub intellij: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SnapshotSpec {
    pub keep_all_hours: u64,
    /// Past `keep_all_hours`, the last snapshot of each day is kept for this many days.
    pub keep_days: u64,
    /// An untracked file larger than this is named in the snapshot but not copied.
    pub max_file_mb: u64,
}

impl Default for SnapshotSpec {
    fn default() -> Self {
        Self {
            keep_all_hours: 24,
            keep_days: 7,
            max_file_mb: 20,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuardSpec {
    /// Matched anywhere in a line, whatever the case. An empty list turns the guard off.
    #[serde(default = "default_guard_words")]
    pub words: Vec<String>,
}

impl Default for GuardSpec {
    fn default() -> Self {
        Self {
            words: default_guard_words(),
        }
    }
}

/// The tool's own name: colleagues who do not use it should never meet it in a repo.
fn default_guard_words() -> Vec<String> {
    vec!["monolit".to_string()]
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactSpec {
    pub name: String,
    pub from: String,
    /// A shell command, run in the producer, whose output is the artifact...
    pub command: Option<String>,
    /// ...or a file in the producer that is the artifact.
    pub path: Option<String>,
    /// Where the copies live, as workspace-relative paths such as `frontend/openapi.json`.
    pub copies: Vec<String>,
    /// A shell command per copy, run in the copy's repo after `artifact update` rewrites it.
    #[serde(default)]
    pub after: BTreeMap<String, String>,
}

impl ArtifactSpec {
    pub fn source(&self) -> String {
        match (&self.command, &self.path) {
            (Some(command), _) => format!("`{command}`"),
            (None, Some(path)) => format!("the file `{}/{path}`", self.from),
            (None, None) => "no source".to_string(),
        }
    }

    fn validate(&self, manifest: &Manifest) -> Result<()> {
        let name = &self.name;
        if !manifest.repos.contains_key(&self.from) {
            bail!(
                "artifact {name}: `from` is {:?}, which is not a repo in this workspace",
                self.from
            );
        }
        if self.command.is_some() == self.path.is_some() {
            bail!("artifact {name}: give either `command` or `path`");
        }
        if self
            .path
            .as_deref()
            .is_some_and(|path| !is_plain_relative(path))
        {
            bail!(
                "artifact {name}: `path` must be a relative path inside {}",
                self.from
            );
        }
        if self.copies.is_empty() {
            bail!("artifact {name}: list at least one copy");
        }
        for copy in &self.copies {
            let inside_a_repo = copy.split_once('/').is_some_and(|(repo, rest)| {
                manifest.repos.contains_key(repo) && is_plain_relative(rest)
            });
            if !inside_a_repo {
                bail!(
                    "artifact {name}: copy {copy:?} must be a path inside one of the repos, such as `frontend/openapi.json`"
                );
            }
        }
        for copy in self.after.keys() {
            if !self.copies.contains(copy) {
                bail!("artifact {name}: `after` names {copy:?}, which is not one of its copies");
            }
        }
        Ok(())
    }
}

/// A relative path with no `.` or `..` steps, so it cannot leave its repo.
fn is_plain_relative(path: &str) -> bool {
    !path.is_empty()
        && path
            .split('/')
            .all(|step| !step.is_empty() && step != "." && step != "..")
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoSpec {
    pub url: String,
    /// Branch to track; defaults to the remote's default branch.
    pub branch: Option<String>,
    pub description: Option<String>,
    pub build: Option<String>,
    pub test: Option<String>,
    /// One shell command run from the repo's root. `{files}` in it becomes the changed files.
    pub check: Option<String>,
    /// Brings the repo's dependencies in line with its lockfiles, run before `check` when a merged
    /// default branch changed one: a check run against the old dependencies fails for that alone.
    pub install: Option<String>,
    /// An automatic sync leaves this repo's checkout alone while any of these local ports is
    /// listening: its own server. The other repos move.
    #[serde(default)]
    pub hold_while_listening: Vec<u16>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Lock {
    #[serde(default)]
    pub repos: BTreeMap<String, LockEntry>,
    #[serde(default, skip_serializing_if = "IdeLock::is_empty")]
    pub ide: IdeLock,
}

/// What monolit added to IDE project files, so it only ever removes its own.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IdeLock {
    #[serde(default)]
    pub intellij_roots: Vec<String>,
}

impl IdeLock {
    fn is_empty(&self) -> bool {
        self.intellij_roots.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockEntry {
    pub branch: String,
    pub commit: String,
}

pub struct Workspace {
    pub root: PathBuf,
    pub manifest: Manifest,
}

pub fn root_above(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|dir| dir.join(MANIFEST).is_file())
}

impl Workspace {
    pub fn discover() -> Result<Self> {
        let cwd = std::env::current_dir()?;
        let root = root_above(&cwd).with_context(|| {
            format!("no {MANIFEST} here or in any parent directory; run `monolit init`")
        })?;
        Self::load(root)
    }

    fn load(root: &Path) -> Result<Self> {
        let path = root.join(MANIFEST);
        let text =
            fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let manifest: Manifest =
            toml::from_str(&text).with_context(|| format!("invalid {}", path.display()))?;
        for name in manifest.repos.keys() {
            validate_name("repo", name)?;
        }
        for artifact in &manifest.artifacts {
            artifact.validate(&manifest)?;
        }
        for (name, slice) in &manifest.slices {
            validate_name("slice", name)?;
            if let Some(branch) = &slice.branch {
                validate_branch(branch)?;
            }
            if let Some(repo) = slice
                .repos
                .iter()
                .find(|repo| !manifest.repos.contains_key(*repo))
            {
                bail!("slice {name}: {repo} is not a repo in this workspace");
            }
        }
        if let Some(active) = &manifest.workspace.slice
            && !manifest.slices.contains_key(active)
        {
            bail!(
                "`slice = {}` under `[workspace]` in {MANIFEST} names no `[slices.{active}]`",
                toml_string(active)
            );
        }
        Ok(Self {
            root: root.to_path_buf(),
            manifest,
        })
    }

    /// The slice being worked on, if the workspace names one.
    pub fn active_slice(&self) -> Option<(&str, &SliceSpec)> {
        let (name, slice) = self
            .manifest
            .slices
            .get_key_value(self.manifest.workspace.slice.as_ref()?)?;
        Some((name, slice))
    }

    pub fn require(&self, repo: &str) -> Result<()> {
        if !self.manifest.repos.contains_key(repo) {
            bail!("{repo} is not a repo in this workspace");
        }
        Ok(())
    }

    pub fn lock(&self) -> Result<Lock> {
        let path = self.root.join(LOCK);
        if !path.exists() {
            return Ok(Lock::default());
        }
        let text =
            fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("invalid {}", path.display()))
    }

    pub fn write_lock(&self, lock: &Lock) -> Result<()> {
        let body = toml::to_string(lock).context("cannot serialise the lock")?;
        fs::write(self.root.join(LOCK), format!("{LOCK_HEADER}{body}"))
            .with_context(|| format!("cannot write {LOCK}"))
    }

    /// The branch a repo follows: the manifest's choice, else the one it was last
    /// synced on, else the remote's default.
    pub fn tracked_branch(&self, lock: &Lock, name: &str) -> Result<String> {
        let configured = self
            .manifest
            .repos
            .get(name)
            .and_then(|spec| spec.branch.clone());
        let locked = lock.repos.get(name).map(|entry| entry.branch.clone());
        match configured.or(locked) {
            Some(branch) => Ok(branch),
            None => git::default_branch(&self.root.join(name)),
        }
    }

    /// Returns the repo's name.
    pub fn add(&self, url: &str, name: Option<&str>, branch: Option<&str>) -> Result<String> {
        let name = match name {
            Some(name) => name.to_string(),
            None => name_from_url(url)?,
        };
        validate_name("repo", &name)?;
        if self.manifest.repos.contains_key(&name) {
            bail!("{name} is already in {MANIFEST}");
        }
        append_repo(&self.root, &name, url, branch)?;
        ignore_clones(&self.root, std::slice::from_ref(&name))?;
        Ok(name)
    }
}

/// Written as text, right under the repo's header, so the rest of the file stays as its owner wrote
/// it.
pub fn set_repo_key(root: &Path, repo: &str, key: &str, value: &str) -> Result<()> {
    let path = root.join(MANIFEST);
    let text =
        fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let headers = [
        format!("[repos.{repo}]"),
        format!("[repos.{}]", toml_string(repo)),
    ];
    let mut found = false;
    let mut updated = String::new();
    for line in text.split_inclusive('\n') {
        updated.push_str(line);
        if !found && headers.iter().any(|header| line.trim() == header) {
            found = true;
            if !line.ends_with('\n') {
                updated.push('\n');
            }
            updated.push_str(&format!("{key} = {}\n", toml_string(value)));
        }
    }
    if !found {
        bail!(
            "cannot find `[repos.{repo}]` in {MANIFEST}; add `{key} = {}` to it by hand",
            toml_string(value)
        );
    }
    fs::write(&path, updated).with_context(|| format!("cannot write {}", path.display()))
}

pub fn set_mode(root: &Path, mode: Mode) -> Result<()> {
    let text = read_manifest(root)?;
    write_checked(root, with_workspace_key(&text, "mode", mode.name()))
}

/// Adds `[slices.<name>]`, and makes it the active slice when asked, in one write: a manifest
/// with the slice half added would name a folder that is not there yet.
pub fn add_slice(
    root: &Path,
    name: &str,
    repos: &[String],
    branch: Option<&str>,
    activate: bool,
) -> Result<()> {
    // Appended as text, like a repo, so the rest of the file stays as its owner wrote it.
    let mut text = read_manifest(root)?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let repos: Vec<String> = repos.iter().map(|repo| toml_string(repo)).collect();
    text.push_str(&format!(
        "\n[slices.{}]\nrepos = [{}]\n",
        table_key(name),
        repos.join(", ")
    ));
    if let Some(branch) = branch {
        text.push_str(&format!("branch = {}\n", toml_string(branch)));
    }
    if activate {
        text = with_workspace_key(&text, "slice", name);
    }
    write_checked(root, text)
}

fn read_manifest(root: &Path) -> Result<String> {
    let path = root.join(MANIFEST);
    fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))
}

/// A manifest edited as text is read back before it replaces the one on disk. The edits go by
/// the file's lines, and a layout they do not expect (a key in quotes, a table written inline)
/// would otherwise leave a file that no command can read.
fn write_checked(root: &Path, text: String) -> Result<()> {
    let path = root.join(MANIFEST);
    if let Err(error) = toml::from_str::<Manifest>(&text) {
        bail!(
            "{MANIFEST} is laid out in a way monolit cannot edit, so it is left as it was; make \
             the change by hand ({})",
            error.message()
        );
    }
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// A line of the manifest without its comment, for telling what it is. No table header or key
/// that monolit looks for holds a `#`.
fn code_of(line: &str) -> &str {
    line.split('#').next().unwrap_or_default().trim()
}

/// The manifest with a key of `[workspace]` set: over the line that sets it now, else into the
/// section, else in a new one at the end.
fn with_workspace_key(text: &str, key: &str, value: &str) -> String {
    let setting = format!("{key} = {}", toml_string(value));
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let header = lines
        .iter()
        .position(|line| code_of(line).replace(' ', "") == "[workspace]");
    match header {
        Some(header) => {
            let end = lines[header + 1..]
                .iter()
                .position(|line| line.trim_start().starts_with('['))
                .map_or(lines.len(), |offset| header + 1 + offset);
            let current = lines[header + 1..end].iter().position(|line| {
                line.trim_start()
                    .strip_prefix(key)
                    .is_some_and(|rest| rest.trim_start().starts_with('='))
            });
            match current {
                Some(offset) => lines[header + 1 + offset] = setting,
                None => lines.insert(header + 1, setting),
            }
        }
        None => lines.extend([String::new(), "[workspace]".to_string(), setting]),
    }
    lines.join("\n") + "\n"
}

pub fn enable_intellij(root: &Path) -> Result<()> {
    let path = root.join(MANIFEST);
    let mut text =
        fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str("\n[ide]\nintellij = true\n");
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// Returns the names of the clones it adopted.
pub fn init(root: &Path) -> Result<Vec<String>> {
    let path = root.join(MANIFEST);
    if path.exists() {
        bail!("{MANIFEST} already exists here");
    }
    fs::write(&path, MANIFEST_HEADER)
        .with_context(|| format!("cannot write {}", path.display()))?;

    let mut adopted = Vec::new();
    for name in existing_clones(root)? {
        // A clone without an origin has nowhere to sync from; leave it alone.
        let Ok(url) = git(&root.join(&name), &["remote", "get-url", "origin"]) else {
            continue;
        };
        append_repo(root, &name, &url, None)?;
        adopted.push(name);
    }
    ensure_ignored(root, &[".monolit/".to_string()])?;
    ignore_clones(root, &adopted)?;

    // The top level is a repository of its own, so the lock's history can be committed.
    if !git::git_ok(root, &["rev-parse", "--is-inside-work-tree"]) {
        git(root, &["init", "--quiet"])?;
    }
    Ok(adopted)
}

fn existing_clones(root: &Path) -> Result<Vec<String>> {
    let mut names: Vec<String> = fs::read_dir(root)?
        .filter_map(|entry| entry.ok())
        .filter(|entry| git::is_repo(&entry.path()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| validate_name("repo", name).is_ok())
        .collect();
    names.sort();
    Ok(names)
}

/// Appended as text, leaving the user's comments and layout untouched.
fn append_repo(root: &Path, name: &str, url: &str, branch: Option<&str>) -> Result<()> {
    let path = root.join(MANIFEST);
    let mut text =
        fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!(
        "\n[repos.{}]\nurl = {}\n",
        table_key(name),
        toml_string(url)
    ));
    if let Some(branch) = branch {
        text.push_str(&format!("branch = {}\n", toml_string(branch)));
    }
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// A name as a key in a table's header: bare where TOML allows, quoted otherwise (`my.repo`).
fn table_key(name: &str) -> String {
    let bare = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    if bare {
        name.to_string()
    } else {
        toml_string(name)
    }
}

pub fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_string()).to_string()
}

pub fn ensure_ignored(root: &Path, entries: &[String]) -> Result<()> {
    let lines: Vec<String> = entries.iter().map(|entry| format!("/{entry}")).collect();
    ensure_lines(&root.join(".gitignore"), &lines)
}

/// The top-level repo must ignore the clones, but search tools built on ripgrep skip whatever git
/// ignores. They give `.ignore` precedence over `.gitignore`, so un-ignoring the clones there makes
/// them searchable again while git goes on ignoring them.
pub fn ignore_clones(root: &Path, names: &[String]) -> Result<()> {
    let ignored: Vec<String> = names.iter().map(|name| format!("{name}/")).collect();
    ensure_ignored(root, &ignored)?;
    let searchable: Vec<String> = names.iter().map(|name| format!("!/{name}/")).collect();
    ensure_lines(&root.join(".ignore"), &searchable)
}

fn ensure_lines(path: &Path, lines: &[String]) -> Result<()> {
    let mut text = fs::read_to_string(path).unwrap_or_default();
    for line in lines {
        if text.lines().any(|existing| existing.trim() == line) {
            continue;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(line);
        text.push('\n');
    }
    fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
}

fn name_from_url(url: &str) -> Result<String> {
    let trimmed = url.trim_end_matches('/').trim_end_matches(".git");
    match trimmed.rsplit(['/', ':']).next() {
        Some(name) if !name.is_empty() => Ok(name.to_string()),
        _ => bail!("cannot derive a repo name from {url:?}; pass --name"),
    }
}

/// A repo name doubles as a directory name, so it must be a single safe path component. So does a
/// slice's.
pub fn validate_name(what: &str, name: &str) -> Result<()> {
    let safe = !name.is_empty()
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !safe {
        bail!("invalid {what} name {name:?}: use letters, digits, '-', '_' and '.'");
    }
    Ok(())
}

/// A branch named in the manifest is put into the generated block, between backticks, so it must
/// be something git would take as a branch and nothing that ends the code it sits in.
pub fn validate_branch(branch: &str) -> Result<()> {
    let plain = !branch.is_empty()
        && !branch.starts_with('-')
        && branch
            .chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && !"`~^:?*[\\".contains(c));
    if !plain {
        bail!("{branch:?} is not a branch name monolit can record");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_key_goes_into_the_section_however_its_header_is_written() {
        let set = |text: &str| with_workspace_key(text, "slice", "checkout");
        assert_eq!(
            set("a = 1\n"),
            "a = 1\n\n[workspace]\nslice = \"checkout\"\n"
        );
        assert_eq!(
            set("[workspace] # how we work\nmode = \"prototype\"\n\n[sync]\n"),
            "[workspace] # how we work\nslice = \"checkout\"\nmode = \"prototype\"\n\n[sync]\n"
        );
        assert_eq!(
            set("[ workspace ]\nslice = \"old\" # was\nslices_seen = 2\n"),
            "[ workspace ]\nslice = \"checkout\"\nslices_seen = 2\n"
        );
    }

    #[test]
    fn a_branch_that_would_break_out_of_its_code_span_is_refused() {
        for branch in ["", "a b", "a`b", "-x", "a\nb", "a:b"] {
            assert!(validate_branch(branch).is_err(), "{branch:?}");
        }
        assert!(validate_branch("checkout/dev").is_ok());
        assert!(validate_branch("a<b>&c").is_ok());
    }

    #[test]
    fn derives_names_from_common_url_shapes() {
        for url in [
            "https://github.com/acme/backend.git",
            "https://github.com/acme/backend",
            "git@github.com:acme/backend.git",
            "git@github.com:backend.git",
            "file:///srv/git/backend.git/",
        ] {
            assert_eq!(name_from_url(url).unwrap(), "backend", "{url}");
        }
    }

    #[test]
    fn rejects_names_that_escape_the_workspace() {
        for name in ["", "..", ".hidden", "a/b", "-flag", "with space"] {
            assert!(validate_name("repo", name).is_err(), "{name:?}");
        }
        assert!(validate_name("repo", "my-repo_2.0").is_ok());
    }
}
