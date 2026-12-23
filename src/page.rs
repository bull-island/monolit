//! `monolit page`: where the workspace stands, as one HTML file for a person to glance at.
//!
//! `next` tells an agent what needs doing as its session starts. Nothing told the person, who then
//! found out days later that a branch had gone without its default branch. The page is the same
//! findings, each beside the clone it is about, in a file every sync rewrites.
//!
//! It lives under `.monolit/`, which the top-level repo ignores: it names branches and paths, and
//! is for this machine only.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::json;

use crate::manifest::{SLICES, Workspace};
use crate::next::{self, Item, Level};
use crate::notify;
use crate::report;
use crate::schedule;
use crate::snapshot;
use crate::status::{self, RepoStatus};
use crate::sync;
use crate::text::counted;
use crate::usage;
use crate::worktree;

pub const PAGE: &str = ".monolit/page.html";
/// What the page says, for the menu bar item to read: when it was written, the counts, and each
/// finding with its level. JSON, written whole so a reader never sees half of it.
pub const STATE: &str = ".monolit/page.json";

/// What the page said when it was written.
pub struct Written {
    pub red: usize,
    pub orange: usize,
    /// The findings a person would want to hear of: what each is, and its line.
    lasting: Vec<(String, String)>,
    /// Every finding, the red ones first: its level and its line.
    findings: Vec<(&'static str, String)>,
}

impl Written {
    pub fn summary(&self) -> String {
        match (self.red, self.orange) {
            (0, 0) => "all clear".to_string(),
            (0, orange) => format!("{orange} worth a look"),
            (red, 0) => format!("{red} to fix now"),
            (red, orange) => format!("{red} to fix now, {orange} worth a look"),
        }
    }

    fn class(&self) -> &'static str {
        match (self.red, self.orange) {
            (0, 0) => "green",
            (0, _) => "orange",
            _ => "red",
        }
    }
}

