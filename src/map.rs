//! Builds the map from the commits recorded in the lock: an index block in the top-level `CLAUDE.md`
//! and a rule file per repo in `.claude/rules/`.
//!
//! Everything is read from the repos' own files, so generating it costs no model tokens.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::adr::{self, Adr};
use crate::detect::{self, RepoInfo};
use crate::feature;
use crate::git::{self, Tree};
use crate::links::{self, Packages};
use crate::manifest::{Lock, LockEntry, Mode, RepoSpec, SLICES, Workspace};
use crate::status;
use crate::text::{counted, names};

/// Bump when what is read from a decision record changes, so lists written by older versions are
/// discarded.
const CACHE_VERSION: u32 = 4;

const INDEX_START: &str = "<!-- monolit:index:start -->";
const INDEX_END: &str = "<!-- monolit:index:end -->";
const RULE_PREFIX: &str = "monolit-";

/// A repo's decision records as the last map read them, in `.monolit/cache/`.
#[derive(Default, Serialize, Deserialize)]
struct Cache {
    version: u32,
    /// The commit the records were read from.
    commit: String,
    #[serde(default)]
    adrs: Vec<Adr>,
}

struct MappedRepo<'a> {
    entry: &'a LockEntry,
    info: RepoInfo,
    packages: Packages,
    adrs: Vec<Adr>,
}

pub fn map(ws: &Workspace) -> Result<()> {
    let lock = ws.lock()?;
    let rules_dir = ws.root.join(".claude").join("rules");
    fs::create_dir_all(&rules_dir).context("cannot create .claude/rules")?;
    fs::create_dir_all(cache_dir(ws)).context("cannot create .monolit/cache")?;

    let mut mapped: BTreeMap<&str, MappedRepo> = BTreeMap::new();
    for (name, spec) in &ws.manifest.repos {
        // A repo that has never synced has no known commit to map, and one the lock names but
        // this machine hasn't cloned (a lock from another machine) has nothing to read.
        let Some(entry) = lock.repos.get(name) else {
            continue;
        };
        if !ws.root.join(name).exists() {
            continue;
        }
        let repo = map_repo(ws, name, spec, entry).with_context(|| format!("cannot map {name}"))?;
        mapped.insert(name, repo);
    }

    // A repo's connections depend on every other repo's build files, so
    // nothing is rendered until all of them have been read.
    let scanned: Vec<(&str, &Packages)> = mapped
        .iter()
        .map(|(name, repo)| (*name, &repo.packages))
        .collect();
    let links = links::resolve(&scanned);
    let artifacts = &ws.manifest.artifacts;

    let mut rows = Vec::new();
    let mut decisions = Vec::new();
    for (name, repo) in &mapped {
        let connections = links::describe_for(name, &links, artifacts);
        let default_branch = status::remote_default(&ws.root.join(name));
        fs::write(
            rules_dir.join(rule_file_name(name)),
            render_rule(name, repo, default_branch.as_deref(), &connections),
        )
        .with_context(|| format!("cannot write the rule file for {name}"))?;
        rows.push(index_row(name, &repo.info));
        decisions.extend(adr::summary(&repo.adrs).map(|summary| format!("`{name}/`: {summary}")));
    }
    remove_stale_rules(&rules_dir, &mapped.keys().copied().collect())?;
    if rows.is_empty() {
        println!("map: nothing to map yet; add repos and run `monolit sync`");
        return Ok(());
    }
    write_index(
        &ws.root,
        &rows,
        &links::describe_all(&links, artifacts),
        &decisions,
        ws.manifest.workspace.mode,
        &slice_line(ws),
    )?;
    println!("map: {}", counted(rows.len(), "repo"));
    Ok(())
}

