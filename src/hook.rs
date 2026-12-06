//! `monolit hook`: a Claude Code SessionStart hook that runs the ordinary safe sync.
//!
//! The hook is `async`, so the session starts without waiting on the network,
//! and its output goes to the sync log rather than into the model's context
//! (Claude Code adds a synchronous SessionStart hook's stdout to the context).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::manifest::{Mode, Workspace};
use crate::schedule::{LOG, NO_PROMPT_ENV};
use crate::testing::{self, Options, Outcome};

const SETTINGS: &str = ".claude/settings.json";
/// Fresh sessions and resumed ones; `/clear` and compaction do not need another fetch.
const MATCHER: &str = "startup|resume";
/// What every command monolit writes contains; it is how `install` and `remove`
/// recognise their own entry without adding fields Claude Code might reject.
const MARKER: &str = "schedule run";
/// The same, for the after-turn test hook.
const CHECK_MARKER: &str = "hook check";
/// The same, for the after-turn guard against words that must stay out of the repos.
const GUARD_MARKER: &str = "hook guard";
/// The same, for the after-turn run of each changed repo's check.
const VERIFY_MARKER: &str = "hook verify";
/// The same, for what a session is told as it starts.
const SESSION_MARKER: &str = "hook session";
/// The same, for prototype mode's refusal of new branches and worktrees.
const BRANCH_MARKER: &str = "hook branch-guard";
/// The same, for the mark each tool call leaves, which automatic syncs wait on.
const ACTIVITY_MARKER: &str = "hook activity";
/// The events monolit writes hooks for.
const EVENTS: [&str; 3] = ["SessionStart", "Stop", "PreToolUse"];
/// The workspace, as Claude Code tells every hook, and monolit as found on
/// `PATH`: the settings file then works in any clone on any machine, so it can
/// be committed with the workspace.
const ROOT: &str = "\"$CLAUDE_PROJECT_DIR\"";
const EXE: &str = "monolit";

/// Quote for `sh`.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The sync, in the workspace, failing rather than prompting, appending to the log.
fn command() -> String {
    let env: Vec<String> = NO_PROMPT_ENV
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    format!(
        "cd {ROOT} && mkdir -p .monolit && {env} {EXE} {MARKER} >> {LOG} 2>&1",
        env = env.join(" "),
    )
}

/// The session-start group: the sync, in the background, and beside it what
/// needs attention, whose few lines Claude Code adds to the session's context.
fn entry(command: &str, session: &str) -> Value {
    json!({
        "matcher": MATCHER,
        "hooks": [
            { "type": "command", "command": command, "async": true },
            { "type": "command", "command": session },
        ],
    })
}

/// Snapshot, then print what needs attention. Its stdout is for the model;
/// anything that goes wrong belongs in the log.
fn session_command() -> String {
    format!("cd {ROOT} && mkdir -p .monolit && {EXE} {SESSION_MARKER} 2>> {LOG}")
}

/// Run one of monolit's after-turn checks, named by its marker. Exit status 2
/// is what tells Claude Code to keep the turn going, and it hands stderr to
/// the model as the reason.
fn after_turn_command(marker: &str) -> String {
    format!("cd {ROOT} && {EXE} {marker} 1>&2")
}

/// A `Stop` matcher group that runs one after-turn check.
fn after_turn_entry(marker: &str) -> Value {
    json!({
        "hooks": [{ "type": "command", "command": after_turn_command(marker) }],
    })
}

fn is_ours(handler: &Value) -> bool {
    handler["command"].as_str().is_some_and(|command| {
        (command.contains(MARKER) && command.contains(LOG))
            || command.contains(CHECK_MARKER)
            || command.contains(GUARD_MARKER)
            || command.contains(VERIFY_MARKER)
            || command.contains(BRANCH_MARKER)
            || command.contains(ACTIVITY_MARKER)
            || command.contains(SESSION_MARKER)
    })
}

fn read_settings(path: &Path) -> Result<Value> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("{} is not valid JSON; fix it first", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn write_settings(path: &Path, settings: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(settings)?;
    fs::write(path, text + "\n").with_context(|| format!("cannot write {}", path.display()))
}

/// The matcher groups of `event`, created if absent.
fn groups<'a>(settings: &'a mut Value, event: &str) -> Result<&'a mut Vec<Value>> {
    let Some(root) = settings.as_object_mut() else {
        bail!("{SETTINGS} is not a JSON object; fix it first");
    };
    let Some(hooks) = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        bail!("`hooks` in {SETTINGS} is not an object; fix it first");
    };
    match hooks.entry(event).or_insert_with(|| json!([])) {
        Value::Array(groups) => Ok(groups),
        _ => bail!("`hooks.{event}` in {SETTINGS} is not a list; fix it first"),
    }
}

