//! `monolit mode`: the two ways a workspace is worked in.
//!
//! In prototype mode one large change is built across several repos before
//! any of it is reviewed: one branch per repo, everything uncommitted, and a
//! log of units so pull requests can be cut later. A second branch or worktree
//! there only duplicates work, so a `PreToolUse` hook refuses to create one.
//! It stops the agent's tool calls, not the owner's own terminal.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};

use crate::hook;
use crate::manifest::{self, Mode, Workspace};
use crate::map;
use crate::unit;

/// `monolit mode`: say which mode is on.
pub fn show(ws: &Workspace) {
    let mode = ws.manifest.workspace.mode;
    println!("{}: {}", mode.name(), mode.rule());
    let other = match mode {
        Mode::Prototype => Mode::Production,
        Mode::Production => Mode::Prototype,
    };
    println!("`monolit mode {}` switches", other.name());
}

/// `monolit mode <mode>`: write it to the manifest, then bring the generated
/// instructions and the hooks into line with it.
pub fn set(ws: &Workspace, name: &str) -> Result<()> {
    let mode = match name {
        "prototype" => Mode::Prototype,
        "production" => Mode::Production,
        _ => bail!("there is no mode {name:?}; the modes are `prototype` and `production`"),
    };
    if mode == ws.manifest.workspace.mode {
        println!("already in {} mode", mode.name());
        return Ok(());
    }
    // A unit only means something on prototype mode's one uncommitted branch.
    if let Some(open) = unit::open(ws).filter(|_| mode == Mode::Production) {
        bail!(
            "unit {} is open; close it with `monolit unit done` before leaving prototype mode",
            open.name
        );
    }
    manifest::set_mode(&ws.root, mode)?;
    println!("{}: {}", mode.name(), mode.rule());
    let ws = Workspace::discover()?;
    map::map(&ws)?;
    match hook::reinstall(&ws)? {
        true if mode == Mode::Prototype => println!(
            "the hook that refuses new branches and worktrees is installed in .claude/settings.json"
        ),
        true => println!(
            "the hook that refuses new branches and worktrees is removed from .claude/settings.json"
        ),
        false if mode == Mode::Prototype => println!(
            "no monolit hooks are installed, so nothing enforces this; `monolit hook install` adds them"
        ),
        false => {}
    }
    Ok(())
}

