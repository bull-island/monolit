//! Whether an automatic sync may move checkouts: only while no agent has been
//! at work for a while and nothing the workspace runs is listening.
//!
//! A hook marks each tool call Claude Code makes in the workspace; a running
//! app is known by the ports `[sync] hold_while_listening` names. Either one
//! keeps checkouts where they are, though the fetch and the lock still happen.

use std::fs;
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::manifest::Workspace;
use crate::snapshot;

/// When an agent last used a tool in the workspace, in seconds since 1970.
const ACTIVITY: &str = ".monolit/activity";
/// Long enough for a listening port on this machine to answer.
const PORT_TIMEOUT: Duration = Duration::from_millis(200);

/// Record that an agent is at work now.
pub fn mark(ws: &Workspace) -> Result<()> {
    let path = ws.root.join(ACTIVITY);
    fs::create_dir_all(ws.root.join(".monolit"))?;
    fs::write(&path, snapshot::now().to_string())
        .with_context(|| format!("cannot write {}", path.display()))
}

/// Seconds since an agent last used a tool, or `None` if none ever has.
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

/// Why checkouts must stay where they are just now, or `None` if they may move.
pub fn reason_to_wait(ws: &Workspace) -> Option<String> {
    let spec = &ws.manifest.sync;
    if let Some(age) = since_activity(ws).filter(|age| *age < spec.quiet_minutes * 60) {
        return Some(format!(
            "an agent used a tool {} ago, under the {} minute(s) `[sync] quiet_minutes` asks for",
            snapshot::age(age),
            spec.quiet_minutes
        ));
    }
    spec.hold_while_listening
        .iter()
        .find(|port| listening(**port))
        .map(|port| {
            format!("something is listening on port {port}, in `[sync] hold_while_listening`")
        })
}