fn map_repo<'a>(
    ws: &Workspace,
    name: &str,
    spec: &RepoSpec,
    entry: &'a LockEntry,
) -> Result<MappedRepo<'a>> {
    let mut tree = Tree::open(&ws.root.join(name), &entry.commit)?;
    let cache = Cache {
        version: CACHE_VERSION,
        commit: entry.commit.clone(),
        adrs: read_adrs(&mut tree, &load_cache(ws, name).adrs)?,
    };
    let cache_json =
        serde_json::to_string(&cache).context("cannot serialise the decision records")?;
    fs::write(cache_path(ws, name), cache_json)
        .with_context(|| format!("cannot write the decision records of {name}"))?;

    Ok(MappedRepo {
        entry,
        info: detect::detect(&mut tree, name, spec),
        packages: links::scan(&mut tree),
        adrs: cache.adrs,
    })
}

/// Each decision record at the commit; one whose blob is unchanged is taken from the last map.
fn read_adrs(tree: &mut Tree, previous: &[Adr]) -> Result<Vec<Adr>> {
    let found: Vec<(String, String)> = tree
        .files()
        .iter()
        .filter(|(path, _)| adr::folder(path).is_some())
        .map(|(path, blob)| (path.clone(), blob.clone()))
        .collect();
    let mut adrs = Vec::new();
    for (path, blob) in found {
        let known = previous
            .iter()
            .find(|adr| adr.path == path && adr.blob == blob);
        adrs.push(match known {
            Some(adr) => adr.clone(),
            None => adr::parse(
                &path,
                &blob,
                &String::from_utf8_lossy(&tree.read_blob(&blob)?),
            ),
        });
    }
    Ok(adrs)
}

/// A repo's decision records as they are now: those of the commit it was mapped at, with every one
/// that differs in the working tree read afresh.
///
/// A list from another version is an error: answering from the few files that differ would look
/// like an answer about the whole repo.
fn current_adrs(ws: &Workspace, lock: &Lock, name: &str) -> Result<Vec<Adr>> {
    let dir = ws.root.join(name);
    if !lock.repos.contains_key(name) || !git::is_repo(&dir) {
        return Ok(Vec::new());
    }
    let cache = load_cache(ws, name);
    if cache.version != CACHE_VERSION {
        bail!(
            "{name} has not been mapped by this version of monolit; run `monolit map` (or `monolit sync`) first"
        );
    }
    let changed = git::changed_since(&dir, &cache.commit).with_context(|| {
        format!(
            "cannot compare {name} with the commit it was mapped at; `monolit map` maps it again"
        )
    })?;
    let mut adrs = cache.adrs;
    for path in changed.iter().filter(|path| adr::folder(path).is_some()) {
        adrs.retain(|adr| adr.path != *path);
        if let Ok(text) = fs::read(dir.join(path)) {
            adrs.push(adr::parse(path, "", &String::from_utf8_lossy(&text)));
        }
    }
    Ok(adrs)
}

fn cache_dir(ws: &Workspace) -> PathBuf {
    ws.root.join(".monolit").join("cache")
}

fn cache_path(ws: &Workspace, name: &str) -> PathBuf {
    cache_dir(ws).join(format!("{name}.json"))
}

/// A missing, unreadable or outdated list is the same as an empty one: every record is read again.
fn load_cache(ws: &Workspace, name: &str) -> Cache {
    fs::read_to_string(cache_path(ws, name))
        .ok()
        .and_then(|text| serde_json::from_str::<Cache>(&text).ok())
        .filter(|cache| cache.version == CACHE_VERSION)
        .unwrap_or_default()
}

fn rule_file_name(name: &str) -> String {
    format!("{RULE_PREFIX}{name}.md")
}

