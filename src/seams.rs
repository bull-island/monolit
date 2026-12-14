//! `monolit deps --seams`: what crosses each boundary between repos: which of the producer's public
//! definitions the consumer's files import or name, and which of the consumer's types implement or
//! extend one.
//!
//! Names are matched as names, with no type resolution. A definition reached only through a glob
//! import, or re-exported under another name, is missed. Where a package defines one name more than
//! once, the use goes to the definition whose path fits the import best, or to each of them if none
//! does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use anyhow::Result;
use serde::Serialize;

use crate::git;
use crate::links::{self, Ecosystem, Link, Packages};
use crate::manifest::Workspace;
use crate::map;
use crate::symbols::{Lang, Parsed, Symbol};
use crate::text::{counted, listed, print_table};

/// Directories whose code exercises a package but is not part of it.
const BESIDE_THE_PACKAGE: [&str; 2] = ["benches", "bench"];

/// One definition of a producer that a consumer takes.
#[derive(Debug, Serialize)]
pub struct Seam {
    pub consumer: String,
    pub producer: String,
    pub package: String,
    pub name: String,
    pub kind: String,
    pub defined: Place,
    pub used: Vec<Place>,
    /// The consumer's types that implement or extend it.
    pub implemented: Vec<Implementation>,
}

/// A line of a file, the file relative to the workspace root.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Place {
    pub file: String,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Implementation {
    pub by: String,
    pub file: String,
    pub line: usize,
}

/// A package of one repo as another repo's code sees it.
struct Boundary<'a> {
    link: &'a Link,
    /// The package's directory inside the producer; empty at its top.
    dir: &'a str,
    /// The directories of the producer's other packages inside that one.
    nested: Vec<&'a str>,
}

impl Boundary<'_> {
    /// Whether a file of the producer is part of the package, in its language.
    fn holds(&self, path: &str) -> bool {
        let inside = |dir: &str| {
            dir.is_empty()
                || path
                    .strip_prefix(dir)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let (dirs, _) = path.rsplit_once('/').unwrap_or(("", path));
        let aside = dirs
            .split('/')
            .any(|dir| links::NOT_THE_REPO.contains(&dir) || BESIDE_THE_PACKAGE.contains(&dir));
        inside(self.dir)
            && !aside
            && !self.nested.iter().any(|nested| inside(nested))
            && speaks(self.link.dependency.ecosystem, path)
    }

    /// The names the consumer's code can start a path into the package with.
    fn roots(&self, files: &BTreeMap<String, Parsed>) -> BTreeSet<String> {
        let dependency = &self.link.dependency;
        match dependency.ecosystem {
            // A crate is `my_crate` in code, whatever its package is called.
            Ecosystem::Cargo => {
                let name = dependency.alias.as_ref().unwrap_or(&dependency.name);
                BTreeSet::from([name.replace('-', "_")])
            }
            Ecosystem::Npm => BTreeSet::from([dependency.name.clone()]),
            // What Python imports is the name of a directory or a file, not of the package.
            Ecosystem::Python => {
                let modules = files
                    .keys()
                    .filter(|path| self.holds(path))
                    .filter_map(|path| top_module(self.dir, path))
                    .collect();
                python_roots(&dependency.name, modules)
            }
        }
    }

    /// The public definitions of the package, by the last part of their name.
    fn surface<'f>(&self, files: &'f BTreeMap<String, Parsed>) -> Surface<'f> {
        let mut surface: Surface = BTreeMap::new();
        for (path, file) in files.iter().filter(|(path, _)| self.holds(path)) {
            for symbol in &file.symbols {
                // A method is reached through its type, which is what gets imported.
                if symbol.public && symbol.kind != "method" {
                    let name = symbol.name.rsplit("::").next().unwrap_or(&symbol.name);
                    surface.entry(name).or_default().push((path, symbol));
                }
            }
        }
        surface
    }
}

/// Files at the top of a Python package that are not imported from it.
const NOT_A_MODULE: [&str; 4] = ["setup", "conftest", "docs", "scripts"];

/// The module a Python file is imported through first: the directory or file
/// at the top of its package, or under `src/` there.
fn top_module<'p>(package_dir: &str, path: &'p str) -> Option<&'p str> {
    let below = path.strip_prefix(package_dir).unwrap_or(path);
    let below = below.trim_start_matches('/');
    let below = below.strip_prefix("src/").unwrap_or(below);
    let top = below.split('/').next()?;
    let module = top.rsplit_once('.').map_or(top, |(stem, _)| stem);
    (!NOT_A_MODULE.contains(&module)).then_some(module)
}

