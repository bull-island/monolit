//! monolit: work across many git repositories as if they were one.
//!
//! A workspace is a directory of ordinary clones plus a small top-level repo that
//! records which repos belong (`monolit.toml`), which commits they were last
//! synced at (`monolit.lock`), and a generated code map for coding agents.

mod adr;
mod artifact;
mod check;
mod detect;
mod feature;
mod forge;
mod git;
mod guard;
mod hold;
mod hook;
mod ide;
mod links;
mod manifest;
mod map;
mod menubar;
mod mode;
mod next;
mod notify;
mod page;
mod quiet;
mod report;
mod schedule;
mod slice;
mod snapshot;
mod status;
mod suggest;
mod sync;
mod testing;
mod text;
mod timings;
mod unit;
mod usage;
mod worktree;

use std::any::Any;
use std::panic;
use std::process::ExitCode;

use anyhow::Result;
use clap::error::ErrorKind;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

use crate::manifest::Workspace;

/// What the generated `CLAUDE.md` block used to spell out on every turn. Here
/// it costs nothing until someone asks.
const WHEN_TO_USE: &str = "\
When to reach for what:
  monolit next              what needs attention now, most urgent first
  monolit status            each repo's branch, distance from upstream and state; no fetch
  monolit page --open       the same for a person: one page in the browser, kept current by the timer
  monolit menubar install   the page's colour as a dot in the macOS menu bar, for a person
  monolit sync              update every repo and the map; `sync <repo>` touches only that one
  monolit check             after changing code: each changed repo's own format, lint and type checks
  monolit test              after changing code: the tests of the repos the change reaches, and of
                            those that depend on them; `--quiet` prints only what failed
  monolit adrs [repo]       the architecture decision records, with date and status, newest first
  monolit deps              which repo takes which package from which other repo
  monolit deps --suggest    dependency clean-ups; present them as suggestions, do not act unasked
  monolit feature status    before continuing a feature; read its brief, features/<branch>.md, first
  monolit feature start <name> <repo>... --worktree
                            before a change that spans repos: a branch of that name in each, in
                            worktrees/<name>/<repo>, with the clones left on the branch they track
  monolit slice new <name> <repo>...
                            before a piece of work that will run for weeks across repos: a folder
                            for its notes and scripts, slices/<name>/, which the map points to

Each repo's stack, commands and connections are in .claude/rules/monolit-<repo>.md, which
loads by itself when you work on that repo's files.";

