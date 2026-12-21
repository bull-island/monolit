//! `monolit schedule`: a recurring job that runs the ordinary safe sync.
//!
//! On macOS the job is a launchd agent rather than a cron entry: a cron job
//! cannot reach the SSH agent, so its fetches would fail.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::manifest::Workspace;

pub const LOG: &str = ".monolit/sync.log";
/// The log is emptied once it passes this size, so it cannot grow without bound.
const MAX_LOG_BYTES: u64 = 1 << 20;
const RUN_HEADER: &str = "== sync at ";

/// Derived from the workspace's path alone, so `remove` finds the job whichever version of monolit
/// installed it. `kind` tells a workspace's jobs apart: the sync, the menu bar item.
pub(crate) fn job_label(kind: &str, root: &Path) -> String {
    let slug: String = root
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("dev.monolit.{kind}.{}", slug.trim_matches('-'))
}

fn label(root: &Path) -> String {
    job_label("sync", root)
}

pub(crate) fn job_path(label: &str) -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("{label}.plist")))
}

fn plist_path(root: &Path) -> Result<PathBuf> {
    job_path(&label(root))
}

pub(crate) fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn string_entry(key: &str, value: &str) -> String {
    format!(
        "<key>{key}</key>\n    <string>{}</string>",
        xml_escape(value)
    )
}

/// Settings that make git and ssh fail at once instead of waiting on a prompt
/// nobody will see.
pub const NO_PROMPT_ENV: [(&str, &str); 4] = [
    ("GIT_ASKPASS", "/usr/bin/false"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("SSH_ASKPASS", "/usr/bin/false"),
    ("SSH_ASKPASS_REQUIRE", "force"),
];

/// The installer's PATH, so the same git and credential helpers are found, plus the no-prompt
/// settings.
fn environment() -> Vec<(String, String)> {
    let mut vars: Vec<(String, String)> = NO_PROMPT_ENV
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    if let Ok(path) = std::env::var("PATH") {
        vars.push(("PATH".to_string(), path));
    }
    // launchd gives its jobs the system SSH agent. Only an agent the user set
    // up themselves (1Password, gpg-agent) has a socket worth carrying over;
    // the system one moves at every login.
    if let Ok(socket) = std::env::var("SSH_AUTH_SOCK")
        && !socket.contains("com.apple.launchd")
    {
        vars.push(("SSH_AUTH_SOCK".to_string(), socket));
    }
    vars
}

fn plist(root: &Path, exe: &Path, minutes: u32, environment: &[(String, String)]) -> String {
    let log = root.join(LOG);
    let log = log.to_string_lossy();
    let environment: String = environment
        .iter()
        .map(|(key, value)| {
            format!(
                "        <key>{key}</key>\n        <string>{}</string>\n",
                xml_escape(value)
            )
        })
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    {label}
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>schedule</string>
        <string>run</string>
    </array>
    {directory}
    <key>StartInterval</key>
    <integer>{seconds}</integer>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Background</string>
    {stdout}
    {stderr}
    <key>EnvironmentVariables</key>
    <dict>
{environment}    </dict>
</dict>
</plist>
"#,
        label = string_entry("Label", &label(root)),
        exe = xml_escape(&exe.to_string_lossy()),
        directory = string_entry("WorkingDirectory", &root.to_string_lossy()),
        seconds = u64::from(minutes) * 60,
        stdout = string_entry("StandardOutPath", &log),
        stderr = string_entry("StandardErrorPath", &log),
    )
}

fn launchctl(args: &[&str]) -> Result<Output> {
    Command::new("launchctl")
        .args(args)
        .output()
        .context("failed to run launchctl")
}

/// The launchd domain of the logged-in user, where agents live.
fn domain() -> Result<String> {
    let output = Command::new("id")
        .arg("-u")
        .output()
        .context("failed to run id")?;
    Ok(format!(
        "gui/{}",
        String::from_utf8_lossy(&output.stdout).trim()
    ))
}

pub(crate) fn require_macos(command: &str) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("`monolit {command}` only supports macOS (launchd) so far");
    }
    Ok(())
}

/// Failure means it was not loaded.
pub(crate) fn unload(label: &str) -> Result<()> {
    launchctl(&["bootout", &format!("{}/{label}", domain()?)]).map(drop)
}