/// The names Python code imports a package by: the module called what the
/// package is, where it has one, and otherwise every module at its top.
fn python_roots(package: &str, modules: BTreeSet<&str>) -> BTreeSet<String> {
    let named = package.to_lowercase().replace(['-', '.'], "_");
    match modules.iter().find(|module| module.to_lowercase() == named) {
        Some(module) => BTreeSet::from([module.to_string()]),
        None => modules.into_iter().map(str::to_string).collect(),
    }
}

/// A package's public definitions: name, then each file and symbol that defines it.
type Surface<'f> = BTreeMap<&'f str, Vec<(&'f String, &'f Symbol)>>;

/// Whether a file is in a language that takes packages from `ecosystem`.
fn speaks(ecosystem: Ecosystem, path: &str) -> bool {
    matches!(
        (ecosystem, Lang::of(path)),
        (Ecosystem::Cargo, Some(Lang::Rust))
            | (Ecosystem::Python, Some(Lang::Python))
            | (
                Ecosystem::Npm,
                Some(Lang::TypeScript | Lang::Tsx | Lang::JavaScript)
            )
    )
}

/// The parts of a module path below one of the package's `roots`: `None` if
/// the path leads somewhere else.
fn below<'u>(
    ecosystem: Ecosystem,
    from: &'u str,
    roots: &BTreeSet<String>,
) -> Option<Vec<&'u str>> {
    let separator = match ecosystem {
        Ecosystem::Cargo => "::",
        Ecosystem::Python => ".",
        // A path into an npm package names files, not definitions.
        Ecosystem::Npm => {
            let inside = roots.iter().any(|root| {
                from.strip_prefix(root.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            });
            return inside.then(Vec::new);
        }
    };
    let mut parts = from.split(separator);
    roots.contains(parts.next()?).then(|| parts.collect())
}

/// Of several definitions of one name, those whose path holds the most of the
/// modules the import went through: `acme.models.Item` is the `Item` in
/// `models.py`, not the one in `legacy.py`.
fn best<'f>(
    defined: &[(&'f String, &'f Symbol)],
    modules: &[&str],
) -> Vec<(&'f String, &'f Symbol)> {
    let fit = |path: &str| {
        let parts: Vec<&str> = path
            .split('/')
            .map(|part| part.rsplit_once('.').map_or(part, |(stem, _)| stem))
            .collect();
        modules
            .iter()
            .filter(|module| parts.contains(module))
            .count()
    };
    let most = defined.iter().map(|(path, _)| fit(path)).max().unwrap_or(0);
    defined
        .iter()
        .filter(|(path, _)| fit(path) == most)
        .copied()
        .collect()
}

/// A seam's place among the others: consumer, producer, package and name,
/// then the file and line of the definition.
type Key<'a> = ([&'a str; 4], &'a str, usize);

/// `note` something on the seam for `name`, if the package behind `link`
/// defines it publicly: on one seam for each definition that fits the
/// `modules` the name was reached through, made on first use.
fn crossing<'a>(
    seams: &mut BTreeMap<Key<'a>, Seam>,
    link: &'a Link,
    surface: &Surface<'a>,
    (name, modules): (&str, &[&str]),
    mut note: impl FnMut(&mut Seam),
) {
    let Some((name, defined)) = surface.get_key_value(name) else {
        return;
    };
    let package = &link.dependency.name;
    for (path, symbol) in best(defined, modules) {
        let key = (
            [
                link.consumer.as_str(),
                link.producer.as_str(),
                package.as_str(),
                *name,
            ],
            path.as_str(),
            symbol.line,
        );
        let seam = seams.entry(key).or_insert_with(|| Seam {
            consumer: link.consumer.clone(),
            producer: link.producer.clone(),
            package: package.clone(),
            name: name.to_string(),
            kind: symbol.kind.clone(),
            defined: Place {
                file: format!("{}/{path}", link.producer),
                line: symbol.line,
            },
            used: Vec::new(),
            implemented: Vec::new(),
        });
        note(seam);
    }
}

