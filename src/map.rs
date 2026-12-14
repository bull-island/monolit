//! Builds the code map from the commits recorded in the lock: an index block in the top-level
//! `CLAUDE.md`, a rule file per repo in `.claude/rules/`, and a symbol cache in `.monolit/`.
//!
//! Everything is derived by parsing, so generating it costs no model tokens, and symbols are cached
//! by blob hash, so only changed files are parsed again.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::adr::{self, Adr};
use crate::detect::{self, RepoInfo};
use crate::git::{self, Tree};
use crate::links::{self, Packages};
use crate::manifest::{Lock, LockEntry, Mode, RepoSpec, Workspace};
use crate::people::{self, Contributor};
use crate::status;
use crate::symbols::{self, Parsed, Symbol};
use crate::text::{counted, counted_as};

/// Bump when what is extracted from a file changes, so caches written by older versions are discarded.
const CACHE_VERSION: u32 = 4;
/// Larger files are almost always generated or vendored; they are listed but not parsed.
const MAX_SOURCE_BYTES: usize = 512 * 1024;
/// Roughly 2,000 tokens of layout per repo.
const LAYOUT_BUDGET_LINES: usize = 150;
const NAMES_PER_FILE: usize = 8;
const NAMES_PER_DIR: usize = 10;
const MAX_FIND_RESULTS: usize = 40;

const INDEX_START: &str = "<!-- monolit:index:start -->";
const INDEX_END: &str = "<!-- monolit:index:end -->";
const RULE_PREFIX: &str = "monolit-";

#[derive(Default, Serialize, Deserialize)]
struct Cache {
    version: u32,
    /// The commit the files were read from.
    commit: String,
    files: BTreeMap<String, CachedFile>,
    #[serde(default)]
    adrs: Vec<Adr>,
}

#[derive(Clone, Serialize, Deserialize)]
struct CachedFile {
    blob: String,
    #[serde(flatten)]
    parsed: Parsed,
}

struct MappedRepo<'a> {
    entry: &'a LockEntry,
    info: RepoInfo,
    /// Path to blob hash.
    files: BTreeMap<String, String>,
    cache: Cache,
    packages: Packages,
    people: Vec<Contributor>,
    parsed: usize,
    reused: usize,
}

/// A rule file lists its repo's files and definitions only when the manifest asks: text that sits
/// in an agent's context every turn costs more than it saves.
pub fn map(ws: &Workspace) -> Result<()> {
    let layout = ws.manifest.map.layout;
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
            render_rule(name, repo, default_branch.as_deref(), &connections, layout),
        )
        .with_context(|| format!("cannot write the rule file for {name}"))?;
        rows.push(index_row(name, &repo.info));
        decisions
            .extend(adr::summary(&repo.cache.adrs).map(|summary| format!("`{name}/`: {summary}")));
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
    )?;
    let parsed: usize = mapped.values().map(|repo| repo.parsed).sum();
    let reused: usize = mapped.values().map(|repo| repo.reused).sum();
    println!(
        "map: {} repos, {parsed} files parsed, {reused} unchanged",
        rows.len()
    );
    Ok(())
}