/// What the `PreToolUse` hook runs, with Claude Code's description of the tool
/// call on stdin. In prototype mode, a shell command that would create a branch
/// or worktree in a managed repo is refused: exit status 2 blocks the call and
/// hands the one line on stderr to Claude.
pub fn branch_guard(ws: &Workspace) -> Result<ExitCode> {
    if ws.manifest.workspace.mode != Mode::Prototype {
        return Ok(ExitCode::SUCCESS);
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    // Input that is not what Claude Code sends is not a tool call to refuse.
    let call: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    let Some(command) = call["tool_input"]["command"].as_str() else {
        return Ok(ExitCode::SUCCESS);
    };
    let cwd = call["cwd"]
        .as_str()
        .map_or_else(|| ws.root.clone(), PathBuf::from);
    match refusal(ws, &cwd, command) {
        Some(reason) => {
            eprintln!("{reason}");
            Ok(ExitCode::from(2))
        }
        None => Ok(ExitCode::SUCCESS),
    }
}

/// Why a shell command run in `cwd` must not go ahead in prototype mode, if it
/// would create a branch or a worktree in a managed repo.
fn refusal(ws: &Workspace, cwd: &Path, command: &str) -> Option<String> {
    let mut dir = cwd.to_path_buf();
    let separated = command.replace("&&", ";").replace("||", ";");
    for segment in separated.split([';', '|', '&', '\n']) {
        let words: Vec<&str> = segment
            .split_whitespace()
            .map(|word| word.trim_matches(['"', '\'', '(', ')', '`', '$', '{', '}']))
            .filter(|word| !word.is_empty())
            .collect();
        if words.first() == Some(&"cd") {
            if let Some(target) = words.get(1) {
                dir = resolve(&dir, target);
            }
            continue;
        }
        let Some(git) = words
            .iter()
            .position(|word| *word == "git" || word.ends_with("/git"))
        else {
            continue;
        };
        // Options before the subcommand; `-C` says where git really runs.
        let mut target = dir.clone();
        let mut args = &words[git + 1..];
        loop {
            match args {
                ["-C", path, rest @ ..] => {
                    target = resolve(&target, path);
                    args = rest;
                }
                ["-c", _, rest @ ..] => args = rest,
                [option, rest @ ..] if option.starts_with('-') => args = rest,
                _ => break,
            }
        }
        let Some(what) = creates(args) else {
            continue;
        };
        if let Some(repo) = managed_repo(ws, &target) {
            return Some(format!(
                "prototype mode: no new {what} in {repo}; keep to its one branch, and mark off \
                 this piece of work with `monolit unit start <name>` instead"
            ));
        }
    }
    None
}

/// Whether git arguments, from the subcommand on, would create a branch or a
/// worktree, and which.
fn creates(args: &[&str]) -> Option<&'static str> {
    // `-b`, or a cluster of short options that has it, such as `-tb`.
    let short = |arg: &str, letters: [char; 2]| {
        arg.starts_with('-') && !arg.starts_with("--") && arg.contains(letters)
    };
    let (subcommand, rest) = args.split_first()?;
    let creates = match *subcommand {
        "worktree" => return (rest.first() == Some(&"add")).then_some("worktree"),
        "switch" => rest.iter().any(|arg| {
            matches!(*arg, "--create" | "--force-create" | "--orphan") || short(arg, ['c', 'C'])
        }),
        "checkout" => rest
            .iter()
            .any(|arg| *arg == "--orphan" || short(arg, ['b', 'B'])),
        "branch" => {
            // Options under which a name on the command line is not a branch to create.
            const NOT_CREATING: [&str; 17] = [
                "-d",
                "-D",
                "--delete",
                "-l",
                "--list",
                "-m",
                "-M",
                "--move",
                "--show-current",
                "--contains",
                "--no-contains",
                "--merged",
                "--no-merged",
                "--points-at",
                "-u",
                "--unset-upstream",
                "--edit-description",
            ];
            let other = rest
                .iter()
                .any(|arg| NOT_CREATING.contains(arg) || arg.starts_with("--set-upstream-to"));
            !other && rest.iter().any(|arg| !arg.starts_with('-'))
        }
        _ => false,
    };
    creates.then_some("branch")
}

/// `target` as a path from `base`, with `.` and `..` worked out by name alone.
fn resolve(base: &Path, target: &str) -> PathBuf {
    let joined = base.join(target);
    let mut resolved = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

/// The managed repo a directory is inside, if any. The workspace root itself
/// is the top-level repository, which is the owner's to branch as he likes.
fn managed_repo(ws: &Workspace, dir: &Path) -> Option<String> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let (root, dir) = (real(&ws.root), real(dir));
    let inside = dir.strip_prefix(&root).ok()?;
    let first = inside.components().next()?.as_os_str().to_str()?;
    ws.manifest
        .repos
        .contains_key(first)
        .then(|| first.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_commands_that_create_a_branch_or_worktree_are_caught() {
        for (command, what) in [
            ("worktree add ../spike", "worktree"),
            ("switch -c spike", "branch"),
            ("switch --create spike origin/main", "branch"),
            ("switch -fC spike", "branch"),
            ("checkout -b spike", "branch"),
            ("checkout -tb spike origin/spike", "branch"),
            ("checkout --orphan fresh", "branch"),
            ("branch spike", "branch"),
            ("branch --track spike origin/spike", "branch"),
            ("branch -c main copy", "branch"),
        ] {
            let args: Vec<&str> = command.split(' ').collect();
            assert_eq!(creates(&args), Some(what), "{command}");
        }
        for command in [
            "switch main",
            "switch -",
            "checkout main",
            "checkout -- src/lib.rs",
            "branch",
            "branch -vv",
            "branch --list spike*",
            "branch -d spike",
            "branch -m old new",
            "branch --show-current",
            "branch -u origin/main",
            "worktree list",
            "worktree remove ../spike",
            "status",
            "commit -m branch",
        ] {
            let args: Vec<&str> = command.split(' ').collect();
            assert_eq!(creates(&args), None, "{command}");
        }
    }

    #[test]
    fn paths_are_resolved_by_name() {
        let base = Path::new("/work/api");
        assert_eq!(resolve(base, "../web/./src"), Path::new("/work/web/src"));
        assert_eq!(resolve(base, "/elsewhere"), Path::new("/elsewhere"));
    }
}
