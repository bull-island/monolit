# monolit reference

Every command, setting and guarantee. The [README](../README.md) is the tour,
and `monolit --help` ends with when to reach for which command.

[Start](#start) ·
[Commands](#commands) ·
[Sync](#sync) ·
[What to do next](#what-to-do-next) ·
[Status](#status) ·
[IDE git roots](#ide-git-roots) ·
[Snapshots](#snapshots-of-uncommitted-work) ·
[Modes](#modes) ·
[Units](#units-a-log-of-work-that-is-not-committed-yet) ·
[The leak guard](#keeping-the-workspace-out-of-the-repos) ·
[How the repos connect](#how-the-repos-connect) ·
[Testing](#testing-only-what-a-change-can-reach) ·
[Checks and timings](#checks-and-how-long-things-take) ·
[Features](#features-one-change-across-several-repos) ·
[The map](#the-map) ·
[Which commands get used](#which-commands-get-used) ·
[Developing](#developing) ·
[Roadmap](#roadmap)

## Start

In a folder that already holds your clones:

```sh
cd ~/work
monolit init      # adopts every clone found here
monolit sync      # fetch, record commits, generate the map
monolit deps      # which repo uses which package from which other repo
```

Or from nothing: `monolit init`, then `monolit add <git-url>` per repo, then
`monolit sync`. To bring one more repo into a workspace that is in use,
`monolit add <git-url>` and then `monolit sync <name>`, which clones that repo
and leaves every other clone exactly as it is.

`init` and `sync` write only top-level files (`monolit.toml`, `monolit.lock`,
`CLAUDE.md`, `.claude/rules/`, `.gitignore`, `.ignore`, `.monolit/`). An
existing top-level git repo is kept; otherwise one is created. Inside a clone,
`sync` fetches, and fast-forwards only a clean checkout of the tracked branch.

The clones are git-ignored at the top level but un-ignored in `.ignore`, so
ripgrep-based tools (Claude Code's Grep included) still search them.

## Commands

| Command | What it does |
|---|---|
| `init` | Create `monolit.toml` here, adopting clones already present. |
| `add <url> [--name N] [--branch B]` | Register a repo. |
| `sync [repo...] [--rebase] [--no-map] [--commit]` | Clone or fetch every repo, or only those named, fast-forward what is safe, write the lock, refresh the map. |
| `next` | What needs attention now, most urgent first, each with its command. Nothing when all is well. |
| `status [--verbose]` | Each repo's branch, distance from upstream and what needs attention. No fetch. |
| `page [--open]` | The same for a person: one HTML page, `.monolit/page.html`, rewritten after each sync. |
| `menubar install` / `remove` / `status` | On macOS, a dot in the menu bar beside the workspace's name, grey, orange or red as the page is. Clicking it lists the findings and opens the page. |
| `snapshot` | Save every repo's uncommitted and untracked work under `.monolit/snapshots/`. |
| `snapshot list [repo]` / `show <repo> <id>` / `restore <repo> <id>` | List snapshots, print one's patch, or put one back into a clean checkout. |
| `mode [prototype\|production]` | Show the workspace's mode, or switch it. |
| `unit start <name>` / `done` | Open and close a named piece of work; closing records the files it touched and a patch per repo. |
| `unit list` / `log` | Every unit with its files, marking those more than one unit touched; `log` prints a Markdown table. |
| `guard` | The guarded words (by default `monolit`) in the lines a repo would gain. Fails if there are any. |
| `schedule install [--every MIN]` / `status` / `remove` | Snapshot and sync on a timer in the background (macOS). |
| `hook install [--test] [--check] [--guard]` / `remove` | Snapshot and sync when a Claude Code session starts; with `--test`, `--check` or `--guard`, run that after every turn. |
| `map` | Regenerate the map from the lock. |
| `adrs [repo...]` | Every architecture decision record, or those of the named repos, with date and status, newest first. |
| `deps [--suggest]` | Which repos depend on which, and how far each git pin is behind. `--suggest` lists what could be tidied. |
| `test [--dry-run] [--force] [--quiet] [repo...]` | Test the repos a local change can reach, skipping what already passed. |
| `check [--dry-run] [--force] [--quiet] [repo...]` | Run each changed repo's own format, lint and type-check command, skipping what already passed. |
| `hold <repo>...` / `release <repo>...` | Keep the checks off a repo while its files are being changed, and let them run again. |
| `check --explain [repo...]` / `--accept <repo>` / `--confirm <repo>` | Set a check beside what the repo's CI declares; take up a suggested check; record that a check has been compared. |
| `timings [--json]` | How long each repo's checks and tests take, from the runs monolit made. |
| `usage [--days N]` | Which commands have been run in this workspace, by whom, and which never were. |
| `usage --report [--days N]` | The last week as a report of counts that names no repo, fit to leave the machine. |
| `link` / `unlink` | Make Rust consumers build against the sibling clones, and undo it. |
| `artifact check` / `update [--force]` | Compare, or regenerate, copies of files one repo generates for others. |
| `feature start <name> <repo>... [--worktree]` | Branch those repos and write a brief at `features/<name>.md`. With `--worktree`, in worktrees beside the clones. |
| `feature pr <name> [--ready] [--force] [--title T]` | Push, and open a linked pull request per repo. |
| `feature status [name]` | Commits, push state and each pull request's stage. |
| `feature finish <name>` | Delete the branch, and the worktree `feature start` made for it, wherever its pull request merged. |
| `slice new <name> <repo>... [--branch B]` | Make `slices/<name>/` for a piece of work that cuts through those repos, and record it in `monolit.toml`. |

## Sync

- A clean checkout of the tracked branch is fast-forwarded. A checkout on
  another branch is only reported as behind.
- `--rebase` rebases a branch that is behind. Conflicts are rolled back, and a
  checkout with uncommitted changes is never rebased.
- `monolit sync backend frontend` syncs only those repos. The others are not
  fetched and their checkouts do not move; the lock and the map are still
  rewritten for the whole workspace, from what each clone last fetched.
- Up to eight repos are fetched at once.
- One unreachable repo does not stop the others; the command exits non-zero.
- Two syncs never overlap in a workspace: the second fails at once.
- `--commit` commits the generated top-level files and nothing else. Note that
  the map lives inside `CLAUDE.md`, so that whole file is committed.

**Merging the default branch in.** With `merge_default = true` under `[sync]`
in `monolit.toml`, a repo that works on another branch (its `branch` key) also
gets its default branch from origin: the local copy is fast-forwarded, then
merged into the working branch. A merge, not a rebase, because the working
branch may be pushed. It is skipped while that branch is not checked out or has
uncommitted changes, and nothing is pushed. A merge that would conflict is not
begun: the conflict is found with `git merge-tree`, which touches neither the
checkout nor the index, so nothing is rebuilt or reloaded for a merge that was
never going to go through. (A git older than 2.38 has no such command; there
the merge is made and rolled back.) When the repo has a `check`, the merge must
pass it, run on the files the merge changed, or it is rolled back. Either way
the reason is in `.monolit/logs/merge-check/<repo>.log`: git's output and the
files that conflicted, or the check's output.

A refused merge is not tried again by the timer or the session hook until
something it was a refusal of has changed: the working branch, the default
branch, or the repo's `check` or `install`. The row then reads `not merged:
conflict in a.json at an earlier sync, and neither branch has moved since`.
`monolit sync <repo>`, run by hand, always tries.

A merge that changes a lockfile or a dependency manifest (`uv.lock`,
`package-lock.json`, `Cargo.lock`, `pyproject.toml` and the like) runs the
repo's `install` before its check, so the check does not fail on dependencies
the merge has outgrown. If the merge is then rolled back, `install` runs again
for the old code. Without an `install`, such a merge's row says which file it
changed.

```toml
[repos.api]
check = "uv run mypy {files}"
install = "uv sync --all-groups"   # a plain `uv sync` drops dependency groups
```

While a merge stays refused, `monolit status` and `monolit next` say so until
one goes through. `next`, which every session opens on, says since when and
what settles it:

```
web: 171 behind origin/main, its merge refused since 2027-01-15 08:00 (conflict in config/base.json): `git merge origin/main` in web/ and settle it by hand, once
api: 3 behind origin/main, its merge refused since 2027-01-16 10:30 (the check failed after the merge): it changed uv.lock, and the repo has no `install` to run before its check; .monolit/logs/merge-check/api.log has the output, and `monolit sync api` tries it again
```

Rolling a merge back never costs work done while its check ran. Edits to files
the merge did not touch stay where they are. If a file the merge changed has
been edited since, or the branch has gained a commit or been left, the merge is
kept instead, and the repo's row names what was in the way and the
`git reset --keep <commit>` that undoes it.

**Worktrees are measured, never moved.** A linked worktree is where a pull
request's branch is worked on. Merging or rebasing one would be a push to an
open pull request and a run of its CI that nobody chose, so a sync leaves
every worktree as it is. After fetching a repo it asks git one thing of each
worktree that has a branch: would the branch it is built on still merge
cleanly? `git merge-tree` answers without touching the worktree or its index.

- **Each is measured against its own base.** Pull requests are stacked, and a
  branch built on another is measured against that one, so the default branch
  moving flags the bottom of a stack and not every branch above it.
- **The base is read from the open pull request**, through `gh`, where there
  is one. Otherwise it is guessed: the reflog says what a branch was created
  from, and failing that the base is the other worktree's branch, created no
  later, that leaves this one the fewest commits of its own. With neither, it
  is the default branch. A guessed base is said to be one. The base need not
  be another worktree's branch: a pull request into a release branch is
  measured against that branch.
- **`gh` is given ten seconds.** If it fails or runs out of time, the rest of
  that sync does not ask it again, and a base read from a pull request at the
  sync before still stands.
- **Two things are findings**, in `next` and on the page, orange, and told
  once by the notification: a worktree that would conflict with its base, with
  the files; and a worktree that is behind the branch it is stacked on, which
  is to be replayed onto it. A worktree that is only behind the default
  branch is not one: the page gives the count and asks nothing.
- What was found is kept in `.monolit/worktrees.json` until the repo's next
  sync. A repo that could not be fetched keeps what was found before. A
  worktree removed since is left out of `next` and the page at once.
- `MONOLIT_GH`, set to nothing in the environment of a sync, stops it asking
  `gh`, and every base is then guessed.

**Waiting for quiet.** A sync started by the timer or the session hook (below)
always fetches and writes the lock and the map, but moves checkouts only when
nothing is at work on them. It asks twice: as it starts, and again for each
repo once its fetch is done, just before that checkout would move:

```toml
[sync]
merge_default = true
quiet_minutes = 15                  # default: no agent tool use for this long
hold_while_listening = [8080, 4200] # an app running from the clones
max_hold_hours = 24                 # default: then move checkouts anyway, once
```

A hold that never lets up, such as agents at work all day or a server left
running on a held port, would leave working branches behind for days. Once
automatic syncs have been held without a break for `max_hold_hours`, one moves
checkouts anyway, then the clock starts again. A held run's log line says since
when.

A port in `[sync]` holds every repo. A server that runs from one repo is
better named on that repo, so that only its checkout waits and the others
move:

```toml
[repos.api]
hold_while_listening = [8080]   # its own server
```

Its row then reads `fetched; checkout not moved: port 8080 is listening`, and
`max_hold_hours` lets one sync through for it in the same way.

When either `merge_default` or `hold_while_listening` is set, `monolit hook
install` adds a `PreToolUse` hook that marks the workspace busy on each tool
call. A held repo (`monolit hold`) is never moved. A sync you run yourself does
not wait.

**On a timer.** `monolit schedule install [--every 15]` installs a launchd
agent (default: every 60 minutes) that snapshots uncommitted work (below), then
runs the plain safe sync, and logs to `.monolit/sync.log`. It fails rather than wait on a credential prompt, so a
repo needing one shows as `FAILED` in the log. macOS only.

**On session start.** `monolit hook install` adds a `SessionStart` hook to
`.claude/settings.json`, leaving other settings alone. It runs the same
snapshot and sync in the background, with the same log, and puts the output of
`monolit next` (below) in front of the session. The hooks name no path on this
machine: they run `monolit` from `PATH` in the folder Claude Code opened, so the
settings file can be committed with the workspace.

**After every Claude turn.** `monolit hook install --test` also adds a `Stop`
hook that runs `monolit test --quiet` when Claude finishes a turn. A new failure
keeps the turn going and hands Claude the end of the failing output. The same
failure with nothing changed since is not rerun or reported again, so Claude is
never held in a turn it cannot finish. Passing states are cached, so a turn
that changed nothing costs no test time.

All of these run the `monolit` binary that installed them; reinstall if it moves.

## What to do next

`monolit next` reads what `status` reads and prints at most eight lines, most
urgent first, each ending in the command that deals with it:

```
1 guarded word in what backend would gain: `monolit guard` lists them, to take out before committing
backend and frontend: uncommitted work with no snapshot in the last hour: `monolit snapshot`
frontend: 6 behind origin/main with 3 files changed on both sides: `monolit status --verbose` lists them, to look at before rebasing
```

It prints nothing, and exits zero, when all is well. In order, it reports:
guarded words in a diff; a background check that is running or has failed;
uncommitted work with no snapshot from the last hour; in prototype mode, work
outside any unit; a copy that differs from the file it is copied from
(artifacts with a `command` are not run to find out); a working branch whose merge of the
default branch was refused at the last sync, or that is 5 or more commits behind
the default branch; a checkout that is behind with files changed on both sides; a lock that records another branch than
`monolit.toml` names; in prototype mode, extra worktrees and branches; a check confirmed against an older CI setup; repos not yet cloned.

`monolit hook install` makes every new or resumed Claude Code session open on
this output, after taking a snapshot: at most eight lines, once per session,
and none at all when there is nothing to do.

A repo whose last sync failed is on the list until a sync of it goes through:
`backend: the last sync failed: `monolit sync backend` tries again and says
why`. A sync in which no repo could be fetched is one line, not one a repo.
`.monolit/last-sync.json` holds each repo's last result.

## The page: the same, for a person

`next` tells an agent as its session starts. `monolit page` writes the same
findings where a person will see them: one self-contained HTML file,
`.monolit/page.html`, and `monolit page --open` opens it in the browser.

- **A banner** in one of three colours: green, all clear; orange, something
  worth a look; red, something that stays wrong until someone acts, which is a
  refused merge of a default branch or a repo whose sync failed.
- **Each clone**, under its slice with the active slice first: its branch, its
  state as `status` words it, what the last sync did to it, and each finding
  about it with the command that deals with it.
- **Each clone's worktrees**, a stack from its bottom up: the branch, what it
  is measured against, how far behind that it is, whether it would conflict,
  and what in it is uncommitted or not pushed.
- **About the workspace** at the foot: when the last sync ran and what held
  it, the last seven days in six numbers, and links to the logs.
- **The timer rewrites it** after every sync, so with `monolit schedule
  install` it is never older than the interval. A `monolit sync` run by hand,
  of one repo or all, rewrites it too once there is one, so what the sync
  settled is off the page and the menu bar dot at once. That posts no
  notification. An open tab reloads itself
  each minute. A page that nothing has rewritten for two hours says so at the
  top: a status page that has quietly stopped is worse than none.
- **It stays on the machine.** It names branches and paths, and lives under
  `.monolit/`, which the top-level repo ignores.

The timer also notes how the workspace stood as it wrote the page (`page
written: something to fix`, `something worth a look` or `all clear`), so the
weekly report says how many runs found it red.

**A notification for what is new.** When a timed sync leaves the page with a
finding it did not have at the run before, the timer posts one desktop
notification: the finding's line, how many more came with it, and `monolit
page --open`.

- A finding that stands is told once, not at every run. One that is settled
  and comes back is told again, and so is one that turns from orange to red.
- Findings that pass by themselves are on the page and are not told: a check
  running or held while an agent works, work not yet snapshotted, a sync that
  found the machine offline. In the week measured those would have been most
  of the notifications.
- On macOS it is posted with `osascript`, so it appears under Script Editor's
  name, and clicking it does not open the page. Elsewhere nothing is posted.
  `MONOLIT_NOTIFIER`, in the timer's environment, names a program to run
  instead, with the title, the body and the page's path as arguments.
- To turn it off:

  ```toml
  [page]
  notify = false
  ```

**A dot in the menu bar.** The page is there when a person goes looking, and
the notification when something has just changed. `monolit menubar install`,
on macOS, adds what is in sight the rest of the time: a dot beside the
workspace folder's name.

- Grey is all clear, orange something worth a look, red something to fix now:
  the page's banner. The dot is hollow once the page has gone two hours
  unwritten, since what it says may no longer be so.
- Clicking it lists the findings, the red ones first and eight at most, and
  "Open the page". That entry and each finding run `monolit page --open`: the
  page is written again, then opened. Before any page has been written the
  one entry is "Write the page and open it".
- "Sync and refresh" fetches every repo and writes the page again, which an
  open tab shows within a minute. Checkouts move only when the timer would
  move them: not while an agent is at work. While it runs the name in the
  menu bar ends in "…"; one that failed is said in the menu.
- It is a script run by `osascript`, which ships with macOS, so nothing else
  is installed. A launchd agent starts it at login, and again if it dies:
  each minute for as long as it cannot start, saying why in
  `.monolit/menubar.log`.
- It reads `.monolit/page.json`, which is written each time the page is,
  beside it, four times a minute. It runs no git and no monolit until
  the page or a sync is asked for.
- There is one item for each workspace it is installed in. `monolit menubar
  status` says whether it is running and what it shows; `monolit menubar
  remove` takes it away. After monolit is updated, `monolit menubar install`
  again starts the new script.
- A page opened from it is noted in the usage record (`opened from the menu
  bar`), and so is a sync (`synced from the menu bar`), so the weekly report
  says how often the dot led to either.
- `MONOLIT_MENUBAR`, in the agent's environment, names a program to run in
  place of `osascript`, with the script, the state file, the monolit to run
  and the folder's name as arguments. Empty starts nothing.

**Each command says what comes next.** Guidance an agent has to remember goes
unused; a hint in the output of the command it just ran gets read. So:

| After | The output points to |
|---|---|
| `init` | `add <git-url>`, then `sync` |
| `add` | `sync <name>` |
| `sync`, a branch that is behind | `sync --rebase` |
| `sync`, a repo that failed | `sync <repo>` |
| `page` | `page --open`; `schedule install`, where no timer rewrites it |
| `status` | `status --verbose`, `snapshot`, `guard`, `unit start`, `check --explain`, as each applies |
| `test`, a consumer of an artifact | `artifact update` |
| `check`, no check configured | `check --explain <repo>` |
| `check --explain` | `check --accept` or `check --confirm` |
| `artifact check`, a stale copy | `artifact update`, or `artifact update --force` to rerun an `after` command |
| `snapshot`, `snapshot list` | `snapshot restore`, `snapshot show` |
| `snapshot restore`, refused | the `git apply` and `tar` commands to do it by hand |
| `unit start` | `unit done` |
| `unit done` | `unit list`, `unit log` |
| `feature start` | `feature pr <name>` |
| `feature finish` | `sync` |
| `link` | `unlink` |
| `schedule install` | `schedule status` |
| `timings`, nothing timed | `check`, `test` |
| a refused branch or worktree in prototype mode | `unit start <name>` |

`monolit --help` ends with a short list of when to reach for which command.

## Status

`monolit status` prints one line per repo and writes nothing. Beside the
branch and the distance from upstream, a repo's line says, only when true:

| It says | Meaning |
|---|---|
| `uncommitted changes` | Tracked files differ from `HEAD`. |
| `N files changed on both sides` | The checkout is behind, and these files changed both upstream and locally (committed or not) since the two parted. |
| `never snapshotted`, `last snapshot 3 hours ago` | There is uncommitted work, and no snapshot from the last hour holds it. |
| `N extra worktrees` | Worktrees besides the clone itself. |
| `N extra local branches` | Local branches other than the tracked one and the one checked out. The remote's default branch is left out while it holds no commit the remote's lacks. |
| `monolit.lock records main` | `monolit.toml` names another branch than the lock, so the lock and the map describe the wrong one until `monolit sync <repo> --commit`. |
| `N guarded words in the diff` | See the leak guard below. |

`monolit status --verbose` names the files, worktrees and branches.

"Changed on both sides" is a forecast of where a rebase or merge could
conflict, made from file names alone: two edits to different parts of one file
are counted, and nothing is merged to find out, because a trial merge would
write into the clone.

## IDE git roots

IntelliJ shows a clone's git state only when `.idea/vcs.xml` lists its
directory as a git root; a clone that is not listed looks like a folder of
ignored files. To have monolit keep that list in step:

```toml
[ide]
intellij = true
```

- After `add` and `sync`, every clone has a mapping in `.idea/vcs.xml`.
  Missing ones are added after those already there, in the file's own
  indentation.
- The file stays yours. Mappings monolit did not add (a worktree you mapped by
  hand, say) are never removed or reordered. The ones it added are recorded in
  `monolit.lock`, and only those are removed when a repo leaves the workspace.
- Nothing happens unless the top level has an `.idea/` directory.
- In production mode the worktrees of each clone are git roots too. Prototype
  mode keeps to the clones and removes the worktree roots monolit added.
- With the option off, `status` says `not a git root in the IDE` for a clone
  with no mapping, and `init` asks (at a terminal) or points it out.

## Snapshots of uncommitted work

Work that is not committed exists in one place. `monolit snapshot` copies it
out of every repo that has any, into `.monolit/snapshots/<repo>/<UTC time>/`:

- `base`: the commit and branch the work sits on;
- `tracked.patch`: `git diff --binary HEAD`, staged and unstaged together;
- `untracked.tar`: the untracked files that are not git-ignored.

```sh
monolit snapshot                          # every repo with uncommitted work
monolit snapshot list [repo]              # time, base commit and size
monolit snapshot show backend latest      # the patch, on stdout
monolit snapshot restore backend latest   # or a timestamp from the list
```

- **Automatic.** The timer (`schedule install`) and the session-start hook
  (`hook install`) both take a snapshot before they sync. A tree identical to
  its latest snapshot is not saved again.
- **Nothing is written into a clone.** No stash, no ref, no object: the copy
  is made by reading. A snapshot holds work as it was in the working tree, so a
  file that was staged comes back unstaged.
- **Restore is cautious.** It restores only into a clean working tree whose
  `HEAD` is the commit the snapshot was taken at. Otherwise it changes nothing
  and prints the `git apply` and `tar` commands to do it by hand. It never
  resets, checks out or stashes.
- **Kept** in full for 24 hours, then the last of each day for 7 days. A
  repo's latest snapshot is never dropped, however old.
- **Large files.** An untracked file over 20 MB is named in the snapshot's
  `left-out` file and not copied.
- **Never committed.** `.monolit/` is git-ignored at the top level, and the
  snapshot directory ignores itself as well.

```toml
[snapshots]
keep_all_hours = 24
keep_days = 7
max_file_mb = 20
```

## Modes

A workspace is worked in one of two ways, and says which:

```toml
[workspace]
mode = "prototype"     # or "production", the default
```

- **Prototype**: one large change built across several repos before any of it
  is reviewed. One working branch per repo, everything uncommitted, no new
  branches or worktrees, and a log of units so the pull requests can be split
  later.
- **Production**: ordinary work. Branches and worktrees are welcome, and
  `feature` is how one change spans repos.

`monolit mode` prints the mode. `monolit mode prototype` (or `production`)
writes it to `monolit.toml`, regenerates the `CLAUDE.md` block, and reinstalls
the hooks if any are installed.

| | Prototype | Production |
|---|---|---|
| Claude creating a branch or worktree in a repo | Refused by a `PreToolUse` hook, in one line that points to `monolit unit start` | Allowed |
| Extra worktrees and local branches in `status` | Counted, and called a problem | Counted |
| Uncommitted work with no unit open | `status` says so | Not mentioned |
| `feature start` | Refused, with the reason | As usual |
| IDE git roots | Clones only | Clones and their worktrees |
| Snapshots | On | On |

- The hook is installed by `monolit hook install` while the mode is prototype.
  It reads Claude's shell commands for `git worktree add`, `git switch -c`,
  `git checkout -b` and `git branch <new>` aimed at a managed repo. It does not
  touch your own terminal, and the top-level repository is yours to branch.
- The generated `CLAUDE.md` block carries one line naming the mode and its
  rule. Switching mode rewrites that line and nothing else.
- Leaving prototype mode with a unit open is refused until the unit is closed.

## Units: a log of work that is not committed yet

When a large change is built across several repos before any of it is
committed, the record of which piece touched which files is what later lets it
be split into pull requests. A unit keeps that record.

```sh
monolit unit start api-fields    # snapshots every repo: the unit's "before"
# ...work as usual, committing nothing...
monolit unit done                # snapshots again and records what changed between
monolit unit list
monolit unit log >> progress.md  # a Markdown table, wherever you keep your log
```

- **One unit is open at a time.** Starting a second says which is open.
- **What is recorded**, under `.monolit/units/<name>/`: the two snapshots of
  each repo, the files that differ between them, and one patch per repo.
- **The patch is the unit's own change.** It is the difference between the two
  snapshots, not against `HEAD`, so a second unit over a file the first one
  already edited records only what the second did.
- **Shared files are marked.** `unit list` puts a `*` on every file more than
  one unit touched and names the units; these are where a later split needs
  thought.
- **`status`** shows the open unit. In prototype mode it also says `no unit
  open` once any repo holds work that no unit covers.
- The snapshots an open unit starts from are kept until it is closed.

## Keeping the workspace out of the repos

Colleagues do not have monolit, so nothing in a repo should tell them to run
it. `monolit guard` looks for the word `monolit` in what each repo is about to
gain and fails if it finds it:

```
repo      file:line           word
backend   src/openapi.rs:14   monolit
```

- **What is read.** Only added lines: what the working tree adds to the point
  where the checkout left its upstream branch (committed or not), plus
  untracked files that are not git-ignored. A word already upstream is not
  reported. Matching ignores case. The text of a line is never printed.
  Each worktree of a repo is read the same way, as `<repo>@<branch>`.
- **Which words.** `monolit` unless the manifest says otherwise; an empty list
  turns the guard off:

  ```toml
  [guard]
  words = ["monolit", "our-workspace-folder"]
  ```

- **In `status`.** A repo with hits shows `N guarded words in the diff`.
- **After every Claude turn.** `monolit hook install --guard` adds a `Stop`
  hook that runs the same scan. Any hit fails the turn: the rows go back to
  Claude, and it cannot finish until the words are gone. It fails rather than
  warns on purpose. To let a word through, take it out of `[guard] words`.

## How the repos connect

monolit reads `Cargo.toml`, `package.json` and `pyproject.toml`. When one repo
requires a package another publishes, that is a dependency: `monolit deps`
lists them, the map tells an agent what a change affects, and a feature's pull
requests are listed in merge order, producers first.

A dependency that only development needs is marked `dev only` wherever it is
named: Cargo's `dev-dependencies`, npm's `devDependencies`, Python's dependency
groups and the extras called `dev`, `test`, `tests`, `testing`, `docs` or
`lint`. A build dependency is not one, since the repo cannot be built without
it. Such a dependency is treated as the weaker tie it is:

- `monolit test` still follows it, because the consumer's tests are what it is
  for.
- It orders two repos for merging only where nothing they build or run with
  says the opposite.
- It does not make a circle in `deps --suggest`.

A member of a Cargo workspace that writes `workspace = true` takes its
requirement from the workspace's root manifest, and counts as development-only
or not by the section the member puts it in. What the root offers and no member
takes is not a dependency.

`monolit deps --suggest` lists what could be tidied: git pins that have fallen
behind or are missing, one package required in different ways by different
repos, repos that depend on each other in a circle, and outside packages
required a breaking version apart. The generated instructions tell Claude to
present these as suggestions and not to act on them unasked.

Files copied between repos, such as a generated API spec, are declared:

```toml
[[artifacts]]
name = "openapi"
from = "backend"
command = "cargo run --quiet --bin gen-openapi"   # or: path = "openapi.json"
copies = ["frontend/openapi.json", "py-client/openapi.json"]
```

`monolit artifact check` fails if a copy is stale; `update` regenerates them
from the producer's working tree. `command` runs through `sh`, so trust
`monolit.toml` as you would a Makefile.

A consumer often generates code of its own from its copy. Name that step and
`update` runs it, in the consumer, whenever it rewrites the copy:

```toml
[[artifacts]]
name = "openapi"
from = "backend"
path = "spec/openapi.json"
copies = ["frontend/api/openapi.json"]
after = { "frontend/api/openapi.json" = "npm run generate-client" }
```

- `update` runs the command only for a copy it rewrote. `update --force` runs
  every `after` command, also where the copy was already in step.
- A failing command is named in the copy's row, the end of its output is
  printed, and `update` exits non-zero.
- `check` never runs it. For a copy that is in step it prints one line saying
  that `monolit artifact update --force` regenerates.
- This runs a command inside a managed repo, and the command writes that
  repo's own generated files. That is the same kind of write as copying the
  artifact there, and it happens only because the manifest asks for it.

An artifact that cannot be produced (its source file is not there yet, or its
generator fails) becomes a row saying `cannot produce: <reason>`. The other
artifacts are still checked or updated, and the command exits non-zero.

## Testing only what a change can reach

```sh
monolit test --dry-run     # which repos would be tested, and why
monolit test               # run them, producers first
monolit test backend       # as if backend had changed
monolit test --force       # rerun even what already passed
monolit test --quiet       # print only the end of what failed
```

- **Which repos.** Those with local commits or edits, plus every repo that
  depends on them. A failure does not stop the rest.
- **Skipping.** A repo is not rerun if its fingerprint matches its last passing
  run: its test command, its content (git-ignored files excluded), and the
  content of everything it depends on. Use `--force` after changing something
  outside the repos, such as a toolchain.
- **Quiet.** `--quiet` keeps each repo's output in `.monolit/test-logs/` and
  prints the last 40 lines of failures only, so a passing run costs an agent
  almost no tokens.
- **What runs.** Each repo's `test` command in `monolit.toml`, or the one its
  build files imply. A selective runner fits here, for example
  `test = "uv run pytest --testmon"`.
- **Linking.** Consumers are linked to changed producers for the run, so tests
  see the local change. Rust: as `monolit link`, undone afterwards. Python: the
  producers' source directories go on `PYTHONPATH`, which covers pure-Python
  code only. npm: not yet; such consumers are listed.
- **Worktrees.** A worktree of a repo that differs from its upstream gets a row
  of its own, named `<repo>@<branch>`, and the repo's test command runs in it.
  Its upstream is its own branch on the remote, or the remote's default branch
  while it has none, so a worktree that is pushed and clean is not run. Repos
  that depend on the repo are not tested against a worktree: they build from
  the clone.

## Checks, and how long things take

A repo's check is its own format, lint and type-check sequence, as one shell
command run from the repo's root:

```toml
[repos.backend]
url = "git@github.com:acme/backend.git"
check = "task lint"

[repos.frontend]
url = "git@github.com:acme/frontend.git"
check = "npx eslint {files} && npx tsc --noEmit"
```

```sh
monolit check              # every repo with local changes
monolit check backend      # the named repos, changed or not
monolit check --dry-run    # what would run, and how long each is expected to take
monolit check --quiet      # print only the end of what failed
```

- **Only the repo itself.** A check is about a repo's own files, so repos
  that depend on it are not checked.
- **Worktrees.** The check also runs in each worktree of the repo that differs
  from its upstream, as for tests: a row named `<repo>@<branch>`, the command
  run from the worktree's root, and `{files}` the files that worktree changes.
- **`MONOLIT_WORKSPACE`** holds the workspace's root in every check, test and
  install command. A command that names a file beside the clones should use
  it, as in `check = '"$MONOLIT_WORKSPACE/checks/backend.sh" {files}'`: a path
  such as `../checks/backend.sh` is right from the clone and wrong from a
  worktree.
- **`{files}`** becomes the files the checkout changes against upstream, plus
  untracked ones, each quoted for the shell by monolit. With nothing changed
  there is nothing to run.
- **Never guessed.** A repo without `check` is reported as `no check
  configured`. `monolit check --explain` may suggest one (a `check` or `lint`
  task in a Taskfile, a `check` or `lint` package script), and
  `monolit check --accept <repo>` writes that suggestion into `monolit.toml`.
- **Skipping.** As with tests: a repo whose check passed is not checked again
  until its content or its command changes. `--force` reruns.
- **Output.** `--quiet` keeps each repo's output in `.monolit/check-logs/`.

**Is it the right check?** A check is right when it predicts what the repo's
CI will say. monolit cannot prove that, so it helps a person compare:

```sh
monolit check --explain backend   # the check, beside what the repo declares
monolit check --confirm backend   # "I compared them; it covers it"
```

`--explain` prints the configured command and where it came from, then what
the repo declares for itself: the `run:` steps of its GitHub workflows, its
pre-commit hooks, and any Taskfile task or package script named `check`,
`lint`, `typecheck` or `test`. `--confirm` records a hash of those files. When
a later change to them arrives, `status` says `check for <repo> was confirmed
against an older CI setup`. Confirmations are kept in `.monolit/`, per machine.

**After every Claude turn.** `monolit hook install --check` adds a `Stop` hook
that checks the repos with local changes:

- A check that usually takes up to two minutes runs there and then. A new
  failure keeps the turn going and is handed to Claude once.
- A slower check does not hold the turn. It starts in the background, one per
  repo at a time, and changes that arrive while it runs are covered by a single
  follow-up run. Its result is handed to Claude once, at the end of the first
  turn after it finishes; until then `status` shows `check of <repo> running
  since ...`.
- "Usually" is the median of the command's last 30 runs. A command counts as
  fast until it has been timed three times.
- A check always runs to completion. monolit never times one out or kills it,
  and ending the session leaves a background check running.

**While an agent is still writing.** A repo that is part-way through a change
fails its check for reasons that are not faults. `monolit hold <repo>` keeps
that repo out of the after-turn check, and out of `monolit check` unless it is
named; `monolit release <repo>` puts it back. Holds are per repo, so a repo
whose work is finished is checked without waiting for another's. `status` and
`next` show `checks of <repo> held since ...`, so a hold that outlived its work
is seen. Holds are kept in `.monolit/holds/`, per machine.

```toml
[checks]
slow_after_seconds = 120
```

**Timings.** Every check or test that actually runs (not one skipped as
already passed) adds a line to `.monolit/timings.jsonl`. `monolit timings`
reads them back, over the last 30 runs of each repo's current command:

```
repo      kind   runs  average  median  slowest  last   last run
backend   check  12    41s      38s     1m10s    36s    2 hours ago
backend   test   9     1m37s    1m35s   2m02s    1m41s  2 hours ago
frontend  check  4     2m05s    2m01s   2m30s    2m01s  1 day ago
frontend  test   0     -        -       -        -      never
```

A changed command starts a history of its own, so an old slow command does not
skew the figures. `--json` prints the same rows. `check --dry-run` and
`test --dry-run` show each command's median as `expected`. Timings are only as
complete as the runs that go through monolit, which is what the hooks are for.

`monolit link` on its own writes a `[patch]` table to a top-level
`.cargo/config.toml`, so nothing inside a repo changes. While linked, a
consumer's `Cargo.lock` records the local path; do not commit that.

## Features: one change across several repos

A feature is a branch of the same name in each repo it touches. It is
production mode's way to span repos; in prototype mode `feature start` is
refused.

```sh
monolit feature start orders-v2 backend frontend
$EDITOR features/orders-v2.md        # summary, a section per repo, private notes
# ...commit in each repo as usual...
monolit feature pr orders-v2         # one draft pull request per repo, cross-linked
monolit feature status
monolit feature finish orders-v2     # after merging
```

- New pull requests take their description from the brief. After that monolit
  only rewrites the list of links, so edits made on GitHub survive.
- `finish` deletes a branch only if its tip is the merged commit and nothing is
  uncommitted.
- A rebased branch needs `--force` (`--force-with-lease`).
- Pull requests go through the GitHub CLI (`gh`) with your own login.

**In worktrees.** `feature start` switches each clone to the feature's branch.
With `--worktree` the clones stay on the branch they track, and each repo gets
a worktree for the feature, side by side in one folder:

```sh
monolit feature start orders-v2 backend frontend --worktree
```

```
worktrees/orders-v2/backend     # branch orders-v2, a worktree of backend/
worktrees/orders-v2/frontend    # branch orders-v2, a worktree of frontend/
```

- The clones go on following their upstream, so an automatic sync is not
  holding or merging around the feature, and two features can be open at once.
- `feature pr`, `feature status` and `feature finish` work as above. `finish`
  removes a worktree with its branch, and keeps both while the worktree holds
  anything uncommitted or untracked. It removes only worktrees `feature start`
  made. Files git ignores in a removed worktree, build output included, go
  with it.
- `worktrees/` is kept out of the top-level repo and in reach of search tools,
  as the clones are. A search from the top of the workspace then finds a
  feature's files in the worktree and in the clone.
- `monolit check` and `monolit test` already run in each worktree that differs
  from its upstream, and each repo map also loads for
  `worktrees/**/<repo>/**`.
- A build that reaches a sibling repo by a relative path finds it only if that
  repo is in the feature too.
- Snapshots and units read the clones, not worktrees.

## Slices: work that runs for weeks across repos

A slice is a piece of work that cuts through several repos and lasts longer
than one change: a product area being built, a migration. Its notes, scripts
and decisions belong to none of the repos, so they get a folder of their own
beside the clones, in the top-level repo:

```sh
monolit slice new checkout backend frontend --branch checkout/dev
```

```
added slice checkout; wrote README.md and CLAUDE.md in slices/checkout/
checkout is the active slice: the map points agents at slices/checkout/CLAUDE.md
```

```toml
[slices.checkout]
repos = ["backend", "frontend"]
branch = "checkout/dev"     # optional: the branch its work is on in those repos

[workspace]
slice = "checkout"          # the one being worked on
```

- **The folder is the owner's.** `slice new` writes a `README.md` and a
  `CLAUDE.md` there, a few lines each, and only where there is none. A folder
  that already exists is left as it is, so a slice kept by hand is adopted by
  naming it. What else goes in it is not monolit's business.
- **One slice is active.** The first one made is; a later one is not, until
  `slice` under `[workspace]` names it and `monolit map` runs. While a slice
  is active the generated block carries one more line, which sends an agent to
  the slice's `CLAUDE.md` before it works on it. That file is not loaded into
  every turn; the line is.
- **A slice is not a feature.** A feature is one change, a branch in each repo
  and a pull request for each. A slice is where a run of such changes is
  planned and written down. Nothing in `feature` reads `[slices]`.
- Nothing is written into a managed repo: the folder and the entry are in the
  top-level repo.

## The map

Every sync writes two layers, so an agent pays only for what it needs:

1. **Index** in the top-level `CLAUDE.md`: one row per repo saying what it is,
   how the repos connect, a line per repo that keeps architecture decision
   records, and four lines, each tied to the moment it applies
   (before creating a branch, before ending a turn, before starting an agent,
   after adding a repo), with a fifth while a slice is active (before any work
   on it). Always in context, so it is kept small: how to build
   and test a repo is in its repo map, and the rest is in `monolit --help`.
   Text outside the generated block is left alone.
2. **Repo maps** in `.claude/rules/monolit-<repo>.md`, loaded only when the
   agent works in that repo, in its clone or in a worktree of it under
   `worktrees/`: its stack, commands and connections.

It is read from the files at the locked commits, so it costs no model tokens
and is the same for everyone on the same lock. It does not index the source:
where a name is defined or used is a search, which an agent already has.

What is detected, from the files at each repo's root:

| Found | Stack | Build and test |
|---|---|---|
| `Cargo.toml` | Rust | `cargo build`, `cargo test` |
| `pyproject.toml` | Python | `uv` or, with `poetry.lock`, `poetry` |
| `package.json` | TypeScript or JavaScript | its `build` and `test` scripts, through the package manager its lockfile names |
| `build.gradle(.kts)`, `settings.gradle(.kts)` | Java, or Kotlin if `.kt` files outnumber `.java` | `./gradlew build`, `./gradlew test` (plain `gradle` without the wrapper) |
| `pom.xml` | Java or Kotlin | `./mvnw package`, `./mvnw test` (plain `mvn` without the wrapper) |
| `CMakeLists.txt` | C++ | `cmake`, `ctest` |
| `Taskfile.yml` with a `build` or `test` task | as above | `task build`, `task test`, in place of the language's default |
| mostly `*.tf` files | Terraform | none |
| mostly YAML, with a `Chart.yaml` or a `kustomization.yaml` | Helm, Kubernetes | none |

Infrastructure is named beside a build file's stack only when its files
outnumber the source files, so a chart folder inside a service does not make
the service Helm. With no build file at the root, the stack is whatever makes
up at least a tenth of the repo's source, Terraform and (where there are
charts or kustomizations) YAML files.

Detected stack, description and commands can be overridden per repo:

```toml
[repos.backend]
url = "git@github.com:acme/backend.git"
branch = "develop"
description = "Order API"
build = "make build"
test = "make test"
check = "make lint"
```

### Decision records

A map also collects each repo's architecture decision records (ADRs): the
Markdown files, at any depth, under `docs/adr/`, `docs/adrs/`,
`docs/decisions/`, `doc/adr/`, `adr/`, `adrs/`, `architecture/decisions/` or a
top-level `decisions/`. A README, an index, a template (`template.md`,
`0000-template.md`), or any file whose name is all capitals without a digit
(`CLAUDE.md`, `MANIFESTO.md`) describes the folder and is skipped. Only the
first 60 lines are read, links are not followed, and a record is read again
only when its content changes. For each:

- **date**: a `YYYY-MM-DD` at the start of the file name, else from a `Date:`
  line, written that way or as "January 5, 2026", else none;
- **title**: front matter's `title:`, else the first `# ` heading, else the file
  name;
- **status**: the first word of the line under a `## Status` heading, or of a
  `Status:` line, if it is Proposed, Accepted, Superseded, Deprecated, Rejected
  or Obsolete (Draft is shown as Proposed, Approved as Accepted); else unknown.

They are shown in three places:

- the index gets one line per repo that has any, naming the folder, and saying
  so when it is not `docs/adr/`:
  `` `orders/`: 2 ADRs in `docs/adr/` (newest 2026-11-03) ``;
- that repo's rule file gets the same as a "Decisions" fact;
- `monolit adrs [repo...]` lists them all, newest first, as
  `path: decision (date, status): title`.

`adrs` sees records added or changed on a local branch or in the working tree.
A list written by another version of monolit is not answered from: `adrs` says
to run `monolit map`, which a sync does anyway.

A map never names a person. The authors in a repo's history stay there: what a
map writes is what `sync --commit` commits to the top-level repo.

## Which commands get used

Every run of monolit inside a workspace adds a line to `.monolit/usage.jsonl`:
the command, the names of the options it was given, who ran it and whether it
succeeded. No value is kept: not a repo's name, a branch's or a path. The
file stays on this machine. `monolit usage` reads it back, most used first:

```
9 runs, the first 9 days ago
command       agent  terminal  hook  timer  other  failed       last           with
sync          1      2         -     -      -      1 (1 error)  2 hours ago    --rebase 1, <repos> 2
hook verify   -      -         2     -      -      1            5 minutes ago
adrs          -      1         -     -      -      -            9 days ago
feature pr    -      -         -     -      1      -            1 minute ago   --help 1

never run in that time: help, init, add, next, guard, snapshot, ...
```

- **Who ran it.** `agent`: a shell Claude Code runs commands in (it sets
  `CLAUDECODE`), which includes a command typed after `!` in its prompt.
  `hook`: what monolit's own hooks run. `timer`: the scheduled sync.
  `terminal`: a person at a terminal. `other`: anything else, such as a script
  or another tool's agent.
- **`failed`** counts runs that exited non-zero. For `artifact check`, `guard`
  or an after-turn hook that means it had something to report. `(1 error)`
  says how many of them could not do their work at all and printed `error:`.
- **`with`** counts what was given that could have been left out: a flag, or
  `<repos>` where a `sync` named its repos. `--help` is counted under the
  command it asked about, and `help` is `monolit --help` itself.
- **Not recorded:** the two things a hook runs before every tool call, a
  command line that did not parse, and anything run outside a workspace.
- The record is cut to its newer half when it passes 4 MB.

The last line is the one to act on: a command no agent and no person has run
in weeks is a candidate for removal. `--days N` counts only the last N days.
`find`, `refs` and `deps --seams` went that way; [`OPINIONS.md`](../OPINIONS.md)
has the numbers.

### What a run did, and the weekly report

A line in the record also says what the run did, as words fixed in monolit's
source with a count each: a sync notes each repo it fast-forwarded, left alone
or could not merge; the timer notes what held it; a snapshot notes what it
saved; a unit notes whether it closed with files. Like the rest of the record,
these hold no value read from a repo.

`monolit usage --report` puts the last seven days (or `--days N`) into one
Markdown report: the runs by command and caller, the commands never run, what
the runs did, the checks and tests that ran with how many failed and their
median time, and the workspace as it stands (clones behind their upstream,
merges of the default branch refused and for how long, clones and linked
worktrees with uncommitted changes, snapshots kept, the size of the generated
block). A run in which no repo could be fetched counts once, as `offline: no
repo could be fetched`, and not as a failure for each repo.

```
## What the runs did

| command | what | times |
| --- | --- | --- |
| `schedule run` | held: a port listening | 12 |
| `schedule run` | default branch not merged: conflict | 3 |

## Checks and tests that ran, by repo

| repo | kind | runs | failed | median |
| --- | --- | --- | --- | --- |
| A | check | 20 | 4 | 9s |
```

- **It names nothing.** No repo's name, branch, path or typed word is in it.
  Repos are letters, and a repo keeps its letter from one report to the next;
  the key is `.monolit/report-letters.json`, which is never printed.
- **The timer writes one a week** to `.monolit/reports/<date>.md`, when the
  newest there is seven days old. The run that writes a report is in the next
  one.
- **Nothing is sent anywhere.** The reports stay in `.monolit/`, out of git.
  Passing one on is copying a file.
- It counts what monolit ran. Searches made by hand and tests run with a
  repo's own command are not in it.

## Developing

```sh
cargo test
cargo clippy --all-targets -- -D warnings
fixtures/make.sh /tmp/play      # fixture upstream repos to experiment against
uv run docs/demos.py            # record the README's GIFs again, from the release build
```

Tests run the real binary against four small fixture repos, and against
`tests/fake_gh.py` in place of `gh`.

`bench/run.py` measures what the map saves by putting the same questions to
headless Claude Code in a plain and a mapped copy of a workspace. Every run
spends tokens on your account; see the script's header for usage.

The GIFs in the README are recordings, not drawings: `docs/demos.py` builds a
workspace from the fixtures, runs each command shown with
`target/release/monolit`, and draws what it printed. Record them again when the
output of a command they show changes. The diagrams are hand-written SVG in
`docs/images/`.

## Roadmap

Next:

1. **Local linking for JavaScript and C++**, and a lasting `monolit link` for
   Python. Today Python consumers are linked only while `monolit test` runs.

Later:

- Narrowing `monolit test` to the crates touched, and their dependents, inside a
  Cargo workspace.
- Moving a git pin once the producer's pull request has merged.
- Being told when a pull request merges, rather than asking with
  `feature status`.
- Scheduled sync on Linux.
- `unit branch <name>`: cutting a branch from a unit's patch, once there is an
  answer for units that share files.
- `check --audit`: listing pushed commits whose local check passed and whose
  CI then failed on a lint, format or type job, as evidence that a check is
  missing something. It needs pushed work to compare against.