fn map_repo<'a>(
    ws: &Workspace,
    name: &str,
    spec: &RepoSpec,
    entry: &'a LockEntry,
) -> Result<MappedRepo<'a>> {
    let dir = ws.root.join(name);
    let mut tree = Tree::open(&dir, &entry.commit)?;
    let previous = load_cache(ws, name);
    let mut cache = Cache {
        version: CACHE_VERSION,
        commit: entry.commit.clone(),
        files: BTreeMap::new(),
        adrs: Vec::new(),
    };
    let (mut parsed, mut reused) = (0, 0);

    let sources: Vec<(String, String)> = tree
        .files()
        .iter()
        .filter(|(path, _)| symbols::supported(path))
        .map(|(path, blob)| (path.clone(), blob.clone()))
        .collect();
    for (path, blob) in sources {
        let file = match previous.files.get(&path) {
            Some(cached) if cached.blob == blob => {
                reused += 1;
                cached.clone()
            }
            _ => {
                parsed += 1;
                let parsed = parse(&path, &tree.read_blob(&blob)?);
                CachedFile { blob, parsed }
            }
        };
        cache.files.insert(path, file);
    }
    cache.adrs = read_adrs(&mut tree, &previous.adrs)?;
    let cache_json = serde_json::to_string(&cache).context("cannot serialise the symbol cache")?;
    fs::write(cache_path(ws, name), cache_json)
        .with_context(|| format!("cannot write the symbol cache for {name}"))?;

    Ok(MappedRepo {
        entry,
        info: detect::detect(&mut tree, name, spec),
        packages: links::scan(&mut tree),
        people: people::contributors(&dir, &entry.commit, &ws.root.join(&ws.manifest.map.mailmap))?,
        files: tree.files().clone(),
        cache,
        parsed,
        reused,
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

fn parse(path: &str, source: &[u8]) -> Parsed {
    if source.len() > MAX_SOURCE_BYTES {
        return Parsed::default();
    }
    symbols::extract(path, source)
}

/// A repo's source files as they are now: the index of the commit it was mapped at, with every file
/// that differs in the working tree parsed afresh.
///
/// An index from another version is an error: answering from the few files that differ would look
/// like an answer about the whole repo. The working tree is read at `dir`: the clone or one of its
/// linked worktrees.
pub fn current(
    ws: &Workspace,
    lock: &Lock,
    name: &str,
    dir: &Path,
) -> Result<BTreeMap<String, Parsed>> {
    Ok(cache_in(ws, lock, name, dir)?
        .files
        .into_iter()
        .map(|(path, file)| (path, file.parsed))
        .collect())
}

fn current_cache(ws: &Workspace, lock: &Lock, name: &str) -> Result<Cache> {
    cache_in(ws, lock, name, &ws.root.join(name))
}

fn cache_in(ws: &Workspace, lock: &Lock, name: &str, dir: &Path) -> Result<Cache> {
    if !lock.repos.contains_key(name) || !git::is_repo(dir) {
        return Ok(Cache::default());
    }
    let mut cache = load_cache(ws, name);
    if cache.version != CACHE_VERSION {
        bail!(
            "the symbol index of {name} is missing or from another version of monolit; run `monolit map` (or `monolit sync`) first"
        );
    }
    let mapped_at = std::mem::take(&mut cache.commit);
    overlay_working_tree(dir, &mapped_at, &mut cache).with_context(|| {
        format!(
            "cannot compare {name} with the commit its symbol index was made at; `monolit map` makes a new one"
        )
    })?;
    Ok(cache)
}

fn overlay_working_tree(dir: &Path, commit: &str, cache: &mut Cache) -> Result<()> {
    for path in git::changed_since(dir, commit)? {
        if adr::folder(&path).is_some() {
            overlay_adr(dir, &path, &mut cache.adrs);
        }
        if !symbols::supported(&path) {
            continue;
        }
        match fs::read(dir.join(&path)) {
            Ok(source) => {
                let parsed = parse(&path, &source);
                cache.files.insert(
                    path,
                    CachedFile {
                        blob: String::new(),
                        parsed,
                    },
                );
            }
            Err(_) => {
                cache.files.remove(&path);
            }
        }
    }
    Ok(())
}

fn overlay_adr(dir: &Path, path: &str, adrs: &mut Vec<Adr>) {
    adrs.retain(|adr| adr.path != path);
    if let Ok(text) = fs::read(dir.join(path)) {
        adrs.push(adr::parse(path, "", &String::from_utf8_lossy(&text)));
    }
}

fn cache_dir(ws: &Workspace) -> PathBuf {
    ws.root.join(".monolit").join("cache")
}

fn cache_path(ws: &Workspace, name: &str) -> PathBuf {
    cache_dir(ws).join(format!("{name}.json"))
}

/// A missing, unreadable or outdated cache is the same as an empty one: everything is parsed again.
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
    with_layout: bool,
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
    if let Some(summary) = adr::summary(&repo.cache.adrs) {
        facts.push(format!(
            "- Decisions: {summary}; `monolit adrs {name}` lists them."
        ));
    }
    facts.push(format!(
        "- Mapped at upstream commit `{}`; work on a local branch since then is not reflected here, but `monolit find` sees it.",
        git::short(&entry.commit)
    ));
    facts.push(
        "- `monolit find <name>` prints the file, line and signature of any definition."
            .to_string(),
    );

    let connections = if connections.is_empty() {
        String::new()
    } else {
        let bullets: Vec<String> = connections.iter().map(|line| format!("- {line}")).collect();
        format!(
            "## Connections to other repos\n\n{}\n\n",
            bullets.join("\n")
        )
    };
    let people_section = render_people(&repo.people);
    let layout_section = if with_layout {
        let (lines, detailed) = layout(&repo.files, &repo.cache);
        let intro = if detailed {
            "Source files with their public definitions."
        } else {
            "Too large to list file by file: directories with their main public definitions."
        };
        format!("## Layout\n\n{intro}\n\n{}\n", lines.join("\n"))
    } else {
        String::new()
    };
    format!(
        "---\npaths:\n  - \"{name}/**\"\n---\n\
         <!-- Generated by `monolit map`. Do not edit: the next sync overwrites this file. -->\n\
         # `{name}/` repo map\n\n{}\n\n{}\n\n{connections}{people_section}{layout_section}",
        info.description,
        facts.join("\n"),
    )
}

/// Commit counts show who knows the code, not who decides about it, and the section says so.
fn render_people(people: &[Contributor]) -> String {
    if people.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = people
        .iter()
        .take(people::SHOWN)
        .map(|person| {
            let areas: Vec<String> = person
                .areas
                .iter()
                .map(|area| format!("`{area}`"))
                .collect();
            format!(
                "- {}: {}, mostly in {}",
                person.name,
                counted(person.commits, "commit"),
                areas.join(", ")
            )
        })
        .collect();
    let more = people.len().saturating_sub(people::SHOWN);
    let more = if more > 0 {
        format!("\n- ... and {}", counted(more, "other author"))
    } else {
        String::new()
    };
    format!(
        "## Who works here\n\nAuthors in the year before the mapped commit, most commits first. \
         Commits show who knows the code, not who decides about it.\n\n{}{more}\n\n",
        lines.join("\n")
    )
}

/// The layout section, and whether it is file-level detail (true) or directory summaries.
/// Detail is preferred; a repo too big for the budget is summarised at the deepest
/// directory level that fits.
fn layout(files: &BTreeMap<String, String>, cache: &Cache) -> (Vec<String>, bool) {
    let detailed = layout_by_file(files, cache);
    if detailed.len() <= LAYOUT_BUDGET_LINES {
        return (detailed, true);
    }
    let max_depth = files
        .keys()
        .map(|path| path.matches('/').count())
        .max()
        .unwrap_or(0);
    for depth in (1..=max_depth).rev() {
        let summarised = layout_by_dir(files, cache, depth);
        if summarised.len() <= LAYOUT_BUDGET_LINES {
            return (summarised, false);
        }
    }
    let mut summarised = layout_by_dir(files, cache, 1);
    let hidden = summarised.len().saturating_sub(LAYOUT_BUDGET_LINES);
    summarised.truncate(LAYOUT_BUDGET_LINES);
    if hidden > 0 {
        summarised.push(format!(
            "- ... and {}",
            counted_as(hidden, "more directory", "more directories")
        ));
    }
    (summarised, false)
}

#[derive(Default)]
struct DirDetail<'a> {
    sources: Vec<(&'a str, Vec<&'a str>)>,
    tests: usize,
    others: usize,
}

