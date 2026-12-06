//! `monolit deps --suggest`: ways the dependencies between repos could be tidied.
//!
//! Every suggestion is derived from the build files at the locked commits, so
//! the same lock always gives the same list.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use crate::git::{self, git};
use crate::links::{self, Ecosystem, Link, Packages, Requirement};
use crate::manifest::Workspace;

/// Packages from outside the workspace listed before the rest are only counted.
const MAX_OUTSIDE_PACKAGES: usize = 20;

pub fn suggest(ws: &Workspace) -> Result<()> {
    let scanned = links::scan_all(ws)?;
    let repos: Vec<(&str, &Packages)> = scanned
        .iter()
        .map(|(name, packages)| (name.as_str(), packages))
        .collect();
    let links = links::resolve(&repos);

    let mut sections = vec![
        ("Git pins", pins(ws, &links)?),
        ("One package, required in different ways", mixed(&links)),
        (
            "Repos that depend on each other in a circle",
            cycles(&links),
        ),
        (
            "Outside packages at different major versions",
            outside(&repos),
        ),
    ];
    sections.retain(|(_, suggestions)| !suggestions.is_empty());
    if sections.is_empty() {
        println!("nothing to suggest: the dependencies between repos are consistent");
        return Ok(());
    }
    for (index, (title, suggestions)) in sections.iter().enumerate() {
        if index > 0 {
            println!();
        }
        println!("{title}:");
        for suggestion in suggestions {
            println!("- {suggestion}");
        }
    }
    Ok(())
}

/// Pins that have fallen behind their producer, and git requirements with no pin at all.
fn pins(ws: &Workspace, links: &[Link]) -> Result<Vec<String>> {
    let lock = ws.lock()?;
    let mut suggestions = Vec::new();
    for link in links {
        let Requirement::Git { rev, .. } = &link.dependency.requirement else {
            continue;
        };
        let (consumer, producer, name) = (&link.consumer, &link.producer, &link.dependency.name);
        let declared = format!("{consumer}/{}", link.dependency.declared_in);
        let Some(rev) = rev else {
            suggestions.push(format!(
                "{consumer} takes {name} from {producer} by git with no fixed commit ({declared}), so its build changes whenever {producer} does. Pin a commit."
            ));
            continue;
        };
        let upstream = format!("origin/{}", ws.tracked_branch(&lock, producer)?);
        let behind = git(
            &ws.root.join(producer),
            &["rev-list", "--count", &format!("{rev}..{upstream}")],
        );
        match behind.as_deref() {
            Ok("0") => {}
            Ok(behind) => suggestions.push(format!(
                "{consumer} pins {name} at {}, {behind} commit(s) behind {producer}'s {upstream} ({declared}). Move the pin; `monolit test {consumer}` then checks it.",
                git::short(rev)
            )),
            Err(_) => suggestions.push(format!(
                "{consumer} pins {name} at {}, a commit {producer}'s clone does not have ({declared}). It may have been rebased away; pin a commit that exists.",
                git::short(rev)
            )),
        }
    }
    Ok(suggestions)
}

/// Packages of one repo that its consumers require in more than one way.
fn mixed(links: &[Link]) -> Vec<String> {
    let mut ways: BTreeMap<(&str, &str), BTreeMap<String, BTreeSet<&str>>> = BTreeMap::new();
    for link in links {
        ways.entry((&link.producer, &link.dependency.name))
            .or_default()
            .entry(link.dependency.requirement.describe())
            .or_default()
            .insert(&link.consumer);
    }
    ways.into_iter()
        .filter(|(_, ways)| across_repos(ways))
        .map(|((producer, name), ways)| {
            format!(
                "{name} from {producer}: {}. Agree on one, so every consumer builds against the same code.",
                by_requirement(&ways)
            )
        })
        .collect()
}

/// Whether more than one repo is involved, and they do not all ask the same way.
/// Different requirements inside one repo are that repo's own business.
fn across_repos(ways: &BTreeMap<String, BTreeSet<&str>>) -> bool {
    let repos: BTreeSet<&str> = ways.values().flatten().copied().collect();
    ways.len() > 1 && repos.len() > 1
}

/// The part of a version requirement that a breaking release changes: the
/// first number, or the first two when the first is 0. `None` when it has no
/// number, as a git requirement does not.
fn breaking_version(requirement: &Requirement) -> Option<String> {
    let Requirement::Version { spec, .. } = requirement else {
        return None;
    };
    let start = spec.find(|c: char| c.is_ascii_digit())?;
    let mut numbers = spec[start..]
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()?
        .split('.');
    let major = numbers.next()?;
    Some(match (major, numbers.next()) {
        ("0", Some(minor)) if !minor.is_empty() => format!("0.{minor}"),
        _ => major.to_string(),
    })
}

/// "`1.0` in a, b; `2.0` in c"
fn by_requirement(ways: &BTreeMap<String, BTreeSet<&str>>) -> String {
    let parts: Vec<String> = ways
        .iter()
        .map(|(how, repos)| {
            let repos: Vec<&str> = repos.iter().copied().collect();
            format!("{how} in {}", repos.join(", "))
        })
        .collect();
    parts.join("; ")
}

