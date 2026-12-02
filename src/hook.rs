//! `monolit hook`: a Claude Code SessionStart hook that runs the ordinary safe sync.
//!
//! The hook is `async`, so the session starts without waiting on the network,
//! and its output goes to the sync log rather than into the model's context
//! (Claude Code adds a synchronous SessionStart hook's stdout to the context).

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::manifest::Workspace;
use crate::schedule::{LOG, NO_PROMPT_ENV};

const SETTINGS: &str = ".claude/settings.json";
/// Fresh sessions and resumed ones; `/clear` and compaction do not need another fetch.
const MATCHER: &str = "startup|resume";
/// What every command monolit writes contains; it is how `install` and `remove`
/// recognise their own entry without adding fields Claude Code might reject.
const MARKER: &str = "schedule run";

/// Quote for `sh`.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The sync, in the workspace, failing rather than prompting, appending to the log.
fn command(root: &Path, exe: &Path) -> String {
    let env: Vec<String> = NO_PROMPT_ENV
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    format!(
        "cd {root} && mkdir -p .monolit && {env} {exe} {MARKER} >> {LOG} 2>&1",
        root = quote(&root.to_string_lossy()),
        env = env.join(" "),
        exe = quote(&exe.to_string_lossy()),
    )
}

fn entry(command: &str) -> Value {
    json!({
        "matcher": MATCHER,
        "hooks": [{ "type": "command", "command": command, "async": true }],
    })
}

fn is_ours(handler: &Value) -> bool {
    handler["command"]
        .as_str()
        .is_some_and(|command| command.contains(MARKER) && command.contains(LOG))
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

/// The SessionStart matcher groups, if the file has any.
fn session_start(settings: &mut Value) -> Result<Option<&mut Vec<Value>>> {
    let Some(hooks) = settings.get_mut("hooks") else {
        return Ok(None);
    };
    match hooks.get_mut("SessionStart") {
        None => Ok(None),
        Some(Value::Array(groups)) => Ok(Some(groups)),
        Some(_) => bail!("`hooks.SessionStart` in {SETTINGS} is not a list; fix it first"),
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

/// Add the session-start sync, replacing an earlier copy of it.
pub fn install(ws: &Workspace) -> Result<()> {
    let exe = std::env::current_exe().context("cannot tell where monolit is installed")?;
    let path = ws.root.join(SETTINGS);
    let mut settings = read_settings(&path)?;
    let Some(root) = settings.as_object_mut() else {
        bail!("{} is not a JSON object; fix it first", path.display());
    };
    if let Some(Value::Array(groups)) = root
        .get_mut("hooks")
        .and_then(|h| h.get_mut("SessionStart"))
    {
        remove_ours(groups);
    }
    let Some(hooks) = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        bail!(
            "`hooks` in {} is not an object; fix it first",
            path.display()
        );
    };
    let Some(groups) = hooks
        .entry("SessionStart")
        .or_insert_with(|| json!([]))
        .as_array_mut()
    else {
        bail!("`hooks.SessionStart` in {SETTINGS} is not a list; fix it first");
    };
    groups.push(entry(&command(&ws.root, &exe)));
    write_settings(&path, &settings)?;

    println!("installed a session-start sync in {}", path.display());
    println!("each new or resumed session runs `monolit sync` in the background");
    println!("log: {}", ws.root.join(LOG).display());
    println!("runs {}", exe.display());
    Ok(())
}

/// Remove the entry `install` added; everything else in the file stays.
pub fn remove(ws: &Workspace) -> Result<()> {
    let path = ws.root.join(SETTINGS);
    let mut settings = read_settings(&path)?;
    let removed = session_start(&mut settings)?.is_some_and(remove_ours);
    if !removed {
        println!("no session-start sync for this workspace");
        return Ok(());
    }
    // Tidy up what removing left empty, but never touch keys we did not add.
    if let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) {
        if hooks["SessionStart"].as_array().is_some_and(Vec::is_empty) {
            hooks.remove("SessionStart");
        }
        if hooks.is_empty() {
            settings.as_object_mut().expect("has hooks").remove("hooks");
        }
    }
    write_settings(&path, &settings)?;
    println!("removed the session-start sync from {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_quotes_paths_and_refuses_prompts() {
        let text = command(Path::new("/w/it's"), Path::new("/bin/monolit"));
        assert!(
            text.starts_with(r"cd '/w/it'\''s' && mkdir -p .monolit && "),
            "{text}"
        );
        assert!(text.contains("GIT_TERMINAL_PROMPT=0"), "{text}");
        assert!(
            text.ends_with("'/bin/monolit' schedule run >> .monolit/sync.log 2>&1"),
            "{text}"
        );
        assert!(is_ours(&entry(&text)["hooks"][0]));
    }
}
