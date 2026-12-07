//! `monolit hold` and `monolit release`: keep the checks off a repo while its
//! files are being changed.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::check;
use crate::manifest::Workspace;
use crate::snapshot;

/// One file per held repo, holding when the hold began, in seconds since 1970.
const HOLDS: &str = ".monolit/holds";

fn path(ws: &Workspace, repo: &str) -> PathBuf {
    ws.root.join(HOLDS).join(repo)
}

pub fn is_held(ws: &Workspace, repo: &str) -> bool {
    path(ws, repo).exists()
}

pub fn note(repo: &str) -> String {
    format!("{repo}: held, so not checked; `monolit release {repo}` when its work is done")
}

pub fn hold(ws: &Workspace, repos: &[String]) -> Result<()> {
    check::require_repos(ws, repos)?;
    fs::create_dir_all(ws.root.join(HOLDS))?;
    for repo in repos {
        if is_held(ws, repo) {
            println!("{repo} is already held");
            continue;
        }
        fs::write(path(ws, repo), snapshot::now().to_string())
            .with_context(|| format!("cannot hold {repo}"))?;
        println!("holding {repo}: its check waits for `monolit release {repo}`");
    }
    Ok(())
}

pub fn release(ws: &Workspace, repos: &[String]) -> Result<()> {
    check::require_repos(ws, repos)?;
    for repo in repos {
        match fs::remove_file(path(ws, repo)) {
            Ok(()) => println!(
                "released {repo}: it is checked at the end of the turn, or now by `monolit check {repo}`"
            ),
            Err(error) if error.kind() == ErrorKind::NotFound => println!("{repo} was not held"),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot release {repo}"));
            }
        }
    }
    Ok(())
}

pub fn lines(ws: &Workspace) -> Vec<String> {
    let now = snapshot::now();
    ws.manifest
        .repos
        .keys()
        .filter_map(|repo| {
            let since: u64 = fs::read_to_string(path(ws, repo)).ok()?.trim().parse().ok()?;
            Some(format!(
                "checks of {repo} held since {} ago: `monolit release {repo}` when its work is done",
                snapshot::age(now.saturating_sub(since))
            ))
        })
        .collect()
}
