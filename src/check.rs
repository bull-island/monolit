//! `monolit check`: each repo's own format, lint and type-check sequence.
//!
//! A check is whatever one shell command the manifest gives a repo. It is
//! never guessed: a repo without one says so. It runs through the same runner
//! as the tests (`testing`), so it is logged, timed and skipped the same way,
//! but only for the repo that changed: a check is about a repo's own files.
//!
//! A check is right when it predicts what the repo's CI will say. monolit
//! cannot prove that, so `--explain` puts the command beside what the repo
//! declares for itself, `--confirm` records that a person compared them, and
//! `status` says when what the repo declares has changed since.

use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::detect;
use crate::git::{self, git};
use crate::hold;
use crate::hook::quote;
use crate::manifest::{self, Workspace};
use crate::snapshot;
use crate::testing::{self, Kind, Outcome, Step};
use crate::timings;

/// What stands for the changed files in a check command.
pub const FILES: &str = "{files}";
/// Where each check came from and when it was confirmed, relative to the workspace root.
const KNOWN: &str = ".monolit/checks.json";
/// Where background checks keep their locks and results.
const BACKGROUND: &str = ".monolit/checks";
/// A command needs this many timed runs before it can count as slow.
const RUNS_BEFORE_SLOW: usize = 3;
/// The task and script names that say how a repo checks itself.
const DECLARING_NAMES: [&str; 4] = ["check", "lint", "typecheck", "test"];
const TASKFILES: [&str; 4] = [
    "Taskfile.yml",
    "Taskfile.yaml",
    "taskfile.yml",
    "taskfile.yaml",
];

#[derive(Default)]
pub struct Options {
    /// Show what would run, and how long it is expected to take, without running anything.
    pub dry_run: bool,
    /// Run checks even where they already passed in the repo's current state.
    pub force: bool,
    /// Keep output in log files and print only the end of what failed.
    pub quiet: bool,
    /// Do not rerun checks that already failed in the repo's current state.
    pub skip_known_failures: bool,
}

// ---- Running ----

/// The files a repo's checkout changes against the point where it left
/// upstream, plus its untracked files: what a check of "the changed files"
/// should be handed. Deleted files are left out; there is nothing to check.
fn changed_files(ws: &Workspace, repo: &str) -> Result<Vec<String>> {
    let dir = ws.root.join(repo);
    let upstream = format!("origin/{}", ws.tracked_branch(&ws.lock()?, repo)?);
    let base = git(&dir, &["merge-base", "HEAD", &upstream]).unwrap_or(upstream);
    Ok(git::changed_since(&dir, &base)?
        .into_iter()
        .filter(|path| dir.join(path).is_file())
        .collect())
}

/// Identifies everything a check's result depends on: the command and the
/// repo's content.
fn fingerprint(ws: &Workspace, repo: &str, command: &str) -> Result<String> {
    let state = testing::state(&ws.root.join(repo))?;
    testing::digest(&ws.root, &format!("check={command}\n{state}"))
}

pub fn require_repos(ws: &Workspace, repos: &[String]) -> Result<()> {
    for repo in repos {
        if !ws.manifest.repos.contains_key(repo) {
            bail!("{repo} is not a repo in this workspace");
        }
        if !git::is_repo(&ws.root.join(repo)) {
            bail!("{repo} is not cloned; run `monolit sync {repo}`");
        }
    }
    Ok(())
}

