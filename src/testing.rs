//! `monolit test`: run only the tests a local change can affect.
//!
//! monolit chooses which repos to test; what runs inside each one is that
//! repo's own test command, so a selective runner such as pytest-testmon can
//! narrow it further.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::detect;
use crate::git::{self, Tree, git};
use crate::links::{self, Ecosystem};
use crate::manifest::Workspace;
use crate::snapshot;
use crate::text::print_table;
use crate::timings;

const FAILURE_TAIL_LINES: usize = 40;

/// Set to the workspace's root for every check, test and install command, so one that names a
/// file beside the clones stays right when it runs in a worktree.
pub const WORKSPACE: &str = "MONOLIT_WORKSPACE";

/// Tests and checks are run, logged, timed and skipped the same way, and kept apart on disk.
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Test,
    Check,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Test => "test",
            Kind::Check => "check",
        }
    }

    fn record(self) -> &'static str {
        match self {
            Kind::Test => ".monolit/tested.json",
            Kind::Check => ".monolit/checked.json",
        }
    }

    fn logs(self) -> &'static str {
        match self {
            Kind::Test => ".monolit/test-logs",
            Kind::Check => ".monolit/check-logs",
        }
    }

    /// A worktree is named `<repo>@<branch>`, and a branch may hold slashes.
    pub fn log(self, ws: &Workspace, repo: &str) -> PathBuf {
        ws.root
            .join(self.logs())
            .join(format!("{}.log", repo.replace('/', "-")))
    }
}

/// Each repo's fingerprint at its last passing run, and at its last failing one.
#[derive(Default, Serialize, Deserialize)]
pub struct Record {
    #[serde(default)]
    pub passed: BTreeMap<String, String>,
    #[serde(default)]
    pub failed: BTreeMap<String, String>,
}

#[derive(Default)]
pub struct Options {
    pub dry_run: bool,
    pub force: bool,
    pub quiet: bool,
    pub skip_known_failures: bool,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Passed,
    Failed,
    /// Nothing failed that had not already failed in the same state.
    FailedAsBefore,
}

pub struct Step<'a> {
    /// The clone's repo, or `<repo>@<branch>` for a worktree: its name in tables, logs and records.
    pub repo: &'a str,
    /// The repo whose timings the run goes into: a worktree's run takes as long as its clone's.
    pub timed_as: &'a str,
    /// Where the command runs.
    pub dir: PathBuf,
    pub why: String,
    pub command: Option<String>,
    /// The command as the manifest has it. It names the run in tables and in
    /// the timings, where a command that differs only in the files it was
    /// handed is still the same command.
    pub shown: Option<String>,
    /// What the plan and the result table say when there is nothing to run.
    pub planned_as: &'static str,
    pub skipped_as: &'static str,
    pub fingerprint: String,
    pub passed_before: bool,
    pub failed_before: bool,
    /// Source directories of local producers to put on `PYTHONPATH`, relative
    /// to the workspace root. Entries there come before installed packages, so
    /// a Python consumer imports the sibling clone without anything being installed.
    pub python_path: Vec<String>,
}

impl Step<'_> {
    pub fn runs(&self) -> &str {
        match &self.shown {
            Some(_) if self.passed_before => "nothing: passed already in this state",
            Some(command) => command,
            None => self.planned_as,
        }
    }

    pub fn expected(&self, ws: &Workspace, kind: Kind) -> String {
        self.shown
            .as_deref()
            .filter(|_| !self.passed_before && self.command.is_some())
            .and_then(|command| timings::typical(ws, self.timed_as, kind, command))
            .map_or("-".to_string(), |(_, median)| timings::duration(median))
    }
}

