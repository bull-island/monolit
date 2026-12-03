//! Works out what a repo is from the files at its root: its stack, a one-line
//! description, and how to build and test it. Values in the manifest win.

use std::collections::{BTreeMap, BTreeSet};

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
    jvm(tree, &mut found);
    if tree.has("CMakeLists.txt") {
        found.add(
            "C++",
            None,
            Some("cmake -B build && cmake --build build"),
            Some("ctest --test-dir build"),
        );
    }
    // A task runner at the root is how the repo's own people run things, and
    // its targets carry setup the language's default command knows nothing of.
    let tasks = taskfile_tasks(tree);
    if tasks.contains("build") {
        found.build = Some("task build".to_string());
    }
    if tasks.contains("test") {
        found.test = Some("task test".to_string());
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
        stack: stack(&found.stacks, tree.files().keys().map(String::as_str)),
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

/// Gradle and Maven projects. The wrapper script, when the repo carries one,
/// is the build its people use.
fn jvm(tree: &mut Tree, found: &mut Found) {
    const GRADLE: [&str; 4] = [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
    ];
    let (tool, build, test) = if GRADLE.iter().any(|file| tree.has(file)) {
        let gradle = if tree.has("gradlew") {
            "./gradlew"
        } else {
            "gradle"
        };
        (gradle, "build", "test")
    } else if tree.has("pom.xml") {
        let maven = if tree.has("mvnw") { "./mvnw" } else { "mvn" };
        (maven, "package", "test")
    } else {
        return;
    };
    let count = |extension: &str| {
        tree.files()
            .keys()
            .filter(|path| path.ends_with(extension))
            .count()
    };
    let stack = if count(".kt") > count(".java") {
        "Kotlin"
    } else {
        "Java"
    };
    found.add(
        stack,
        None,
        Some(&format!("{tool} {build}")),
        Some(&format!("{tool} {test}")),
    );
}

/// The names of the tasks a root `Taskfile.yml` defines. Read as text: the
/// keys one level under a top-level `tasks:`.
pub fn taskfile_tasks(tree: &mut Tree) -> BTreeSet<String> {
    const NAMES: [&str; 4] = [
        "Taskfile.yml",
        "Taskfile.yaml",
        "taskfile.yml",
        "taskfile.yaml",
    ];
    NAMES
        .iter()
        .find_map(|name| tree.read_text(name))
        .map(|text| task_names(&text))
        .unwrap_or_default()
}

/// The task names in the text of a Taskfile.
pub fn task_names(taskfile: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut lines = taskfile
        .lines()
        .skip_while(|line| line.trim_end() != "tasks:");
    lines.next();
    let mut task_indent = None;
    for line in lines {
        let content = line.trim();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            break;
        }
        if indent != *task_indent.get_or_insert(indent) {
            continue;
        }
        let key = content
            .strip_suffix(':')
            .or_else(|| content.split_once(": ").map(|(key, _)| key));
        if let Some(key) = key {
            names.insert(key.trim_matches(['"', '\'']).to_string());
        }
    }
    names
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

/// What a path counts as when a repo is described by what it mostly holds.
/// Terraform counts beside the programming languages, and so do deployment
/// manifests (as `infrastructure`, when the repo has charts or kustomizations),
/// so that an infrastructure repo is not named after its few helper scripts.
fn language<'a>(path: &str, infrastructure: &'a str) -> Option<&'a str> {
    if path.ends_with(".tf") {
        Some("Terraform")
    } else if !infrastructure.is_empty() && is_manifest(path) {
        Some(infrastructure)
    } else {
        symbols::language(path)
    }
}

fn is_manifest(path: &str) -> bool {
    [".yaml", ".yml", ".tpl"]
        .iter()
        .any(|extension| path.ends_with(extension))
}