/// Run the check of each named repo, or of every repo with local changes that
/// is not held. A repo whose check already passed in its current state is
/// skipped unless `options.force`.
pub fn check(ws: &Workspace, repos: &[String], options: &Options) -> Result<Outcome> {
    require_repos(ws, repos)?;
    let mut notes = Vec::new();
    let selected: BTreeMap<String, String> = if repos.is_empty() {
        let (held, free): (BTreeMap<_, _>, BTreeMap<_, _>) = testing::local_changes(ws)?
            .into_iter()
            .partition(|(repo, _)| hold::is_held(ws, repo));
        notes.extend(held.keys().map(|repo| hold::note(repo)));
        free
    } else {
        repos
            .iter()
            .map(|repo| (repo.clone(), "named".to_string()))
            .collect()
    };
    if selected.is_empty() {
        if notes.is_empty() {
            println!("no repo has local commits or edits; nothing to check");
        }
        for note in &notes {
            println!("{note}");
        }
        return Ok(Outcome::Passed);
    }

    let mut record = testing::read_record(ws, Kind::Check);
    let mut steps = Vec::new();
    for (repo, why) in &selected {
        let configured = ws.manifest.repos[repo].check.as_ref();
        let mut idle = "no check configured";
        let command = match configured {
            None => {
                notes.push(format!(
                    "{repo}: no check configured; `monolit check --explain {repo}` shows what the repo declares for itself"
                ));
                None
            }
            Some(command) if command.contains(FILES) => {
                // Quoted here, once, so no caller has to get a file list past a shell.
                let files: Vec<String> = changed_files(ws, repo)?
                    .iter()
                    .map(|file| quote(file))
                    .collect();
                idle = "nothing: no changed files";
                (!files.is_empty()).then(|| command.replace(FILES, &files.join(" ")))
            }
            Some(command) => Some(command.clone()),
        };
        let fingerprint = fingerprint(ws, repo, configured.map_or("", String::as_str))?;
        let seen = |runs: &BTreeMap<String, String>| {
            command.is_some() && runs.get(repo) == Some(&fingerprint)
        };
        steps.push(Step {
            repo,
            why: why.clone(),
            shown: command.as_ref().and(configured.cloned()),
            passed_before: !options.force && seen(&record.passed),
            failed_before: options.skip_known_failures && seen(&record.failed),
            command,
            planned_as: idle,
            skipped_as: idle,
            fingerprint,
            python_path: Vec::new(),
        });
    }
    if !options.quiet {
        testing::print_plan(ws, Kind::Check, &steps, options.dry_run);
        for note in &notes {
            println!("{note}");
        }
    }
    if options.dry_run {
        return Ok(Outcome::Passed);
    }
    let results = testing::run(ws, Kind::Check, &steps, options.quiet)?;
    testing::conclude(ws, Kind::Check, &steps, &results, &mut record)
}

// ---- Knowing the check is the right one ----

/// Where each repo's check came from, and when a person last confirmed it.
#[derive(Default, Serialize, Deserialize)]
struct Known {
    #[serde(default)]
    repos: BTreeMap<String, Provenance>,
}

#[derive(Default, Serialize, Deserialize)]
struct Provenance {
    /// The suggestion that was accepted, if the command came from one.
    accepted: Option<Accepted>,
    confirmed: Option<Confirmed>,
}

#[derive(Serialize, Deserialize)]
struct Accepted {
    command: String,
    /// Seconds since 1970.
    at: u64,
}

#[derive(Serialize, Deserialize)]
struct Confirmed {
    command: String,
    at: u64,
    /// A hash of what the repo declared for itself at the time.
    declared: String,
}

fn read_known(ws: &Workspace) -> Known {
    fs::read_to_string(ws.root.join(KNOWN))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_known(ws: &Workspace, known: &Known) -> Result<()> {
    fs::create_dir_all(ws.root.join(".monolit"))?;
    fs::write(
        ws.root.join(KNOWN),
        serde_json::to_string_pretty(known)? + "\n",
    )
    .with_context(|| format!("cannot write {KNOWN}"))
}

fn date(epoch: u64) -> String {
    snapshot::readable(epoch)[..10].to_string()
}

/// What a repo says about how it checks itself: the lines to show a person,
/// and a hash of the files they come from.
struct Declared {
    lines: Vec<[String; 2]>,
    hash: String,
}

fn declared(dir: &Path) -> Declared {
    let mut lines = Vec::new();
    let mut hashed = String::new();
    let mut take = |name: &str, content: &str| hashed.push_str(&format!("{name}\0{content}\0"));

    let mut workflows: Vec<PathBuf> = fs::read_dir(dir.join(".github/workflows"))
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            matches!(
                path.extension().and_then(|extension| extension.to_str()),
                Some("yml" | "yaml")
            )
        })
        .collect();
    workflows.sort();
    for path in workflows {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let name = format!(
            ".github/workflows/{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        );
        take(&name, &text);
        for step in run_steps(&text) {
            lines.push([name.clone(), format!("run: {step}")]);
        }
    }

    const PRE_COMMIT: &str = ".pre-commit-config.yaml";
    if let Ok(text) = fs::read_to_string(dir.join(PRE_COMMIT)) {
        take(PRE_COMMIT, &text);
        let hooks = hook_ids(&text);
        if !hooks.is_empty() {
            lines.push([
                PRE_COMMIT.to_string(),
                format!("hooks: {}", hooks.join(", ")),
            ]);
        }
    }

    if let Some((name, text)) = TASKFILES
        .iter()
        .find_map(|name| Some((*name, fs::read_to_string(dir.join(name)).ok()?)))
    {
        take(name, &text);
        let tasks = detect::task_names(&text);
        for task in DECLARING_NAMES.iter().filter(|task| tasks.contains(**task)) {
            lines.push([name.to_string(), format!("task {task}")]);
        }
    }

    if let Some(scripts) = package_scripts(dir) {
        // Only the scripts: a version bump is not a change to how the repo checks itself.
        take("package.json scripts", &scripts.to_string());
        for name in DECLARING_NAMES {
            if let Some(script) = scripts[name].as_str() {
                lines.push([
                    "package.json".to_string(),
                    format!("script {name}: {script}"),
                ]);
            }
        }
    }
    Declared {
        lines,
        hash: timings::stable_hash(&hashed),
    }
}