/// The repos with local changes, or `seeds`, and every repo downstream of them, producers first.
pub fn test(ws: &Workspace, seeds: &[String], options: &Options) -> Result<Outcome> {
    let changed = if seeds.is_empty() {
        local_changes(ws)?
    } else {
        named(ws, seeds)?
    };
    let worktrees = if seeds.is_empty() {
        changed_worktrees(ws, ws.manifest.repos.keys())?
    } else {
        changed_worktrees(ws, seeds)?
    };
    if changed.is_empty() && worktrees.is_empty() {
        println!("no repo has local commits or edits; nothing to test");
        return Ok(Outcome::Passed);
    }

    let links = links::detect(ws)?;
    let artifacts = &ws.manifest.artifacts;
    let mut edges: BTreeSet<(&str, &str)> = links
        .iter()
        .map(|link| (link.producer.as_str(), link.consumer.as_str()))
        .collect();
    for artifact in artifacts {
        for copy in &artifact.copies {
            edges.insert((artifact.from.as_str(), links::repo_of(copy)));
        }
    }
    let selected = links::downstream(changed.keys().map(String::as_str), &edges);
    let unordered: Vec<&str> = selected.iter().copied().collect();
    let order = links::merge_order(&unordered, &links, artifacts)
        .unwrap_or_else(|| unordered.iter().map(|repo| repo.to_string()).collect());

    // A consumer's tests only see a local change in its producer when the two are linked.
    let mut notes = BTreeSet::new();
    let mut needs_link = false;
    let mut python_paths: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for link in &links {
        if !selected.contains(link.consumer.as_str()) || !selected.contains(link.producer.as_str())
        {
            continue;
        }
        if link.dependency.ecosystem == Ecosystem::Cargo {
            needs_link = true;
        } else if link.dependency.ecosystem == Ecosystem::Python {
            python_paths
                .entry(link.consumer.as_str())
                .or_default()
                .insert(python_source_dir(ws, &link.producer_path));
            notes.insert(format!(
                "{}: imports the local {} for this run, through PYTHONPATH",
                link.consumer, link.producer
            ));
        } else {
            notes.insert(format!(
                "{}: cannot be linked to the local {} ({}); its tests run against the {} it declares",
                link.consumer,
                link.producer,
                link.dependency.ecosystem.label(),
                link.dependency.name
            ));
        }
    }
    for artifact in artifacts {
        for copy in &artifact.copies {
            let consumer = links::repo_of(copy);
            if selected.contains(artifact.from.as_str()) && consumer != artifact.from {
                notes.insert(format!(
                    "{consumer}: tests its copy of {}; `monolit artifact update` refreshes it from {}",
                    artifact.name, artifact.from
                ));
            }
        }
    }

    let linked = needs_link || links::is_linked(ws);
    let mut record = read_record(ws, Kind::Test);
    let mut states = BTreeMap::new();
    let mut steps = Vec::new();
    for repo in &order {
        let why = match changed.get(repo) {
            Some(why) => why.clone(),
            None => {
                let producers: Vec<&str> = edges
                    .iter()
                    .filter(|(producer, consumer)| consumer == repo && selected.contains(producer))
                    .map(|(producer, _)| *producer)
                    .collect();
                format!("depends on {}", producers.join(", "))
            }
        };
        let command = test_command(ws, repo)?;
        if command.is_none() {
            notes.insert(format!(
                "{repo}: no test command found; set `test` for it in monolit.toml"
            ));
        }
        let python_path: Vec<String> = python_paths
            .remove(repo.as_str())
            .map(|paths| paths.into_iter().collect())
            .unwrap_or_default();
        let linkage = format!("{linked} {python_path:?}");
        let fingerprint = fingerprint(ws, repo, command.as_deref(), &linkage, &edges, &mut states)?;
        let seen = |runs: &BTreeMap<String, String>| {
            command.is_some() && runs.get(repo) == Some(&fingerprint)
        };
        let passed_before = !options.force && seen(&record.passed);
        let failed_before = options.skip_known_failures && seen(&record.failed);
        steps.push(Step {
            repo,
            timed_as: repo,
            dir: ws.root.join(repo),
            why,
            shown: command.clone(),
            command,
            planned_as: "-",
            skipped_as: "skipped",
            fingerprint,
            passed_before,
            failed_before,
            python_path,
        });
    }
    // A worktree's tests see only that worktree: what depends on its repo is built from the clone.
    for worktree in &worktrees {
        let command = test_command(ws, &worktree.repo)?;
        let inputs = format!("command={command:?}\n{}", state(&worktree.dir)?);
        let fingerprint = digest(&ws.root, &inputs)?;
        let seen = |runs: &BTreeMap<String, String>| {
            command.is_some() && runs.get(&worktree.key) == Some(&fingerprint)
        };
        let passed_before = !options.force && seen(&record.passed);
        let failed_before = options.skip_known_failures && seen(&record.failed);
        steps.push(Step {
            repo: &worktree.key,
            timed_as: &worktree.repo,
            dir: worktree.dir.clone(),
            why: worktree.why.clone(),
            shown: command.clone(),
            command,
            planned_as: "-",
            skipped_as: "skipped",
            fingerprint,
            passed_before,
            failed_before,
            python_path: Vec::new(),
        });
    }
    if !options.quiet {
        print_plan(ws, Kind::Test, &steps, options.dry_run);
    }
    let anything_to_run = steps
        .iter()
        .any(|step| step.command.is_some() && !step.passed_before && !step.failed_before);
    // A quiet run that runs nothing has nothing for the notes to explain.
    if anything_to_run || !options.quiet {
        for note in &notes {
            println!("{note}");
        }
    }
    let link_for_run = needs_link && !links::is_linked(ws) && anything_to_run;
    if options.dry_run {
        if link_for_run {
            println!("local linking would be turned on for the run");
        }
        return Ok(Outcome::Passed);
    }

    if link_for_run && options.quiet {
        links::write_link_config(ws)?;
    } else if link_for_run {
        println!();
        links::link(ws)?;
    }
    let results = run(ws, Kind::Test, &steps, options.quiet);
    if link_for_run && options.quiet {
        links::remove_link_config(ws)?;
    } else if link_for_run {
        links::unlink(ws)?;
    }
    conclude(ws, Kind::Test, &steps, &results?, &mut record)
}