/// Remove what `groups` and removing handlers left empty, but never a key that
/// was empty before monolit touched the file.
fn tidy(settings: &mut Value, untouched: &Value) {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return;
    };
    for event in EVENTS {
        let emptied = hooks
            .get(event)
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty);
        if emptied && untouched["hooks"].get(event) != hooks.get(event) {
            hooks.remove(event);
        }
    }
    if hooks.is_empty()
        && untouched.get("hooks") != Some(&json!({}))
        && let Some(root) = settings.as_object_mut()
    {
        root.remove("hooks");
    }
}

/// Drop monolit's handlers, and any matcher group they leave empty. Returns whether any went.
fn remove_ours(groups: &mut Vec<Value>) -> bool {
    let mut removed = false;
    groups.retain_mut(|group| {
        let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = handlers.len();
        handlers.retain(|handler| !is_ours(handler));
        removed |= handlers.len() != before;
        // Only a group we emptied goes; one the user left empty is theirs.
        handlers.len() == before || !handlers.is_empty()
    });
    removed
}

/// Which hooks to install besides the session-start sync.
#[derive(Default)]
pub struct Install {
    /// Run the tests after every turn and hand new failures back.
    pub test: bool,
    /// Look for guarded words after every turn and fail the turn on any.
    pub guard: bool,
    /// Run each changed repo's check after every turn, in the background if it is slow.
    pub check: bool,
}

/// Whether automatic syncs here do more than fast-forward, so they wait for the
/// agents to be quiet, which the activity hook tells them.
fn waits_for_quiet(ws: &Workspace) -> bool {
    let spec = &ws.manifest.sync;
    spec.merge_default || !spec.hold_while_listening.is_empty()
}

/// Write the session-start sync, whichever after-turn hooks were asked for,
/// and the hook the workspace's mode calls for, replacing earlier copies of
/// all of them. Returns the settings file.
fn write(ws: &Workspace, options: &Install) -> Result<PathBuf> {
    let Install { test, guard, check } = *options;
    let path = ws.root.join(SETTINGS);
    let mut settings = read_settings(&path)?;
    let untouched = settings.clone();
    for event in EVENTS {
        remove_ours(groups(&mut settings, event)?);
    }
    groups(&mut settings, "SessionStart")?.push(entry(&command(), &session_command()));
    if guard {
        groups(&mut settings, "Stop")?.push(after_turn_entry(GUARD_MARKER));
    }
    if check {
        groups(&mut settings, "Stop")?.push(after_turn_entry(VERIFY_MARKER));
    }
    if test {
        groups(&mut settings, "Stop")?.push(after_turn_entry(CHECK_MARKER));
    }
    if waits_for_quiet(ws) {
        // Every tool call marks the workspace busy, so an automatic sync moves nothing under it.
        let mark = format!("cd {ROOT} && {EXE} {ACTIVITY_MARKER}");
        groups(&mut settings, "PreToolUse")?.push(json!({
            "matcher": "*",
            "hooks": [{ "type": "command", "command": mark }],
        }));
    }
    if ws.manifest.workspace.mode == Mode::Prototype {
        // The tool call arrives on stdin; exit status 2 refuses it.
        let refuse = format!("cd {ROOT} && {EXE} {BRANCH_MARKER}");
        groups(&mut settings, "PreToolUse")?.push(json!({
            "matcher": "Bash",
            "hooks": [{ "type": "command", "command": refuse }],
        }));
    }
    tidy(&mut settings, &untouched);
    write_settings(&path, &settings)?;
    Ok(path)
}