/// How many public definitions the package on each boundary has: (consumer,
/// producer, package) to the count.
type Offered = BTreeMap<[String; 3], usize>;

/// A linked worktree of a repo, read in place of its clone.
struct Worktree {
    repo: String,
    dir: PathBuf,
    /// "branch `topic`", or "commit `1a2b3c4`" on a detached HEAD.
    head: String,
}

/// The linked worktree of a managed repo that the current directory is in.
fn worktree_here(ws: &Workspace) -> Result<Option<Worktree>> {
    let here = std::env::current_dir()?.canonicalize()?;
    let mut inside = Vec::new();
    for repo in ws.manifest.repos.keys() {
        for (dir, branch) in worktrees_of(ws, repo) {
            let dir = dir.canonicalize().unwrap_or(dir);
            if here.starts_with(&dir) {
                inside.push((repo, dir, branch));
            }
        }
    }
    // Worktrees usually sit inside their clone, and may sit inside one another: the deepest holds it.
    let Some((repo, dir, branch)) = inside
        .into_iter()
        .max_by_key(|(_, dir, _)| dir.components().count())
    else {
        return Ok(None);
    };
    let head = match branch {
        Some(branch) => format!("branch `{branch}`"),
        None => format!(
            "commit `{}`",
            git::git(&dir, &["rev-parse", "--short", "HEAD"])?
        ),
    };
    Ok(Some(Worktree {
        repo: repo.clone(),
        dir,
        head,
    }))
}

/// A repo's linked worktrees; none where the clone is missing, so git does not answer for a
/// repository above it.
fn worktrees_of(ws: &Workspace, repo: &str) -> Vec<(PathBuf, Option<String>)> {
    let clone = ws.root.join(repo);
    if !git::is_repo(&clone) {
        return Vec::new();
    }
    git::linked_worktrees(&clone)
}

/// What to say before the boundaries and after them: which worktree is read, or else which repos
/// on them have worktrees that could be.
fn notes(
    ws: &Workspace,
    here: Option<&Worktree>,
    boundaries: &[(&[String; 3], &usize)],
) -> (Option<String>, Option<String>) {
    if let Some(worktree) = here {
        let root = ws.root.canonicalize().unwrap_or_else(|_| ws.root.clone());
        let dir = worktree.dir.strip_prefix(&root).unwrap_or(&worktree.dir);
        let before = format!(
            "{} is read from its worktree `{}`, on {}; other repos from their clones",
            worktree.repo,
            dir.display(),
            worktree.head
        );
        return (Some(before), None);
    }
    let repos: BTreeSet<&str> = boundaries
        .iter()
        .flat_map(|([consumer, producer, _], _)| [consumer.as_str(), producer.as_str()])
        .collect();
    let counts: Vec<String> = repos
        .into_iter()
        .filter_map(|repo| match worktrees_of(ws, repo).len() {
            0 => None,
            count => Some(format!("{repo} has {}", counted(count, "worktree"))),
        })
        .collect();
    let after = (!counts.is_empty()).then(|| {
        format!(
            "{}; run `monolit deps --seams` from inside one to read that repo from it",
            listed(counts)
        )
    });
    (None, after)
}