fn package_scripts(dir: &Path) -> Option<serde_json::Value> {
    let text = fs::read_to_string(dir.join("package.json")).ok()?;
    let package: serde_json::Value = serde_json::from_str(&text).ok()?;
    package
        .get("scripts")
        .filter(|scripts| scripts.is_object())
        .cloned()
}

/// The commands of a CI workflow's `run:` steps, one per line of each step.
/// Read as text, so it needs no YAML parser and never fails.
fn run_steps(workflow: &str) -> Vec<String> {
    let mut steps = Vec::new();
    let mut lines = workflow.lines().peekable();
    while let Some(line) = lines.next() {
        let content = line.trim_start();
        let key = content.strip_prefix("- ").unwrap_or(content);
        let Some(value) = key.strip_prefix("run:") else {
            continue;
        };
        let value = value.trim();
        if !value.is_empty() && !value.starts_with(['|', '>']) {
            steps.push(value.trim_matches(['"', '\'']).to_string());
            continue;
        }
        // A block: every following line indented deeper than the key.
        let indent = line.len() - key.len();
        while let Some(next) = lines.peek() {
            let depth = next.len() - next.trim_start().len();
            if !next.trim().is_empty() && depth <= indent {
                break;
            }
            if !next.trim().is_empty() {
                steps.push(next.trim().to_string());
            }
            lines.next();
        }
    }
    steps
}

/// The ids of the hooks in a pre-commit configuration.
fn hook_ids(config: &str) -> Vec<String> {
    config
        .lines()
        .filter_map(|line| line.trim().strip_prefix("- id:"))
        .map(|id| id.trim().trim_matches(['"', '\'']).to_string())
        .collect()
}

/// A check the repo's own files point to, and what in them points to it.
/// Offered to a person; never used unasked.
fn suggestion(dir: &Path) -> Option<(String, String)> {
    let taskfile = TASKFILES
        .iter()
        .find_map(|name| Some((*name, fs::read_to_string(dir.join(name)).ok()?)));
    if let Some((name, text)) = taskfile {
        let tasks = detect::task_names(&text);
        if let Some(task) = ["check", "lint"].iter().find(|task| tasks.contains(**task)) {
            return Some((
                format!("task {task}"),
                format!("the `{task}` task in {name}"),
            ));
        }
    }
    let scripts = package_scripts(dir)?;
    let script = ["check", "lint"]
        .into_iter()
        .find(|name| scripts[*name].is_string())?;
    let manager = [
        ("bun", "bun.lock"),
        ("bun", "bun.lockb"),
        ("pnpm", "pnpm-lock.yaml"),
        ("yarn", "yarn.lock"),
    ]
    .iter()
    .find(|(_, lockfile)| dir.join(lockfile).exists())
    .map_or("npm", |(manager, _)| manager);
    Some((
        format!("{manager} run {script}"),
        format!("the `{script}` script in package.json"),
    ))
}

