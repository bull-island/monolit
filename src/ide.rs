//! Keeps an IDE's list of git roots in step with the clones.
//!
//! IntelliJ shows a clone's git state only if `.idea/vcs.xml` maps its
//! directory to Git; a clone that is not mapped looks like a folder of ignored
//! files. With `[ide] intellij = true`, every clone gets a mapping. The file is
//! the owner's: it is edited as text, so its formatting stays, and only the
//! mappings monolit added itself (recorded in the lock) are ever taken out.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::git;
use crate::manifest::{Lock, Mode, Workspace};

const VCS: &str = ".idea/vcs.xml";
const COMPONENT: &str = "name=\"VcsDirectoryMappings\"";
/// How IntelliJ writes the project's own directory.
const PROJECT_DIR: &str = "$PROJECT_DIR$";

/// The `directory` IntelliJ would write for a path: relative to the project
/// when the path is inside it.
fn directory(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(inside) => format!("{PROJECT_DIR}/{}", inside.to_string_lossy()),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

/// A mapping's `directory` as a plain path, so the two ways of writing one compare equal.
fn absolute(root: &Path, directory: &str) -> String {
    match directory.strip_prefix(PROJECT_DIR) {
        Some(inside) => format!("{}{inside}", root.to_string_lossy()),
        None => directory.to_string(),
    }
}

fn mapping(directory: &str) -> String {
    format!("<mapping directory=\"{directory}\" vcs=\"Git\" />")
}

/// What to call a root when telling the user about it.
fn label(directory: &str) -> &str {
    directory
        .strip_prefix(PROJECT_DIR)
        .map_or(directory, |inside| inside.trim_start_matches('/'))
}

/// The `directory` of every mapping in the file.
fn directories(text: &str) -> BTreeSet<&str> {
    text.split("<mapping ")
        .skip(1)
        .filter_map(|rest| {
            let element = rest.split("/>").next()?;
            let value = element.split_once("directory=\"")?.1;
            Some(value.split_once('"')?.0)
        })
        .collect()
}

/// The roots among `wanted` that the file does not map yet.
fn unmapped_among(root: &Path, text: &str, wanted: &[String]) -> Vec<String> {
    let mapped: BTreeSet<String> = directories(text)
        .into_iter()
        .map(|directory| absolute(root, directory))
        .collect();
    wanted
        .iter()
        .filter(|directory| !mapped.contains(&absolute(root, directory)))
        .cloned()
        .collect()
}

/// Clones that IntelliJ does not treat as git roots, when the project has a
/// `vcs.xml` to say so. Empty when there is no IntelliJ project here.
pub fn unmapped(ws: &Workspace) -> BTreeSet<String> {
    let Ok(text) = fs::read_to_string(ws.root.join(VCS)) else {
        return BTreeSet::new();
    };
    clones(ws)
        .into_iter()
        .filter(|name| {
            let root = directory(&ws.root, &ws.root.join(name));
            !unmapped_among(&ws.root, &text, &[root]).is_empty()
        })
        .collect()
}

fn clones(ws: &Workspace) -> Vec<String> {
    ws.manifest
        .repos
        .keys()
        .filter(|name| git::is_repo(&ws.root.join(name)))
        .cloned()
        .collect()
}

/// The git roots the IDE should show: every clone, and in production mode
/// every worktree of a clone as well. Prototype mode has one branch per repo,
/// so a worktree there is not something to work in.
fn wanted(ws: &Workspace) -> Vec<String> {
    let mut wanted = Vec::new();
    for name in clones(ws) {
        let dir = ws.root.join(&name);
        wanted.push(directory(&ws.root, &dir));
        if ws.manifest.workspace.mode == Mode::Production {
            let listing = git::git(&dir, &["worktree", "list", "--porcelain"]).unwrap_or_default();
            wanted.extend(
                listing
                    .lines()
                    .filter_map(|line| line.strip_prefix("worktree "))
                    .skip(1)
                    .map(|path| directory(&ws.root, Path::new(path))),
            );
        }
    }
    wanted
}

/// Whether the workspace root is an IntelliJ project that lists its git roots.
pub fn has_project(root: &Path) -> bool {
    root.join(VCS).is_file()
}

/// Give every root that is wanted a git mapping, and take out the mappings
/// monolit added for roots that no longer are. Does nothing unless the manifest
/// asks for it and the root is an IntelliJ project. Returns what changed, for printing.
pub fn sync_roots(ws: &Workspace, lock: &mut Lock) -> Result<Option<String>> {
    if !ws.manifest.ide.intellij || !ws.root.join(".idea").is_dir() {
        return Ok(None);
    }
    let path = ws.root.join(VCS);
    let existing = fs::read_to_string(&path).unwrap_or_default();
    let wanted = wanted(ws);

    // Out first: mappings of ours for roots that are gone.
    let gone: Vec<String> = lock
        .ide
        .intellij_roots
        .iter()
        .filter(|directory| !wanted.contains(directory))
        .cloned()
        .collect();
    let mut text: String = existing
        .split_inclusive('\n')
        .filter(|line| {
            !gone
                .iter()
                .any(|directory| line.trim() == mapping(directory))
        })
        .collect();
    lock.ide
        .intellij_roots
        .retain(|directory| !gone.contains(directory));

    let missing = unmapped_among(&ws.root, &text, &wanted);
    if !missing.is_empty() {
        text = with_mappings(&text, &missing);
        lock.ide.intellij_roots.extend(missing.iter().cloned());
        lock.ide.intellij_roots.sort();
        lock.ide.intellij_roots.dedup();
    }
    if text == existing {
        return Ok(None);
    }
    fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
    let labels = |directories: &[String]| {
        directories
            .iter()
            .map(|directory| label(directory))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut changes = Vec::new();
    if !missing.is_empty() {
        changes.push(format!("added git roots for {}", labels(&missing)));
    }
    if !gone.is_empty() {
        changes.push(format!("removed its git roots for {}", labels(&gone)));
    }
    Ok(Some(format!("ide: {} in {VCS}", changes.join(", "))))
}

/// `text` with a mapping for each of `directories` after the mappings already
/// there, in the file's own indentation and line endings.
fn with_mappings(text: &str, directories: &[String]) -> String {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let indent_of = |line: &str| line[..line.len() - line.trim_start().len()].to_string();
    let rendered = |indent: &str| -> String {
        directories
            .iter()
            .map(|directory| format!("{indent}{}{newline}", mapping(directory)))
            .collect()
    };

    let Some(start) = lines.iter().position(|line| line.contains(COMPONENT)) else {
        // No list of roots yet: add one, or write the whole file.
        let component = format!(
            "  <component {COMPONENT}>{newline}{}  </component>{newline}",
            rendered("    ")
        );
        return match text.rfind("</project>") {
            Some(end) => format!("{}{component}{}", &text[..end], &text[end..]),
            None => format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>{newline}\
                 <project version=\"4\">{newline}{component}</project>{newline}"
            ),
        };
    };
    let outer = indent_of(lines[start]);
    let unit = if outer.contains('\t') { "\t" } else { "  " };
    let mut out = String::new();
    if lines[start].trim_end().ends_with("/>") {
        // An empty list, written as one self-closing element.
        out.extend(lines[..start].iter().copied());
        out.push_str(&format!("{outer}<component {COMPONENT}>{newline}"));
        out.push_str(&rendered(&format!("{outer}{unit}")));
        out.push_str(&format!("{outer}</component>{newline}"));
        out.extend(lines[start + 1..].iter().copied());
        return out;
    }
    let end = lines[start..]
        .iter()
        .position(|line| line.contains("</component>"))
        .map_or(lines.len(), |offset| start + offset);
    let indent = lines[start..end]
        .iter()
        .rev()
        .find(|line| line.trim_start().starts_with("<mapping "))
        .map_or_else(|| format!("{outer}{unit}"), |line| indent_of(line));
    out.extend(lines[..end].iter().copied());
    out.push_str(&rendered(&indent));
    out.extend(lines[end..].iter().copied());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names
            .iter()
            .map(|name| format!("{PROJECT_DIR}/{name}"))
            .collect()
    }

    #[test]
    fn a_root_is_the_same_however_its_directory_is_written() {
        let root = Path::new("/work");
        assert_eq!(directory(root, Path::new("/work/api")), "$PROJECT_DIR$/api");
        assert_eq!(
            directory(root, Path::new("/elsewhere/api")),
            "/elsewhere/api"
        );
        let text = "<mapping directory=\"/work/api\" vcs=\"Git\" />";
        let wanted = names(&["api", "web"]);
        assert_eq!(unmapped_among(root, text, &wanted), names(&["web"]));
        assert_eq!(label("$PROJECT_DIR$/api"), "api");
        assert_eq!(label("/elsewhere/api"), "/elsewhere/api");
    }

    #[test]
    fn mappings_are_added_in_the_files_own_style() {
        let text = "<project version=\"4\">\r\n\t<component name=\"VcsDirectoryMappings\">\r\n\t\t<mapping directory=\"\" vcs=\"Git\" />\r\n\t</component>\r\n</project>\r\n";
        assert_eq!(
            with_mappings(text, &names(&["api"])),
            "<project version=\"4\">\r\n\t<component name=\"VcsDirectoryMappings\">\r\n\t\t<mapping directory=\"\" vcs=\"Git\" />\r\n\t\t<mapping directory=\"$PROJECT_DIR$/api\" vcs=\"Git\" />\r\n\t</component>\r\n</project>\r\n"
        );
    }

    #[test]
    fn a_missing_or_empty_list_of_roots_is_created() {
        let empty =
            "<project version=\"4\">\n  <component name=\"VcsDirectoryMappings\" />\n</project>\n";
        let expected = "<project version=\"4\">\n  <component name=\"VcsDirectoryMappings\">\n    <mapping directory=\"$PROJECT_DIR$/api\" vcs=\"Git\" />\n  </component>\n</project>\n";
        assert_eq!(with_mappings(empty, &names(&["api"])), expected);
        assert_eq!(
            with_mappings("<project version=\"4\">\n</project>\n", &names(&["api"])),
            expected
        );
        assert_eq!(
            with_mappings("", &names(&["api"])),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{expected}")
        );
    }

    #[test]
    fn directories_reads_every_mapping() {
        let text = "<mapping directory=\"$PROJECT_DIR$/a\" vcs=\"Git\" />\n<mapping vcs=\"Git\" directory=\"/abs/b\"/>";
        assert_eq!(
            directories(text),
            BTreeSet::from(["$PROJECT_DIR$/a", "/abs/b"])
        );
    }
}
