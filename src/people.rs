//! Who commits to a repo: the authors of the year of history before the mapped commit, and the
//! directories each one works in most. Counted from the commit, not the clock, so the map stays
//! a function of the lock. A `.mailmap` at the workspace root joins a person's addresses and
//! logins under one name; one mapped to a name ending in `[bot]` is left out.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;

use crate::git;

const YEAR_SECONDS: i64 = 365 * 24 * 60 * 60;
pub const SHOWN: usize = 8;
const AREAS_EACH: usize = 3;

#[derive(Debug, PartialEq)]
pub struct Contributor {
    pub name: String,
    pub commits: usize,
    pub areas: Vec<String>,
}

pub fn contributors(dir: &Path, commit: &str, mailmap: &Path) -> Result<Vec<Contributor>> {
    let time: i64 = git::git(dir, &["log", "-1", "--format=%ct", commit])?
        .parse()
        .unwrap_or(0);
    let since = format!("--max-age={}", time - YEAR_SECONDS);
    let mailmap = format!("mailmap.file={}", mailmap.display());
    let log = git::git(
        dir,
        &[
            "-c",
            &mailmap,
            "log",
            commit,
            "--no-merges",
            &since,
            "--format=%x00%aN",
            "--name-only",
        ],
    )?;
    Ok(tally(&log))
}

/// Reads `git log --format=%x00%aN --name-only`: each record is an author line, then the paths it touched.
fn tally(log: &str) -> Vec<Contributor> {
    let mut by_name: BTreeMap<&str, (usize, BTreeMap<String, usize>)> = BTreeMap::new();
    for record in log.split('\0').skip(1) {
        let mut lines = record.lines();
        let Some(name) = lines.next().map(str::trim).filter(|name| !is_bot(name)) else {
            continue;
        };
        let (commits, areas) = by_name.entry(name).or_default();
        *commits += 1;
        let mut touched: Vec<String> = lines.filter(|l| !l.is_empty()).map(area).collect();
        touched.sort();
        touched.dedup();
        for area in touched {
            *areas.entry(area).or_default() += 1;
        }
    }
    let mut people: Vec<Contributor> = by_name
        .into_iter()
        .map(|(name, (commits, areas))| Contributor {
            name: name.to_string(),
            commits,
            areas: busiest(areas),
        })
        .collect();
    people.sort_by(|a, b| b.commits.cmp(&a.commits).then(a.name.cmp(&b.name)));
    people
}

fn is_bot(name: &str) -> bool {
    name.ends_with("[bot]")
}

/// The first two directories of a path; a file at the top level counts as the root.
fn area(path: &str) -> String {
    let dirs: Vec<&str> = path.split('/').collect();
    match dirs.len() {
        1 => "(root)".to_string(),
        2 => dirs[0].to_string(),
        _ => format!("{}/{}", dirs[0], dirs[1]),
    }
}

fn busiest(areas: BTreeMap<String, usize>) -> Vec<String> {
    let mut ranked: Vec<(String, usize)> = areas.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    ranked
        .into_iter()
        .take(AREAS_EACH)
        .map(|(area, _)| area)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authors_are_ranked_by_commits_with_their_busiest_areas() {
        let log = "\0Ana\n\nlibs/canvas/a.ts\nlibs/canvas/b.ts\nREADME.md\n\
                   \0Ben\n\napps/web/x.ts\n\
                   \0Ana\n\nlibs/canvas/c.ts\n\
                   \0renovate[bot]\n\npackage.json\n";
        assert_eq!(
            tally(log),
            vec![
                Contributor {
                    name: "Ana".into(),
                    commits: 2,
                    areas: vec!["libs/canvas".into(), "(root)".into()],
                },
                Contributor {
                    name: "Ben".into(),
                    commits: 1,
                    areas: vec!["apps/web".into()],
                },
            ]
        );
    }
}