/// Start the job a plist describes, in place of any of that label already running.
pub(crate) fn load(path: &Path, label: &str) -> Result<()> {
    unload(label)?;
    let domain = domain()?;
    let plist_arg = path.to_string_lossy();
    // launchd can take a moment to let go of the job it was just told to stop.
    let mut output = launchctl(&["bootstrap", &domain, &plist_arg])?;
    for _ in 0..10 {
        if output.status.success() {
            break;
        }
        sleep(Duration::from_millis(300));
        output = launchctl(&["bootstrap", &domain, &plist_arg])?;
    }
    if !output.status.success() {
        bail!(
            "launchctl would not load {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// Whether launchd has the job and its program is running now.
pub(crate) fn is_running(label: &str) -> bool {
    let Ok(domain) = domain() else {
        return false;
    };
    launchctl(&["print", &format!("{domain}/{label}")]).is_ok_and(|output| {
        output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains("state = running")
    })
}

pub fn install(ws: &Workspace, minutes: u32) -> Result<()> {
    require_macos("schedule")?;
    if minutes == 0 {
        bail!("--every must be at least 1 minute");
    }
    let exe = std::env::current_exe().context("cannot tell where monolit is installed")?;
    let path = plist_path(&ws.root)?;
    for dir in [path.parent(), ws.root.join(LOG).parent()]
        .into_iter()
        .flatten()
    {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    fs::write(&path, plist(&ws.root, &exe, minutes, &environment()))
        .with_context(|| format!("cannot write {}", path.display()))?;

    load(&path, &label(&ws.root))?;

    println!("scheduled `monolit sync` every {minutes} minute(s), starting now");
    println!(
        "each run first snapshots uncommitted work into {}/",
        crate::snapshot::DIR
    );
    println!("job: {}", path.display());
    println!("log: {}", ws.root.join(LOG).display());
    println!("runs {}", exe.display());
    println!("`monolit schedule status` shows what the last run logged");
    Ok(())
}

/// The log stays.
pub fn remove(ws: &Workspace) -> Result<()> {
    require_macos("schedule")?;
    let path = plist_path(&ws.root)?;
    if !path.exists() {
        println!("no scheduled sync for this workspace");
        return Ok(());
    }
    unload(&label(&ws.root))?;
    fs::remove_file(&path).with_context(|| format!("cannot remove {}", path.display()))?;
    println!("removed the scheduled sync ({})", path.display());
    Ok(())
}

/// Whether the recurring sync is installed for this workspace.
pub fn is_installed(ws: &Workspace) -> bool {
    plist_path(&ws.root).is_ok_and(|path| path.exists())
}

pub fn status(ws: &Workspace) -> Result<()> {
    require_macos("schedule")?;
    let path = plist_path(&ws.root)?;
    if !path.exists() {
        println!("no scheduled sync for this workspace; `monolit schedule install` adds one");
        return Ok(());
    }
    let text = fs::read_to_string(&path)?;
    let seconds = text
        .split_once("<key>StartInterval</key>")
        .and_then(|(_, rest)| rest.split_once("<integer>")?.1.split_once("</integer>"))
        .and_then(|(seconds, _)| seconds.trim().parse::<u64>().ok());
    match seconds {
        Some(seconds) => println!("scheduled every {} minute(s)", seconds / 60),
        None => println!("scheduled"),
    }
    println!("job: {}", path.display());
    let log_path = ws.root.join(LOG);
    println!("log: {}", log_path.display());
    let log = fs::read_to_string(&log_path).unwrap_or_default();
    match log.rfind(RUN_HEADER) {
        Some(start) => println!("\nlast run:\n{}", log[start..].trim_end()),
        None => println!("\nno run logged yet"),
    }
    Ok(())
}

/// Keeps the log bounded and marks the run. launchd appends this process's output to the log.
pub fn begin_run(ws: &Workspace) -> Result<()> {
    let log = ws.root.join(LOG);
    if fs::metadata(&log).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
        fs::OpenOptions::new()
            .write(true)
            .open(&log)
            .and_then(|file| file.set_len(0))
            .with_context(|| format!("cannot empty {}", log.display()))?;
    }
    let now = Command::new("date")
        .arg("+%Y-%m-%d %H:%M:%S")
        .output()
        .context("failed to run date")?;
    println!(
        "{RUN_HEADER}{} ==",
        String::from_utf8_lossy(&now.stdout).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_comes_from_the_workspace_path() {
        assert_eq!(
            label(Path::new("/Users/me/work space/")),
            "dev.monolit.sync.Users-me-work-space"
        );
    }

    #[test]
    fn the_plist_escapes_what_xml_would_misread() {
        let env = [("PATH".to_string(), "/a<b>:/c&d".to_string())];
        let text = plist(Path::new("/w/s"), Path::new("/bin/monolit"), 15, &env);
        assert!(
            text.contains("<string>/a&lt;b&gt;:/c&amp;d</string>"),
            "{text}"
        );
        assert!(text.contains("<integer>900</integer>"), "{text}");
        assert!(
            text.contains("<string>/w/s/.monolit/sync.log</string>"),
            "{text}"
        );
    }
}
