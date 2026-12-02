//! Works out what a repo is from the files at its root: its stack, a one-line
//! description, and how to build and test it. Values in the manifest win.

use std::collections::BTreeMap;

use crate::git::Tree;
use crate::manifest::RepoSpec;
use crate::symbols;

const DOC_FILES: [&str; 5] = [
    "README.md",
    "CONTRIBUTING.md",
    "ARCHITECTURE.md",
    "CLAUDE.md",
    "AGENTS.md",
];
const MAX_DESCRIPTION_CHARS: usize = 200;

/// Package managers in order of preference, with the lockfiles that reveal them.
const NODE_MANAGERS: [(&str, &[&str]); 4] = [
    ("bun", &["bun.lock", "bun.lockb"]),
    ("pnpm", &["pnpm-lock.yaml"]),
    ("yarn", &["yarn.lock"]),
    ("npm", &["package-lock.json"]),
];

pub struct RepoInfo {
    pub stack: String,
    pub description: String,
    pub build: Option<String>,
    pub test: Option<String>,
    /// Root-relative documentation worth reading before working in the repo.
    pub docs: Vec<String>,
}

/// What the build files found so far say. The first ecosystem to supply a value keeps it.
#[derive(Default)]
struct Found {
    stacks: Vec<&'static str>,
    description: Option<String>,
    build: Option<String>,
    test: Option<String>,
}

impl Found {
    fn add(
        &mut self,
        stack: &'static str,
        description: Option<String>,
        build: Option<&str>,
        test: Option<&str>,
    ) {
        self.stacks.push(stack);
        self.description = self
            .description
            .take()
            .or(description.filter(|text| !text.trim().is_empty()));
        self.build = self.build.take().or(build.map(str::to_string));
        self.test = self.test.take().or(test.map(str::to_string));
    }
}

pub fn detect(tree: &mut Tree, name: &str, spec: &RepoSpec) -> RepoInfo {
    let mut found = Found::default();
    rust(tree, name, &mut found);
    python(tree, &mut found);
    node(tree, &mut found);
    if tree.has("CMakeLists.txt") {
        found.add(
            "C++",
            None,
            Some("cmake -B build && cmake --build build"),
            Some("ctest --test-dir build"),
        );
    }

    let description = spec
        .description
        .clone()
        .or(found.description)
        .or_else(|| {
            tree.read_text("README.md")
                .and_then(|readme| readme_summary(&readme))
        })
        .unwrap_or_else(|| "(no description)".to_string());
    let mut docs: Vec<String> = DOC_FILES
        .iter()
        .filter(|file| tree.has(file))
        .map(|file| file.to_string())
        .collect();
    if tree.files().keys().any(|path| path.starts_with("docs/")) {
        docs.push("docs/".to_string());
    }
    RepoInfo {
        stack: if found.stacks.is_empty() {
            dominant_languages(tree.files().keys().map(String::as_str))
        } else {
            found.stacks.join(" + ")
        },
        description: truncate(&description, MAX_DESCRIPTION_CHARS),
        build: spec.build.clone().or(found.build),
        test: spec.test.clone().or(found.test),
        docs,
    }
}

fn rust(tree: &mut Tree, name: &str, found: &mut Found) {
    let Some(cargo) = tree.read_text("Cargo.toml") else {
        return;
    };
    // A root manifest that only declares a workspace describes nothing; the
    // member crate named after the repo usually speaks for it.
    let description = toml_string(&cargo, &["package", "description"])
        .or_else(|| toml_string(&cargo, &["workspace", "package", "description"]))
        .or_else(|| {
            let member = tree.read_text(&format!("{name}/Cargo.toml"))?;
            toml_string(&member, &["package", "description"])
        });
    found.add("Rust", description, Some("cargo build"), Some("cargo test"));
}

fn python(tree: &mut Tree, found: &mut Found) {
    let Some(pyproject) = tree.read_text("pyproject.toml") else {
        return;
    };
    let description = toml_string(&pyproject, &["project", "description"])
        .or_else(|| toml_string(&pyproject, &["tool", "poetry", "description"]));
    if tree.has("poetry.lock") {
        found.add(
            "Python",
            description,
            Some("poetry install"),
            Some("poetry run pytest"),
        );
    } else {
        found.add(
            "Python",
            description,
            Some("uv sync"),
            Some("uv run pytest"),
        );
    }
}