/// Groups of repos that each depend, directly or not, on the others. What only
/// development needs does not count: a library that tests itself against one of
/// its users is no circle to untangle.
fn cycles(links: &[Link]) -> Vec<String> {
    let edges: BTreeSet<(&str, &str)> = links
        .iter()
        .filter(|link| !link.dependency.dev)
        .map(|link| (link.producer.as_str(), link.consumer.as_str()))
        .collect();
    let reach = |start: &str| {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut queue = vec![start];
        while let Some(repo) = queue.pop() {
            for (producer, consumer) in &edges {
                if *producer == repo && seen.insert(consumer) {
                    queue.push(consumer);
                }
            }
        }
        seen
    };
    let mut groups: BTreeSet<Vec<&str>> = BTreeSet::new();
    for (producer, _) in &edges {
        let downstream = reach(producer);
        if downstream.contains(producer) {
            // Everything in the circle reaches the start and is reached from it.
            let group = downstream
                .into_iter()
                .filter(|repo| reach(repo).contains(producer))
                .collect();
            groups.insert(group);
        }
    }
    groups
        .into_iter()
        .map(|group| {
            format!(
                "{}: none of them can be built, tested or released without the others. Move what they share into a repo they all depend on.",
                group.join(", ")
            )
        })
        .collect()
}

/// Packages from outside the workspace that repos require at versions a
/// breaking release apart. Smaller differences are too common to be worth reading.
fn outside(repos: &[(&str, &Packages)]) -> Vec<String> {
    let internal = |ecosystem: Ecosystem, name: &str| {
        repos
            .iter()
            .any(|(_, packages)| packages.provides(ecosystem, name))
    };
    type Ways<'a> = BTreeMap<(String, String), BTreeSet<&'a str>>;
    let mut ways: BTreeMap<(Ecosystem, &str), Ways> = BTreeMap::new();
    for (repo, packages) in repos {
        for dependency in packages.depends() {
            let Some(version) = breaking_version(&dependency.requirement) else {
                continue;
            };
            if !internal(dependency.ecosystem, &dependency.name) {
                ways.entry((dependency.ecosystem, &dependency.name))
                    .or_default()
                    .entry((version, dependency.requirement.describe()))
                    .or_default()
                    .insert(repo);
            }
        }
    }
    ways.retain(|_, ways| {
        let mut versions: BTreeMap<&str, BTreeSet<&String>> = BTreeMap::new();
        for ((version, _), repos) in ways.iter() {
            for repo in repos {
                versions.entry(repo).or_default().insert(version);
            }
        }
        // A repo that itself spans several versions has no one version to compare.
        let settled: BTreeSet<&String> = versions
            .values()
            .filter(|versions| versions.len() == 1)
            .flatten()
            .copied()
            .collect();
        settled.len() > 1
    });
    let total = ways.len();
    let mut suggestions: Vec<String> = ways
        .into_iter()
        .take(MAX_OUTSIDE_PACKAGES)
        .map(|((ecosystem, name), ways)| {
            let ways = ways
                .into_iter()
                .map(|((_, how), repos)| (how, repos))
                .collect();
            format!("{name} ({}): {}", ecosystem.label(), by_requirement(&ways))
        })
        .collect();
    if total > MAX_OUTSIDE_PACKAGES {
        suggestions.push(format!("... and {} more", total - MAX_OUTSIDE_PACKAGES));
    }
    suggestions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::links::Dependency;

    fn link(consumer: &str, producer: &str, spec: &str) -> Link {
        Link {
            consumer: consumer.to_string(),
            producer: producer.to_string(),
            producer_path: producer.to_string(),
            dependency: Dependency {
                ecosystem: Ecosystem::Cargo,
                name: format!("{producer}-pkg"),
                requirement: Requirement::Version {
                    spec: spec.to_string(),
                    registry: None,
                },
                dev: false,
                alias: None,
                declared_in: "Cargo.toml".to_string(),
            },
        }
    }

    #[test]
    fn a_circle_is_reported_once_with_only_the_repos_in_it() {
        let links = [
            link("b", "a", "1"),
            link("c", "b", "1"),
            link("a", "c", "1"),
            link("leaf", "a", "1"),
        ];
        let found = cycles(&links);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("a, b, c: none of them"), "{found:?}");
        assert!(cycles(&links[..2]).is_empty());

        // A repo that only tests itself with one of its users is in no circle with it.
        let mut links = links;
        links[2].dependency.dev = true;
        assert!(cycles(&links).is_empty());
    }

    #[test]
    fn consumers_that_disagree_about_one_package_are_named() {
        let links = [
            link("b", "a", "1"),
            link("c", "a", "2"),
            link("d", "a", "1"),
        ];
        assert_eq!(
            mixed(&links),
            [
                "a-pkg from a: version `1` in b, d; version `2` in c. Agree on one, so every consumer builds against the same code."
            ]
        );
        assert!(mixed(&links[..1]).is_empty());
    }

    #[test]
    fn the_breaking_part_of_a_version_requirement() {
        let version = |spec: &str| {
            breaking_version(&Requirement::Version {
                spec: spec.to_string(),
                registry: None,
            })
        };
        assert_eq!(version("1.0.219").as_deref(), Some("1"));
        assert_eq!(version("^22.13.10").as_deref(), Some("22"));
        assert_eq!(version(">=0.27.0,<0.29.0").as_deref(), Some("0.27"));
        assert_eq!(version("0.26").as_deref(), Some("0.26"));
        assert_eq!(version("<=1.8").as_deref(), Some("1"));
        assert_eq!(version("*"), None);
    }
}