/// `monolit hook install`.
pub fn install(ws: &Workspace, options: &Install) -> Result<()> {
    let Install { test, guard, check } = *options;
    let path = write(ws, options)?;
    println!("installed a session-start sync in {}", path.display());
    println!(
        "each new or resumed session snapshots uncommitted work, then runs `monolit sync`, in the background"
    );
    println!(
        "it also opens on the output of `monolit next`: up to eight lines, and none when all is well"
    );
    if test {
        println!(
            "each time Claude finishes a turn, `monolit test` runs and failures go back to it"
        );
    }
    if guard {
        println!(
            "each time Claude finishes a turn, `monolit guard` runs; the turn cannot finish while a guarded word is there"
        );
    }
    if check {
        println!(
            "each time Claude finishes a turn, `monolit check` runs for the repos it changed; \
             a check that usually takes over {} seconds runs in the background instead",
            ws.manifest.checks.slow_after_seconds
        );
    }
    if ws.manifest.workspace.mode == Mode::Prototype {
        println!(
            "prototype mode: Claude's shell commands that would create a branch or worktree in a repo are refused"
        );
    }
    if waits_for_quiet(ws) {
        println!(
            "each tool call Claude makes marks the workspace busy; a sync started by the hook or \
             the schedule moves no checkout until it has been quiet for {} minute(s)",
            ws.manifest.sync.quiet_minutes
        );
    }
    println!("log: {}", ws.root.join(LOG).display());
    println!("runs `{EXE}` from PATH, in the folder Claude Code opened (CLAUDE_PROJECT_DIR)");
    Ok(())
}

/// Write the hooks again as they are installed now, so that they follow a
/// change of mode. Returns whether any were installed to begin with.
pub fn reinstall(ws: &Workspace) -> Result<bool> {
    let settings = read_settings(&ws.root.join(SETTINGS))?;
    let commands: Vec<&str> = EVENTS
        .iter()
        .filter_map(|event| settings["hooks"][event].as_array())
        .flatten()
        .filter_map(|group| group["hooks"].as_array())
        .flatten()
        .filter(|handler| is_ours(handler))
        .filter_map(|handler| handler["command"].as_str())
        .collect();
    if commands.is_empty() {
        return Ok(false);
    }
    let has = |marker: &str| commands.iter().any(|command| command.contains(marker));
    let options = Install {
        test: has(CHECK_MARKER),
        guard: has(GUARD_MARKER),
        check: has(VERIFY_MARKER),
    };
    write(ws, &options)?;
    Ok(true)
}

/// Remove the entries `install` added; everything else in the file stays.
pub fn remove(ws: &Workspace) -> Result<()> {
    let path = ws.root.join(SETTINGS);
    let mut settings = read_settings(&path)?;
    let untouched = settings.clone();
    let mut removed = false;
    for event in EVENTS {
        removed |= remove_ours(groups(&mut settings, event)?);
    }
    if !removed {
        println!("no monolit hooks in this workspace");
        return Ok(());
    }
    tidy(&mut settings, &untouched);
    write_settings(&path, &settings)?;
    println!("removed monolit's hooks from {}", path.display());
    Ok(())
}

/// What the after-turn hook runs. A failure blocks the stop once per state:
/// tests that already failed with nothing changed since are neither rerun nor
/// reported again, so Claude is never held in a turn it cannot finish.
pub fn check(ws: &Workspace) -> Result<ExitCode> {
    let options = Options {
        quiet: true,
        skip_known_failures: true,
        ..Options::default()
    };
    Ok(match testing::test(ws, &[], &options)? {
        Outcome::Failed => {
            println!(
                "\nmonolit ran the tests of the repos this change reaches and some failed. \
                 Fix them, or tell the user why they cannot be fixed now."
            );
            ExitCode::from(2)
        }
        Outcome::Passed | Outcome::FailedAsBefore => ExitCode::SUCCESS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_work_in_any_clone_and_refuse_prompts() {
        let text = command();
        assert!(
            text.starts_with(r#"cd "$CLAUDE_PROJECT_DIR" && mkdir -p .monolit && "#),
            "{text}"
        );
        assert!(text.contains("GIT_TERMINAL_PROMPT=0"), "{text}");
        assert!(
            text.ends_with(" monolit schedule run >> .monolit/sync.log 2>&1"),
            "{text}"
        );
        let session = session_command();
        assert_eq!(
            session,
            r#"cd "$CLAUDE_PROJECT_DIR" && mkdir -p .monolit && monolit hook session 2>> .monolit/sync.log"#
        );
        let group = entry(&text, &session);
        assert!(is_ours(&group["hooks"][0]) && is_ours(&group["hooks"][1]));
        assert!(group["hooks"][1].get("async").is_none());
    }
}