pub fn print_plan(ws: &Workspace, kind: Kind, steps: &[Step], dry_run: bool) {
    if dry_run {
        let rows: Vec<[String; 4]> = steps
            .iter()
            .map(|step| {
                [
                    step.repo.to_string(),
                    step.why.clone(),
                    step.runs().to_string(),
                    step.expected(ws, kind),
                ]
            })
            .collect();
        print_table(["repo", "why", "runs", "expected"], &rows);
    } else {
        let rows: Vec<[String; 3]> = steps
            .iter()
            .map(|step| {
                [
                    step.repo.to_string(),
                    step.why.clone(),
                    step.runs().to_string(),
                ]
            })
            .collect();
        print_table(["repo", "why", "runs"], &rows);
    }
}

pub fn conclude(
    ws: &Workspace,
    kind: Kind,
    steps: &[Step],
    results: &[[String; 2]],
    record: &mut Record,
) -> Result<Outcome> {
    let mut outcome = Outcome::Passed;
    for (step, [_, result]) in steps.iter().zip(results) {
        let (repo, fingerprint) = (step.repo.to_string(), step.fingerprint.clone());
        if result == "passed" {
            record.failed.remove(&repo);
            record.passed.insert(repo, fingerprint);
        } else if step.failed_before {
            if outcome == Outcome::Passed {
                outcome = Outcome::FailedAsBefore;
            }
        } else if result.starts_with("FAILED") {
            record.passed.remove(&repo);
            record.failed.insert(repo, fingerprint);
            outcome = Outcome::Failed;
        }
    }
    write_record(ws, kind, record)?;
    println!();
    print_table(["repo", "result"], results);
    Ok(outcome)
}

/// Repos whose checkout differs from upstream, with what differs.
pub fn local_changes(ws: &Workspace) -> Result<BTreeMap<String, String>> {
    let lock = ws.lock()?;
    let mut changed = BTreeMap::new();
    for name in ws.manifest.repos.keys() {
        let dir = ws.root.join(name);
        if !git::is_repo(&dir) {
            continue;
        }
        let upstream = format!("origin/{}", ws.tracked_branch(&lock, name)?);
        if let Some(why) = differs(&dir, &upstream)? {
            changed.insert(name.clone(), why);
        }
    }
    Ok(changed)
}

