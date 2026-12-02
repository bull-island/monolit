//! `monolit test`: run only the tests a local change can affect.
//!
//! monolit chooses which repos to test; what runs inside each one is that
//! repo's own test command, so a selective runner such as pytest-testmon can
//! narrow it further.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::detect;
use crate::git::{self, Tree, git};
use crate::links::{self, Ecosystem};
use crate::manifest::Workspace;
use crate::sync::print_table;

/// Test the repos with local changes, or `seeds` when given, and every repo
/// downstream of them, producers first. Returns whether every test command passed.
pub fn test(ws: &Workspace, seeds: &[String], dry_run: bool) -> Result<bool> {
    let changed = if seeds.is_empty() {
        local_changes(ws)?
    } else {
        named(ws, seeds)?
    };
    if changed.is_empty() {
        println!("no repo has local commits or edits; nothing to test");
        return Ok(true);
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
    let selected = downstream(changed.keys().map(String::as_str), &edges);
    let unordered: Vec<&str> = selected.iter().copied().collect();
    let order = links::merge_order(&unordered, &links, artifacts)
        .unwrap_or_else(|| unordered.iter().map(|repo| repo.to_string()).collect());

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
        steps.push((repo.as_str(), why, test_command(ws, repo)?));
    }
    let rows: Vec<[String; 3]> = steps
        .iter()
        .map(|(repo, why, command)| {
            let runs = command.clone().unwrap_or_else(|| "-".to_string());
            [repo.to_string(), why.clone(), runs]
        })
        .collect();
    print_table(["repo", "why", "runs"], &rows);

    // A consumer's tests only see a local change in its producer when the two are linked.
    let mut notes = BTreeSet::new();
    let mut needs_link = false;
    for link in &links {
        if !selected.contains(link.consumer.as_str()) || !selected.contains(link.producer.as_str())
        {
            continue;
        }
        if link.dependency.ecosystem == Ecosystem::Cargo {
            needs_link = true;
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
    for (repo, _, command) in &steps {
        if command.is_none() {
            notes.insert(format!(
                "{repo}: no test command found; set `test` for it in monolit.toml"
            ));
        }
    }
    for note in &notes {
        println!("{note}");
    }
    let link_for_run = needs_link && !links::is_linked(ws);
    if dry_run {
        if link_for_run {
            println!("local linking would be turned on for the run");
        }
        return Ok(true);
    }

    if link_for_run {
        println!();
        links::link(ws)?;
    }
    let results = run(ws, &steps);
    if link_for_run {
        links::unlink(ws)?;
    }
    let results = results?;
    println!();
    print_table(["repo", "result"], &results);
    Ok(results
        .iter()
        .all(|[_, result]| !result.starts_with("FAILED")))
}

/// Repos whose checkout differs from upstream, with what differs.
fn local_changes(ws: &Workspace) -> Result<BTreeMap<String, String>> {
    let lock = ws.lock()?;
    let mut changed = BTreeMap::new();
    for name in ws.manifest.repos.keys() {
        let dir = ws.root.join(name);
        if !git::is_repo(&dir) {
            continue;
        }
        let upstream = format!("origin/{}", ws.tracked_branch(&lock, name)?);
        let (ahead, _) = git::ahead_behind(&dir, &upstream)?;
        let mut parts = Vec::new();
        if ahead > 0 {
            parts.push(format!("{ahead} local commit(s)"));
        }
        // Unlike `git::is_dirty`, a new file not yet added counts: it can change what the tests do.
        if !git(&dir, &["status", "--porcelain"])?.is_empty() {
            parts.push("uncommitted changes".to_string());
        }
        if !parts.is_empty() {
            changed.insert(name.clone(), parts.join(", "));
        }
    }
    Ok(changed)
}

fn named(ws: &Workspace, seeds: &[String]) -> Result<BTreeMap<String, String>> {
    let mut changed = BTreeMap::new();
    for seed in seeds {
        if !ws.manifest.repos.contains_key(seed) {
            bail!("{seed} is not a repo in this workspace");
        }
        changed.insert(seed.clone(), "named".to_string());
    }
    Ok(changed)
}

/// `changed` and every repo that depends on one of them, however indirectly.
/// Each edge is (producer, consumer).
fn downstream<'a>(
    changed: impl Iterator<Item = &'a str>,
    edges: &BTreeSet<(&'a str, &'a str)>,
) -> BTreeSet<&'a str> {
    let mut selected: BTreeSet<&str> = changed.collect();
    loop {
        let before = selected.len();
        for (producer, consumer) in edges {
            if selected.contains(producer) {
                selected.insert(consumer);
            }
        }
        if selected.len() == before {
            return selected;
        }
    }
}

/// The repo's test command: the manifest's `test`, else what its build files imply.
fn test_command(ws: &Workspace, repo: &str) -> Result<Option<String>> {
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

/// Run each step's command in its repo. One failing does not stop the rest.
fn run(ws: &Workspace, steps: &[(&str, String, Option<String>)]) -> Result<Vec<[String; 2]>> {
    let mut results = Vec::new();
    for (repo, _, command) in steps {
        let result = match command {
            None => "skipped".to_string(),
            Some(command) => {
                println!("\n== {repo}: {command} ==");
                let status = Command::new("sh")
                    .args(["-c", command])
                    .current_dir(ws.root.join(repo))
                    .status()
                    .with_context(|| format!("cannot run {command:?} in {repo}"))?;
                match status.code() {
                    Some(0) => "passed".to_string(),
                    Some(code) => format!("FAILED (exit {code})"),
                    None => "FAILED (killed by a signal)".to_string(),
                }
            }
        };
        results.push([repo.to_string(), result]);
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downstream_follows_dependencies_through_several_steps() {
        let edges = BTreeSet::from([("lib", "api"), ("api", "web"), ("other", "tool")]);
        assert_eq!(
            downstream(["lib"].into_iter(), &edges),
            BTreeSet::from(["api", "lib", "web"])
        );
        assert_eq!(
            downstream(["web"].into_iter(), &edges),
            BTreeSet::from(["web"])
        );
    }
}