/// `monolit check --explain [repo...]`: each repo's check beside what the repo
/// declares for itself, for a person to compare.
pub fn explain(ws: &Workspace, repos: &[String]) -> Result<()> {
    require_repos(ws, repos)?;
    let known = read_known(ws);
    let names: Vec<&String> = ws
        .manifest
        .repos
        .keys()
        .filter(|name| repos.is_empty() || repos.contains(name))
        .filter(|name| git::is_repo(&ws.root.join(name)))
        .collect();
    for (index, repo) in names.into_iter().enumerate() {
        if index > 0 {
            println!();
        }
        let dir = ws.root.join(repo);
        let declared = declared(&dir);
        let provenance = known.repos.get(repo);
        println!("{repo}");
        match &ws.manifest.repos[repo].check {
            Some(command) => {
                let accepted = provenance
                    .and_then(|provenance| provenance.accepted.as_ref())
                    .filter(|accepted| &accepted.command == command);
                match accepted {
                    Some(accepted) => println!(
                        "  check: `{command}`, accepted from a suggestion on {}",
                        date(accepted.at)
                    ),
                    None => println!("  check: `{command}`, written in monolit.toml"),
                }
                let confirmed = provenance
                    .and_then(|provenance| provenance.confirmed.as_ref())
                    .filter(|confirmed| &confirmed.command == command);
                match confirmed {
                    Some(confirmed) if confirmed.declared == declared.hash => {
                        println!("  confirmed: on {}", date(confirmed.at));
                    }
                    Some(confirmed) => println!(
                        "  confirmed: on {}, but what the repo declares has changed since; \
                         compare again, then `monolit check --confirm {repo}`",
                        date(confirmed.at)
                    ),
                    None => println!(
                        "  confirmed: no; once the check covers what the repo declares, \
                         `monolit check --confirm {repo}`"
                    ),
                }
            }
            None => match suggestion(&dir) {
                Some((command, why)) => println!(
                    "  check: none configured; suggested: `{command}` ({why}); \
                     `monolit check --accept {repo}` writes it to monolit.toml"
                ),
                None => println!(
                    "  check: none configured, and nothing in the repo suggests one; \
                     set `check` for it in monolit.toml"
                ),
            },
        }
        if declared.lines.is_empty() {
            println!(
                "  the repo declares nothing monolit reads: no CI workflow, pre-commit hooks, \
                 Taskfile or package scripts"
            );
            continue;
        }
        println!("  the repo declares:");
        let width = declared
            .lines
            .iter()
            .map(|[file, _]| file.len())
            .max()
            .unwrap_or(0);
        for [file, what] in &declared.lines {
            println!("    {file:width$}  {what}");
        }
    }
    Ok(())
}

/// `monolit check --accept <repo>`: write the suggested check into the manifest.
pub fn accept(ws: &Workspace, repos: &[String]) -> Result<()> {
    require_named(repos, "--accept")?;
    require_repos(ws, repos)?;
    let mut known = read_known(ws);
    for repo in repos {
        if let Some(command) = &ws.manifest.repos[repo].check {
            bail!("{repo} already has a check, `{command}`; change it in monolit.toml");
        }
        let Some((command, why)) = suggestion(&ws.root.join(repo)) else {
            bail!("nothing in {repo} suggests a check; set `check` for it in monolit.toml");
        };
        manifest::set_repo_key(&ws.root, repo, "check", &command)?;
        known.repos.entry(repo.clone()).or_default().accepted = Some(Accepted {
            command: command.clone(),
            at: snapshot::now(),
        });
        println!(
            "{repo}: check = `{command}` ({why}) written to monolit.toml; \
             `monolit check {repo}` runs it, `monolit check --explain {repo}` compares it with the repo's CI"
        );
    }
    write_known(ws, &known)
}

/// `monolit check --confirm <repo>`: a person has compared the check with
/// what the repo declares, and it covers it.
pub fn confirm(ws: &Workspace, repos: &[String]) -> Result<()> {
    require_named(repos, "--confirm")?;
    require_repos(ws, repos)?;
    let mut known = read_known(ws);
    for repo in repos {
        let Some(command) = &ws.manifest.repos[repo].check else {
            bail!(
                "{repo} has no check to confirm; `monolit check --explain {repo}` shows what to base one on"
            );
        };
        known.repos.entry(repo.clone()).or_default().confirmed = Some(Confirmed {
            command: command.clone(),
            at: snapshot::now(),
            declared: declared(&ws.root.join(repo)).hash,
        });
        println!(
            "{repo}: `{command}` confirmed against what the repo declares today; \
             `monolit status` will say when its CI workflows, pre-commit hooks, Taskfile or package scripts change"
        );
    }
    write_known(ws, &known)
}

