//! Architecture decision records: found in the folders where repos usually keep them, and read only
//! far enough for a date, a title and a status. They are listed beside the code map, so an agent
//! sees which decisions exist without opening folders.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::text::counted;

/// Where ADRs usually live, from the repo's root. `docs/adr` is the most common convention.
const FOLDERS: [&str; 8] = [
    "docs/adr",
    "docs/adrs",
    "docs/decisions",
    "doc/adr",
    "adr",
    "adrs",
    "architecture/decisions",
    "decisions",
];
const CONVENTIONAL: &str = "docs/adr";
/// Front matter, a heading, a date and a status all come before the body.
pub const HEAD_LINES: usize = 60;
/// The word a record uses, and the status it is shown as: "Approved" and "Draft" are common.
const STATUSES: [(&str, &str); 8] = [
    ("Proposed", "Proposed"),
    ("Draft", "Proposed"),
    ("Accepted", "Accepted"),
    ("Approved", "Accepted"),
    ("Superseded", "Superseded"),
    ("Deprecated", "Deprecated"),
    ("Rejected", "Rejected"),
    ("Obsolete", "Obsolete"),
];
const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Adr {
    pub path: String,
    /// Git's hash of the file, so an unchanged one is not read again.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub blob: String,
    /// `YYYY-MM-DD`.
    pub date: Option<String>,
    pub title: String,
    /// A status from `STATUSES`; `None` when the file does not say.
    pub status: Option<String>,
}

/// The folders looked in, for a message saying where nothing was found.
pub fn folder_list() -> String {
    let folders: Vec<String> = FOLDERS
        .iter()
        .map(|folder| format!("`{folder}/`"))
        .collect();
    folders.join(", ")
}

/// The ADR folder a path is in, if it is a decision record and not the folder's README, index or
/// template.
pub fn folder(path: &str) -> Option<&'static str> {
    let file = path.rsplit('/').next()?;
    let stem = file.strip_suffix(".md")?;
    let folder = FOLDERS.iter().find(|folder| {
        path.strip_prefix(**folder)
            .is_some_and(|rest| rest.starts_with('/'))
    })?;
    (!is_about_the_folder(stem)).then_some(*folder)
}

/// README, CLAUDE, ADR-TEMPLATE, MANIFESTO: a name in capitals without a number describes the
/// folder, not a decision. `0001-...`, `FDR-001-...` and `PIGS-732-Use-...` are decisions, and so
/// is `use-service-templates`; `0000-template` is not.
fn is_about_the_folder(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    let capitals = !stem
        .chars()
        .any(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let template =
        lower == "template" || lower.ends_with("-template") || lower.ends_with("_template");
    capitals || template || matches!(lower.trim_start_matches('_'), "index" | "readme")
}

/// Reads the first `HEAD_LINES` lines of an ADR.
pub fn parse(path: &str, blob: &str, text: &str) -> Adr {
    let lines: Vec<&str> = text.lines().take(HEAD_LINES).collect();
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .trim_end_matches(".md");
    Adr {
        path: path.to_string(),
        blob: blob.to_string(),
        date: iso_date(stem).or_else(|| {
            labelled(&lines, "date").and_then(|date| iso_date(date).or_else(|| written_date(date)))
        }),
        title: title(&lines).unwrap_or_else(|| stem.to_string()),
        status: status(&lines),
    }
}

/// A `YYYY-MM-DD` at the start of `text`.
fn iso_date(text: &str) -> Option<String> {
    let bytes = text.as_bytes().get(..10)?;
    let shaped = bytes.iter().enumerate().all(|(at, byte)| match at {
        4 | 7 => *byte == b'-',
        _ => byte.is_ascii_digit(),
    });
    shaped.then(|| text[..10].to_string())
}

/// "January 5, 2026" as `2026-01-05`.
fn written_date(text: &str) -> Option<String> {
    let mut words = text.split([' ', ',']).filter(|word| !word.is_empty());
    let month = words.next()?.to_ascii_lowercase();
    let month = MONTHS.iter().position(|name| *name == month)? + 1;
    let day: u32 = words
        .next()?
        .parse()
        .ok()
        .filter(|day| (1..=31).contains(day))?;
    let year: u32 = words
        .next()?
        .parse()
        .ok()
        .filter(|year| (1000..=9999).contains(year))?;
    Some(format!("{year}-{month:02}-{day:02}"))
}

/// Front matter's `title:`, else the first `# ` heading.
fn title(lines: &[&str]) -> Option<String> {
    let front_matter = match lines.first() {
        Some(&"---") => lines[1..]
            .iter()
            .take_while(|line| **line != "---")
            .copied()
            .collect(),
        _ => Vec::new(),
    };
    let from_front_matter = front_matter.iter().find_map(|line| {
        let value = line.strip_prefix("title:")?.trim();
        Some(value.trim_matches(['"', '\'']).to_string())
    });
    from_front_matter
        .or_else(|| {
            lines
                .iter()
                .find_map(|line| line.strip_prefix("# "))
                .map(|t| t.trim().to_string())
        })
        .filter(|title| !title.is_empty())
}

/// The value of a `Date: ...` or `**Status:** ...` line, matched without regard to case.
fn labelled<'a>(lines: &[&'a str], label: &str) -> Option<&'a str> {
    lines.iter().find_map(|line| {
        let line = line.trim_start_matches(['*', '_', '-', ' ']);
        let (name, value) = line.split_once(':')?;
        name.trim_end_matches(['*', '_'])
            .eq_ignore_ascii_case(label)
            .then(|| value.trim_start_matches(['*', '_', ' ']).trim())
    })
}

