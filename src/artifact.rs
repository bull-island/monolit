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
//! ```
//!
//! The artifact is produced from the producer's working tree, so a copy can be
//! brought in step with a change that has not been merged, or even committed.

use std::fs;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::manifest::{ArtifactSpec, Workspace};
use crate::sync::print_table;

/// Compare every copy with what its producer generates now. Returns whether
/// every copy is in step and every artifact could be produced.
pub fn check(ws: &Workspace) -> Result<bool> {
    reconcile(ws, false)
}

/// Rewrite every copy that differs from what its producer generates now.
/// Returns whether every artifact could be produced.
pub fn update(ws: &Workspace) -> Result<bool> {
    reconcile(ws, true)
}

/// How much of a producer's error fits in a table row.
const MAX_REASON_CHARS: usize = 120;

fn reconcile(ws: &Workspace, write: bool) -> Result<bool> {
    if ws.manifest.artifacts.is_empty() {
        println!("no artifacts are declared in monolit.toml");
        return Ok(true);
    }
    let mut rows = Vec::new();
    let mut stale = false;
    let mut unproduced = 0;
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
            let state = if current.as_ref() == Some(&produced) {
                "in step"
            } else if write {
                fs::write(&path, &produced).with_context(|| format!("cannot write {copy}"))?;
                "updated"
            } else {
                stale = true;
                if current.is_some() {
                    "out of date"
                } else {
                    "missing"
                }
            };
            rows.push([artifact.name.clone(), copy.clone(), state.to_string()]);
        }
    }
    print_table(["artifact", "copy", "state"], &rows);
    if stale {
        println!("run `monolit artifact update` to regenerate the copies");
    }
    if unproduced > 0 {
        let left = if write {
            "left as they were"
        } else {
            "not compared"
        };
        println!(
            "{unproduced} artifact(s) could not be produced, so their copies were {left}; \
             fix the source in monolit.toml or in the producer, then run this again"
        );
    }
    Ok(!stale && unproduced == 0)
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