/// The workspace's name to a person: the folder it is in.
pub fn folder(ws: &Workspace) -> String {
    ws.root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Text from a repo, a branch name or git's own words, made safe to put in the page.
fn plain(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The same, for a line monolit worded: a run between backticks becomes code, as the lines
/// `next` prints mark their commands that way.
fn html(text: &str) -> String {
    let escaped = plain(text);
    let mut out = String::new();
    for (index, part) in escaped.split('`').enumerate() {
        match index % 2 {
            0 => out.push_str(part),
            _ => out.push_str(&format!("<code>{part}</code>")),
        }
    }
    out
}

/// A moment the page's script turns into "12 minutes ago"; without the script it reads in UTC.
fn time(epoch: u64) -> String {
    let readable = snapshot::readable(epoch);
    format!(
        "<time datetime=\"{}:00Z\">{readable} UTC</time>",
        readable.replace(' ', "T")
    )
}

fn level_class(level: Option<Level>) -> (&'static str, &'static str) {
    match level {
        Some(Level::Red) => ("red", "to fix now"),
        Some(Level::Orange) => ("orange", "worth a look"),
        None => ("green", "fine"),
    }
}

/// One finding: the kind of thing it is, to scan by, then the line `next` prints.
fn finding(item: &Item, text: &str) -> String {
    let (class, _) = level_class(Some(item.level));
    let mut kind = item.kind.to_string();
    if let Some(first) = kind.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    format!(
        "<li class=\"{class}\"><strong>{kind}.</strong> {}</li>",
        html(text)
    )
}

/// A clone's worktrees as the last sync found them, each stack from its bottom up: the branch,
/// what it is measured against and how it stands. A finding about one is among the clone's.
fn worktree_lines(worktrees: &[worktree::Checked], unmeasured: usize) -> String {
    // On no branch there is nothing to measure it against, and it is said, not left out.
    let unmeasured = match unmeasured {
        0 => String::new(),
        count => format!(
            "<p class=\"quiet\">{} on no branch, or not yet seen by a sync: not measured.</p>",
            counted(count, "worktree")
        ),
    };
    if worktrees.is_empty() {
        return unmeasured;
    }
    let mut lines = String::from(
        "<p class=\"quiet\">Worktrees, each against the branch it is built on:</p>\
         <ul class=\"worktrees\">",
    );
    for found in worktrees {
        let base = plain(&found.base);
        let mut notes = vec![match found.behind {
            0 => format!("level with <code>{base}</code>"),
            behind => format!("{behind} behind <code>{base}</code>"),
        }];
        if found.base_from == worktree::GUESSED {
            notes.push("base guessed".to_string());
        }
        if !found.conflicts.is_empty() {
            notes.push("would conflict".to_string());
        }
        if found.uncommitted > 0 {
            notes.push(format!(
                "{} uncommitted",
                counted(found.uncommitted, "file")
            ));
        }
        match found.unpushed {
            // Never pushed, or merged and deleted there: the page cannot tell which.
            None => notes.push("no branch on origin".to_string()),
            Some(0) => {}
            Some(ahead) => notes.push(format!("{} not pushed", counted(ahead as usize, "commit"))),
        }
        let waits = !found.conflicts.is_empty() || (found.stacked && found.behind > 0);
        lines.push_str(&format!(
            "<li{} style=\"margin-left: {}rem\"><code>{}</code> {}</li>",
            if waits { " class=\"orange\"" } else { "" },
            // A step in for each branch between it and the bottom of its stack.
            worktree::depth(found, worktrees) as f64 * 1.25,
            plain(&found.branch),
            notes.join(", ")
        ));
    }
    lines.push_str("</ul>");
    lines + &unmeasured
}

/// One clone's row: its branch, its state as `status` words it, what the last sync did to it, the
/// findings about it and its worktrees.
fn clone_row(
    name: &str,
    status: Option<&RepoStatus>,
    last: Option<&sync::RepoResult>,
    items: &[&Item],
    slice_branch: Option<&str>,
    worktrees: &[worktree::Checked],
) -> String {
    let level = items.iter().map(|item| item.level).max();
    let (class, label) = level_class(level);
    let (branch, state) = match status {
        None => ("-".to_string(), "not cloned".to_string()),
        Some(status) => {
            let parts = status.parts();
            let state = if parts.is_empty() {
                format!("clean, level with {}", status.upstream)
            } else {
                parts.join(", ")
            };
            let branch = status.branch.clone();
            (branch.unwrap_or_else(|| "detached HEAD".to_string()), state)
        }
    };
    let mut detail = String::new();
    if !items.is_empty() {
        detail.push_str("<ul class=\"items\">");
        for item in items {
            // A finding about this clone alone opens with its name, which the row already gives.
            let text = item
                .text
                .strip_prefix(&format!("{name}: "))
                .unwrap_or(&item.text);
            detail.push_str(&finding(item, text));
        }
        detail.push_str("</ul>");
    }
    if let Some(wanted) = slice_branch.filter(|wanted| status.is_some() && *wanted != branch) {
        detail.push_str(&format!(
            "<p class=\"quiet\">The slice's work is on <code>{}</code>.</p>",
            plain(wanted)
        ));
    }
    let extra = status.map_or(0, |status| status.worktrees.len());
    detail.push_str(&worktree_lines(
        worktrees,
        extra.saturating_sub(worktrees.len()),
    ));
    if let Some(last) = last {
        detail.push_str(&format!(
            "<p class=\"quiet\">Last sync, {}: {}</p>",
            time(last.at),
            html(&last.result)
        ));
    }
    format!(
        "<tr class=\"{class}\"><td class=\"dot\"><span class=\"mark\"></span>\
         <span class=\"label\">{label}</span></td>\
         <th scope=\"row\">{}</th><td class=\"branch\"><code>{}</code></td>\
         <td><p class=\"state\">{}</p>{detail}</td></tr>\n",
        plain(name),
        plain(&branch),
        html(&state)
    )
}

/// The clones under their slices, the active one first, then those in none.
fn groups(ws: &Workspace) -> Vec<(String, Option<String>, Vec<&String>)> {
    let active = ws.active_slice().map(|(name, _)| name);
    let mut slices: Vec<&String> = ws.manifest.slices.keys().collect();
    slices.sort_by_key(|name| (Some(name.as_str()) != active, *name));
    let mut placed = BTreeSet::new();
    let mut groups = Vec::new();
    for name in slices {
        let slice = &ws.manifest.slices[name];
        // A repo in two slices is shown once, under the first.
        let repos: Vec<&String> = slice
            .repos
            .iter()
            .filter(|repo| placed.insert(repo.as_str()))
            .collect();
        let tag = if Some(name.as_str()) == active {
            " <span class=\"tag\">active slice</span>"
        } else {
            ""
        };
        let on = slice
            .branch
            .as_ref()
            .map(|branch| format!(" on <code>{}</code>,", plain(branch)))
            .unwrap_or_default();
        let heading = format!(
            "<h2>{}{tag}</h2><p class=\"quiet\">Its work is{on} written down in \
             <a href=\"../{SLICES}/{name}/\">{SLICES}/{name}/</a>.</p>",
            html(name)
        );
        groups.push((heading, slice.branch.clone(), repos));
    }
    let rest: Vec<&String> = ws
        .manifest
        .repos
        .keys()
        .filter(|repo| !placed.contains(repo.as_str()))
        .collect();
    if !rest.is_empty() {
        let heading = if groups.is_empty() {
            "<h2>Clones</h2>"
        } else {
            "<h2>In no slice</h2>"
        };
        groups.push((heading.to_string(), None, rest));
    }
    groups
}

/// What monolit has done here lately, and where it wrote it down.
fn about(ws: &Workspace, last: &sync::LastSync) -> String {
    let mut lines = Vec::new();
    if last.at == 0 {
        lines.push("No sync has run here since this page began to be written.".to_string());
    } else {
        let mut line = format!("Last sync {}.", time(last.at));
        if last.offline {
            line.push_str(" No repo could be fetched: this machine looked offline.");
        }
        if let Some(held) = &last.held {
            line.push_str(&format!(" It moved no checkout: {}.", html(held)));
        }
        lines.push(line);
    }
    let week = report::week(ws);
    let numbers: String = [
        (week.runs, "runs of monolit".to_string()),
        (week.by_agent, "of them by agents".to_string()),
        (week.fast_forwarded, "fast-forwards".to_string()),
        (
            week.merged,
            format!("default branch merged, {} refused", week.refused),
        ),
        (week.checks.0, format!("checks, {} failed", week.checks.1)),
        (week.tests.0, format!("test runs, {} failed", week.tests.1)),
    ]
    .iter()
    .map(|(count, what)| format!("<div><dt>{count}</dt><dd>{what}</dd></div>"))
    .collect();
    lines.push(format!(
        "The last seven days:</p>\n<dl class=\"numbers\">{numbers}</dl>\n<p>"
    ));
    let logs: Vec<String> = [
        ("sync.log", "what each sync did"),
        ("logs/merge-check/", "the output of each refused merge"),
        ("reports/", "a report of each week"),
    ]
    .iter()
    .filter(|(path, _)| ws.root.join(".monolit").join(path).exists())
    .map(|(path, what)| format!("<a href=\"{path}\">{path}</a> ({what})"))
    .collect();
    if !logs.is_empty() {
        lines.push(format!("In <code>.monolit/</code>: {}.", logs.join(", ")));
    }
    lines.push(format!(
        "monolit {} keeps this folder of ordinary git clones workable as one workspace. It writes \
         this page after each timed sync and when <code>monolit page</code> is run; the page \
         stays on this machine. <code>monolit next</code> prints the same findings, and \
         <code>monolit --help</code> says when to reach for which command.",
        env!("CARGO_PKG_VERSION")
    ));
    lines
        .iter()
        .map(|line| format!("<p>{line}</p>\n"))
        .collect()
}

fn render(ws: &Workspace) -> Result<(String, Written)> {
    let repos = status::inspect(ws)?;
    let items = next::items(ws)?;
    let last = sync::last(ws);
    let worktrees = worktree::last(ws);
    let mut findings: Vec<&Item> = items.iter().collect();
    findings.sort_by_key(|item| std::cmp::Reverse(item.level));
    let written = Written {
        red: items.iter().filter(|item| item.level == Level::Red).count(),
        orange: items
            .iter()
            .filter(|item| item.level == Level::Orange)
            .count(),
        lasting: items
            .iter()
            .filter(|item| !item.passing)
            .map(|item| (key(item), item.text.clone()))
            .collect(),
        findings: findings
            .iter()
            .map(|item| (level_class(Some(item.level)).0, item.text.clone()))
            .collect(),
    };
    let headline = match (written.red, written.orange) {
        (0, 0) => "All clear".to_string(),
        (0, orange) => format!("{orange} worth a look"),
        (red, 0) => format!("{red} to fix now"),
        (red, orange) => format!("{red} to fix now, {orange} worth a look"),
    };
    let folder = folder(ws);
    let now = snapshot::now();

    let mut body = String::new();
    let general: Vec<&Item> = items.iter().filter(|item| item.repos.is_empty()).collect();
    if !general.is_empty() {
        body.push_str("<section><h2>The workspace</h2><ul class=\"items\">");
        for item in general {
            body.push_str(&finding(item, &item.text));
        }
        body.push_str("</ul></section>\n");
    }
    for (heading, slice_branch, names) in groups(ws) {
        body.push_str(&format!("<section>{heading}<table><tbody>\n"));
        for name in names {
            let status = repos
                .iter()
                .find(|(repo, _)| repo == name)
                .and_then(|(_, status)| status.as_ref());
            let about: Vec<&Item> = items
                .iter()
                .filter(|item| item.repos.contains(name))
                .collect();
            body.push_str(&clone_row(
                name,
                status,
                last.repos.get(name),
                &about,
                slice_branch.as_deref(),
                worktrees.get(name).map_or(&[], Vec::as_slice),
            ));
        }
        body.push_str("</tbody></table></section>\n");
    }

    let page = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta http-equiv=\"refresh\" content=\"60\">\n\
         <title>{folder}: {}</title>\n<style>\n{STYLE}</style>\n</head>\n<body>\n\
         <header class=\"banner {}\"><div><h1>{headline}</h1>\n\
         <p><strong>{folder}</strong>, a monolit workspace. Written <span id=\"written\">{}</span>.</p>\n\
         <p id=\"stale\" hidden>This page is old: the timer that rewrites it may not be running. \
         <code>monolit schedule status</code> says, and <code>monolit page</code> writes it now.</p>\n\
         </div></header>\n<main>\n{body}\
         <footer>\n<h2>About this page</h2>\n{}</footer>\n</main>\n\
         <script>\n{SCRIPT}</script>\n</body>\n</html>\n",
        written.summary(),
        written.class(),
        time(now),
        about(ws, &last),
        folder = html(&folder),
    );
    Ok((page, written))
}

/// Write the page.
pub fn write(ws: &Workspace) -> Result<Written> {
    let (page, written) = render(ws)?;
    let path = ws.root.join(PAGE);
    fs::create_dir_all(ws.root.join(".monolit"))?;
    fs::write(&path, page).with_context(|| format!("cannot write {}", path.display()))?;
    write_state(ws, &written)?;
    Ok(written)
}

fn write_state(ws: &Workspace, written: &Written) -> Result<()> {
    let findings: Vec<_> = written
        .findings
        .iter()
        .map(|(level, text)| json!({ "level": level, "text": text }))
        .collect();
    let state = json!({
        "folder": folder(ws),
        "written": snapshot::now(),
        "red": written.red,
        "orange": written.orange,
        "summary": written.summary(),
        "findings": findings,
    });
    let path = ws.root.join(STATE);
    // Renamed into place: the menu bar item reads this at moments of its own choosing. The
    // draft is this run's own, as the timer and a click on the item can both be writing.
    let draft = path.with_extension(format!("json.{}.draft", std::process::id()));
    fs::write(&draft, serde_json::to_string_pretty(&state)? + "\n")
        .and_then(|()| fs::rename(&draft, &path))
        .with_context(|| format!("cannot write {}", path.display()))
}

/// What the state last written says, and when: what the menu bar item is showing.
pub fn state_summary(ws: &Workspace) -> Option<String> {
    let text = fs::read_to_string(ws.root.join(STATE)).ok()?;
    let state: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(format!(
        "{}, written {} UTC",
        state["summary"].as_str()?,
        snapshot::readable(state["written"].as_u64()?)
    ))
}

/// What a finding is, apart from its wording, which holds ages and counts that change by the
/// hour: its level, its kind and the repos it is about. Turning from orange to red is a new one.
fn key(item: &Item) -> String {
    let (level, _) = level_class(Some(item.level));
    let subject = match &item.subject {
        Some(subject) => format!(" {subject}"),
        None => String::new(),
    };
    format!("{level} {}: {}{subject}", item.kind, item.repos.join(" "))
}

/// The findings the page held when the timer last wrote it, one a line.
const SEEN: &str = ".monolit/page-findings";

/// What the timer runs: the page, and a word in the usage record for how the workspace stood, so
/// a week's report says how many runs found it red.
pub fn timed(ws: &Workspace) -> Result<()> {
    let written = write(ws)?;
    usage::did(match written.class() {
        "red" => "page written: something to fix",
        "orange" => "page written: something worth a look",
        _ => "page written: all clear",
    });
    println!("page: {PAGE}: {}", written.summary());
    notify_of_new(ws, &written);
    Ok(())
}

/// What a sync run by hand does: the page again, where the workspace has one, so it and the menu
/// bar item do not go on showing what the sync has just settled. It notifies of nothing and leaves
/// `SEEN` alone: whoever ran the sync has read its output, and what is new is the timer's to tell.
pub fn after_sync(ws: &Workspace) -> Result<()> {
    if !ws.root.join(PAGE).exists() {
        return Ok(());
    }
    let written = write(ws)?;
    usage::did("page rewritten after a sync by hand");
    println!("page: {PAGE}: {}", written.summary());
    Ok(())
}

/// One notification for whatever the page has gained since the timer last wrote it. A finding
/// that stands is told once, not at every run; one that goes and comes back is told again.
fn notify_of_new(ws: &Workspace, written: &Written) {
    let path = ws.root.join(SEEN);
    let seen = fs::read_to_string(&path).unwrap_or_default();
    let seen: BTreeSet<&str> = seen.lines().collect();
    let new: Vec<&str> = written
        .lasting
        .iter()
        .filter(|(key, _)| !seen.contains(key.as_str()))
        .map(|(_, text)| text.as_str())
        .collect();
    let now: Vec<&str> = written
        .lasting
        .iter()
        .map(|(key, _)| key.as_str())
        .collect();
    let _ = fs::write(&path, now.join("\n") + "\n");
    let Some(first) = new.first() else {
        return;
    };
    if !ws.manifest.page.notify {
        return;
    }
    let folder = folder(ws);
    let more = match new.len() - 1 {
        0 => String::new(),
        more => format!(" And {more} more."),
    };
    // A notification shows a few lines at most, and no markup.
    let line: String = first.replace('`', "").chars().take(220).collect();
    let body = format!("{line}.{more} `monolit page --open` shows it.").replace('`', "");
    if notify::post(&format!("monolit: {folder}"), &body, &ws.root.join(PAGE)) {
        usage::did("notified of something new on the page");
    }
}

fn open_in_browser(path: &Path) -> Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let status = Command::new(opener)
        .arg(path)
        .status()
        .with_context(|| format!("cannot run `{opener}`; open {} by hand", path.display()))?;
    if !status.success() {
        bail!("`{opener}` could not open {}", path.display());
    }
    Ok(())
}

