# monolit

A Rust CLI that makes a directory of ordinary git clones workable as one
workspace. `README.md` is the front page: pictures first, little text.
`docs/reference.md` describes every command and holds the roadmap; read its
Roadmap section before starting new work.

The remit, set by the owner: monolit lets a coding agent work safely and
effectively across a company's many separate repos, and carry one feature
through several of them, with nothing added to the repos and nothing asked of
anyone else. Weigh a proposed feature against it; one that serves neither half
does not belong.

`OPINIONS.md` is a frank assessment of whether the project is worth building,
and what in it is unproven. Read it before proposing or adding features.

`CHANGELOG.md` is how an update reaches the owner's other machines: a session
there is told to pull and follow it. A push that changes what a machine must do
after updating, or what its user would notice, gets an entry at the top: what
changed, and what to do after updating. It asks for nothing back. The repo is
public, so a question for another machine and its answer travel outside it, in
a folder the owner's machines share.

## Commands

- Test: `cargo test` (unit tests, plus end-to-end tests that run the real binary against fixture repos)
- Lint: `cargo clippy --all-targets -- -D warnings`
- Format: `cargo fmt`
- Python in `bench/`, `docs/demos.py` and `tests/fake_gh.py`: `uvx ruff check <file>` and `uvx ruff format <file>`
- Install the built tool: `cargo install --path .`
- Record the README's GIFs again: `cargo build --release && uv run docs/demos.py`

If `cargo` is not found, run `source "$HOME/.cargo/env"` first.

## Layout

- `src/main.rs` CLI definitions and dispatch
- `src/manifest.rs` `monolit.toml`, `monolit.lock`, ignore files
- `src/git.rs` wrappers over the `git` command line
- `src/sync.rs` `sync`
- `src/schedule.rs` `schedule ...`: the launchd agent that runs `sync` on a timer
- `src/hook.rs` `hook ...`: the Claude Code hooks: snapshot and sync at session start, checks after a turn
- `src/detect.rs`, `src/map.rs`, `src/adr.rs` the map: each repo's stack and commands, the generated block and rule files, and the decision records `adrs` lists
- `src/suggest.rs` `deps --suggest`: dependency clean-ups worth proposing
- `src/forge.rs`, `src/feature.rs` pull requests through `gh`, and `feature ...`
- `src/slice.rs` `slice new`: a folder and a manifest entry for work that cuts through several repos
- `src/testing.rs` `test`: which repos a local change reaches, and running their tests; the runner `check` shares
- `src/check.rs`, `src/timings.rs` `check` (also in the background) and `timings`
- `src/usage.rs` `usage`: the record of which commands are run, by whom, and what each did; `main` writes a line per run
- `src/report.rs` `usage --report`: a week of that record as counts that name no repo; the timer writes one a week
- `src/snapshot.rs`, `src/unit.rs` `snapshot ...` and `unit ...`: copies of uncommitted work, and the log built on them
- `src/worktree.rs` what a sync finds of each linked worktree: the branch it is built on, and whether that would still merge
- `src/status.rs`, `src/next.rs` `status` and `next`: what each clone needs attention for, and what to do about it
- `src/page.rs` `page`: the same as one HTML file for a person, which the timer rewrites
- `src/notify.rs` the desktop notification the timer posts for what is new on the page
- `src/menubar.rs`, `src/menubar.js` `menubar ...`: the page's colour as a dot in the macOS menu bar; the script `osascript` runs for it
- `src/mode.rs` `mode`: prototype and production, and the hook that refuses new branches in prototype
- `src/hold.rs` `hold` and `release`: keeping the checks off a repo while its files are being changed
- `src/quiet.rs` whether an automatic sync may move checkouts
- `src/guard.rs` `guard`: words that must not get into a managed repo
- `src/ide.rs` IntelliJ's git roots
- `src/links.rs`, `src/artifact.rs` `deps`, `link`, `unlink`, `artifact ...`
- `src/text.rs` how output is laid out and worded: tables, counts, lists cut short
- `fixtures/` four small repos the tests clone; `tests/fake_gh.py` stands in for `gh`
- `bench/` measures the map with headless Claude Code runs
- `docs/reference.md` every command and the roadmap; `docs/images/` the README's diagrams and GIFs; `docs/demos.py` records the GIFs

## Rules of the design

- Nothing is ever added to or changed inside the repos a workspace manages.
- Clones stay real, independent git repos. No history rewriting or importing.
- Sync never rebases unless asked, and never discards local work.
- A linked worktree is never moved: no merge, rebase or checkout. It is read.
- Generated files are deterministic from `monolit.toml` and `monolit.lock`.

## Things that are easy to get wrong

- Benchmark runs (`bench/run.py run`) spend the user's tokens. Ask before
  running one, and prefer `--model haiku`.
- Claude Code does not load `CLAUDE.md` for directories inside its session
  scratchpad, so benchmark workspaces must live elsewhere, such as `/tmp`.
- Search tools skip git-ignored directories. Any new code that git-ignores a
  clone must go through `manifest::ignore_clones`, which also writes `.ignore`.
- Tests assert on exact output text; when wording changes, update them together.
- The README's GIFs show real output of the fixtures. When the output of a
  command they show changes, record them again. The repo is public: a recording
  shows the fixtures and nothing else.
- Comments say what the code cannot: a reason, a hazard, a format, a unit. One
  that restates a name or the code below it is left out.
- The generated `CLAUDE.md` block is in every turn's context. It holds the table
  (repo, stack, what it is), the connections and four lines, with a fifth
  while a slice is active; tests cap its size. Put new guidance in a command's own output or in `monolit --help`
  (`WHEN_TO_USE` in `src/main.rs`), not there. A repo's build and test commands
  go in its rule file, which loads when work starts in that repo.
- People's names do not go into git history. Nothing monolit generates may
  name a person: `sync --commit` commits the generated files, and a repo's
  history is full of authors to copy from by mistake. A test holds the map to
  it. Examples in tests and docs use made-up names and `example.invalid`.
- Snapshots, units and checks must not write into a clone, its `.git` included:
  no stash, ref or object. Read with git, store under `.monolit/`.
- Tests that depend on the time set `MONOLIT_NOW` (seconds since 1970).
- No test may put a notification or a menu bar item on the developer's
  screen, or ask the developer's `gh` about a fixture. The tests' `run` sets
  `MONOLIT_NOTIFIER`, `MONOLIT_MENUBAR` and `MONOLIT_GH` to nothing; a new way
  of running the binary in a test must do the same. No test
  runs `schedule install` or `menubar install`: they load a launchd job for
  real.
- `src/menubar.js` runs under `osascript`, which no test starts. After
  changing it, run `monolit menubar install` in a workspace and look at the
  item and its menu.
- The usage record and the report are meant to leave the machine, so they hold
  no value read at run time: no repo's name, branch, path or typed word.
  `usage::did` takes a `&'static str` for that reason; do not format one. A
  test checks the report for the fixtures' names.
- A new feature that runs by itself notes what it did with `usage::did`, so
  the weekly report can say whether it earned its place.
- Changing what is read from a decision record (`adr::Adr`) needs a new
  `CACHE_VERSION` in `src/map.rs`. `adrs` refuses a list of another version,
  so it fails until the next `map` or `sync`.
- The map does not index source code. `find`, `refs` and `deps --seams` were
  removed on 2026-12-14 because a week of use showed agents searching by hand
  instead (`OPINIONS.md` has the numbers). Do not bring a lookup command back
  without evidence that one would be used.
