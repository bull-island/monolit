//! Artifacts: generated files that one repo produces and others keep copies of.
//!
//! The manifest says where an artifact comes from and where its copies live:
//!
//! ```toml
//! [[artifacts]]
//! name = "openapi"
//! from = "backend"
//! command = "cargo run --quiet --bin gen-openapi"
//! copies = ["frontend/openapi.json", "py-client/openapi.json"]
//! after = { "frontend/openapi.json" = "npm run generate-client" }
//! ```
//!
//! The artifact is produced from the producer's working tree, so a copy can be
//! brought in step with a change that has not been merged, or even committed.

use std::fs;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::links::repo_of;
use crate::manifest::{ArtifactSpec, Workspace};
use crate::sync::print_table;

/// Compare every copy with what its producer generates now. Returns whether
/// every copy is in step and every artifact could be produced.
pub fn check(ws: &Workspace) -> Result<bool> {
    reconcile(ws, Mode::Check)
}

/// Rewrite every copy that differs from what its producer generates now, and
/// run the `after` command of each copy that was rewritten, or of every copy
/// with `force`. Returns whether every artifact could be produced and every
/// command passed.
pub fn update(ws: &Workspace, force: bool) -> Result<bool> {
    reconcile(ws, Mode::Update { force })
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Check,
    Update { force: bool },
}

/// How much of a producer's error fits in a table row.
const MAX_REASON_CHARS: usize = 120;
/// How much of a failing `after` command's output is printed.
const FAILURE_TAIL_LINES: usize = 20;

fn reconcile(ws: &Workspace, mode: Mode) -> Result<bool> {
    if ws.manifest.artifacts.is_empty() {
        println!("no artifacts are declared in monolit.toml");
        return Ok(true);
    }
    let mut rows = Vec::new();
    let mut stale = false;
    let mut unproduced = 0;
    // An `after` command exists and the copy is in step: generated code may still be stale.
    let mut unrun_steps = false;
    let mut failures = Vec::new();
    for artifact in &ws.manifest.artifacts {
        // One artifact that cannot be produced must not hide the state of the others.
        let produced = match produce(ws, artifact) {
            Ok(produced) => produced,
            Err(error) => {
                unproduced += 1;
                let state = format!("cannot produce: {}", short_reason(&format!("{error:#}")));
                for copy in &artifact.copies {
                    rows.push([artifact.name.clone(), copy.clone(), state.clone()]);
                }
                continue;
            }
        };
        for copy in &artifact.copies {
            let path = ws.root.join(copy);
            let current = fs::read(&path).ok();
            let in_step = current.as_ref() == Some(&produced);
            let after = artifact.after.get(copy);
            let mut state = match mode {
                _ if in_step => "in step",
                Mode::Update { .. } => {
                    fs::write(&path, &produced).with_context(|| format!("cannot write {copy}"))?;
                    "updated"
                }
                Mode::Check => {
                    stale = true;
                    if current.is_some() {
                        "out of date"
                    } else {
                        "missing"
                    }
                }
            }
            .to_string();
            match (mode, after) {
                (Mode::Update { force }, Some(command)) if force || !in_step => {
                    match run_after(ws, copy, command)? {
                        None => state.push_str(&format!("; ran `{command}`")),
                        Some((result, output)) => {
                            state.push_str(&format!("; `{command}` {result}"));
                            failures.push((copy, command, output));
                        }
                    }
                }
                (_, Some(_)) if in_step => unrun_steps = true,
                _ => {}
            }
            rows.push([artifact.name.clone(), copy.clone(), state]);
        }
    }
    print_table(["artifact", "copy", "state"], &rows);
    if stale {
        println!("run `monolit artifact update` to regenerate the copies");
    }
    if unrun_steps {
        println!(
            "copies with an `after` command are in step; if generated code looks stale, \
             run `monolit artifact update --force`"
        );
    }
    if unproduced > 0 {
        let left = if mode == Mode::Check {
            "not compared"
        } else {
            "left as they were"
        };
        println!(
            "{unproduced} artifact(s) could not be produced, so their copies were {left}; \
             fix the source in monolit.toml or in the producer, then run this again"
        );
    }
    for (copy, command, output) in &failures {
        let lines: Vec<&str> = output.lines().collect();
        let tail = &lines[lines.len().saturating_sub(FAILURE_TAIL_LINES)..];
        println!(
            "\n== {}: `{command}` failed after {copy} was written ==",
            repo_of(copy)
        );
        for line in tail {
            println!("{line}");
        }
    }
    if !failures.is_empty() {
        println!("\nfix what failed, then run `monolit artifact update --force`");
    }
    Ok(!stale && unproduced == 0 && failures.is_empty())
}

/// Run a copy's `after` command in the copy's repo. Returns `None` when it
/// passed, else how it failed and what it printed.
fn run_after(ws: &Workspace, copy: &str, command: &str) -> Result<Option<(String, String)>> {
    let repo = repo_of(copy);
    let output = Command::new("sh")
        .args(["-c", command])
        .current_dir(ws.root.join(repo))
        .output()
        .with_context(|| format!("cannot run `{command}` in {repo}/"))?;
    let result = match output.status.code() {
        Some(0) => return Ok(None),
        Some(code) => format!("FAILED (exit {code})"),
        None => "FAILED (killed by a signal)".to_string(),
    };
    let mut printed = String::from_utf8_lossy(&output.stdout).into_owned();
    printed.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(Some((result, printed)))
}

/// Copies that differ from the file they are copied from. Only artifacts
/// that are a file are looked at: comparing one is a read, where producing a
/// generated artifact runs its command. For telling without being asked.
pub fn stale_file_copies(ws: &Workspace) -> Vec<String> {
    let mut stale = Vec::new();
    for artifact in &ws.manifest.artifacts {
        let Some(path) = &artifact.path else {
            continue;
        };
        // A source that is not there yet is `artifact check`'s to explain.
        let Ok(source) = fs::read(ws.root.join(&artifact.from).join(path)) else {
            continue;
        };
        for copy in &artifact.copies {
            if fs::read(ws.root.join(copy)).ok().as_ref() != Some(&source) {
                stale.push(copy.clone());
            }
        }
    }
    stale
}

/// The first line of an error, cut to fit a table row.
fn short_reason(error: &str) -> String {
    let line = error.lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(MAX_REASON_CHARS) {
        Some((cut, _)) => format!("{}...", line[..cut].trim_end()),
        None => line.to_string(),
    }
}

/// The artifact's content, from the producer's working tree.
fn produce(ws: &Workspace, artifact: &ArtifactSpec) -> Result<Vec<u8>> {
    let dir = ws.root.join(&artifact.from);
    match (&artifact.command, &artifact.path) {
        (Some(command), _) => {
            let output = Command::new("sh")
                .args(["-c", command])
                .current_dir(&dir)
                .output()
                .with_context(|| format!("cannot run `{command}` in {}/", artifact.from))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                bail!(
                    "`{command}` failed in {}/: {}",
                    artifact.from,
                    stderr.trim()
                );
            }
            Ok(output.stdout)
        }
        (None, Some(path)) => fs::read(dir.join(path))
            .with_context(|| format!("cannot read {}/{path}", artifact.from)),
        (None, None) => bail!("it has neither `command` nor `path`"),
    }
}