fn layout_by_file(files: &BTreeMap<String, String>, cache: &Cache) -> Vec<String> {
    let mut dirs: BTreeMap<&str, DirDetail> = BTreeMap::new();
    for path in files.keys() {
        let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
        let detail = dirs.entry(dir).or_default();
        match cache.files.get(path) {
            _ if is_supporting(path) => detail.tests += 1,
            Some(cached) => detail
                .sources
                .push((file, headline_names(&cached.parsed.symbols))),
            None => detail.others += 1,
        }
    }

    let mut lines = Vec::new();
    let mut elsewhere = 0;
    for (dir, detail) in dirs {
        // A directory without source files has nothing to navigate by.
        if detail.sources.is_empty() {
            elsewhere += detail.tests + detail.others;
            continue;
        }
        let mut extras = Vec::new();
        if detail.tests > 0 {
            extras.push(counted(detail.tests, "test or example file"));
        }
        if detail.others > 0 {
            extras.push(counted(detail.others, "other file"));
        }
        let extras = if extras.is_empty() {
            String::new()
        } else {
            format!(" ({})", extras.join(", "))
        };
        lines.push(format!("- `{}`{extras}", dir_label(dir)));
        for (file, names) in detail.sources {
            lines.push(match names.is_empty() {
                true => format!("  - `{file}`"),
                false => format!("  - `{file}`: {}", join_capped(&names, NAMES_PER_FILE)),
            });
        }
    }
    lines.extend(elsewhere_line(elsewhere));
    lines
}

