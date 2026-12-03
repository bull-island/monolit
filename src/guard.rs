//! `monolit guard`: words that must not get into a managed repo.
//!
//! The workspace tool's own name is the default: colleagues who do not use it
//! should never meet it in a comment or a docstring. Only the lines a repo is
//! about to gain are looked at, which are the lines its working tree adds to
//! the point where it left upstream, plus its untracked files. Nothing else is
//! read, and no line's text is ever printed.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;

use crate::git::{self, git};
use crate::manifest::Workspace;
use crate::sync::print_table;

/// The hits the after-turn hook last handed to the agent, so it hands each set over once.
const REPORTED: &str = ".monolit/guard-reported";
/// Larger untracked files are data, not prose or code someone typed a name into.
const MAX_UNTRACKED_BYTES: u64 = 1 << 20;

/// A guarded word in a line a repo would gain.
#[derive(Debug, PartialEq)]
pub struct Hit {
    pub repo: String,
    pub file: String,
    pub line: usize,
    pub word: String,
}

/// The manifest's words in lower case, without blanks.
fn words(ws: &Workspace) -> Vec<String> {
    ws.manifest
        .guard
        .words
        .iter()
        .map(|word| word.trim().to_lowercase())
        .filter(|word| !word.is_empty())
        .collect()
}

/// Every guarded word in the lines the workspace's repos would gain.
pub fn scan(ws: &Workspace) -> Result<Vec<Hit>> {
    let words = words(ws);
    if words.is_empty() {
        return Ok(Vec::new());
    }
    let lock = ws.lock()?;
    let mut hits = Vec::new();
    for name in ws.manifest.repos.keys() {
        let dir = ws.root.join(name);
        if !git::is_repo(&dir) {
            continue;
        }
        let upstream = format!("origin/{}", ws.tracked_branch(&lock, name)?);
        hits.extend(scan_repo(name, &dir, &upstream, &words)?);
    }
    Ok(hits)
}

/// How many guarded words the lines one repo would gain contain.
pub fn count(ws: &Workspace, name: &str, upstream: &str) -> Result<usize> {
    let words = words(ws);
    if words.is_empty() {
        return Ok(0);
    }
    Ok(scan_repo(name, &ws.root.join(name), upstream, &words)?.len())
}