/// A stale map misleads more than none.
fn remove_stale_rules(rules_dir: &Path, mapped: &BTreeSet<&str>) -> Result<()> {
    for entry in fs::read_dir(rules_dir)?.filter_map(|entry| entry.ok()) {
        let file_name = entry.file_name();
        let repo = file_name
            .to_str()
            .and_then(|name| name.strip_prefix(RULE_PREFIX)?.strip_suffix(".md"));
        if repo.is_some_and(|repo| !mapped.contains(repo)) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// A clone that tracks some other branch says nothing about where new work starts, so the
/// remote's default branch is named beside it.
fn git_fact(name: &str, branch: &str, default: Option<&str>) -> String {
    let default = match default {
        Some(default) if default != branch => {
            format!(" The remote's default branch is `origin/{default}`.")
        }
        _ => String::new(),
    };
    format!(
        "- Git: an independent repository; `{name}/` tracks `origin/{branch}`.{default} Run git \
         as `git -C {name} ...`; its branches, commits and pull requests are its own."
    )
}

fn render_rule(
    name: &str,
    repo: &MappedRepo,
    default_branch: Option<&str>,
    connections: &[String],
) -> String {
    let (entry, info) = (repo.entry, &repo.info);
    let mut facts = vec![
        format!("- Stack: {}", info.stack),
        git_fact(name, &entry.branch, default_branch),
    ];
    if let Some(build) = &info.build {
        facts.push(format!("- Build, from `{name}/`: `{build}`"));
    }
    if let Some(test) = &info.test {
        facts.push(format!("- Test, from `{name}/`: `{test}`"));
    }
    if !info.docs.is_empty() {
        let docs: Vec<String> = info
            .docs
            .iter()
            .map(|doc| format!("`{name}/{doc}`"))
            .collect();
        facts.push(format!("- Read first: {}", docs.join(", ")));
    }
    if let Some(summary) = adr::summary(&repo.adrs) {
        facts.push(format!(
            "- Decisions: {summary}; `monolit adrs {name}` lists them."
        ));
    }
    facts.push(format!(
        "- Mapped at upstream commit `{}`; work on a local branch since then is not reflected here.",
        git::short(&entry.commit)
    ));

    let connections = if connections.is_empty() {
        String::new()
    } else {
        let bullets: Vec<String> = connections.iter().map(|line| format!("- {line}")).collect();
        format!(
            "## Connections to other repos\n\n{}\n\n",
            bullets.join("\n")
        )
    };
    format!(
        "---\npaths:\n  - \"{name}/**\"\n  - \"{}/**/{name}/**\"\n---\n\
         <!-- Generated by `monolit map`. Do not edit: the next sync overwrites this file. -->\n\
         # `{name}/` repo map\n\n{}\n\n{}\n\n{connections}",
        feature::WORKTREES,
        info.description,
        facts.join("\n"),
    )
}

/// How to build and test a repo is in its rule file, which loads when work starts there, and not
/// here on every turn.
fn index_row(name: &str, info: &RepoInfo) -> String {
    format!(
        "| `{name}/` | {} | {} |",
        info.stack,
        info.description.replace('|', "\\|")
    )
}

/// The block's one line on the slice being worked on: which repos it is in, and where what an
/// agent must know about it is written. Empty while no slice is active.
fn slice_line(ws: &Workspace) -> String {
    let Some((name, slice)) = ws.active_slice() else {
        return String::new();
    };
    let repos: Vec<&str> = slice.repos.iter().map(String::as_str).collect();
    let branch = slice
        .branch
        .as_ref()
        .map(|branch| format!(", on `{branch}`"))
        .unwrap_or_default();
    format!(
        "- Before any work on the active slice, `{name}` ({}{branch}): read \
         `{SLICES}/{name}/CLAUDE.md`.\n",
        names(&repos)
    )
}

/// Replaces the previous block and leaves everything the user wrote around it untouched.
fn write_index(
    root: &Path,
    rows: &[String],
    connections: &[String],
    decisions: &[String],
    mode: Mode,
    slice: &str,
) -> Result<()> {
    let connections = bulleted(
        "How the repos connect (a change on one side can require a change on the other):",
        connections,
    );
    let decisions = bulleted(
        "Architecture decision records (`monolit adrs <repo>` lists them):",
        decisions,
    );
    // Text here sits in an agent's context on every turn, so there is little of
    // it: the table, the connections, and four lines, each tied to the moment
    // it applies, with a fifth while a slice is active. Everything else is in
    // `monolit --help`.
    let block = format!(
        "{INDEX_START}\n\
         ## Workspace map\n\n\
         Generated by `monolit map`; edits inside this block are overwritten.\n\n\
         Each directory below is an independent git repository with its own remote, branches \
         and pull requests, so run git inside the repo (`git -C <repo> ...`).\n\n\
         | Repo | Stack | What it is |\n\
         |---|---|---|\n\
         {}\n\n\
         {connections}{decisions}{slice}\
         - Before creating a branch or worktree: this workspace is in {} mode: {}.\n\
         - Before ending a turn that changed code: run `monolit check`, then `monolit test`; \
         they run only what the change reaches and skip what already passed. They cover each \
         clone and each worktree that differs from its upstream.\n\
         - Before starting an agent that will edit a repo: run `monolit hold <repo>`, so its \
         checks wait; when that agent has finished: `monolit release <repo>`, then \
         `monolit check <repo>`, without waiting for agents in other repos.\n\
         - After cloning or adding a repo, and whenever unsure what needs doing: run \
         `monolit next`; `monolit --help` lists the rest.\n\
         {INDEX_END}",
        rows.join("\n"),
        mode.name(),
        mode.rule()
    );
    let path = root.join("CLAUDE.md");
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let updated = match (existing.find(INDEX_START), existing.find(INDEX_END)) {
        (Some(start), Some(end)) if start < end => {
            format!(
                "{}{block}{}",
                &existing[..start],
                &existing[end + INDEX_END.len()..]
            )
        }
        _ if existing.trim().is_empty() => format!("{block}\n"),
        _ => format!("{}\n\n{block}\n", existing.trim_end()),
    };
    fs::write(&path, updated).with_context(|| format!("cannot write {}", path.display()))
}

/// The size of the generated block in the top-level `CLAUDE.md`, which is in every turn's context.
pub fn block_bytes(root: &Path) -> Option<usize> {
    let text = fs::read_to_string(root.join("CLAUDE.md")).ok()?;
    let (start, end) = (text.find(INDEX_START)?, text.find(INDEX_END)?);
    (end + INDEX_END.len()).checked_sub(start)
}

fn bulleted(intro: &str, lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let bullets: Vec<String> = lines.iter().map(|line| format!("- {line}")).collect();
    format!("{intro}\n\n{}\n\n", bullets.join("\n"))
}

/// Every decision record of the named repos, or of all of them, newest first.
pub fn adrs(ws: &Workspace, repos: &[String]) -> Result<()> {
    let lock = ws.lock()?;
    for name in repos {
        ws.require(name)?;
    }
    let mut listed = 0;
    for name in ws.manifest.repos.keys() {
        if !repos.is_empty() && !repos.contains(name) {
            continue;
        }
        let mut found = current_adrs(ws, &lock, name)?;
        adr::sort(&mut found);
        listed += found.len();
        for adr in &found {
            println!("{}", adr::describe(name, adr));
        }
    }
    if listed == 0 {
        println!(
            "no decision records found in {}; run `monolit map` if some were added since",
            adr::folder_list()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_names_the_default_branch_when_the_clone_tracks_another() {
        assert_eq!(
            git_fact("api", "main", Some("main")),
            "- Git: an independent repository; `api/` tracks `origin/main`. Run git as `git -C api ...`; its branches, commits and pull requests are its own."
        );
        assert_eq!(
            git_fact("api", "dev", Some("main")),
            "- Git: an independent repository; `api/` tracks `origin/dev`. The remote's default branch is `origin/main`. Run git as `git -C api ...`; its branches, commits and pull requests are its own."
        );
        assert!(!git_fact("api", "dev", None).contains("default branch"));
    }
}
