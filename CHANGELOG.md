# Changelog

What each update changes and what a machine has to do after pulling it. Newest
first.

It is written so that a Claude Code session can be told "pull monolit and
follow its changelog" and do the rest.

## Updating a machine

1. Note the commit the clone is at, then pull. With no clone yet, make one,
   outside any workspace:

   ```sh
   git -C ~/src/monolit rev-parse HEAD      # the commit before
   git -C ~/src/monolit pull
   # or, the first time:
   git clone https://github.com/bull-island/monolit ~/src/monolit
   ```

2. Install what was pulled. Add `--force` if cargo refuses because an earlier
   install came from somewhere else:

   ```sh
   cargo install --path ~/src/monolit
   ```

3. In each workspace on the machine, rebuild the map:

   ```sh
   monolit map
   ```

   It fetches nothing and moves no checkout.

4. Follow the entries the pull brought in, oldest first:

   ```sh
   git -C ~/src/monolit diff <the commit before> HEAD -- CHANGELOG.md
   ```

   With a fresh clone, or when unsure where the machine was, follow every
   entry. Each step in this file is safe to repeat.

A session doing this keeps to three rules:

- Change nothing inside the repos a workspace manages.
- Commit and push nothing unless the owner asks, in a workspace or in the
  monolit clone.
- This repository is public. Nothing that names, quotes or describes a private
  repo goes into it: not into this file, a commit message or an issue. Nothing
  is reported through it either: what a session finds stays in the session, or
  goes where the owner says.

## 2026-12-23, later still: a sync from the menu bar

### Added

- **"Sync and refresh" in the menu bar item's menu** fetches every repo and
  writes the page again. It moves no checkout while an agent is at work, as
  the timer does not.

### After updating

- Where the menu bar item is installed, run `monolit menubar install` again in
  the workspace, which starts the new script.

## 2026-12-23, later: a removed worktree is no longer reported

### Fixed

- **`next` and the page leave out a worktree that has been removed** since the
  last sync. Before, both went on asking for its conflict to be settled until
  the repo was synced again.

### After updating

- Nothing has to be done beyond installing it.

## 2026-12-23: a sync run by hand brings the page up to date

### Changed

- **`monolit sync`, of one repo or all, now rewrites the page** where the
  workspace has one, and ends with a line saying how it stands. Before, only
  the timer, `monolit page` and `monolit menubar install` wrote it, so the
  page and the menu bar dot stayed red after a sync had settled what they were
  red for. It posts no notification.

### After updating

- Nothing has to be done.

## 2026-12-21, evening: worktrees are measured against what they are built on

### Added

- **A sync now checks every linked worktree that has a branch**, and moves
  none. It asks git whether the branch the worktree is built on would still
  merge cleanly, without touching the worktree. One that would conflict, and
  one that is behind the branch it is stacked on, are findings: in `next`, on
  the page and its menu bar item, and told once by the notification.
- **Stacks are understood.** A branch's base is read from its open pull
  request through `gh`, and guessed from the reflog and the history where
  there is none, so the default branch moving flags only the bottom of a
  stack.
- The page lists each clone's worktrees: branch, base, how far behind, and
  what is uncommitted or not pushed.
- This is a trial. `OPINIONS.md`, under "Trials", says what would count as it
  working.

### After updating

- Nothing has to be done. The first sync after the update fills in
  `.monolit/worktrees.json`, and may tell of worktrees that already conflict.
- A sync now runs `gh pr list` once for each worktree, with the login `gh`
  already has. Where `gh` is missing or not logged in, bases are guessed and
  nothing fails. `MONOLIT_GH` set to nothing turns the asking off.

## 2026-12-21, afternoon: a dot in the menu bar

### Added

- **`monolit menubar install`**, on macOS, puts a dot in the menu bar beside
  the workspace folder's name: grey while the page is all clear, orange for
  something worth a look, red for something to fix now, and hollow once the
  page has gone two hours unwritten. Clicking it lists the findings and opens
  the page. `monolit menubar status` and `monolit menubar remove` go with it.
- It is a script run by `osascript`, kept running by a launchd agent, so
  nothing else is installed. It reads `.monolit/page.json`, which `monolit
  page` and the timer now write beside the page.
