//! Which commands get used, and by whom.
//!
//! Every run inside a workspace appends one line to `.monolit/usage.jsonl`: the command, the names
//! of the options given (never a value), who ran it, whether it succeeded, and what it did, as
//! words fixed in this source with a count each.

use std::collections::BTreeMap;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use clap::ArgMatches;
use clap::parser::ValueSource;
use serde::{Deserialize, Serialize};

use crate::manifest::{self, Workspace};
use crate::snapshot;
use crate::text::{counted, print_table};

const FILE: &str = ".monolit/usage.jsonl";
/// Past this the older half of the record is dropped: months of use, even with
/// a hook that runs after every turn.
const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// What a hook runs before every tool call. Recording those would bury the rest.
const EVERY_TOOL_CALL: [&str; 2] = ["hook activity", "hook branch-guard"];
/// Who can have run a command, in the order `monolit usage` shows them.
pub const CALLERS: [&str; 5] = ["agent", "terminal", "hook", "timer", "other"];
/// What a request for help is filed under when it names no command.
const HELP: &str = "help";

/// What this run has done so far. A `&'static str` cannot hold a repo's name or anything else read
/// at run time, which is what keeps the record free of them.
static DID: Mutex<BTreeMap<&'static str, usize>> = Mutex::new(BTreeMap::new());

/// Note something this run did, for its line in the record: "fast-forwarded", "snapshot saved".
pub fn did(what: &'static str) {
    if let Ok(mut did) = DID.lock() {
        *did.entry(what).or_default() += 1;
    }
}

#[derive(Serialize, Deserialize)]
pub struct Run {
    /// When it finished, in seconds since 1970.
    pub at: u64,
    /// The subcommands as typed: `sync`, `feature pr`, `hook session`.
    pub command: String,
    /// What was given that could have been left out, by name only: `--rebase`
    /// for a flag, `<repos>` for an argument.
    with: Vec<String>,
    /// One of `CALLERS`.
    pub caller: String,
    pub ok: bool,
    /// It could not do its work and said why. A run that did its work and answered no, such as a
    /// failed check or a hook that held a turn, is not `ok` and is no error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub error: bool,
    /// What it did, and how many times: one `did` per repo fast-forwarded, per snapshot saved.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub did: BTreeMap<String, usize>,
}

pub struct Typed {
    command: String,
    with: Vec<String>,
}

pub fn typed(mut definition: &clap::Command, mut matches: &ArgMatches) -> Typed {
    let mut words = Vec::new();
    while let Some((name, inner)) = matches.subcommand() {
        let Some(found) = definition.find_subcommand(name) else {
            break;
        };
        words.push(name);
        (definition, matches) = (found, inner);
    }
    let with = definition
        .get_arguments()
        .filter(|argument| {
            matches.value_source(argument.get_id().as_str()) == Some(ValueSource::CommandLine)
        })
        .filter_map(|argument| match argument.get_long() {
            Some(long) => Some(format!("--{long}")),
            // `sync <repos>` is not the same use as `sync`; `add <url>` is just `add`.
            None if !argument.is_required_set() => Some(format!("<{}>", argument.get_id())),
            None => None,
        })
        .collect();
    Typed {
        command: words.join(" "),
        with,
    }
}

/// clap answers a request for help before anything is parsed, so the subcommands are read off the
/// arguments themselves.
pub fn asked_for_help(
    mut definition: &clap::Command,
    arguments: impl Iterator<Item = String>,
) -> Typed {
    let mut words = Vec::new();
    // `monolit help sync` and `monolit sync --help` ask the same thing.
    for argument in arguments.skip_while(|argument| argument == "help") {
        let Some(found) = definition.find_subcommand(&argument) else {
            break;
        };
        words.push(argument);
        definition = found;
    }
    if words.is_empty() {
        return Typed {
            command: HELP.to_string(),
            with: Vec::new(),
        };
    }
    Typed {
        command: words.join(" "),
        with: vec!["--help".to_string()],
    }
}

/// Who ran this command, as far as it can be told. What only monolit's hooks
/// run is known by its name. Claude Code sets `CLAUDECODE` in the shells its
/// agents run commands in, and `CLAUDE_PROJECT_DIR` for its hooks. A person
/// has a terminal. The timer has none of these.
fn caller(command: &str) -> &'static str {
    let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let sync_in_the_background = command == "schedule run";
    let only_hooks_run_it = command
        .strip_prefix("hook ")
        .is_some_and(|rest| !matches!(rest, "install" | "remove"));
    if only_hooks_run_it || (sync_in_the_background && set("CLAUDE_PROJECT_DIR")) {
        "hook"
    } else if set("CLAUDECODE") {
        "agent"
    } else if std::io::stdin().is_terminal()
        || std::io::stdout().is_terminal()
        || std::io::stderr().is_terminal()
    {
        "terminal"
    } else if sync_in_the_background {
        "timer"
    } else {
        "other"
    }
}