/// The first non-empty line under a `## Status` heading, or a `Status:` line, reduced to one of
/// `STATUSES`: "Accepted (PIGS-732)" and "Superseded by 0007" both count.
fn status(lines: &[&str]) -> Option<String> {
    let section = lines
        .iter()
        .position(|line| {
            let heading = line.trim_start_matches('#');
            heading.len() < line.len() && heading.trim().eq_ignore_ascii_case("status")
        })
        .and_then(|at| {
            lines[at + 1..]
                .iter()
                .map(|line| line.trim())
                .find(|line| !line.is_empty())
        });
    let text = section.or_else(|| labelled(lines, "status"))?;
    let word: String = text
        .trim_start_matches(['*', '_', '-', ' '])
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    STATUSES
        .iter()
        .find(|(written, _)| written.eq_ignore_ascii_case(&word))
        .map(|(_, status)| status.to_string())
}

/// One line per ADR: `path: decision (date, status): title`, as `find` and `adrs` print it.
pub fn describe(repo: &str, adr: &Adr) -> String {
    format!(
        "{repo}/{}: decision ({}, {}): {}",
        adr.path,
        adr.date.as_deref().unwrap_or("undated"),
        adr.status.as_deref().unwrap_or("status unknown"),
        adr.title
    )
}

/// Newest first; undated ones last, by path.
pub fn sort(adrs: &mut [Adr]) {
    adrs.sort_by(|a, b| {
        b.date
            .is_some()
            .cmp(&a.date.is_some())
            .then(b.date.cmp(&a.date))
            .then(a.path.cmp(&b.path))
    });
}