/// What the checkout at `dir` holds that `upstream` does not, if anything.
fn differs(dir: &Path, upstream: &str) -> Result<Option<String>> {
    let (ahead, _) = git::ahead_behind(dir, upstream)?;
    let mut parts = Vec::new();
    if ahead > 0 {
        parts.push(format!("{ahead} local commit(s)"));
    }
    // Unlike `git::is_dirty`, a new file not yet added counts: it can change what the tests do.
    if !git(dir, &["status", "--porcelain"])?.is_empty() {
        parts.push("uncommitted changes".to_string());
    }
    Ok((!parts.is_empty()).then(|| parts.join(", ")))
}

/// A linked worktree of a repo that differs from its upstream.
pub struct Worktree {
    /// `<repo>@<branch>`.
    pub key: String,
    pub repo: String,
    pub dir: PathBuf,
    pub upstream: String,
    pub why: String,
}

/// The worktrees of `repos` that differ from upstream. Each is measured against its own branch on
/// the remote, so one that is pushed and clean is left to the remote's own checks.
pub fn changed_worktrees<'a>(
    ws: &Workspace,
    repos: impl IntoIterator<Item = &'a String>,
) -> Result<Vec<Worktree>> {
    let mut changed = Vec::new();
    for repo in repos {
        let clone = ws.root.join(repo);
        if !git::is_repo(&clone) {
            continue;
        }
        for (dir, branch) in git::worktrees(&clone) {
            let upstream = git::branch_upstream(&dir, &branch)?;
            if let Some(why) = differs(&dir, &upstream)? {
                changed.push(Worktree {
                    key: format!("{repo}@{branch}"),
                    repo: repo.clone(),
                    dir,
                    upstream,
                    why,
                });
            }
        }
    }
    Ok(changed)
}

fn named(ws: &Workspace, seeds: &[String]) -> Result<BTreeMap<String, String>> {
    let mut changed = BTreeMap::new();
    for seed in seeds {
        ws.require(seed)?;
        changed.insert(seed.clone(), "named".to_string());
    }
    Ok(changed)
}

/// The repo's test command: the manifest's `test`, else what its build files imply.
pub fn test_command(ws: &Workspace, repo: &str) -> Result<Option<String>> {
    let dir = ws.root.join(repo);
    if !git::is_repo(&dir) {
        bail!("{repo} is not cloned; run `monolit sync`");
    }
    let spec = &ws.manifest.repos[repo];
    if spec.test.is_some() {
        return Ok(spec.test.clone());
    }
    let mut tree = Tree::open(&dir, "HEAD")?;
    Ok(detect::detect(&mut tree, repo, spec).test)
}

pub fn read_record(ws: &Workspace, kind: Kind) -> Record {
    // A missing or damaged record only costs a rerun.
    fs::read_to_string(ws.root.join(kind.record()))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_record(ws: &Workspace, kind: Kind, record: &Record) -> Result<()> {
    let path = ws.root.join(kind.record());
    fs::create_dir_all(ws.root.join(".monolit"))?;
    fs::write(&path, serde_json::to_string_pretty(record)? + "\n")
        .with_context(|| format!("cannot write {}", path.display()))
}

/// A digest of everything a repo's test result depends on: its test command,
/// its own content, the content of every repo it depends on (however
/// indirectly), and how it is linked to its local producers.
/// Equal fingerprints mean the tests would be given the same inputs again.
fn fingerprint<'a>(
    ws: &Workspace,
    repo: &'a str,
    command: Option<&str>,
    linkage: &str,
    edges: &BTreeSet<(&'a str, &'a str)>,
    states: &mut BTreeMap<&'a str, String>,
) -> Result<String> {
    let upward: BTreeSet<(&str, &str)> = edges
        .iter()
        .map(|&(producer, consumer)| (consumer, producer))
        .collect();
    let mut inputs = format!("command={command:?}\nlinked={linkage}\n");
    for input in links::downstream([repo].into_iter(), &upward) {
        if !states.contains_key(input) {
            states.insert(input, state(&ws.root.join(input))?);
        }
        inputs.push_str(&format!("[{input}]\n{}\n", states[input]));
    }
    digest(&ws.root, &inputs)
}

