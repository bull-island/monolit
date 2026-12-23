//! `monolit menubar`: a dot in the macOS menu bar that says how the page stands.
//!
//! The page and its notification are there when a person goes looking or something has just
//! changed. The dot is there the rest of the time: grey while all is clear, orange or red while
//! something on the page waits, hollow once the page has gone unwritten for two hours.
//!
//! The item is a script run by `osascript`, which ships with macOS, kept running by a launchd
//! agent. It reads the state `monolit page` writes beside the page and runs nothing else until a
//! person asks for the page.

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

use crate::manifest::Workspace;
use crate::page;
use crate::schedule;

/// A program to run in place of `osascript`, with the script, the state file, this monolit and
/// the workspace folder's name as its arguments. Empty runs nothing. The tests set it.
pub const MENUBAR: &str = "MONOLIT_MENUBAR";

/// What the script itself says when it cannot do something, and what a run that could not start
/// says: launchd tries again each minute for as long as it cannot.
const LOG: &str = ".monolit/menubar.log";
/// The log is emptied once it passes this size: a month of a run failing every minute.
const MAX_LOG_BYTES: u64 = 4 << 20;

const SCRIPT: &str = include_str!("menubar.js");

fn label(root: &Path) -> String {
    schedule::job_label("menubar", root)
}

/// The agent is restarted if the item dies, and not if it ends by itself. `path` is the
/// installer's PATH: opening the page runs `monolit page`, which needs the same git.
fn plist(root: &Path, exe: &Path, path: Option<&str>) -> String {
    let log = root.join(LOG);
    let environment = match path {
        Some(path) => format!(
            "    <key>EnvironmentVariables</key>\n    <dict>\n        {}\n    </dict>\n",
            schedule::string_entry("PATH", path).replace("\n    ", "\n        ")
        ),
        None => String::new(),
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    {label}
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>menubar</string>
        <string>run</string>
    </array>
    {directory}
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>ThrottleInterval</key>
    <integer>60</integer>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>ProcessType</key>
    <string>Interactive</string>
    {stderr}
{environment}</dict>
</plist>
"#,
        label = schedule::string_entry("Label", &label(root)),
        exe = schedule::xml_escape(&exe.to_string_lossy()),
        directory = schedule::string_entry("WorkingDirectory", &root.to_string_lossy()),
        stderr = schedule::string_entry("StandardErrorPath", &log.to_string_lossy()),
    )
}

pub fn install(ws: &Workspace) -> Result<()> {
    schedule::require_macos("menubar")?;
    let exe = std::env::current_exe().context("cannot tell where monolit is installed")?;
    let label = label(&ws.root);
    let path = schedule::job_path(&label)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    // So the dot has something to say from its first moment.
    let written = page::write(ws)?;
    let search = std::env::var("PATH").ok();
    fs::write(&path, plist(&ws.root, &exe, search.as_deref()))
        .with_context(|| format!("cannot write {}", path.display()))?;
    schedule::load(&path, &label)?;

    println!(
        "added a dot to the menu bar, beside `{}`: {} now",
        page::folder(ws),
        written.summary()
    );
    println!("grey is all clear, orange worth a look, red to fix now; clicking it opens the page");
    if !schedule::is_installed(ws) {
        println!(
            "no timer rewrites the page here, so the dot goes hollow two hours after `monolit \
             page` last ran; `monolit schedule install` adds one"
        );
    }
    println!("job: {}", path.display());
    println!("runs {}", exe.display());
    println!("`monolit menubar remove` takes it away");
    Ok(())
}

pub fn remove(ws: &Workspace) -> Result<()> {
    schedule::require_macos("menubar")?;
    let label = label(&ws.root);
    let path = schedule::job_path(&label)?;
    if !path.exists() {
        println!("no menu bar item for this workspace");
        return Ok(());
    }
    schedule::unload(&label)?;
    fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
    let _ = fs::remove_file(ws.root.join(LOG));
    println!("removed the menu bar item ({})", path.display());
    Ok(())
}

pub fn status(ws: &Workspace) -> Result<()> {
    schedule::require_macos("menubar")?;
    let label = label(&ws.root);
    let path = schedule::job_path(&label)?;
    if !path.exists() {
        println!("no menu bar item for this workspace; `monolit menubar install` adds one");
        return Ok(());
    }
    if schedule::is_running(&label) {
        println!("the menu bar item is running");
    } else {
        println!(
            "the menu bar item is installed and not running; `monolit menubar install` starts it again"
        );
    }
    println!("job: {}", path.display());
    match page::state_summary(ws) {
        Some(summary) => println!("it shows: {summary}"),
        None => println!("it shows no page yet; `monolit page` writes one"),
    }
    Ok(())
}

/// What the agent runs. It becomes the item's own process, so that launchd holds the item itself
/// and stopping the job stops it.
pub fn run() -> Result<()> {
    // Before the workspace is read: a manifest that cannot be is one way to fail every minute.
    // The agent starts this in the workspace's folder.
    if fs::metadata(LOG).is_ok_and(|log| log.len() > MAX_LOG_BYTES) {
        let _ = fs::write(LOG, "");
    }
    let ws = &Workspace::discover()?;
    let exe = std::env::current_exe().context("cannot tell where monolit is installed")?;
    let mut command = match std::env::var(MENUBAR) {
        Ok(program) if program.is_empty() => return Ok(()),
        Ok(program) => {
            let mut command = Command::new(program);
            command.arg(SCRIPT);
            command
        }
        Err(_) => {
            schedule::require_macos("menubar")?;
            let mut command = Command::new("osascript");
            command.args(["-l", "JavaScript", "-e", SCRIPT]);
            command
        }
    };
    command
        .arg(ws.root.join(page::STATE))
        .arg(exe)
        .arg(page::folder(ws));
    Err(command.exec()).context("cannot start the menu bar item")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_job_is_kept_running_and_is_told_apart_from_the_sync() {
        let text = plist(
            Path::new("/w/s"),
            Path::new("/bin/monolit"),
            Some("/a<b>:/c&d"),
        );
        assert!(
            text.contains("<string>dev.monolit.menubar.w-s</string>"),
            "{text}"
        );
        assert!(
            text.contains("<string>menubar</string>\n        <string>run</string>"),
            "{text}"
        );
        assert!(
            text.contains("<key>SuccessfulExit</key>\n        <false/>"),
            "{text}"
        );
        assert!(
            text.contains("<key>PATH</key>\n        <string>/a&lt;b&gt;:/c&amp;d</string>"),
            "{text}"
        );
        assert!(
            text.contains("<string>/w/s/.monolit/menubar.log</string>"),
            "{text}"
        );
    }

    #[test]
    fn the_script_reads_the_state_and_asks_monolit_for_the_page() {
        assert!(SCRIPT.contains("['page', '--open', '--from-menu-bar']"));
        assert!(SCRIPT.contains("['sync', '--from-menu-bar']"));
        assert!(SCRIPT.contains("const STALE_SECONDS = 2 * 3600;"));
    }
}