- This is a trial. `OPINIONS.md`, under "Trials", says what would count as it
  working.

### After updating

- Nothing has to be done, and no item appears by itself. It is the owner's
  menu bar: tell the owner that `monolit menubar install`, run in a workspace,
  adds one for it, and run it only if they say so.
- Where an item is already installed, run `monolit menubar install` again
  after this or any later update, so that it runs the new script.

## 2026-12-21, last: a notification for what is new on the page

### Added

- **The timer posts one desktop notification** when a timed sync leaves the
  page with a finding it did not have at the run before: a merge newly
  refused, a repo whose sync newly failed, a branch that has drifted. A
  finding that stands is told once. Findings that pass by themselves (checks
  held or running, work not yet snapshotted, a machine that was offline) are
  on the page and are not told.
- On macOS it is posted with `osascript`; elsewhere nothing is posted.
  `[page] notify = false` in `monolit.toml` turns it off.
- This is a trial, judged with the page. `OPINIONS.md`, under "Trials", says
  what would count as it working.

### After updating

- The first timed sync after the update tells of whatever the page already
  holds, once. macOS may ask whether Script Editor may show notifications;
  until the owner allows it, nothing appears. Tell the owner so.
- A notification does not open the page when clicked: `monolit page --open`
  does.
- An older monolit refuses a `monolit.toml` that has `[page]` in it, so
  update every machine that shares a workspace before writing one there.

### Fixed, after a review of the slices and the page

- `slice new` and `mode` read the manifest back before replacing it. A
  `[workspace]` header with a comment after it was not found, a second one
  was written, and no command could read the file. One laid out in a way the
  edit cannot follow is now left as it was, with a message saying so.
- `slice new` edits the manifest before it makes the folder, and refuses a
  `--branch` that could not be a branch name.
- `sync <repo>` no longer resets what the last sync of every repo recorded,
  so a machine that was offline stays one line in `next` until a whole sync
  goes through.
- `next` puts what stays wrong until someone acts above the rest, so the cap
  of eight lines never cuts it.

## 2026-12-21, later still: a page for the person

### Added

- **`monolit page`** writes `.monolit/page.html`: a banner (green, orange or
  red), each clone under its slice with its branch, its state, what the last
  sync did to it and what needs fixing, and the week's numbers at the foot.
  `monolit page --open` opens it in the browser. It stays on the machine.
- **The timer rewrites the page** after every sync, and notes in the usage
  record how the workspace stood (`page written: something to fix` and the
  like). An open tab reloads itself each minute.
- **`monolit next` reports a repo whose last sync failed**, until a sync of it
  goes through, and a sync in which no repo could be fetched as one line.
  `.monolit/last-sync.json` holds each repo's last result.
- This is a trial, to be judged on the weekly reports up to 2027-01-31.
  `OPINIONS.md`, under "Trials", says what would count as it working.

### Fixed

- Uncommitted work that a snapshot run finds unchanged counts as saved as of
  that run. Before, `status` and `next` went by the age of the snapshot alone,
  so work left as it was for more than an hour read as `no snapshot in the
  last hour` for good, and `monolit snapshot` could not clear it.

### After updating

- `monolit page --open` once, in each workspace, and tell the owner the page
  is there to keep open or bookmark: the trial says nothing unless they do.
- Nothing else. The first timed sync after the update writes the page.

## 2026-12-21, later: slices

### Added

- **`monolit slice new <name> <repo>... [--branch B]`** makes `slices/<name>/`
  beside the clones, with a `README.md` and a `CLAUDE.md` where there is
  none, and records the slice in `monolit.toml` under `[slices.<name>]`. A
  folder that is already there is left as it is, so a slice kept by hand is
  adopted by naming it.
- **One slice is active**: `slice = "<name>"` under `[workspace]`. The first
  slice made becomes it. While one is, the generated block carries one more
  line, which sends an agent to `slices/<name>/CLAUDE.md` before it works on
  the slice.
- This is a trial, to be judged on the weekly reports up to 2027-01-31.
  `OPINIONS.md`, under "Trials", says what would count as it working.

### After updating

- Nothing happens by itself: a workspace has no slice until `slice new` is
  run or `[slices]` is written.
