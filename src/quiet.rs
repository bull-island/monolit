//! Whether an automatic sync may move checkouts: only while no agent has been
//! at work for a while and nothing the workspace runs is listening.

use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::manifest::Workspace;
use crate::snapshot;
use crate::usage;

/// When an agent last used a tool in the workspace, in seconds since 1970.
const ACTIVITY: &str = ".monolit/activity";
/// Long enough for a listening port on this machine to answer.
const PORT_TIMEOUT: Duration = Duration::from_millis(200);

pub fn mark(ws: &Workspace) -> Result<()> {
    let path = ws.root.join(ACTIVITY);
    fs::create_dir_all(ws.root.join(".monolit"))?;
    fs::write(&path, snapshot::now().to_string())
        .with_context(|| format!("cannot write {}", path.display()))
}

fn since_activity(ws: &Workspace) -> Option<u64> {
    let at: u64 = fs::read_to_string(ws.root.join(ACTIVITY))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(snapshot::now().saturating_sub(at))
}

fn listening(port: u16) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&address, PORT_TIMEOUT).is_ok()
}

/// Why an automatic sync should wait: a word for the usage record, and the reason in full.
pub fn reason_to_wait(ws: &Workspace) -> Option<(&'static str, String)> {
    let spec = &ws.manifest.sync;
    if let Some(age) = since_activity(ws).filter(|age| *age < spec.quiet_minutes * 60) {
        let reason = format!(
            "an agent used a tool {} ago, under the {} minute(s) `[sync] quiet_minutes` asks for",
            snapshot::age(age),
            spec.quiet_minutes
        );
        return Some(("held: an agent at work", reason));
    }
    spec.hold_while_listening
        .iter()
        .find(|port| listening(**port))
        .map(|port| {
            let reason =
                format!("something is listening on port {port}, in `[sync] hold_while_listening`");
            ("held: a port listening", reason)
        })
}

/// When the current run of held automatic syncs began, in seconds since 1970.
const HELD_SINCE: &str = ".monolit/held-since";
/// The same for each repo held by a port of its own: a file per repo, as repos sync side by side.
const HELD_REPOS: &str = ".monolit/held-repos";

/// The port of its own that keeps an automatic sync from moving this repo's checkout. Like the
/// hold on the whole workspace, it lets one sync through once it has lasted `[sync]
/// max_hold_hours`: a server left running would otherwise leave the repo behind for days.
pub fn own_port_holding(ws: &Workspace, repo: &str) -> Option<u16> {
    let path = ws.root.join(HELD_REPOS).join(repo);
    let ports = &ws.manifest.repos.get(repo)?.hold_while_listening;
    let Some(port) = ports.iter().copied().find(|port| listening(*port)) else {
        let _ = fs::remove_file(&path);
        return None;
    };
    let now = snapshot::now();
    let since: Option<u64> = fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.trim().parse().ok());
    if since
        .is_some_and(|since| now.saturating_sub(since) >= ws.manifest.sync.max_hold_hours * 3_600)
    {
        // The clock starts again, as it does for the workspace.
        let _ = fs::write(&path, now.to_string());
        usage::did("held by its own port too long, so let through");
        return None;
    }
    if since.is_none() {
        let _ = fs::create_dir_all(ws.root.join(HELD_REPOS));
        let _ = fs::write(&path, now.to_string());
    }
    usage::did("held: its own port listening");
    Some(port)
}

pub enum Decision {
    Move,
    /// The reason, and when the hold began if an earlier run was held too.
    Wait(String, Option<u64>),
    /// Held for longer than `[sync] max_hold_hours`: the reason, and when the hold began.
    Overdue(String, u64),
}

/// Whether an automatic sync may move checkouts. A hold that never lets up (an orphaned server on
/// a held port, agents at work all day) would otherwise leave working branches behind for days.
pub fn decide(ws: &Workspace) -> Decision {
    let path = ws.root.join(HELD_SINCE);
    let Some((held_by, reason)) = reason_to_wait(ws) else {
        let _ = fs::remove_file(&path);
        return Decision::Move;
    };
    let now = snapshot::now();
    let since: Option<u64> = fs::read_to_string(&path)
        .ok()
        .and_then(|text| text.trim().parse().ok());
    let Some(since) = since else {
        let _ = fs::create_dir_all(ws.root.join(".monolit"));
        let _ = fs::write(&path, now.to_string());
        usage::did(held_by);
        return Decision::Wait(reason, None);
    };
    if now.saturating_sub(since) < ws.manifest.sync.max_hold_hours * 3_600 {
        usage::did(held_by);
        return Decision::Wait(reason, Some(since));
    }
    // The clock starts again, so a hold that goes on lets one sync through a day, not every one.
    let _ = fs::write(&path, now.to_string());
    usage::did("held too long, so let through");
    Decision::Overdue(reason, since)
}