/// A checkout's commit, plus what differs from it in the working tree. Git-ignored files, such as
/// build output, do not count. Nothing is written to the repo.
pub fn state(dir: &Path) -> Result<String> {
    if !git::is_repo(dir) {
        return Ok("not cloned".to_string());
    }
    let head = git(dir, &["rev-parse", "HEAD"])?;
    let status = git(
        dir,
        &[
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
    )?;
    // Each entry is "XY <path>". Deleted files have no content to hash; the status line says enough.
    let files: Vec<&str> = status
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        .filter(|path| dir.join(path).is_file())
        .collect();
    let contents = if files.is_empty() {
        String::new()
    } else {
        let mut args = vec!["hash-object", "--"];
        args.extend(&files);
        git(dir, &args)?
    };
    Ok(format!("{head}\n{status}\n{contents}"))
}

pub fn digest(dir: &Path, text: &str) -> Result<String> {
    git::hash(dir, |input| Ok(input.write_all(text.as_bytes())?))
}

/// Where a Python package's importable code starts: `src/` if it has one, else
/// the package directory itself. Relative to the workspace root.
fn python_source_dir(ws: &Workspace, package_dir: &str) -> String {
    let src = format!("{package_dir}/src");
    if ws.root.join(&src).is_dir() {
        src
    } else {
        package_dir.to_string()
    }
}

/// The local producers' directories, ahead of whatever `PYTHONPATH` already holds.
fn python_path_value(ws: &Workspace, dirs: &[String]) -> Result<std::ffi::OsString> {
    let local = dirs.iter().map(|dir| ws.root.join(dir));
    let existing = std::env::var_os("PYTHONPATH").unwrap_or_default();
    std::env::join_paths(local.chain(std::env::split_paths(&existing)))
        .context("a path on PYTHONPATH contains a `:`")
}

/// One failing does not stop the rest. A quiet run sends each command's output to a log file and
/// prints only the end of what failed.
pub fn run(ws: &Workspace, kind: Kind, steps: &[Step], quiet: bool) -> Result<Vec<[String; 2]>> {
    let mut results = Vec::new();
    for step in steps {
        let repo = step.repo;
        let shown = step.shown.as_deref().unwrap_or_default();
        let result = match &step.command {
            None => step.skipped_as.to_string(),
            Some(_) if step.passed_before => "passed already in this state".to_string(),
            Some(_) if step.failed_before => "FAILED already in this state".to_string(),
            Some(command) => {
                let mut shell = Command::new("sh");
                shell
                    .args(["-c", command])
                    .current_dir(&step.dir)
                    .env(WORKSPACE, &ws.root);
                if !step.python_path.is_empty() {
                    shell.env("PYTHONPATH", python_path_value(ws, &step.python_path)?);
                }
                let log = kind.log(ws, repo);
                if quiet {
                    fs::create_dir_all(ws.root.join(kind.logs()))?;
                    let file = fs::File::create(&log)
                        .with_context(|| format!("cannot write {}", log.display()))?;
                    shell.stdout(file.try_clone()?).stderr(file);
                } else {
                    println!("\n== {repo}: {shown} ==");
                }
                // Timed here and nowhere else, so every real run is counted
                // and a skipped one never is.
                let (started, clock) = (snapshot::now(), Instant::now());
                let status = shell
                    .status()
                    .with_context(|| format!("cannot run {command:?} in {repo}"))?;
                let seconds = clock.elapsed().as_secs_f64();
                let result = match status.code() {
                    Some(0) => "passed".to_string(),
                    Some(code) => format!("FAILED (exit {code})"),
                    None => "FAILED (killed by a signal)".to_string(),
                };
                timings::append(
                    ws,
                    step.timed_as,
                    kind,
                    shown,
                    started,
                    seconds,
                    result == "passed",
                )?;
                if quiet && result != "passed" {
                    print_failure_tail(repo, shown, &log);
                }
                result
            }
        };
        results.push([repo.to_string(), result]);
    }
    Ok(results)
}

pub fn print_failure_tail(repo: &str, command: &str, log: &Path) {
    let output = fs::read(log).unwrap_or_default();
    let output = String::from_utf8_lossy(&output);
    let lines: Vec<&str> = output.lines().collect();
    let tail = &lines[lines.len().saturating_sub(FAILURE_TAIL_LINES)..];
    println!(
        "\n== {repo}: {command} failed; last {} of {} line(s), all in {} ==",
        tail.len(),
        lines.len(),
        log.display()
    );
    for line in tail {
        println!("{line}");
    }
}