/// Never in the way of the command itself: outside a workspace, or when the record cannot be
/// written, nothing happens.
pub fn record(typed: &Typed, ok: bool, error: bool) {
    if EVERY_TOOL_CALL.contains(&typed.command.as_str()) {
        return;
    }
    let Ok(here) = std::env::current_dir() else {
        return;
    };
    let Some(root) = manifest::root_above(&here) else {
        return;
    };
    let run = Run {
        at: snapshot::now(),
        command: typed.command.clone(),
        with: typed.with.clone(),
        caller: caller(&typed.command).to_string(),
        ok,
        error,
        did: DID
            .lock()
            .map(|did| {
                did.iter()
                    .map(|(what, times)| (what.to_string(), *times))
                    .collect()
            })
            .unwrap_or_default(),
    };
    let _ = append(root, &run);
}

fn append(root: &Path, run: &Run) -> Result<()> {
    let path = root.join(FILE);
    fs::create_dir_all(root.join(".monolit"))?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    // One write per line, so runs that finish together cannot interleave.
    file.write_all((serde_json::to_string(run)? + "\n").as_bytes())?;
    if file.metadata()?.len() > MAX_BYTES {
        let text = fs::read_to_string(&path)?;
        let lines: Vec<&str> = text.lines().collect();
        fs::write(&path, lines[lines.len() / 2..].join("\n") + "\n")?;
    }
    Ok(())
}