- An older monolit refuses a `monolit.toml` that has `[slices]` in it, so
  update every machine that shares a workspace before declaring one there.
- Where a workspace already keeps `slices/<name>/` by hand, propose
  `monolit slice new <name> <repo>...` to the owner, and with it the removal
  of whatever its own `CLAUDE.md` says outside the generated block about
  which slice is active. Both change files the owner keeps: their call.

## 2026-12-21: a refused merge is not made again

A week of the record showed one merge of a default branch going through and
108 refused, most of them the same merge made again every half hour.

### Changed

- **A merge that would conflict is not begun.** With `[sync] merge_default`,
  the conflict is found by `git merge-tree`, which touches neither the checkout
  nor the index. Before, the merge was made in the working tree and rolled
  back. Git older than 2.38 still does that.
- **An automatic sync does not try a refused merge again** until the working
  branch, the default branch, or the repo's `check` or `install` has changed.
  Its row says `at an earlier sync, and neither branch has moved since`.
  `monolit sync <repo>`, run by hand, always tries.
- `monolit next`, which each session opens on, says since when a merge has
  been refused and what settles it: the `git merge` to do by hand for a
  conflict; the log, the missing `install` and `monolit sync <repo>` for a
  check that failed. The row of a conflict now reads `not merged: conflict in
  <files>`.
- The weekly report's closing section counts the clones behind their upstream
  and the merges refused, with how long the oldest has stood. A run in which
  no repo could be fetched is recorded once, as `offline: no repo could be
  fetched`, where it was a failure for each repo.

### After updating

- Nothing. A refusal recorded by the earlier version is read as it is, and is
  tried once more before the new rule applies to it.

## 2026-12-14, late: a feature in worktrees

### Added

- **`monolit feature start <name> <repo>... --worktree`** gives each repo a
  worktree for the feature, in `worktrees/<name>/<repo>` at the top of the
  workspace, and leaves the clones on the branch they track. `feature pr` and
  `feature status` work as before. `feature finish` removes a worktree with
  its branch once the pull request has merged, and keeps both while anything
  in the worktree is uncommitted or untracked.
- This is a trial, to be judged on the weekly reports up to 2027-01-31.
  `OPINIONS.md`, under "Trials", says what would count as it working.

### Changed

- Each repo's rule file, `.claude/rules/monolit-<repo>.md`, now also names
  `worktrees/**/<repo>/**` in its `paths`, so it applies in those worktrees.
- The weekly report's line on linked worktrees also says how many
  `feature start` made.

### After updating

- `monolit map`, which rewrites the rule files with the second path. If the
  workspace keeps them in git, that is a change to commit on the owner's word.
- Nothing is moved: worktrees made by hand stay where they are, and monolit
  goes on checking and testing them as before.
- The first `feature start --worktree` adds `/worktrees/` to the top-level
  `.gitignore` and `!/worktrees/` to `.ignore`.
- For the trial to say anything, the next change that spans repos has to be
  started this way. Tell the owner so; it is their call.

## 2026-12-14, late

### Added

- **A repo can name the ports of its own server**, with
  `hold_while_listening` in its `[repos.<name>]` table. While one of them is
  listening, an automatic sync leaves that repo's checkout alone and moves the
  others. Before, the only place for a port was `[sync]`, where one running
  server held every repo. `[sync] max_hold_hours` lets one sync through for a
  repo held that long, as it does for the workspace. A sync you run yourself
  does not wait.

### After updating

- For each port in `[sync] hold_while_listening` that belongs to one repo's
  server, move it to that repo's table and take it out of `[sync]`:

  ```toml
  [repos.api]
  hold_while_listening = [8080]
  ```

  A port that several repos' work depends on stays in `[sync]`. Changing
  `monolit.toml` is the owner's call; propose it, and do not commit it unasked.
- Nothing else. The weekly report shows the difference: `held: its own port
  listening` in place of `held: a port listening`, and repos fast-forwarded
  in the same runs.

## 2026-12-14, night

### Added

- **The usage record says what a run did.** Beside the command and who ran it,
  a line now holds words fixed in monolit's source with a count each: for a
  sync, how many repos were fast-forwarded, left alone, merged or refused; for
  the timer, what held it; for a snapshot, what it saved; for `unit done`,
  whether it closed with files. No name or other value from a repo is kept.