#[derive(Parser)]
#[command(
    name = "monolit",
    version,
    about = "Work across many git repositories as if they were one.",
    after_help = WHEN_TO_USE
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Turn the current directory into a workspace, adopting any clones already in it
    Init,
    /// Register a repository; `monolit sync <name>` clones it
    Add {
        /// Git URL of the repository
        url: String,
        /// Directory name inside the workspace (default: taken from the URL)
        #[arg(long)]
        name: Option<String>,
        /// Branch to track (default: the remote's default branch)
        #[arg(long)]
        branch: Option<String>,
    },
    /// Fetch every repo, or only those named, fast-forward what is safe, record the commits
    /// and refresh the map
    Sync {
        /// Sync only these repos; the others are not fetched and their checkouts do not move
        repos: Vec<String>,
        /// Rebase checked-out branches that have fallen behind; conflicts are rolled back
        #[arg(long)]
        rebase: bool,
        /// Skip regenerating the code map
        #[arg(long)]
        no_map: bool,
        /// Commit monolit.lock and the generated map files in the top-level repo
        #[arg(long)]
        commit: bool,
        /// What the menu bar item adds: checkouts stay where they are while an agent is at work
        #[arg(long, hide = true)]
        from_menu_bar: bool,
    },
    /// Show each repo's branch, distance from upstream and what needs attention, without fetching
    Status {
        /// Name the files changed on both sides, the extra worktrees and the extra branches
        #[arg(long)]
        verbose: bool,
    },
    /// Print what needs attention now, most urgent first, each with its command; nothing when all is well
    Next,
    /// Write where every clone stands to .monolit/page.html, for a person to glance at
    Page {
        /// Open it in the browser
        #[arg(long)]
        open: bool,
        /// What the menu bar item adds, so that a week's report can count the pages it opened
        #[arg(long, hide = true)]
        from_menu_bar: bool,
    },
    /// A dot in the macOS menu bar that turns orange or red with the page; clicking it opens the page
    Menubar {
        #[command(subcommand)]
        command: MenubarCommand,
    },
    /// List the guarded words (by default this tool's own name) in the lines a repo would gain
    Guard,
    /// Save every repo's uncommitted and untracked work under .monolit/snapshots/
    Snapshot {
        #[command(subcommand)]
        command: Option<SnapshotCommand>,
    },
    /// Show the workspace's mode, or switch between `prototype` and `production`
    Mode {
        /// `prototype`: one uncommitted branch per repo, no new branches or worktrees.
        /// `production`: ordinary work, with features
        mode: Option<String>,
    },
    /// Record named pieces of work on uncommitted branches, and the files each one touched
    Unit {
        #[command(subcommand)]
        command: UnitCommand,
    },
    /// Snapshot and `sync` on a timer in the background, so work is saved and clones do not go stale
    Schedule {
        #[command(subcommand)]
        command: ScheduleCommand,
    },
    /// Sync from a Claude Code session-start hook, so a session opens on current clones
    Hook {
        #[command(subcommand)]
        command: HookCommand,
    },
    /// Regenerate the map from the commits in monolit.lock
    Map,
    /// List the architecture decision records of every repo, or of those named, newest first
    Adrs {
        /// Only these repos
        repos: Vec<String>,
    },
    /// Work on one change across several repos, as a branch of the same name in each
    Feature {
        #[command(subcommand)]
        command: FeatureCommand,
    },
    /// Pieces of work that cut through several repos, each with a folder of its own
    Slice {
        #[command(subcommand)]
        command: SliceCommand,
    },
    /// Show which repos depend on which, and how far each git pin has fallen behind
    Deps {
        /// List ways the dependencies could be tidied instead: stale pins, mixed versions, cycles
        #[arg(long)]
        suggest: bool,
    },
    /// Make Rust consumers build against the sibling clones of what they depend on
    Link,
    /// Undo `link`: consumers build against the versions they declare again
    Unlink,
    /// Run the tests of the repos with local changes, of every repo that depends on them, and of each changed worktree
    Test {
        /// Show which repos would be tested, and why, without running anything
        #[arg(long)]
        dry_run: bool,
        /// Run tests even where they already passed in the repo's current state
        #[arg(long)]
        force: bool,
        /// Keep test output in .monolit/test-logs/ and print only the end of what failed
        #[arg(long)]
        quiet: bool,
        /// Treat these repos as changed instead of looking for local changes
        repos: Vec<String>,
    },
    /// Run each repo's own format, lint and type-check command, in every clone and worktree with local changes
    Check {
        /// Show which repos would be checked, and how long each is expected to take
        #[arg(long)]
        dry_run: bool,
        /// Run checks even where they already passed in the repo's current state
        #[arg(long)]
        force: bool,
        /// Keep check output in .monolit/check-logs/ and print only the end of what failed
        #[arg(long)]
        quiet: bool,
        /// Show each check beside what the repo's CI, pre-commit hooks and task runner declare
        #[arg(long, conflicts_with_all = ["confirm", "accept", "dry_run", "force", "quiet"])]
        explain: bool,
        /// Record that the named repos' checks cover what those repos declare
        #[arg(long, conflicts_with_all = ["accept", "dry_run", "force", "quiet"])]
        confirm: bool,
        /// Write the check suggested for the named repos into monolit.toml
        #[arg(long, conflicts_with_all = ["dry_run", "force", "quiet"])]
        accept: bool,
        /// Check these repos instead of those with local changes
        repos: Vec<String>,
    },
    /// Keep the checks off these repos while their files are being changed
    Hold {
        #[arg(required = true)]
        repos: Vec<String>,
    },
    /// Let the checks of these repos run again
    Release {
        #[arg(required = true)]
        repos: Vec<String>,
    },
    /// Show how long each repo's checks and tests take, from the runs monolit made
    Timings {
        /// Print the rows as JSON
        #[arg(long)]
        json: bool,
    },
    /// Generated files that one repo produces and others keep copies of
    Artifact {
        #[command(subcommand)]
        command: ArtifactCommand,
    },
    /// Show which commands have been run in this workspace, by whom, and which never were
    Usage {
        /// Count only the runs of the last N days
        #[arg(long, value_name = "N")]
        days: Option<u64>,
        /// Print the last week (or N days) as a report of counts that names no repo
        #[arg(long)]
        report: bool,
    },
}

