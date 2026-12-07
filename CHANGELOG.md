# Changelog

What each update changes, what a machine has to do after pulling it, and
anything wanted back from that machine. Newest first.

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

   It fetches nothing and moves no checkout, and it parses only what has
   changed.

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
  repo goes into it: not into this file, a commit message or an issue. Where an
  entry asks for a report, it says exactly what the report may hold.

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

1. Find how ticket ids are written in commit subjects, and write a regular
   expression for them, such as `[A-Z][A-Z0-9]+-[0-9]+`:

   ```sh
   git -C <repo> log --format=%s -30
   ```

2. Run the scorer from the workspace:

   ```sh
   uv run --no-project ~/src/monolit/bench/score_seams.py . --ticket '<regex>' --since '12 months ago'
   ```

   - With no ticket ids in the commits, leave `--ticket` out. Commits are then
     grouped by author and time, which is noisier.
   - `python3`, 3.11 or later, can stand in for `uv run --no-project`.
   - If the script stops, it says why. The usual reason is that step 3 above
     was skipped.

3. Show the owner the whole output. It names the repos, so it stays in the
   session.

4. If the owner asks for the result to be recorded, add it under "Reported"
   below, and nothing more than this:

   - How commits were grouped: by ticket id, and roughly what share of subjects
     carry one, or by author and time.
   - How many change sets touched more than one repo, and how many of those
     touched no two repos with a dependency between them.
   - One row for each boundary in the scorer's table, with a letter in place of
     the two repo names:

     | Boundary | Language | Sets | Hit | Seams: recall | Seams: precision | Importers: recall | Importers: precision | Passes |
     |---|---|---|---|---|---|---|---|---|
     | A | Python | 12 | 75% | 40% | 30% | 90% | 10% | yes |

   A boundary passes if the seams' precision is at least 25% and at least twice
   the importers', and the seams hit in at least 70% of its change sets. That
   bar is a first guess, set before any real result. A boundary with a handful
   of change sets proves little either way.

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