#[derive(Default)]
struct DirSummary<'a> {
    files: usize,
    types: Vec<&'a str>,
    others: Vec<&'a str>,
}

/// One line per directory that defines something public; directories deeper than `depth` fold into
/// their ancestor.
fn layout_by_dir(files: &BTreeMap<String, String>, cache: &Cache, depth: usize) -> Vec<String> {
    // Shallow files first, and a module's entry file before its siblings: what a
    // directory is for shows nearest its top, and only the first names are printed.
    let mut paths: Vec<&String> = files.keys().collect();
    paths.sort_by_key(|path| (path.matches('/').count(), !is_entry_file(path), *path));

    let mut dirs: BTreeMap<String, DirSummary> = BTreeMap::new();
    for path in paths {
        let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
        let key = dir.split('/').take(depth).collect::<Vec<_>>().join("/");
        let summary = dirs.entry(key).or_default();
        summary.files += 1;
        if is_supporting(path) {
            continue;
        }
        let symbols = cache
            .files
            .get(path)
            .map_or(&[][..], |cached| &cached.parsed.symbols);
        for symbol in symbols
            .iter()
            .filter(|symbol| symbol.public && symbol.kind != "method")
        {
            match is_type(&symbol.kind) {
                true => summary.types.push(&symbol.name),
                false => summary.others.push(&symbol.name),
            }
        }
    }

    let mut lines = Vec::new();
    let mut elsewhere = 0;
    for (dir, summary) in dirs {
        // Types say more about what a directory is for than free functions do.
        let names: Vec<&str> = summary.types.into_iter().chain(summary.others).collect();
        if names.is_empty() {
            elsewhere += summary.files;
            continue;
        }
        let count = counted(summary.files, "file");
        lines.push(format!(
            "- `{}` ({count}): {}",
            dir_label(&dir),
            join_capped(&names, NAMES_PER_DIR)
        ));
    }
    lines.extend(elsewhere_line(elsewhere));
    lines
}

fn elsewhere_line(files: usize) -> Option<String> {
    let count = counted(files, "file");
    (files > 0).then(|| format!("- elsewhere: {count} with no public definitions (tests, examples, configuration, documentation)"))
}

/// `lib.rs`, `mod.rs`, `index.ts` and the like: the file that speaks for its directory.
fn is_entry_file(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    matches!(
        file.split('.').next(),
        Some("lib" | "mod" | "main" | "index" | "__init__")
    )
}

/// A file's public definitions, or all of them if it exports nothing.
fn headline_names(symbols: &[Symbol]) -> Vec<&str> {
    let top_level = || symbols.iter().filter(|symbol| symbol.kind != "method");
    let public: Vec<&str> = top_level()
        .filter(|symbol| symbol.public)
        .map(|symbol| symbol.name.as_str())
        .collect();
    if public.is_empty() {
        top_level().map(|symbol| symbol.name.as_str()).collect()
    } else {
        public
    }
}

fn is_type(kind: &str) -> bool {
    matches!(
        kind,
        "struct" | "class" | "enum" | "union" | "trait" | "interface" | "type"
    )
}

/// Tests, examples and benchmarks are counted but not listed: nothing else builds on them.
fn is_supporting(path: &str) -> bool {
    const DIRS: [&str; 9] = [
        "tests",
        "test",
        "__tests__",
        "spec",
        "testdata",
        "examples",
        "example",
        "benches",
        "bench",
    ];
    let lower = path.to_ascii_lowercase();
    let (dirs, file) = lower.rsplit_once('/').unwrap_or(("", &lower));
    dirs.split('/').any(|dir| DIRS.contains(&dir))
        || file.starts_with("test_")
        || file == "conftest.py"
        || ["_test.", ".test.", ".spec."]
            .iter()
            .any(|marker| file.contains(marker))
}