pub fn page(ws: &Workspace, open: bool, from_menu_bar: bool) -> Result<()> {
    if from_menu_bar {
        usage::did("opened from the menu bar");
    }
    let written = write(ws)?;
    println!("page: {PAGE}: {}", written.summary());
    if open {
        open_in_browser(&ws.root.join(PAGE))?;
    } else if !schedule::is_installed(ws) {
        println!(
            "`monolit page --open` opens it; `monolit schedule install` rewrites it after every \
             timed sync"
        );
    } else {
        println!("`monolit page --open` opens it");
    }
    Ok(())
}

const STYLE: &str = "\
:root {
  color-scheme: light dark;
  --ink: #1c1e21; --quiet: #5f6670; --paper: #fbfbfa; --card: #ffffff; --rule: #e4e5e7;
  --green: #1f7a4d; --orange: #b25e09; --red: #b3261e;
  --green-wash: #e6f3ec; --orange-wash: #fbeedc; --red-wash: #fbe9e7;
}
@media (prefers-color-scheme: dark) {
  :root {
    --ink: #e8e9eb; --quiet: #9aa1ab; --paper: #16181b; --card: #1e2125; --rule: #2e3237;
    --green: #5cc490; --orange: #f0a04b; --red: #f2847c;
    --green-wash: #17301f; --orange-wash: #3a2a12; --red-wash: #3d1c19;
  }
}
* { box-sizing: border-box; }
body {
  margin: 0; background: var(--paper); color: var(--ink);
  font: 15px/1.5 system-ui, -apple-system, 'Segoe UI', sans-serif;
}
code { font: 0.92em ui-monospace, 'SF Mono', Menlo, monospace; }
a { color: inherit; }
.banner { border-bottom: 1px solid var(--rule); border-top: 6px solid; }
.banner > div, main { max-width: 68rem; margin: 0 auto; padding: 1.25rem 1.5rem; }
.banner h1 { margin: 0 0 0.25rem; font-size: 1.9rem; line-height: 1.2; letter-spacing: -0.01em; }
.banner p { margin: 0; color: var(--quiet); }
.banner.green { border-top-color: var(--green); background: var(--green-wash); }
.banner.orange { border-top-color: var(--orange); background: var(--orange-wash); }
.banner.red { border-top-color: var(--red); background: var(--red-wash); }
.banner.green h1 { color: var(--green); }
.banner.orange h1 { color: var(--orange); }
.banner.red h1 { color: var(--red); }
#stale { margin-top: 0.75rem; color: var(--ink); font-weight: 600; }
section { margin-bottom: 2rem; }
h2 { margin: 0 0 0.25rem; font-size: 1.05rem; }
.tag {
  margin-left: 0.4rem; padding: 0.1rem 0.5rem; border: 1px solid var(--rule); border-radius: 1rem;
  font-size: 0.75rem; font-weight: 500; color: var(--quiet); vertical-align: 0.1em;
}
.quiet { margin: 0.2rem 0 0; color: var(--quiet); font-size: 0.87rem; overflow-wrap: anywhere; }
table {
  width: 100%; margin-top: 0.6rem; border-collapse: collapse; background: var(--card);
  border: 1px solid var(--rule); border-radius: 8px; overflow: hidden;
}
tr + tr { border-top: 1px solid var(--rule); }
th, td { padding: 0.65rem 0.75rem; text-align: left; vertical-align: top; }
th { width: 15rem; font-weight: 600; overflow-wrap: anywhere; }
td.branch { width: 14rem; color: var(--quiet); overflow-wrap: anywhere; }
td.dot { width: 1.6rem; padding-right: 0; }
.mark { display: inline-block; width: 0.7rem; height: 0.7rem; border-radius: 50%; background: var(--green); }
tr.orange .mark { background: var(--orange); }
tr.red .mark { background: var(--red); }
.label { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
.state { margin: 0; }
.items { margin: 0.4rem 0 0; padding: 0; list-style: none; }
.items li { margin-top: 0.3rem; padding: 0.35rem 0.6rem; border-left: 3px solid; border-radius: 0 4px 4px 0; overflow-wrap: anywhere; }
.items li.orange { border-color: var(--orange); background: var(--orange-wash); }
.worktrees { margin: 0.2rem 0 0; padding: 0; list-style: none; color: var(--quiet); font-size: 0.87rem; }
.worktrees li { margin-top: 0.15rem; overflow-wrap: anywhere; }
.worktrees li.orange { padding-left: 0.4rem; border-left: 3px solid var(--orange); }
.items li.red { border-color: var(--red); background: var(--red-wash); }
footer { padding-top: 1rem; border-top: 1px solid var(--rule); color: var(--quiet); font-size: 0.9rem; }
footer p { margin: 0.4rem 0; max-width: 60rem; }
footer p:empty { display: none; }
.numbers { display: flex; flex-wrap: wrap; gap: 0.5rem 2rem; margin: 0.5rem 0 0.9rem; }
.numbers dt { font-size: 1.35rem; font-weight: 600; color: var(--ink); font-variant-numeric: tabular-nums; }
.numbers dd { margin: 0; font-size: 0.82rem; }
@media (max-width: 46rem) {
  table, tbody, tr, th, td { display: block; width: auto; }
  td.dot { float: left; padding: 0.75rem 0.5rem 0 0.75rem; }
  th { padding-bottom: 0; }
  td.branch { padding-top: 0; padding-bottom: 0; width: auto; }
}
";

/// Times become how long ago, and a page nothing has rewritten for two hours says so: a status
/// page that has quietly stopped being written is worse than none.
const SCRIPT: &str = "\
const ago = (then) => {
  const s = Math.round((Date.now() - then) / 1000);
  if (s < 90) return 'just now';
  if (s < 5400) return Math.round(s / 60) + ' minutes ago';
  if (s < 129600) return Math.round(s / 3600) + ' hours ago';
  return Math.round(s / 86400) + ' days ago';
};
for (const time of document.querySelectorAll('time')) {
  const then = new Date(time.dateTime);
  time.title = then.toLocaleString();
  time.textContent = ago(then);
}
const written = new Date(document.querySelector('#written time').dateTime);
document.getElementById('stale').hidden = Date.now() - written < 2 * 3600 * 1000;
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_from_a_repo_cannot_become_markup_and_commands_become_code() {
        assert_eq!(
            html("on a<b>&\"c\": `git merge origin/main` in api/"),
            "on a&lt;b&gt;&amp;&quot;c&quot;: <code>git merge origin/main</code> in api/"
        );
        assert_eq!(html("one ` alone"), "one <code> alone</code>");
    }

    #[test]
    fn a_time_reads_in_utc_until_the_script_says_how_long_ago() {
        assert_eq!(
            time(1_800_000_000),
            "<time datetime=\"2027-01-15T08:00:00Z\">2027-01-15 08:00 UTC</time>"
        );
    }

    #[test]
    fn the_summary_says_the_worst_first() {
        let said = |red, orange| {
            Written {
                red,
                orange,
                lasting: Vec::new(),
                findings: Vec::new(),
            }
            .summary()
        };
        assert_eq!(said(0, 0), "all clear");
        assert_eq!(said(0, 2), "2 worth a look");
        assert_eq!(said(1, 0), "1 to fix now");
        assert_eq!(said(1, 3), "1 to fix now, 3 worth a look");
    }
}