/// The repo's stack: what its build files say, or failing that what it mostly
/// holds. Infrastructure is named when it is most of the repo, and comes
/// first; a chart folder inside a service does not make the service Helm.
fn stack<'a>(from_build_files: &[&'static str], paths: impl Iterator<Item = &'a str>) -> String {
    let paths: Vec<&str> = paths.collect();
    let file_name = |path: &&str| path.rsplit('/').next().unwrap_or(path).to_string();
    let has = |names: &[&str]| {
        paths
            .iter()
            .map(file_name)
            .any(|file| names.contains(&file.as_str()))
    };
    let mut kinds = Vec::new();
    if has(&["Chart.yaml", "Chart.yml"]) {
        kinds.push("Helm");
    }
    if has(&["kustomization.yaml", "kustomization.yml", "Kustomization"]) {
        kinds.push("Kubernetes");
    }
    let infrastructure = kinds.join(" + ");
    if from_build_files.is_empty() {
        return dominant_languages(paths.iter().copied(), &infrastructure);
    }

    // Build files for some helper code do not make an infrastructure repo a
    // code repo, and deployment files beside a service do not make it an
    // infrastructure repo: each is named only if it outnumbers the source.
    let count = |wanted: &dyn Fn(&str) -> bool| paths.iter().filter(|path| wanted(path)).count();
    let source = count(&|path| symbols::language(path).is_some());
    let mut parts = Vec::new();
    if !infrastructure.is_empty() && count(&is_manifest) > source {
        parts.push(infrastructure);
    }
    if count(&|path| path.ends_with(".tf")) > source {
        parts.push("Terraform".to_string());
    }
    parts.extend(from_build_files.iter().map(|stack| stack.to_string()));
    parts.join(" + ")
}

/// With no build file at the root (a repo of several projects, say), name
/// what each makes up at least a tenth of the repo's source, Terraform and,
/// where `infrastructure` names any, deployment manifests.
fn dominant_languages<'a>(paths: impl Iterator<Item = &'a str>, infrastructure: &str) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for language in paths.filter_map(|path| language(path, infrastructure)) {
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
        assert_eq!(
            dominant_languages(paths.into_iter(), ""),
            "Rust + TypeScript"
        );
        assert_eq!(dominant_languages(["README.md"].into_iter(), ""), "unknown");
    }

    #[test]
    fn infrastructure_is_named_before_the_scripts_beside_it() {
        let mut paths = vec!["modules/net/main.tf"; 12];
        paths.push("scripts/deploy.py");
        assert_eq!(stack(&[], paths.iter().copied()), "Terraform");
        assert_eq!(
            stack(&["Python"], paths.iter().copied()),
            "Terraform + Python"
        );
        assert_eq!(
            stack(&["Python"], ["a.tf", "a.py", "b.py"].into_iter()),
            "Python"
        );

        let gitops = [
            "apps/web/Chart.yaml",
            "apps/web/templates/deployment.yaml",
            "clusters/prod/kustomization.yaml",
        ];
        assert_eq!(stack(&[], gitops.into_iter()), "Helm + Kubernetes");
        assert_eq!(stack(&[], ["notes.txt"].into_iter()), "unknown");
        // A couple of helper scripts in such a repo do not rename it.
        let mut with_scripts = vec!["apps/web/templates/deployment.yaml"; 30];
        with_scripts.extend(["apps/web/Chart.yaml", "tools/a.py", "tools/b.py"]);
        assert_eq!(stack(&[], with_scripts.iter().copied()), "Helm");
    }

    #[test]
    fn a_chart_folder_does_not_make_a_service_infrastructure() {
        let mut service = vec!["src/app/handlers.py"; 40];
        service.extend([
            "deploy/chart/Chart.yaml",
            "deploy/chart/values.yaml",
            "deploy/chart/templates/deployment.yaml",
            ".github/workflows/ci.yml",
        ]);
        assert_eq!(stack(&["Python"], service.iter().copied()), "Python");
        // YAML with no chart or kustomization beside it is configuration, not a stack.
        assert_eq!(
            stack(&[], ["a.py", "ci.yml", "b.yml", "c.yaml"].into_iter()),
            "Python"
        );
        // Mostly charts, with build files for a helper package: both are said.
        let mut charts = vec!["charts/web/templates/deployment.yaml"; 30];
        charts.extend(["charts/web/Chart.yaml", "tools/render.py"]);
        assert_eq!(stack(&["Python"], charts.iter().copied()), "Helm + Python");
    }

    #[test]
    fn task_names_are_the_keys_under_tasks() {
        let taskfile = "version: '3'\n\nvars:\n  test: not a task\n\ntasks:\n  default:\n    cmds:\n      - task: test\n\n  # runs the suite\n  test:\n    env:\n      build: nested, not a task\n    cmds: [pytest]\n  \"lint:fix\": ruff check --fix\n  check: {cmds: [ruff check]}\n\nincludes:\n  build: ./other\n";
        assert_eq!(
            task_names(taskfile),
            BTreeSet::from(["default", "test", "lint:fix", "check"].map(String::from))
        );
        assert!(task_names("version: '3'\n").is_empty());
    }

    #[test]
    fn truncate_cuts_on_a_character_boundary() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("ééééé", 3), "ééé…");
        assert_eq!(truncate("two  words\nhere", 100), "two words here");
    }
}