fn dir_label(dir: &str) -> String {
    if dir.is_empty() {
        "./".to_string()
    } else {
        format!("{dir}/")
    }
}

fn join_capped(names: &[&str], cap: usize) -> String {
    let mut seen = BTreeSet::new();
    let unique: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| seen.insert(*name))
        .collect();
    let shown = unique
        .iter()
        .take(cap)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    if unique.len() > cap {
        format!("{shown}, +{} more", unique.len() - cap)
    } else {
        shown
    }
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

/// Replaces the previous block and leaves everything the user wrote around it untouched.
fn write_index(
    root: &Path,
    rows: &[String],
    connections: &[String],
    decisions: &[String],
    mode: Mode,
) -> Result<()> {
    let connections = bulleted(
        "How the repos connect (a change on one side can require a change on the other):",
        connections,
    );
    let decisions = bulleted(
        "Architecture decision records (`monolit adrs <repo>` lists them; `monolit find` matches their titles):",
        decisions,
    );
    // Text here sits in an agent's context on every turn, so there is little of
    // it: the table, the connections, and four lines, each tied to the moment
    // it applies. Everything else is in `monolit --help`.
    let block = format!(
        "{INDEX_START}\n\
         ## Workspace map\n\n\
         Generated by `monolit map`; edits inside this block are overwritten.\n\n\
         Each directory below is an independent git repository with its own remote, branches \
         and pull requests, so run git inside the repo (`git -C <repo> ...`).\n\n\
         | Repo | Stack | What it is |\n\
         |---|---|---|\n\
         {}\n\n\
         {connections}{decisions}\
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

fn bulleted(intro: &str, lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let bullets: Vec<String> = lines.iter().map(|line| format!("- {line}")).collect();
    format!("{intro}\n\n{}\n\n", bullets.join("\n"))
}

pub fn find(ws: &Workspace, query: &str) -> Result<()> {
    let needle = query.to_lowercase();
    let lock = ws.lock()?;
    let mut indexed_files = 0;
    let (mut hits, mut decisions) = (Vec::new(), Vec::new());
    for name in ws.manifest.repos.keys() {
        let cache = current_cache(ws, &lock, name)?;
        indexed_files += cache.files.len() + cache.adrs.len();
        hits.extend(symbol_hits(name, &cache, &needle));
        decisions.extend(
            cache
                .adrs
                .iter()
                .filter(|adr| adr.title.to_lowercase().contains(&needle))
                .map(|adr| adr::describe(name, adr)),
        );
    }
    if indexed_files == 0 {
        bail!("no symbol index yet; run `monolit sync` (or `monolit map`) first");
    }
    if hits.is_empty() && decisions.is_empty() {
        println!(
            "no definition or decision matching {query:?}; `monolit refs {query}` finds uses of a name as text"
        );
        return Ok(());
    }

    hits.sort();
    let definitions = hits
        .into_iter()
        .map(|(_, path, line, text)| format!("{path}:{line}: {text}"));
    print_capped(definitions.collect());
    decisions.sort();
    print_capped(decisions);
    if std::env::current_dir().is_ok_and(|cwd| cwd != ws.root) {
        println!("(paths are relative to {})", ws.root.display());
    }
    Ok(())
}

/// Definitions whose name contains `needle`, exact matches first once sorted.
fn symbol_hits(name: &str, cache: &Cache, needle: &str) -> Vec<(bool, String, usize, String)> {
    let mut hits = Vec::new();
    for (path, file) in &cache.files {
        for symbol in &file.parsed.symbols {
            let lower = symbol.name.to_lowercase();
            if !lower.contains(needle) {
                continue;
            }
            let exact = lower == needle || lower.rsplit([':', '.']).next() == Some(needle);
            // Qualified names (`Item::new`) are not visible in the signature alone.
            let text = match symbol.signature.contains(&symbol.name) {
                true => symbol.signature.clone(),
                false => format!("{}: {}", symbol.name, symbol.signature),
            };
            hits.push((!exact, format!("{name}/{path}"), symbol.line, text));
        }
    }
    hits
}

fn print_capped(lines: Vec<String>) {
    for line in lines.iter().take(MAX_FIND_RESULTS) {
        println!("{line}");
    }
    if lines.len() > MAX_FIND_RESULTS {
        println!(
            "... {} more; narrow the query",
            lines.len() - MAX_FIND_RESULTS
        );
    }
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
        let mut found = current_cache(ws, &lock, name)?.adrs;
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

    fn symbol(kind: &str, name: &str, public: bool) -> Symbol {
        Symbol {
            kind: kind.to_string(),
            name: name.to_string(),
            line: 1,
            signature: name.to_string(),
            public,
        }
    }

    /// A tree of `dirs` directories with `per_dir` source files each, one public struct per file.
    fn big_repo(dirs: usize, per_dir: usize) -> (BTreeMap<String, String>, Cache) {
        let mut files = BTreeMap::new();
        let mut cache = Cache::default();
        for dir in 0..dirs {
            for file in 0..per_dir {
                let path = format!("crates/c{dir:03}/src/f{file}.rs");
                files.insert(path.clone(), "blob".to_string());
                let symbols = vec![
                    symbol("fn", &format!("run{dir}_{file}"), true),
                    symbol("struct", &format!("T{dir}_{file}"), true),
                ];
                cache.files.insert(
                    path,
                    CachedFile {
                        blob: "blob".to_string(),
                        parsed: Parsed {
                            symbols,
                            ..Parsed::default()
                        },
                    },
                );
            }
        }
        (files, cache)
    }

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

    #[test]
    fn small_repos_are_listed_file_by_file() {
        let (files, cache) = big_repo(2, 2);
        let (lines, detailed) = layout(&files, &cache);
        assert!(detailed);
        assert_eq!(lines[0], "- `crates/c000/src/`");
        assert_eq!(lines[1], "  - `f0.rs`: run0_0, T0_0");
    }

    #[test]
    fn large_repos_fall_back_to_directory_summaries_within_budget() {
        let (files, cache) = big_repo(60, 4);
        let (lines, detailed) = layout(&files, &cache);
        assert!(!detailed);
        assert_eq!(lines.len(), 60);
        // Types lead, and the list is capped.
        assert_eq!(
            lines[0],
            "- `crates/c000/src/` (4 files): T0_0, T0_1, T0_2, T0_3, run0_0, run0_1, run0_2, run0_3"
        );

        let (files, cache) = big_repo(400, 1);
        let (lines, _) = layout(&files, &cache);
        assert_eq!(
            lines.len(),
            1,
            "400 crate dirs only fit when folded to depth 1"
        );
        assert!(lines[0].starts_with("- `crates/` (400 files): T0_0, "));
        assert!(lines[0].ends_with("+790 more"));
    }

    #[test]
    fn files_without_public_definitions_show_their_private_ones() {
        let symbols = [
            symbol("fn", "main", false),
            symbol("method", "App::run", false),
        ];
        assert_eq!(headline_names(&symbols), vec!["main"]);
        let symbols = [symbol("fn", "helper", false), symbol("struct", "Api", true)];
        assert_eq!(headline_names(&symbols), vec!["Api"]);
    }

    #[test]
    fn repeated_names_are_listed_once() {
        assert_eq!(
            join_capped(&["Item", "run", "Item", "stop"], 2),
            "Item, run, +1 more"
        );
        assert_eq!(join_capped(&["Item", "Item"], 2), "Item");
    }

    #[test]
    fn test_files_are_recognised_across_ecosystems() {
        for path in [
            "tests/test_client.py",
            "src/index.test.ts",
            "pkg/store_test.go",
            "src/__tests__/a.js",
            "test_x.py",
            "examples/demo.rs",
            "crates/core/benches/speed.rs",
        ] {
            assert!(is_supporting(path), "{path}");
        }
        for path in ["src/testing.rs", "src/contest.py", "latest/main.c"] {
            assert!(!is_supporting(path), "{path}");
        }
    }
}