/// "12 ADRs in `adrs/`, not in `docs/adr/` (newest 2026-11-03)", or `None` for a repo without any.
pub fn summary(adrs: &[Adr]) -> Option<String> {
    let mut by_folder: BTreeMap<&str, usize> = BTreeMap::new();
    for adr in adrs {
        *by_folder.entry(folder(&adr.path)?).or_default() += 1;
    }
    if by_folder.is_empty() {
        return None;
    }
    let places: Vec<String> = by_folder
        .iter()
        .map(|(folder, count)| match by_folder.len() {
            1 => format!("in `{folder}/`"),
            _ => format!("{count} in `{folder}/`"),
        })
        .collect();
    let count = match by_folder.len() {
        1 => counted(adrs.len(), "ADR"),
        _ => format!("{}:", counted(adrs.len(), "ADR")),
    };
    let elsewhere = match by_folder.contains_key(CONVENTIONAL) {
        false => format!(", not in `{CONVENTIONAL}/`"),
        true => String::new(),
    };
    let newest = adrs
        .iter()
        .filter_map(|adr| adr.date.as_deref())
        .max()
        .map(|date| format!(" (newest {date})"))
        .unwrap_or_default();
    Some(format!("{count} {}{elsewhere}{newest}", places.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_records_are_found_in_the_usual_folders_and_nowhere_else() {
        assert_eq!(
            folder("docs/adr/0001-record-decisions.md"),
            Some("docs/adr")
        );
        assert_eq!(folder("adrs/PIGS-732-Use-internal-method.md"), Some("adrs"));
        assert_eq!(
            folder("decisions/obsolete/2019-02-11-jenkins.md"),
            Some("decisions")
        );
        assert_eq!(
            folder("docs/decisions/FDR-001-monorepo.md"),
            Some("docs/decisions")
        );
        assert_eq!(
            folder("decisions/2021-04-09-use-service-templates.md"),
            Some("decisions")
        );
        for path in [
            "docs/adr/README.md",
            "decisions/_index.md",
            "decisions/ADR-TEMPLATE.md",
            "docs/adr/template.md",
            "docs/adr/0000-template.md",
            "decisions/CLAUDE.md",
            "decisions/MANIFESTO.md",
            "docs/adr/diagram.png",
            "src/decisions/x.md",
            "adrsx/0001-a.md",
        ] {
            assert_eq!(folder(path), None, "{path}");
        }
    }

    #[test]
    fn a_dated_file_name_gives_the_date_and_the_heading_the_title() {
        let text = "# 2. Async job model\n\nDate: 2026-07-03\n\n## Status\n\nAccepted\n";
        let adr = parse("docs/adr/2026-07-19-async-jobs.md", "b", text);
        assert_eq!(adr.date.as_deref(), Some("2026-07-19"));
        assert_eq!(adr.title, "2. Async job model");
        assert_eq!(adr.status.as_deref(), Some("Accepted"));
    }

    #[test]
    fn front_matter_title_and_a_date_line_are_read() {
        let text = "---\ntitle: \"36. Drop RFC, use ADRs only\"\n---\n\nDate: 2023-03-24\n\n# Other\n\n## Status\n\n**Superseded** by 40\n";
        let adr = parse("decisions/drop-rfc.md", "b", text);
        assert_eq!(adr.title, "36. Drop RFC, use ADRs only");
        assert_eq!(adr.date.as_deref(), Some("2023-03-24"));
        assert_eq!(adr.status.as_deref(), Some("Superseded"));
    }

    #[test]
    fn a_status_line_counts_and_anything_unrecognised_is_unknown() {
        let adr = parse(
            "adr/0003-a.md",
            "b",
            "**Status:** Proposed (draft)\n**Date:** January 5, 2026\n",
        );
        assert_eq!(adr.status.as_deref(), Some("Proposed"));
        assert_eq!(adr.date.as_deref(), Some("2026-01-05"));
        assert_eq!(adr.title, "0003-a", "with no heading, the file name");
        let adr = parse("adr/0004-b.md", "b", "# B\n\n## Status\n\nIn review\n");
        assert_eq!(adr.status, None);
        let adr = parse("adr/0006-d.md", "b", "# D\n\n## Status\n\nApproved\n");
        assert_eq!(adr.status.as_deref(), Some("Accepted"), "a common synonym");
        assert_eq!(parse("adr/0007-e.md", "b", "Date: 5 Jan 2026\n").date, None);
        // A status past the first lines is not looked for.
        let late = format!(
            "# C\n{}## Status\n\nAccepted\n",
            "text\n".repeat(HEAD_LINES)
        );
        assert_eq!(parse("adr/0005-c.md", "b", &late).status, None);
    }

    fn adr(path: &str, date: Option<&str>) -> Adr {
        Adr {
            path: path.to_string(),
            blob: String::new(),
            date: date.map(str::to_string),
            title: "t".to_string(),
            status: None,
        }
    }

    #[test]
    fn the_summary_names_each_folder_the_newest_date_and_a_folder_other_than_docs_adr() {
        assert_eq!(summary(&[]), None);
        let conventional = [
            adr("docs/adr/0001-a.md", None),
            adr("docs/adr/0002-b.md", None),
        ];
        assert_eq!(summary(&conventional).unwrap(), "2 ADRs in `docs/adr/`");
        let elsewhere = [
            adr("adrs/a.md", Some("2026-11-03")),
            adr("adrs/b.md", Some("2025-01-01")),
        ];
        assert_eq!(
            summary(&elsewhere).unwrap(),
            "2 ADRs in `adrs/`, not in `docs/adr/` (newest 2026-11-03)"
        );
        let both = [
            adr("adr/a.md", None),
            adr("docs/adr/b.md", Some("2026-01-02")),
        ];
        assert_eq!(
            summary(&both).unwrap(),
            "2 ADRs: 1 in `adr/`, 1 in `docs/adr/` (newest 2026-01-02)"
        );
    }

    #[test]
    fn newest_first_and_undated_last() {
        let mut adrs = [
            adr("adr/b.md", None),
            adr("adr/x.md", Some("2025-01-01")),
            adr("adr/a.md", None),
            adr("adr/y.md", Some("2026-01-01")),
        ];
        sort(&mut adrs);
        let paths: Vec<&str> = adrs.iter().map(|adr| adr.path.as_str()).collect();
        assert_eq!(paths, ["adr/y.md", "adr/x.md", "adr/a.md", "adr/b.md"]);
    }
}