fn require_named(repos: &[String], flag: &str) -> Result<()> {
    if repos.is_empty() {
        bail!("name the repo: `monolit check {flag} <repo>`");
    }
    Ok(())
}

/// One line per repo whose check was confirmed against files that have since changed.
pub fn outdated_confirmations(ws: &Workspace) -> Vec<String> {
    let known = read_known(ws);
    let mut lines = Vec::new();
    for (repo, spec) in &ws.manifest.repos {
        let confirmed = known
            .repos
            .get(repo)
            .and_then(|provenance| provenance.confirmed.as_ref())
            .filter(|confirmed| Some(&confirmed.command) == spec.check.as_ref());
        let dir = ws.root.join(repo);
        if let Some(confirmed) = confirmed
            && git::is_repo(&dir)
            && declared(&dir).hash != confirmed.declared
        {
            lines.push(format!(
                "check for {repo} was confirmed against an older CI setup; run `monolit check --explain {repo}`"
            ));
        }
    }
    lines
}

// ---- After every turn, and in the background ----

/// A check that runs outside any turn, because it takes too long to hold one.
#[derive(Serialize, Deserialize)]
struct Background {
    /// Seconds since 1970.
    started: u64,
    finished: Option<u64>,
    fingerprint: String,
    passed: Option<bool>,
    /// The result has been handed to Claude; it is handed over once.
    reported: bool,
}

fn background_path(ws: &Workspace, repo: &str, extension: &str) -> PathBuf {
    ws.root.join(BACKGROUND).join(format!("{repo}.{extension}"))
}