#[derive(Subcommand)]
enum SnapshotCommand {
    /// Show every snapshot's time, base commit and size
    List {
        /// Only this repo's snapshots
        repo: Option<String>,
    },
    /// Print a snapshot's patch
    Show {
        repo: String,
        /// The snapshot's timestamp, or `latest`
        snapshot: String,
    },
    /// Put a snapshot's work back into a clean checkout of the commit it was taken at
    Restore {
        repo: String,
        /// The snapshot's timestamp, or `latest`
        snapshot: String,
    },
}

#[derive(Subcommand)]
enum UnitCommand {
    /// Open a unit: snapshot every repo as the unit's starting point
    Start {
        /// Name of the piece of work
        name: String,
    },
    /// Close the open unit: record the files that changed since it opened, and a patch per repo
    Done,
    /// Show every unit with its files, marking the files more than one unit touched
    List,
    /// Print the units as a Markdown table, to paste into a progress log
    Log,
}

#[derive(Subcommand)]
enum MenubarCommand {
    /// Add the menu bar item for this workspace, replacing any earlier one; it comes back at login
    Install,
    /// Take the menu bar item away
    Remove,
    /// Show whether the menu bar item is installed and running, and what it shows
    Status,
    /// What the installed job runs: the item itself
    #[command(hide = true)]
    Run,
}

#[derive(Subcommand)]
enum ScheduleCommand {
    /// Install the recurring sync for this workspace, replacing any earlier one
    Install {
        /// Minutes between syncs
        #[arg(long, default_value_t = 60)]
        every: u32,
    },
    /// Remove the recurring sync; its log is kept
    Remove,
    /// Show whether a recurring sync is installed and what its last run logged
    Status,
    /// What the installed job runs: a sync that marks its start in the log
    #[command(hide = true)]
    Run,
}

#[derive(Subcommand)]
enum HookCommand {
    /// Add the session-start sync to .claude/settings.json, replacing any earlier one
    Install {
        /// Also run `monolit test` whenever Claude finishes a turn, and hand failures back to it
        #[arg(long)]
        test: bool,
        /// Also run `monolit guard` whenever Claude finishes a turn, and fail the turn on any hit
        #[arg(long)]
        guard: bool,
        /// Also run `monolit check` for the repos Claude changed whenever it finishes a turn
        #[arg(long)]
        check: bool,
    },
    /// Remove only the entries monolit added
    Remove,
    /// What the after-turn guard runs: block the stop while a guarded word is in a diff
    #[command(hide = true)]
    Guard,
    /// What the after-turn check runs: check now, or in the background where that is slow
    #[command(hide = true)]
    Verify,
    /// What a background check runs: one repo's check, to completion
    #[command(hide = true)]
    BackgroundCheck { repo: String },
    /// What a session starts on: a snapshot, then `next`
    #[command(hide = true)]
    Session,
    /// What prototype mode's hook runs: refuse a tool call that creates a branch or worktree
    #[command(hide = true)]
    BranchGuard,
    /// What runs before each tool call: record that an agent is at work, for automatic syncs
    #[command(hide = true)]
    Activity,
    /// What the after-turn hook runs: test quietly, and block the stop on a new failure
    #[command(hide = true)]
    Check,
}