pub fn read(ws: &Workspace) -> Vec<Run> {
    fs::read_to_string(ws.root.join(FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// The commands that could have been run and are in none of `run`, the top-level help first: it
/// holds the guidance on when to reach for what, so whether anyone reads it is worth a place.
pub fn never_run<'a>(definition: &clap::Command, run: impl Fn(&str) -> bool + 'a) -> Vec<String> {
    let mut all = vec![HELP.to_string()];
    runnable(definition, "", &mut all);
    all.retain(|name| !run(name));
    all
}

/// Every command a person or an agent can run, as `usage` names them:
/// `sync`, `feature pr`, and `snapshot` beside `snapshot list`.
fn runnable(definition: &clap::Command, prefix: &str, names: &mut Vec<String>) {
    for command in definition.get_subcommands() {
        if command.is_hide_set() || command.get_name() == HELP {
            continue;
        }
        let name = format!("{prefix}{}", command.get_name());
        if !command.has_subcommands() || !command.is_subcommand_required_set() {
            names.push(name.clone());
        }
        runnable(command, &format!("{name} "), names);
    }
}

#[derive(Default)]
struct Tally {
    by_caller: BTreeMap<String, usize>,
    failed: usize,
    errors: usize,
    last: u64,
    with: BTreeMap<String, usize>,
}

pub fn usage(ws: &Workspace, definition: &clap::Command, days: Option<u64>) -> Result<()> {
    let now = snapshot::now();
    let mut runs = read(ws);
    if let Some(days) = days {
        let from = now.saturating_sub(days.saturating_mul(86_400));
        runs.retain(|run| run.at >= from);
    }
    let Some(first) = runs.iter().map(|run| run.at).min() else {
        match days {
            Some(days) => println!(
                "nothing recorded in the last {}",
                counted(days as usize, "day")
            ),
            None => println!(
                "nothing recorded yet; every run of monolit in this workspace is added to {FILE}"
            ),
        }
        return Ok(());
    };
    let ago = |at: u64| format!("{} ago", snapshot::age(now.saturating_sub(at)));

    let mut tallies: BTreeMap<&str, Tally> = BTreeMap::new();
    for run in &runs {
        let tally = tallies.entry(&run.command).or_default();
        *tally.by_caller.entry(run.caller.clone()).or_default() += 1;
        tally.failed += usize::from(!run.ok);
        tally.errors += usize::from(run.error);
        tally.last = tally.last.max(run.at);
        for given in &run.with {
            *tally.with.entry(given.clone()).or_default() += 1;
        }
    }
    let total = |tally: &Tally| tally.by_caller.values().sum::<usize>();
    let mut commands: Vec<(&str, &Tally)> = tallies.iter().map(|(name, t)| (*name, t)).collect();
    commands.sort_by_key(|(name, tally)| (std::cmp::Reverse(total(tally)), *name));

    println!("{}, the first {}", counted(runs.len(), "run"), ago(first));
    let rows: Vec<[String; 9]> = commands
        .iter()
        .map(|(name, tally)| {
            // A dash for none, so the callers a command does have stand out.
            let count = |caller: &str| match tally.by_caller.get(caller) {
                Some(count) => count.to_string(),
                None => "-".to_string(),
            };
            let with: Vec<String> = tally
                .with
                .iter()
                .map(|(given, count)| format!("{given} {count}"))
                .collect();
            [
                name.to_string(),
                count(CALLERS[0]),
                count(CALLERS[1]),
                count(CALLERS[2]),
                count(CALLERS[3]),
                count(CALLERS[4]),
                match (tally.failed, tally.errors) {
                    (0, _) => "-".to_string(),
                    (failed, 0) => failed.to_string(),
                    (failed, errors) => format!("{failed} ({})", counted(errors, "error")),
                },
                ago(tally.last),
                with.join(", "),
            ]
        })
        .collect();
    print_table(
        [
            "command", CALLERS[0], CALLERS[1], CALLERS[2], CALLERS[3], CALLERS[4], "failed",
            "last", "with",
        ],
        &rows,
    );

    let unused = never_run(definition, |name| tallies.contains_key(name));
    if !unused.is_empty() {
        println!("\nnever run in that time: {}", unused.join(", "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{Arg, ArgAction, Command};

    fn definition() -> Command {
        Command::new("tool")
            .subcommand(
                Command::new("sync")
                    .arg(Arg::new("repos").num_args(0..))
                    .arg(Arg::new("rebase").long("rebase").action(ArgAction::SetTrue))
                    .arg(Arg::new("every").long("every").default_value("60")),
            )
            .subcommand(
                Command::new("feature")
                    .subcommand_required(true)
                    .subcommand(Command::new("pr").arg(Arg::new("name").required(true)))
                    .subcommand(Command::new("secret").hide(true)),
            )
            .subcommand(Command::new("snapshot").subcommand(Command::new("list")))
    }

    fn typed_from(arguments: &[&str]) -> (String, String) {
        let definition = definition();
        let matches = definition
            .clone()
            .try_get_matches_from(std::iter::once("tool").chain(arguments.iter().copied()))
            .unwrap();
        let typed = typed(&definition, &matches);
        (typed.command, typed.with.join(" "))
    }

    #[test]
    fn what_was_typed_is_kept_by_name_and_never_by_value() {
        let kept = |command: &str, with: &str| (command.to_string(), with.to_string());
        assert_eq!(typed_from(&["sync"]), kept("sync", ""));
        assert_eq!(
            typed_from(&["sync", "backend", "--rebase", "--every", "15"]),
            kept("sync", "<repos> --rebase --every"),
            "that repos were named is kept, not which; a default was not typed"
        );
        assert_eq!(
            typed_from(&["feature", "pr", "orders"]),
            kept("feature pr", ""),
            "an argument that has to be there says nothing"
        );
        assert_eq!(typed_from(&["snapshot"]), kept("snapshot", ""));
        assert_eq!(typed_from(&["snapshot", "list"]), kept("snapshot list", ""));
    }

    #[test]
    fn a_request_for_help_is_filed_under_the_command_it_asks_about() {
        let definition = definition();
        let ask = |arguments: &[&str]| {
            let typed = asked_for_help(&definition, arguments.iter().map(|a| a.to_string()));
            (typed.command, typed.with.join(" "))
        };
        assert_eq!(ask(&["--help"]), ("help".to_string(), String::new()));
        assert_eq!(ask(&[]), ("help".to_string(), String::new()));
        assert_eq!(
            ask(&["sync", "--rebase", "--help"]),
            ("sync".to_string(), "--help".to_string())
        );
        assert_eq!(
            ask(&["help", "feature", "pr"]),
            ("feature pr".to_string(), "--help".to_string())
        );
    }

    #[test]
    fn hooks_and_the_timer_are_known_by_what_they_run() {
        assert_eq!(caller("hook session"), "hook");
        assert_eq!(caller("hook verify"), "hook");
        // Installing the hooks is something a person or an agent does.
        assert_ne!(caller("hook install"), "hook");
    }

    #[test]
    fn the_commands_that_can_be_run_leave_out_hidden_ones_and_bare_groups() {
        let mut names = Vec::new();
        runnable(&definition(), "", &mut names);
        assert_eq!(
            names,
            ["sync", "feature pr", "snapshot", "snapshot list"],
            "`feature` alone does nothing, `snapshot` alone does"
        );
    }
}