fn find(ws: &Workspace, here: Option<&Worktree>) -> Result<(Vec<Seam>, Offered)> {
    let lock = ws.lock()?;
    let scanned = links::scan_all(ws)?;
    let repos: Vec<(&str, &Packages)> = scanned
        .iter()
        .map(|(name, packages)| (name.as_str(), packages))
        .collect();
    let links = links::resolve(&repos);

    let mut index: BTreeMap<&str, BTreeMap<String, Parsed>> = BTreeMap::new();
    for repo in links
        .iter()
        .flat_map(|link| [&link.consumer, &link.producer])
    {
        if !index.contains_key(repo.as_str()) {
            let dir = match here {
                Some(worktree) if worktree.repo == *repo => worktree.dir.clone(),
                _ => ws.root.join(repo),
            };
            index.insert(repo, map::current(ws, &lock, repo, &dir)?);
        }
    }

    let mut seams: BTreeMap<Key, Seam> = BTreeMap::new();
    let mut sizes = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for link in &links {
        let dependency = &link.dependency;
        // One repo's crates may each require the package; the code is read once.
        let once = (
            &link.consumer,
            &link.producer_path,
            dependency.ecosystem,
            &dependency.alias,
        );
        if !seen.insert(once) {
            continue;
        }
        let dir = link
            .producer_path
            .strip_prefix(link.producer.as_str())
            .unwrap_or_default()
            .trim_start_matches('/');
        let nested = repos
            .iter()
            .filter(|(repo, _)| *repo == link.producer)
            .flat_map(|(_, packages)| packages.directories(dependency.ecosystem))
            .filter(|other| {
                *other != dir
                    && (dir.is_empty()
                        || other
                            .strip_prefix(dir)
                            .is_some_and(|rest| rest.starts_with('/')))
            })
            .collect();
        let boundary = Boundary { link, dir, nested };
        let produced = &index[link.producer.as_str()];
        let surface = boundary.surface(produced);
        let roots = boundary.roots(produced);
        let key = [
            link.consumer.clone(),
            link.producer.clone(),
            dependency.name.clone(),
        ];
        sizes.insert(key, surface.values().map(Vec::len).sum());

        let consumed = &index[link.consumer.as_str()];
        for (path, file) in consumed
            .iter()
            .filter(|(path, _)| speaks(dependency.ecosystem, path))
        {
            let file_name = format!("{}/{path}", link.consumer);
            for used in &file.uses {
                let Some(modules) = below(dependency.ecosystem, &used.from, &roots) else {
                    continue;
                };
                // `http::StatusCode::OK` takes `StatusCode`; `tokio::io::AsyncRead` takes `AsyncRead`.
                for name in modules.iter().copied().chain([used.name.as_str()]) {
                    crossing(&mut seams, link, &surface, (name, &modules), |seam| {
                        let place = Place {
                            file: file_name.clone(),
                            line: used.line,
                        };
                        if !seam.used.contains(&place) {
                            seam.used.push(place);
                        }
                    });
                }
            }
            for extends in &file.extends {
                let Some(modules) = below(dependency.ecosystem, &extends.from, &roots) else {
                    continue;
                };
                crossing(
                    &mut seams,
                    link,
                    &surface,
                    (&extends.base, &modules),
                    |seam| {
                        seam.implemented.push(Implementation {
                            by: extends.name.clone(),
                            file: file_name.clone(),
                            line: extends.line,
                        });
                    },
                );
            }
        }
    }
    let mut seams: Vec<Seam> = seams.into_values().collect();
    for seam in &mut seams {
        seam.used.sort();
        seam.implemented.sort();
    }
    Ok((seams, sizes))
}