fn node(tree: &mut Tree, found: &mut Found) {
    let Some(text) = tree.read_text("package.json") else {
        return;
    };
    let package: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let manager = node_manager(tree, package["packageManager"].as_str().unwrap_or_default());
    let script = |name: &str| {
        package["scripts"][name]
            .is_string()
            .then(|| format!("{manager} run {name}"))
    };
    let stack = if tree.has("tsconfig.json") {
        "TypeScript"
    } else {
        "JavaScript"
    };
    let description = package["description"].as_str().map(str::to_string);
    found.add(
        stack,
        description,
        script("build").as_deref(),
        script("test").as_deref(),
    );
}

/// The `packageManager` field is an explicit choice; otherwise go by the lockfile.
fn node_manager(tree: &Tree, declared: &str) -> &'static str {
    NODE_MANAGERS
        .iter()
        .find(|(name, _)| declared.starts_with(name))
        .or_else(|| {
            NODE_MANAGERS
                .iter()
                .find(|(_, lockfiles)| lockfiles.iter().any(|lockfile| tree.has(lockfile)))
        })
        .map_or("npm", |(name, _)| name)
}

/// With no build file at the root (a repo of several projects, say), name the
/// languages that each make up at least a tenth of the source files.
fn dominant_languages<'a>(paths: impl Iterator<Item = &'a str>) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for language in paths.filter_map(symbols::language) {
        *counts.entry(language).or_default() += 1;
    }
    let total: usize = counts.values().sum();
    let mut ranked: Vec<(&str, usize)> = counts
        .into_iter()
        .filter(|(_, count)| count * 10 >= total)
        .collect();
    ranked.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    match ranked.is_empty() {
        true => "unknown".to_string(),
        false => ranked
            .iter()
            .map(|(language, _)| *language)
            .collect::<Vec<_>>()
            .join(" + "),
    }
}

/// Look up a string at a dotted path in a TOML document.
fn toml_string(text: &str, path: &[&str]) -> Option<String> {
    let document: toml::Table = toml::from_str(text).ok()?;
    let (first, rest) = path.split_first()?;
    let mut value = document.get(*first)?;
    for key in rest {
        value = value.get(key)?;
    }
    value.as_str().map(str::to_string)
}

/// The first paragraph of prose in a README, skipping headings, badges and markup.
fn readme_summary(readme: &str) -> Option<String> {
    let paragraph: Vec<&str> = readme
        .lines()
        .map(str::trim)
        .skip_while(|line| {
            line.is_empty() || line.starts_with(['#', '<', '!', '[', '=', '-', '*', '`'])
        })
        .take_while(|line| !line.is_empty())
        .collect();
    (!paragraph.is_empty()).then(|| paragraph.join(" "))
}

fn truncate(text: &str, max_chars: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}…", text[..cut].trim_end()),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readme_summary_skips_headings_and_badges() {
        let readme = "# backend\n\n[![ci](x.svg)](y)\n\nHTTP API for\nstock items.\n\n- a list\n";
        assert_eq!(
            readme_summary(readme).as_deref(),
            Some("HTTP API for stock items.")
        );
        assert_eq!(readme_summary("# title only\n"), None);
    }

    #[test]
    fn toml_string_walks_nested_tables() {
        let text = "[tool.poetry]\ndescription = \"a client\"\n";
        assert_eq!(
            toml_string(text, &["tool", "poetry", "description"]).as_deref(),
            Some("a client")
        );
        assert_eq!(toml_string(text, &["project", "description"]), None);
        assert_eq!(toml_string("not toml [", &["a"]), None);
    }

    #[test]
    fn dominant_languages_ranks_by_file_count_and_drops_the_long_tail() {
        let mut paths = vec!["web/a.ts"; 6];
        paths.extend(["svc/a.rs"; 12]);
        paths.extend(["tools/x.py", "README.md", "Makefile"]);
        assert_eq!(dominant_languages(paths.into_iter()), "Rust + TypeScript");
        assert_eq!(dominant_languages(["README.md"].into_iter()), "unknown");
    }

    #[test]
    fn truncate_cuts_on_a_character_boundary() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("ééééé", 3), "ééé…");
        assert_eq!(truncate("two  words\nhere", 100), "two words here");
    }
}