#[derive(Subcommand)]
enum ArtifactCommand {
    /// Compare every copy with what its producer generates now; fails if any is out of date
    /// or its artifact cannot be produced
    Check,
    /// Regenerate every copy from its producer's working tree, and run the `after` command of
    /// each copy it rewrote; fails if an artifact cannot be produced or a command fails
    Update {
        /// Run every `after` command, also for copies that were already in step
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum SliceCommand {
    /// Make slices/<name>/ with a README.md and a CLAUDE.md, and record the slice in monolit.toml
    New {
        /// Name of the slice, used as its folder's name
        name: String,
        /// Repos the slice's work is in
        #[arg(required = true)]
        repos: Vec<String>,
        /// The branch that work is on in those repos, where they share one
        #[arg(long)]
        branch: Option<String>,
    },
}

#[derive(Subcommand)]
enum FeatureCommand {
    /// Create the feature's branch in the given repos, and a brief to describe the change
    Start {
        /// Name of the feature, used as the branch name
        name: String,
        /// Repos the change touches; more can be started later
        #[arg(required = true)]
        repos: Vec<String>,
        /// Put each branch in a worktree, worktrees/<name>/<repo>, and leave the clones as they are
        #[arg(long)]
        worktree: bool,
    },
    /// Push the feature and open a linked pull request in every repo that has commits
    Pr {
        name: String,
        /// Pull request title (default: the heading of features/<name>.md)
        #[arg(long)]
        title: Option<String>,
        /// Open as ready for review rather than draft, and mark existing drafts ready
        #[arg(long)]
        ready: bool,
        /// Push with --force-with-lease, for a branch that has been rebased
        #[arg(long)]
        force: bool,
    },
    /// Show commits and pull request state (default: every feature checked out somewhere)
    Status { name: Option<String> },
    /// Delete the feature's branch wherever its pull request has merged
    Finish { name: String },
}

/// What `print!` panics with once its reader has gone, as in `monolit adrs | head -1`.
fn reader_left(panic: &(dyn Any + Send)) -> bool {
    panic.downcast_ref::<String>().is_some_and(|message| {
        message.starts_with("failed printing to stdout") && message.contains("os error 32")
    })
}

fn main() -> ExitCode {
    let report = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if !reader_left(info.payload()) {
            report(info);
        }
    }));
    let definition = Cli::command();
    let matches = definition
        .clone()
        .try_get_matches()
        .unwrap_or_else(|error| {
            // Help is printed by way of an error. Asking for it is a use too.
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) {
                let asked = usage::asked_for_help(&definition, std::env::args().skip(1));
                usage::record(&asked, !error.use_stderr(), false);
            }
            error.exit()
        });
    let typed = usage::typed(&definition, &matches);
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    // Unwinding, not exiting, so that what a command holds is still cleaned up.
    let mut errored = false;
    let code = match panic::catch_unwind(panic::AssertUnwindSafe(|| run(cli.command))) {
        Ok(Ok(code)) => code,
        Ok(Err(error)) => {
            eprintln!("error: {error:#}");
            errored = true;
            ExitCode::FAILURE
        }
        Err(panic) if reader_left(panic.as_ref()) => ExitCode::SUCCESS,
        Err(panic) => panic::resume_unwind(panic),
    };
    usage::record(&typed, code == ExitCode::SUCCESS, errored);
    code
}