pub fn seams(ws: &Workspace, only: &[String], json: bool) -> Result<()> {
    for repo in only {
        ws.require(repo)?;
    }
    let here = worktree_here(ws)?;
    let (mut seams, sizes) = find(ws, here.as_ref())?;
    let wanted = |consumer: &str, producer: &str| {
        only.is_empty() || only.iter().any(|repo| repo == consumer || repo == producer)
    };
    seams.retain(|seam| wanted(&seam.consumer, &seam.producer));
    let boundaries: Vec<(&[String; 3], &usize)> = sizes
        .iter()
        .filter(|([consumer, producer, _], _)| wanted(consumer, producer))
        .collect();
    let (before, after) = notes(ws, here.as_ref(), &boundaries);
    if json {
        // Stdout stays one JSON document.
        for note in before.iter().chain(&after) {
            eprintln!("{note}");
        }
        println!("{}", serde_json::to_string_pretty(&seams)?);
        return Ok(());
    }
    if boundaries.is_empty() {
        match only {
            [] => println!("no repo in this workspace depends on another"),
            only => println!(
                "no dependency between repos has {} on either side",
                only.join(" or ")
            ),
        }
        return Ok(());
    }

    if let Some(before) = before {
        println!("{before}");
    }
    for (index, ([consumer, producer, package], public)) in boundaries.into_iter().enumerate() {
        if index > 0 {
            println!();
        }
        let mut crossing: Vec<&Seam> = seams
            .iter()
            .filter(|seam| {
                [&seam.consumer, &seam.producer, &seam.package] == [consumer, producer, package]
            })
            .collect();
        let of = if package == producer {
            format!("`{producer}`")
        } else {
            format!("`{package}` in `{producer}`")
        };
        let definitions = if *public == 1 {
            "definition"
        } else {
            "definitions"
        };
        println!(
            "{consumer} uses {} of the {public} public {definitions} of {of}",
            crossing.len()
        );
        crossing.sort_by_key(|seam| {
            (
                std::cmp::Reverse(seam.used.len() + seam.implemented.len()),
                &seam.name,
                &seam.defined,
            )
        });
        let place = |place: &Place| format!("{}:{}", place.file, place.line);
        let rows: Vec<[String; 5]> = crossing
            .iter()
            .map(|seam| {
                [
                    seam.name.clone(),
                    seam.kind.clone(),
                    place(&seam.defined),
                    listed(seam.used.iter().map(place)),
                    listed(seam.implemented.iter().map(|implementation| {
                        format!(
                            "{} ({}:{})",
                            implementation.by, implementation.file, implementation.line
                        )
                    })),
                ]
            })
            .collect();
        // The last column is there only when something in it is.
        if rows.iter().any(|row| !row[4].is_empty()) {
            print_table(
                ["name", "kind", "defined in", "used in", "implemented by"],
                &rows,
            );
        } else if !rows.is_empty() {
            let rows: Vec<[String; 4]> = rows
                .into_iter()
                .map(|[name, kind, defined, used, _]| [name, kind, defined, used])
                .collect();
            print_table(["name", "kind", "defined in", "used in"], &rows);
        }
    }
    if let Some(after) = after {
        println!("{after}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_module_path_is_followed_only_into_the_package_it_starts_at() {
        let tokio = roots(&["tokio"]);
        assert_eq!(
            below(Ecosystem::Cargo, "tokio::io::util", &tokio),
            Some(vec!["io", "util"])
        );
        assert_eq!(below(Ecosystem::Cargo, "tokio", &tokio), Some(vec![]));
        assert_eq!(below(Ecosystem::Cargo, "tokio_util::codec", &tokio), None);

        let python = roots(&["acme", "acme_tools"]);
        assert_eq!(
            below(Ecosystem::Python, "acme.models", &python),
            Some(vec!["models"])
        );
        assert_eq!(below(Ecosystem::Python, "acmecorp.models", &python), None);

        let npm = roots(&["@acme/ui-kit"]);
        assert_eq!(below(Ecosystem::Npm, "@acme/ui-kit", &npm), Some(vec![]));
        assert_eq!(
            below(Ecosystem::Npm, "@acme/ui-kit/dist/button", &npm),
            Some(vec![]),
            "a path into the package names a file, which is no definition"
        );
        assert_eq!(below(Ecosystem::Npm, "@acme/ui-kit-extra", &npm), None);
    }

    #[test]
    fn python_imports_a_package_by_its_top_module_which_is_usually_its_name() {
        assert_eq!(top_module("", "src/py_client/client.py"), Some("py_client"));
        assert_eq!(
            top_module("packages/api", "packages/api/acme/models.py"),
            Some("acme")
        );
        assert_eq!(top_module("", "single.py"), Some("single"));
        assert_eq!(top_module("", "setup.py"), None);
        assert_eq!(top_module("", "docs/conf.py"), None);

        assert_eq!(
            python_roots("Py-Client", BTreeSet::from(["py_client", "tools"])),
            roots(&["py_client"]),
            "the module named after the package is the package"
        );
        assert_eq!(
            python_roots("beautifulsoup4", BTreeSet::from(["bs4", "bs4_extras"])),
            roots(&["bs4", "bs4_extras"]),
            "no module has the package's name, so any of them may be it"
        );
    }

    #[test]
    fn of_two_definitions_the_one_on_the_imported_path_is_meant() {
        let symbol = Symbol {
            kind: "class".to_string(),
            name: "Item".to_string(),
            line: 1,
            signature: "class Item".to_string(),
            public: true,
        };
        let (models, legacy) = (
            "src/acme/models.py".to_string(),
            "src/acme/legacy.py".to_string(),
        );
        let defined = [(&models, &symbol), (&legacy, &symbol)];
        let paths = |modules: &[&str]| -> Vec<&str> {
            best(&defined, modules)
                .into_iter()
                .map(|(path, _)| path.as_str())
                .collect()
        };
        assert_eq!(paths(&["models"]), ["src/acme/models.py"]);
        assert_eq!(paths(&["legacy"]), ["src/acme/legacy.py"]);
        assert_eq!(
            paths(&[]),
            ["src/acme/models.py", "src/acme/legacy.py"],
            "re-exported from the top of the package: it could be either"
        );
    }
}