- **`monolit usage --report [--days N]`** prints the last seven days as one
  Markdown report of counts: runs by command and caller, commands never run,
  what the runs did, checks and tests per repo with failures and median time,
  and the workspace as it stands. Repos are letters, the same from one report
  to the next.
- **The timer writes that report once a week** to `.monolit/reports/<date>.md`.

### After updating

- Nothing beyond the install step. The first scheduled sync after it writes
  the first report; runs recorded before the update have no "what it did".
- The reports and `.monolit/report-letters.json`, the key to the letters, stay
  in `.monolit/`, out of git. monolit sends nothing anywhere. A report is made
  to be passed on by hand; the key is not, as it names the repos.

## 2026-12-14, evening

### Removed

- **`monolit find`, `monolit refs` and `monolit deps --seams` are gone**, with
  the symbol index they read and the parser that built it. A week of use on a
  real workspace showed agents searching by hand and not reaching for them;
  [`OPINIONS.md`](OPINIONS.md) has the numbers. `deps` and `deps --suggest`
  stay, and so does `adrs`.
- **`[map] layout` is gone**, and with it the listing of a repo's files and
  definitions in its rule file. There is no `[map]` table any more.
- **`bench/score_seams.py` is gone**: it scored `deps --seams`.

### Changed

- **`monolit map` reads no source code.** It still writes the block in
  `CLAUDE.md` and a rule file per repo, from each repo's build files, README
  and decision records. Its last line is now `map: 4 repos`, without the
  counts of files parsed.
- **Rule files and the block no longer mention `monolit find`.** A rule file
  loses two lines; the block's line above the decision records is shorter.
- **A repo's stack is still named from its files' extensions.** That table
  moved into the detection; nothing about the stack column should change.

### After updating

- Take the `[map]` table out of `monolit.toml` if it is there, with anything
  in it. The table is no longer known, and monolit stops on it.
- Step 3, `monolit map`, writes every rule file and the block again. It also
  replaces each `.monolit/cache/<repo>.json` with the short list of decision
  records; nothing else needs deleting.
- `adrs` works straight after the install, before the map is rebuilt.
- Look for the three commands in what the workspace itself keeps, outside the
  repos: a hand-written part of `CLAUDE.md`, notes, scripts, skills, and
  permission rules such as `Bash(monolit find:*)` in `.claude/settings.json`.
  They now fail with "unrecognized subcommand". A plain search does what
  `find` and `refs` did:

  ```sh
  grep -rn "monolit find\|monolit refs\|deps --seams" CLAUDE.md .claude 2>/dev/null
  ```

- `monolit usage` keeps the rows of `find` and `refs` runs it recorded. They
  are history, and they age out with `--days`.

## 2026-12-14, later

### Changed

- **Rule files no longer say who works in a repo.** The "Who works here"
  section of 2026-12-09 is gone, and so is `[map] mailmap`. The section put
  the names of a repo's authors into `.claude/rules/`, which a workspace's
  top-level repo does not ignore and `sync --commit` commits. Nothing monolit
  generates names a person now, and a test holds it to that.

### After updating

- Take `mailmap` out of `[map]` in `monolit.toml` if it is there. The key is
  no longer known, and monolit stops on it.
- Step 3, `monolit map`, writes every rule file again without the section.
- In each workspace, see whether a rule file that held the section was
  committed to the top-level repo:

  ```sh
  git log --oneline -S"Who works here" -- .claude/rules
  ```

  It prints nothing if none was. What to do about a commit it lists is the
  owner's decision: change no history without being asked.
- A `.mailmap` made for the section is no longer read. It holds names and
  addresses, so leave it out of any commit; deleting it is the owner's call.

## 2026-12-14

### Changed

- **`deps --seams` reads a repo from the worktree it is run in.** Run from
  inside a linked worktree, at any depth, it reads that repo's files from the
  worktree, and its first line names the repo, the worktree and its branch (or
  commit, on a detached HEAD). Other repos are read from their clones. Before,
  every repo was read from its clone, so work in a worktree was not counted.
