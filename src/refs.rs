//! `monolit refs`: every place a name is used, across all repos.
//!
//! This is a whole-word text search of each clone's working tree, so it sees
//! uncommitted work, and also matches in comments and strings.

use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::git;
use crate::manifest::Workspace;
use crate::sync::print_table;

/// Lines shown per repo before the rest are only counted.
const MAX_LINES_PER_REPO: usize = 15;
/// Longer lines, usually generated or minified files, are cut here.
const MAX_LINE_CHARS: usize = 160;

/// Print where `name` appears as a whole word: a count per repo, then the lines.
pub fn refs(ws: &Workspace, name: &str) -> Result<()> {
    let mut found: Vec<(&str, Vec<String>)> = Vec::new();
    for repo in ws.manifest.repos.keys() {
        let lines = grep(ws, repo, name)?;
        if !lines.is_empty() {
            found.push((repo, lines));
        }
    }
    if found.is_empty() {
        println!("no use of {name:?} in any repo");
        return Ok(());
    }

    let rows: Vec<[String; 2]> = found
        .iter()
        .map(|(repo, lines)| {
            let mut files: Vec<&str> = lines
                .iter()
                .filter_map(|line| line.split(':').next())
                .collect();
            files.dedup();
            [
                repo.to_string(),
                format!("{} line(s) in {} file(s)", lines.len(), files.len()),
            ]
        })
        .collect();
    print_table(["repo", "uses"], &rows);
    for (repo, lines) in &found {
        println!();
        for line in lines.iter().take(MAX_LINES_PER_REPO) {
            println!("{repo}/{}", shorten(line));
        }
        if lines.len() > MAX_LINES_PER_REPO {
            println!("... {} more in {repo}/", lines.len() - MAX_LINES_PER_REPO);
        }
    }
    if std::env::current_dir().is_ok_and(|cwd| cwd != ws.root) {
        println!("(paths are relative to {})", ws.root.display());
    }
    Ok(())
}

/// The `path:line:text` matches in one clone: tracked files and new ones not yet added.
fn grep(ws: &Workspace, repo: &str, name: &str) -> Result<Vec<String>> {
    let dir = ws.root.join(repo);
    if !git::is_repo(&dir) {
        return Ok(Vec::new());
    }
    let output = Command::new("git")
        .arg("-C")
        .arg(&dir)
        .args(["grep", "--untracked", "-I", "-n", "-w", "-F", "-e", name])
        .output()
        .context("failed to run git grep")?;
    // Exit status 1 is how git grep says it found nothing.
    if !output.status.success() && output.status.code() != Some(1) {
        bail!(
            "git grep failed in {repo}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect())
}

/// `path:line:text` with the text trimmed and cut to a readable length.
fn shorten(line: &str) -> String {
    let mut parts = line.splitn(3, ':');
    let (Some(path), Some(number), Some(text)) = (parts.next(), parts.next(), parts.next()) else {
        return line.to_string();
    };
    let text = text.trim();
    let cut: String = text.chars().take(MAX_LINE_CHARS).collect();
    let ellipsis = if cut.len() < text.len() { "..." } else { "" };
    format!("{path}:{number}: {cut}{ellipsis}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lines_are_cut_and_indentation_dropped() {
        assert_eq!(
            shorten("src/a.rs:7:    let x = y;"),
            "src/a.rs:7: let x = y;"
        );
        let long = format!("a.js:1:{}", "x".repeat(500));
        assert_eq!(shorten(&long).len(), "a.js:1: ".len() + MAX_LINE_CHARS + 3);
    }
}