fn run(command: Command) -> Result<ExitCode> {
    match command {
        Command::Init => {
            let root = std::env::current_dir()?;
            let adopted = manifest::init(&root)?;
            println!("created {}", manifest::MANIFEST);
            for name in &adopted {
                println!("adopted existing clone {name}/");
            }
            if ide::has_project(&root) {
                offer_ide_roots(&root)?;
            }
            println!("next: `monolit add <git-url>` for each further repo, then `monolit sync`");
        }
        Command::Add { url, name, branch } => {
            let name = Workspace::discover()?.add(&url, name.as_deref(), branch.as_deref())?;
            println!("added {name}; run `monolit sync {name}` to clone it");
            // A clone of that name may already be there, waiting to be a git root.
            let ws = Workspace::discover()?;
            let mut lock = ws.lock()?;
            if let Some(change) = ide::sync_roots(&ws, &mut lock)? {
                ws.write_lock(&lock)?;
                println!("{change}");
            }
        }
        Command::Sync {
            repos,
            rebase,
            no_map,
            commit,
            from_menu_bar,
        } => {
            let ws = Workspace::discover()?;
            if commit {
                sync::require_repo(&ws)?;
            }
            // Whoever clicks wants the page current, and cannot see from there what an agent is
            // in the middle of, so checkouts move only when the timer would move them.
            let mut held = None;
            if from_menu_bar {
                usage::did("synced from the menu bar");
                held = quiet::reason_to_wait(&ws).map(|(_, reason)| reason);
                if let Some(reason) = &held {
                    println!("checkouts not moved: {reason}");
                }
            }
            let moves = sync::Moves {
                rebase,
                still: held.is_some(),
                automatic: from_menu_bar,
            };
            let code = run_sync(&ws, moves, no_map, &repos, held.as_deref())?;
            if let Err(error) = page::after_sync(&ws) {
                println!("page: FAILED: {error:#}");
            }
            if commit {
                sync::commit_generated(&ws)?;
            }
            return Ok(code);
        }
        Command::Hook { command } => {
            let ws = Workspace::discover()?;
            match command {
                HookCommand::Install { test, guard, check } => {
                    hook::install(&ws, &hook::Install { test, guard, check })?
                }
                HookCommand::Verify => return check::hook(&ws),
                HookCommand::BranchGuard => return mode::branch_guard(&ws),
                HookCommand::Activity => {
                    // Never in the way of the tool call: a failure only goes to stderr.
                    if let Err(error) = quiet::mark(&ws) {
                        eprintln!("monolit: {error:#}");
                    }
                }
                HookCommand::Session => {
                    // Saved first, so `next` does not ask for the snapshot this hook takes.
                    if let Err(error) = snapshot::take(&ws, &unit::kept_snapshots(&ws)) {
                        eprintln!("snapshot: FAILED: {error:#}");
                    }
                    next::next(&ws)?;
                }
                HookCommand::BackgroundCheck { repo } => check::background(&ws, &repo)?,
                HookCommand::Remove => hook::remove(&ws)?,
                HookCommand::Guard => return guard::hook(&ws),
                HookCommand::Check => return hook::check(&ws),
            }
        }
        Command::Schedule { command } => {
            let ws = Workspace::discover()?;
            match command {
                ScheduleCommand::Install { every } => schedule::install(&ws, every)?,
                ScheduleCommand::Remove => schedule::remove(&ws)?,
                ScheduleCommand::Status => schedule::status(&ws)?,
                ScheduleCommand::Run => {
                    schedule::begin_run(&ws)?;
                    // First, so the work is saved before a sync can move anything under it.
                    let saved = snapshot::scheduled(&ws, &unit::kept_snapshots(&ws))
                        .unwrap_or_else(|error| {
                            println!("snapshot: FAILED: {error:#}");
                            false
                        });
                    // An automatic sync moves checkouts only when nothing is at work on them.
                    let mut held = None;
                    let (still, automatic) = match quiet::decide(&ws) {
                        quiet::Decision::Move => (false, true),
                        quiet::Decision::Wait(reason, since) => {
                            match since {
                                Some(since) => println!(
                                    "checkouts not moved: {reason}; held since {}",
                                    snapshot::readable(since)
                                ),
                                None => println!("checkouts not moved: {reason}"),
                            }
                            held = Some(reason);
                            (true, true)
                        }
                        quiet::Decision::Overdue(reason, since) => {
                            println!(
                                "checkouts moved although {reason}: held since {}, longer than \
                                 `[sync] max_hold_hours` allows",
                                snapshot::readable(since)
                            );
                            (false, false)
                        }
                    };
                    let moves = sync::Moves {
                        rebase: false,
                        still,
                        automatic,
                    };
                    let code = run_sync(&ws, moves, false, &[], held.as_deref())?;
                    if let Err(error) = report::weekly(&ws, &Cli::command()) {
                        println!("report: FAILED: {error:#}");
                    }
                    if let Err(error) = page::timed(&ws) {
                        println!("page: FAILED: {error:#}");
                    }
                    return Ok(if saved { code } else { ExitCode::FAILURE });
                }
            }
        }
        Command::Snapshot { command } => {
            let ws = Workspace::discover()?;
            let done = match command {
                None => snapshot::snapshot(&ws, &unit::kept_snapshots(&ws))?,
                Some(SnapshotCommand::List { repo }) => {
                    snapshot::list(&ws, repo.as_deref())?;
                    true
                }
                Some(SnapshotCommand::Show { repo, snapshot }) => {
                    snapshot::show(&ws, &repo, &snapshot)?;
                    true
                }
                Some(SnapshotCommand::Restore { repo, snapshot }) => {
                    snapshot::restore(&ws, &repo, &snapshot)?
                }
            };
            if !done {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Mode { mode } => {
            let ws = Workspace::discover()?;
            match mode {
                Some(mode) => mode::set(&ws, &mode)?,
                None => mode::show(&ws),
            }
        }
        Command::Unit { command } => {
            let ws = Workspace::discover()?;
            match command {
                UnitCommand::Start { name } => unit::start(&ws, &name)?,
                UnitCommand::Done => unit::done(&ws)?,
                UnitCommand::List => unit::list(&ws)?,
                UnitCommand::Log => unit::log(&ws)?,
            }
        }
        Command::Status { verbose } => status::status(&Workspace::discover()?, verbose)?,
        Command::Next => next::next(&Workspace::discover()?)?,
        Command::Page {
            open,
            from_menu_bar,
        } => page::page(&Workspace::discover()?, open, from_menu_bar)?,
        Command::Menubar { command } => match command {
            MenubarCommand::Install => menubar::install(&Workspace::discover()?)?,
            MenubarCommand::Remove => menubar::remove(&Workspace::discover()?)?,
            MenubarCommand::Status => menubar::status(&Workspace::discover()?)?,
            MenubarCommand::Run => menubar::run()?,
        },
        Command::Guard if !guard::guard(&Workspace::discover()?)? => {
            return Ok(ExitCode::FAILURE);
        }
        Command::Guard => {}
        Command::Map => map::map(&Workspace::discover()?)?,
        Command::Adrs { repos } => map::adrs(&Workspace::discover()?, &repos)?,
        Command::Feature { command } => run_feature(&Workspace::discover()?, command)?,
        Command::Slice {
            command:
                SliceCommand::New {
                    name,
                    repos,
                    branch,
                },
        } => slice::new(&Workspace::discover()?, &name, &repos, branch.as_deref())?,
        Command::Deps { suggest: true } => suggest::suggest(&Workspace::discover()?)?,
        Command::Deps { suggest: false } => links::deps(&Workspace::discover()?)?,
        Command::Link => links::link(&Workspace::discover()?)?,
        Command::Unlink => links::unlink(&Workspace::discover()?)?,
        Command::Test {
            dry_run,
            force,
            quiet,
            repos,
        } => {
            let options = testing::Options {
                dry_run,
                force,
                quiet,
                skip_known_failures: false,
            };
            if testing::test(&Workspace::discover()?, &repos, &options)? != testing::Outcome::Passed
            {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Check {
            dry_run,
            force,
            quiet,
            explain,
            confirm,
            accept,
            repos,
        } => {
            let ws = Workspace::discover()?;
            if explain {
                check::explain(&ws, &repos)?;
            } else if confirm {
                check::confirm(&ws, &repos)?;
            } else if accept {
                check::accept(&ws, &repos)?;
            } else {
                let options = check::Options {
                    dry_run,
                    force,
                    quiet,
                    skip_known_failures: false,
                    changed_only: false,
                };
                if check::check(&ws, &repos, &options)? != testing::Outcome::Passed {
                    return Ok(ExitCode::FAILURE);
                }
            }
        }
        Command::Hold { repos } => hold::hold(&Workspace::discover()?, &repos)?,
        Command::Release { repos } => hold::release(&Workspace::discover()?, &repos)?,
        Command::Timings { json } => timings::timings(&Workspace::discover()?, json)?,
        Command::Usage { days, report: true } => print!(
            "{}",
            report::report(
                &Workspace::discover()?,
                &Cli::command(),
                days.unwrap_or(report::DAYS)
            )?
        ),
        Command::Usage { days, .. } => {
            usage::usage(&Workspace::discover()?, &Cli::command(), days)?
        }
        Command::Artifact { command } => {
            let ws = Workspace::discover()?;
            // Failing lets scripts and agents treat a stale copy, or an artifact
            // that could not be produced, as an error.
            let all_well = match command {
                ArtifactCommand::Update { force } => artifact::update(&ws, force)?,
                ArtifactCommand::Check => artifact::check(&ws)?,
            };
            if !all_well {
                return Ok(ExitCode::FAILURE);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `init` found an IntelliJ project at the top level. Its list of git roots is
/// the owner's file, so keeping it in step is offered, not assumed: asked at a
/// terminal, and otherwise only pointed out.
fn offer_ide_roots(root: &std::path::Path) -> Result<()> {
    use std::io::{IsTerminal, Write};
    let stdin = std::io::stdin();
    if stdin.is_terminal() && std::io::stdout().is_terminal() {
        print!(
            "found an IntelliJ project here; keep its git roots in step with the clones? [y/N] "
        );
        std::io::stdout().flush()?;
        let mut answer = String::new();
        stdin.read_line(&mut answer)?;
        if matches!(answer.trim(), "y" | "Y" | "yes") {
            manifest::enable_intellij(root)?;
            println!("added `[ide] intellij = true` to {}", manifest::MANIFEST);
        }
    } else {
        println!(
            "found an IntelliJ project here; to keep its git roots in step with the clones, \
             add `[ide]` with `intellij = true` to {}",
            manifest::MANIFEST
        );
    }
    Ok(())
}

fn run_sync(
    ws: &Workspace,
    moves: sync::Moves,
    no_map: bool,
    only: &[String],
    held: Option<&str>,
) -> Result<ExitCode> {
    let all_synced = sync::sync(ws, moves, only, held)?;
    if !no_map {
        map::map(ws)?;
    }
    Ok(if all_synced {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn run_feature(ws: &Workspace, command: FeatureCommand) -> Result<()> {
    match command {
        FeatureCommand::Start {
            name,
            repos,
            worktree,
        } => feature::start(ws, &name, &repos, worktree),
        FeatureCommand::Pr {
            name,
            title,
            ready,
            force,
        } => feature::pr(ws, &name, title.as_deref(), ready, force),
        FeatureCommand::Status { name } => feature::status(ws, name.as_deref()),
        FeatureCommand::Finish { name } => feature::finish(ws, &name),
    }
}
