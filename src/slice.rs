//! `monolit slice new`: a piece of work that cuts through several repos, given a folder of its own
//! beside the clones and an entry in the manifest.
//!
//! A slice is where the work's own notes and scripts live, in the top-level repo and in none of
//! the managed ones. What goes in the folder past the two files made here is its owner's business.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::manifest::{self, MANIFEST, SLICES, Workspace};
use crate::map;
use crate::text::names;

/// Written once and never again: both files are the owner's from then on.
fn scaffold(dir: &Path, name: &str, repos: &str) -> Result<Vec<&'static str>> {
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let files = [
        (
            "README.md",
            format!(
                "# {name}\n\n\
                 What this slice is, what to read first, where the work stands and how to run \
                 it.\n\n\
                 Repos: {repos}.\n"
            ),
        ),
        (
            "CLAUDE.md",
            format!(
                "# {name}\n\n\
                 What an agent must know before working on this slice: where the product is \
                 decided, which branches the work is on, and what is settled. The workspace \
                 map points here while this is the active slice.\n"
            ),
        ),
    ];
    let mut written = Vec::new();
    for (file, text) in files {
        let path = dir.join(file);
        if path.exists() {
            continue;
        }
        fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
        written.push(file);
    }
    Ok(written)
}

pub fn new(ws: &Workspace, name: &str, repos: &[String], branch: Option<&str>) -> Result<()> {
    manifest::validate_name("slice", name)?;
    if ws.manifest.slices.contains_key(name) {
        bail!("{name} is already a slice in {MANIFEST}");
    }
    // `slices/` is a folder of the top-level repo. A clone of that name would be git-ignored there.
    if ws.manifest.repos.contains_key(SLICES) {
        bail!("a repo here is named {SLICES}, so there is no {SLICES}/ folder to put a slice in");
    }
    for repo in repos {
        ws.require(repo)?;
    }
    if let Some(branch) = branch {
        manifest::validate_branch(branch)?;
    }
    let active = ws.active_slice().map(|(active, _)| active);
    // The manifest first: if it cannot be edited, no folder is left behind for a slice that is
    // not one.
    manifest::add_slice(&ws.root, name, repos, branch, active.is_none())?;
    let listed: Vec<&str> = repos.iter().map(String::as_str).collect();
    let folder = format!("{SLICES}/{name}");
    let written = scaffold(&ws.root.join(&folder), name, &names(&listed))?;
    match written.as_slice() {
        [] => println!("added slice {name}; {folder}/ was already there and is left as it is"),
        files => println!("added slice {name}; wrote {} in {folder}/", names(files)),
    }

    match active {
        Some(active) => println!(
            "the active slice stays {active}; `slice = {}` under `[workspace]` in {MANIFEST} \
             switches, then `monolit map`",
            manifest::toml_string(name)
        ),
        None => {
            println!("{name} is the active slice: the map points agents at {folder}/CLAUDE.md");
        }
    }
    map::map(&Workspace::discover()?)
}