- **Run from anywhere else, it names the repos with worktrees.** A line after
  the tables says which repos on the boundaries shown have worktrees, and how
  many. Without worktrees the output is as before. With `--json`, both notes
  go to stderr, and stdout stays one JSON document.

### After updating

- Nothing beyond the install step.

## 2026-12-11

### Changed

- **`check`, `test`, `guard` and the after-turn hooks cover worktrees.** A
  worktree of a repo that differs from its upstream is checked and tested in
  its own row, `<repo>@<branch>`, with the repo's own command run from the
  worktree. Its upstream is its own branch on the remote, or the remote's
  default branch while it has none. `guard` reads the lines each worktree would
  gain. Before, all four read the clone only, so work done in a worktree was
  never checked.
- **Commands get `MONOLIT_WORKSPACE`**, the workspace's root, so a check that
  names a file beside the clones is right from a worktree too.
- **A merge of the default branch that conflicts names the files.** The sync
  table, `status` and `next` say which files conflicted, and the merge log
  holds git's output. Before, the log they pointed to was one from an earlier
  failed check, or was missing.
- **`monolit usage` tells an error from a plain no.** A run that could not do
  its work is counted in `failed` as before, and shown as `(1 error)`; a
  failed check or a hook that held a turn is not. Nothing but the fact is
  recorded.
- **The generated `CLAUDE.md` block says what `check` and `test` cover**: each
  clone and each worktree that differs from its upstream.
- **A repo's rule file names the remote's default branch** when the clone
  tracks another one. Its Git line named only the tracked branch, which read
  as the place new work starts.

### After updating

- In `monolit.toml`, change any `check`, `test` or `install` that reaches a
  file beside the clones through a relative path (`../checks/x.sh`) to
  `"$MONOLIT_WORKSPACE/checks/x.sh"`.
- The first `monolit check` and `monolit test` after the update run in every
  worktree that differs from its upstream. Run both once by hand, so the
  after-turn hooks start from known results.
- Step 3, `monolit map`, writes the new text.

## 2026-12-09

### Changed

- **The map lists architecture decision records.** Each repo's ADRs (in
  `docs/adr/`, `adrs/`, `decisions/` and the other usual folders) are read for
  a date, a title and a status. The generated `CLAUDE.md` block gains one line
  per repo that has any, naming the folder and the newest date; the repo's
  rule file says the same.
- **`monolit adrs [repo...]` lists them**, newest first, and `monolit find`
  matches their titles as well as definitions, labelled `decision`.
- **Each repo's rule file says who works there**: the authors of the year of
  history before the mapped commit and where each works most, with a
  `.mailmap` (`[map] mailmap`, default `.mailmap` at the workspace root)
  joining a person's addresses; bots are left out.
- **The symbol index has a new version.** Until the map is rebuilt, `find` and
  `deps --seams` refuse the old one and say to run `monolit map`.

### After updating

Nothing beyond the steps above: step 3, `monolit map`, writes the new index.

## 2026-12-08

### Changed

- **A merge of the default branch installs before its check.** When the merge
  changes a lockfile or dependency manifest, the repo's new `install` key runs
  first, and again after a rollback. A check run on stale dependencies used to
  fail every merge that moved one.
- **A hold cannot last for ever.** After `[sync] max_hold_hours` (default 24)
  of automatic syncs held without a break, by `quiet_minutes` or
  `hold_while_listening`, one moves checkouts anyway. A held run's log line
  says since when.
- **Drift behind the default branch is shown.** `status` gives a working
  branch's distance from the default branch; `next`, and so the session-start
  hook, names a branch 5 or more behind, or whose last merge was refused, with
  its log.

### After updating

In each workspace with `merge_default = true`, give every repo that has a
`check` and a lockfile an `install` under its `[repos.<name>]`: the command
that brings its dependencies in line, as its own docs say (for `uv`, keep the
dependency groups the check needs). Then `monolit next` shows any branch still
behind.

## 2026-12-07, later

### Changed

- **Nothing is asked for through this file any more.** An entry says what
  changed and what to do after updating. What one of the owner's machines has
  to ask or tell another travels outside this repository: they share a private
  folder for it.
- **The request in the 2026-12-06 entry is closed.** It was answered under
  "Reported" there. Its steps are gone, and the result stays.