fn read_background(ws: &Workspace, repo: &str) -> Option<Background> {
    let text = fs::read_to_string(background_path(ws, repo, "json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_background(ws: &Workspace, repo: &str, state: &Background) -> Result<()> {
    fs::create_dir_all(ws.root.join(BACKGROUND))?;
    fs::write(
        background_path(ws, repo, "json"),
        serde_json::to_string_pretty(state)? + "\n",
    )
    .with_context(|| format!("cannot record the check of {repo}"))
}

/// Whether a background check of the repo is running: it holds the repo's lock
/// for as long as it lives, and the operating system lets go of it if it dies.
fn is_running(ws: &Workspace, repo: &str) -> bool {
    File::open(background_path(ws, repo, "lock"))
        .is_ok_and(|lock| matches!(lock.try_lock(), Err(TryLockError::WouldBlock)))
}

/// Whether the repo's check usually takes too long to run inside a turn.
/// Until it has been timed a few times it counts as fast.
fn is_slow(ws: &Workspace, repo: &str, command: &str) -> bool {
    let limit = ws.manifest.checks.slow_after_seconds as f64;
    timings::typical(ws, repo, Kind::Check, command)
        .is_some_and(|(runs, median)| runs >= RUNS_BEFORE_SLOW && median > limit)
}

/// What the after-turn hook runs. For each repo with local changes that is not
/// held: a fast check runs now, and a new failure blocks the stop once. A slow check is
/// started in the background and never holds the turn; its result blocks the
/// stop once, at the end of the first turn after it finishes.
pub fn hook(ws: &Workspace) -> Result<ExitCode> {
    let record = testing::read_record(ws, Kind::Check);
    let mut failed = false;
    let mut fast = Vec::new();
    for repo in testing::local_changes(ws)?.into_keys() {
        let Some(command) = &ws.manifest.repos[&repo].check else {
            continue;
        };
        if hold::is_held(ws, &repo) {
            continue;
        }
        if let Some(mut state) = read_background(ws, &repo)
            && state.finished.is_some()
            && !state.reported
        {
            state.reported = true;
            write_background(ws, &repo, &state)?;
            if state.passed == Some(false) {
                testing::print_failure_tail(&repo, command, &Kind::Check.log(ws, &repo));
                failed = true;
            }
        }
        if !is_slow(ws, &repo, command) {
            fast.push(repo);
            continue;
        }
        let fingerprint = fingerprint(ws, &repo, command)?;
        let known = |runs: &BTreeMap<String, String>| runs.get(&repo) == Some(&fingerprint);
        if known(&record.passed) || known(&record.failed) {
            continue;
        }
        if is_running(ws, &repo) {
            // One follow-up run covers every change that arrives meanwhile.
            fs::write(background_path(ws, &repo, "pending"), "")?;
        } else {
            start_background(ws, &repo)?;
        }
    }
    if !fast.is_empty() {
        let options = Options {
            quiet: true,
            skip_known_failures: true,
            ..Options::default()
        };
        failed |= check(ws, &fast, &options)? == Outcome::Failed;
    }
    if !failed {
        return Ok(ExitCode::SUCCESS);
    }
    println!(
        "\nmonolit ran the checks of the repos this change touches and some failed. \
         Fix them, or tell the user why they cannot be fixed now."
    );
    Ok(ExitCode::from(2))
}

/// Start `monolit hook background-check <repo>` so that it outlives this
/// process, and the turn and session that started it.
fn start_background(ws: &Workspace, repo: &str) -> Result<()> {
    let exe = std::env::current_exe().context("cannot tell where monolit is installed")?;
    fs::create_dir_all(ws.root.join(BACKGROUND))?;
    let output = File::create(background_path(ws, repo, "out"))?;
    Command::new(exe)
        .current_dir(&ws.root)
        .args(["hook", "background-check", repo])
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        // A group of its own, so a signal meant for the hook does not reach it.
        .process_group(0)
        .spawn()
        .with_context(|| format!("cannot start the check of {repo} in the background"))?;
    Ok(())
}

/// What a background check runs: the repo's check, to completion, and once
/// more if the repo changed while it ran and a turn ended meanwhile. One runs
/// per repo at a time. It is never timed out and never killed by monolit.
pub fn background(ws: &Workspace, repo: &str) -> Result<()> {
    require_repos(ws, std::slice::from_ref(&repo.to_string()))?;
    let Some(command) = &ws.manifest.repos[repo].check else {
        return Ok(());
    };
    fs::create_dir_all(ws.root.join(BACKGROUND))?;
    let lock = File::create(background_path(ws, repo, "lock"))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    let pending = background_path(ws, repo, "pending");
    loop {
        let _ = fs::remove_file(&pending);
        let checked = fingerprint(ws, repo, command)?;
        let mut state = Background {
            started: snapshot::now(),
            finished: None,
            fingerprint: checked.clone(),
            passed: None,
            reported: false,
        };
        write_background(ws, repo, &state)?;
        let options = Options {
            quiet: true,
            ..Options::default()
        };
        let outcome = check(ws, &[repo.to_string()], &options);
        state.finished = Some(snapshot::now());
        state.passed = Some(matches!(outcome, Ok(Outcome::Passed)));
        write_background(ws, repo, &state)?;
        outcome?;
        if !pending.exists() || fingerprint(ws, repo, command)? == checked {
            let _ = fs::remove_file(&pending);
            return Ok(());
        }
    }
}

/// What is going on in the background, one line per repo with something to say:
/// a check that is running, or one that failed and has not been handed to Claude yet.
pub fn background_lines(ws: &Workspace) -> Vec<String> {
    let now = snapshot::now();
    let mut lines = Vec::new();
    for repo in ws.manifest.repos.keys() {
        let Some(state) = read_background(ws, repo) else {
            continue;
        };
        match state.finished {
            None if is_running(ws, repo) => lines.push(format!(
                "check of {repo} running since {} ago",
                snapshot::age(now.saturating_sub(state.started))
            )),
            Some(finished) if state.passed == Some(false) && !state.reported => {
                lines.push(format!(
                    "check of {repo} failed {} ago; its output is in {}",
                    snapshot::age(now.saturating_sub(finished)),
                    Kind::Check.log(ws, repo).display()
                ));
            }
            _ => {}
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_steps_are_read_from_one_line_and_block_forms() {
        let workflow = "\
jobs:
  lint:
    steps:
      - uses: actions/checkout@v4
      - name: Format
        run: cargo fmt --check
      - run: |
          cargo clippy -- -D warnings

          cargo test
      - name: Docs
        run: >-
          cargo doc
        env:
          RUSTDOCFLAGS: -D warnings
      - run: \"echo done\"
";
        assert_eq!(
            run_steps(workflow),
            [
                "cargo fmt --check",
                "cargo clippy -- -D warnings",
                "cargo test",
                "cargo doc",
                "echo done",
            ]
        );
    }

    #[test]
    fn pre_commit_hooks_are_listed_by_id() {
        let config = "repos:\n  - repo: https://example.invalid/ruff\n    hooks:\n      - id: ruff\n      - id: 'ruff-format'\n";
        assert_eq!(hook_ids(config), ["ruff", "ruff-format"]);
    }
}