fn scan_repo(name: &str, dir: &Path, upstream: &str, words: &[String]) -> Result<Vec<Hit>> {
    // Against the point where the checkout left upstream, so a line upstream
    // has since removed is not mistaken for one the checkout adds.
    let base = git(dir, &["merge-base", "HEAD", upstream]).unwrap_or_else(|_| upstream.to_string());
    let diff = git(
        dir,
        &[
            "-c",
            "core.quotepath=off",
            "diff",
            "--unified=0",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &base,
            "--",
        ],
    )?;
    let mut added = added_lines(&diff);

    let untracked = git(dir, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    for file in untracked.split('\0').filter(|file| !file.is_empty()) {
        let path = dir.join(file);
        if fs::metadata(&path).is_ok_and(|meta| meta.len() > MAX_UNTRACKED_BYTES) {
            continue;
        }
        // A file that is not text has no lines to speak of.
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for (index, line) in text.lines().enumerate() {
            added.push((file.to_string(), index + 1, line.to_string()));
        }
    }

    let mut hits = Vec::new();
    for (file, line, text) in added {
        let text = text.to_lowercase();
        for word in words.iter().filter(|word| text.contains(word.as_str())) {
            hits.push(Hit {
                repo: name.to_string(),
                file: file.clone(),
                line,
                word: word.clone(),
            });
        }
    }
    Ok(hits)
}

/// The lines a `git diff --unified=0` adds: file, line number in the new file, text.
fn added_lines(diff: &str) -> Vec<(String, usize, String)> {
    let mut added = Vec::new();
    let mut file = String::new();
    // Lines still to come in the current hunk; outside a hunk every line is a header.
    let (mut removed_left, mut added_left, mut number) = (0, 0, 0);
    for line in diff.lines() {
        if removed_left > 0 && line.starts_with('-') {
            removed_left -= 1;
        } else if added_left > 0 && line.starts_with('+') {
            added.push((file.clone(), number, line[1..].to_string()));
            number += 1;
            added_left -= 1;
        } else if let Some(path) = line.strip_prefix("+++ ") {
            let path = path.trim_end_matches('\t').trim_matches('"');
            file = path.strip_prefix("b/").unwrap_or(path).to_string();
        } else if let Some(hunk) = line.strip_prefix("@@ -") {
            let mut ranges = hunk.split(' ');
            let old = ranges.next().unwrap_or_default();
            let new = ranges.next().unwrap_or_default().trim_start_matches('+');
            removed_left = range(old).1;
            (number, added_left) = range(new);
        }
    }
    added
}

/// A hunk range, `start` or `start,count`: its start and its count.
fn range(text: &str) -> (usize, usize) {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    (start.parse().unwrap_or(0), count.parse().unwrap_or(0))
}

fn rows(hits: &[Hit]) -> Vec<[String; 3]> {
    hits.iter()
        .map(|hit| {
            [
                hit.repo.clone(),
                format!("{}:{}", hit.file, hit.line),
                hit.word.clone(),
            ]
        })
        .collect()
}

/// "1 guarded word" or "3 guarded words".
pub fn counted(count: usize) -> String {
    format!("{count} guarded word{}", if count == 1 { "" } else { "s" })
}

/// Print every hit. Returns whether there was none.
pub fn guard(ws: &Workspace) -> Result<bool> {
    let hits = scan(ws)?;
    if hits.is_empty() {
        println!("no guarded word in the lines any repo would gain");
        return Ok(true);
    }
    print_table(["repo", "file:line", "word"], &rows(&hits));
    println!(
        "{} in lines these repos would gain; take them out before anything is committed",
        counted(hits.len())
    );
    Ok(false)
}

/// What the after-turn hook runs. A set of hits blocks the stop once: the same
/// hits with nothing new among them are not reported again, so Claude is never
/// held in a turn over a word the user has decided to keep.
pub fn hook(ws: &Workspace) -> Result<ExitCode> {
    let hits = scan(ws)?;
    let path = ws.root.join(REPORTED);
    let found: Vec<String> = rows(&hits).iter().map(|row| row.join("\t")).collect();
    let reported = fs::read_to_string(&path).unwrap_or_default();
    let reported: Vec<&str> = reported.lines().collect();
    let anything_new = found.iter().any(|hit| !reported.contains(&hit.as_str()));
    if found.is_empty() {
        // Nothing to remember; a word that comes back is reported afresh.
        let _ = fs::remove_file(&path);
    } else {
        fs::create_dir_all(ws.root.join(".monolit"))?;
        fs::write(&path, found.join("\n") + "\n")?;
    }
    if !anything_new {
        return Ok(ExitCode::SUCCESS);
    }
    print_table(["repo", "file:line", "word"], &rows(&hits));
    println!(
        "\nThese lines would put a guarded word into a repo that colleagues share, who do not \
         use this workspace's tooling. Take the word out of each line, or tell the user why it \
         should stay."
    );
    Ok(ExitCode::from(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn added_lines_are_numbered_as_in_the_new_file() {
        let diff = "\
diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -3 +3,2 @@ fn context()
-old
+new
++++ looks like a header
@@ -10,0 +12 @@
+appended
diff --git a/new.txt b/new.txt
new file mode 100644
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+one
+two
\\ No newline at end of file
";
        let lines = added_lines(diff);
        let expected = [
            ("src/a.rs", 3, "new"),
            ("src/a.rs", 4, "+++ looks like a header"),
            ("src/a.rs", 12, "appended"),
            ("new.txt", 1, "one"),
            ("new.txt", 2, "two"),
        ];
        assert_eq!(lines.len(), expected.len(), "{lines:?}");
        for ((file, line, text), expected) in lines.iter().zip(expected) {
            assert_eq!((file.as_str(), *line, text.as_str()), expected);
        }
    }

    #[test]
    fn removed_lines_that_look_like_headers_are_not_mistaken_for_one() {
        let diff = "\
--- a/a.md
+++ b/a.md
@@ -1,2 +1 @@
--- a rule
-+++ b/other.md
+kept
";
        assert_eq!(
            added_lines(diff),
            vec![("a.md".to_string(), 1, "kept".to_string())]
        );
    }
}
