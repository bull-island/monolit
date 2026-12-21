//! A notification on the desktop: how the timer tells a person that something in the workspace
//! has newly gone wrong, when no page is open and no session is starting.

use std::path::Path;
use std::process::{Command, Stdio};

/// A program to run in place of the system's notifier, with the title, the body and the page's
/// path as its arguments. Empty posts nothing. The tests set it; so can anyone who wants the
/// notification delivered another way.
pub const NOTIFIER: &str = "MONOLIT_NOTIFIER";

/// The script takes its words as arguments, so nothing in them is read as AppleScript.
const APPLESCRIPT: [&str; 6] = [
    "-e",
    "on run argv",
    "-e",
    "display notification (item 2 of argv) with title (item 1 of argv)",
    "-e",
    "end run",
];

/// Whether a notification was handed over. Never an error: a workspace that cannot notify is
/// still synced and its page still written.
pub fn post(title: &str, body: &str, page: &Path) -> bool {
    let mut command = match std::env::var(NOTIFIER) {
        Ok(program) if program.is_empty() => return false,
        Ok(program) => {
            let mut command = Command::new(program);
            command.args([title, body]).arg(page);
            command
        }
        Err(_) if cfg!(target_os = "macos") => {
            let mut command = Command::new("osascript");
            command.args(APPLESCRIPT).args([title, body]);
            command
        }
        Err(_) => return false,
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}