### After updating

Nothing beyond the steps above.

## 2026-12-07

### Changed

- **The README is a front page.** It holds diagrams and short recordings of
  real runs against the fixture repos. Everything it used to say after Install,
  every command and the roadmap included, is now `docs/reference.md`,
  unchanged.
- **No command changed.** The source lost most of its comments and a few
  repeated helpers. Every `--help` page reads as it did.

### After updating

Nothing beyond the steps above.

## 2026-12-06, later

### Changed

- **A command piped into `head` ends quietly.** It used to end with a Rust
  panic message once its reader stopped reading. Such a run is now counted by
  `monolit usage` too; before, it was not recorded at all.
- **`bench/score_seams.py` says why it stopped.** When
  `monolit deps --seams --json` fails, the script prints monolit's own message
  and no Python traceback.

### After updating

Nothing beyond the steps above.

## 2026-12-06

Commits `d45f475` to `41553dc`.

### Changed

- **A failed merge is taken back without losing work.** With
  `[sync] merge_default = true`, a merge whose check failed was undone with
  `git reset --hard`, which also discarded whatever was changed in the repo
  while the check ran. It is now undone with `git reset --keep`. Where that
  would touch an edited file the merge is kept, and the row says how to undo
  it.
- **`monolit usage [--days N]`.** Every run in a workspace is recorded in
  `.monolit/usage.jsonl`: the command, the names of its options, who ran it and
  whether it succeeded. No values are kept. `usage` counts the runs and names
  the commands never run.
- **Development-only dependencies are marked `dev only`** in `deps`, the block
  and the rule files. They no longer order two repos for merging against a
  dependency the code runs with, and they make no circle in `deps --suggest`.
  `test` still follows them.
- **The generated block is smaller.** Its table is repo, stack and what it is.
  Build and test commands are in each repo's rule file.
- **`monolit deps --seams [--json] [repo...]`** lists, for each dependency
  between repos, the definitions the consumer imports, implements or extends,
  and where. `bench/score_seams.py` scores that against a workspace's git
  history.
- **`find` and `deps --seams` no longer answer from a stale index.** An index
  written by another version is refused, with the remedy. After
  `sync --no-map`, a lookup parses what the sync brought in.

### After updating

- `monolit map` (step 3) is needed this time. The symbol index has a new
  format, and until it is rebuilt `find` and `deps --seams` stop with a message
  that says so.
- The generated `CLAUDE.md` block and the files in `.claude/rules/` change
  shape. That is the smaller block, above.
- The hooks did not change in these commits, but they did on 4 and 6 December
  2026. If monolit on the machine was installed before then, or when unsure,
  and a workspace's `.claude/settings.json` has monolit's hooks, install them
  again with the options already in use: `--test` where a `Stop` hook's command
  contains `hook check`, `--check` where one contains `hook verify`, `--guard`
  where one contains `hook guard`. `monolit hook install` replaces its own
  entries and leaves the rest alone.

### Wanted back, from a workspace of real repos

Whether the seams are the right thing to show an agent while it edits is not
known. One run of the scorer on real history would say. It asks: when past work
changed code on both sides of a dependency, were the consumer files that
changed the ones the seams name? It reads `git log` and monolit's index, and
spends no tokens.

That run has been made: its result is under "Reported".

A boundary passes if the seams' precision is at least 25% and at least twice
the importers', and the seams hit in at least 70% of its change sets. That bar
is a first guess, set before any real result. A boundary with a handful of
change sets proves little either way.

### Reported

From one workspace of 14 repos, 12 months of history:

- Commits were grouped by ticket id. About a third of the subjects carry one;
  several repos use none.
- 562 change sets touched more than one repo, and 506 of those touched no two
  repos with a dependency between them.

| Boundary | Language | Sets | Hit | Seams: recall | Seams: precision | Importers: recall | Importers: precision | Passes |
|---|---|---|---|---|---|---|---|---|
| A | JavaScript | 2 | 0% | 0% | - | 0% | 0% | no |
| B | Python | 40 | 88% | 50% | 21% | 68% | 10% | no |
| C | Python | 34 | 91% | 20% | 11% | 37% | 5% | no |
