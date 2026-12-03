# monolit

A Rust CLI that makes a directory of ordinary git clones workable as one
workspace. `README.md` describes every command and holds the roadmap; read its
Roadmap section before starting new work.

`OPINIONS.md` is a frank assessment of whether the project is worth building,
and what in it is unproven. Read it before proposing or adding features.

## Commands

- Test: `cargo test` (unit tests, plus end-to-end tests that run the real binary against fixture repos)
- Lint: `cargo clippy --all-targets -- -D warnings`
- Format: `cargo fmt`
- Python in `bench/` and `tests/fake_gh.py`: `uvx ruff check <file>` and `uvx ruff format <file>`
- Install the built tool: `cargo install --path .`

If `cargo` is not found, run `source "$HOME/.cargo/env"` first.

## Layout

- `src/main.rs` CLI definitions and dispatch
- `src/manifest.rs` `monolit.toml`, `monolit.lock`, ignore files
- `src/git.rs` wrappers over the `git` command line
- `src/sync.rs` `sync`
- `src/schedule.rs` `schedule ...`: the launchd agent that runs `sync` on a timer
- `src/hook.rs` `hook ...`: the Claude Code hooks: snapshot and sync at session start, checks after a turn
- `src/symbols.rs`, `src/detect.rs`, `src/map.rs` the code map and `find`
- `src/suggest.rs` `deps --suggest`: dependency clean-ups worth proposing
- `src/refs.rs` `refs`: uses of a name across repos, by `git grep`
- `src/forge.rs`, `src/feature.rs` pull requests through `gh`, and `feature ...`
- `src/testing.rs` `test`: which repos a local change reaches, and running their tests; the runner `check` shares
- `src/check.rs`, `src/timings.rs` `check` (also in the background) and `timings`
- `src/snapshot.rs`, `src/unit.rs` `snapshot ...` and `unit ...`: copies of uncommitted work, and the log built on them
- `src/status.rs` `status`: what each clone needs attention for
- `src/mode.rs` `mode`: prototype and production, and the hook that refuses new branches in prototype
- `src/guard.rs` `guard`: words that must not get into a managed repo
- `src/ide.rs` IntelliJ's git roots
- `src/links.rs`, `src/artifact.rs` `deps`, `link`, `unlink`, `artifact ...`
- `fixtures/` four small repos the tests clone; `tests/fake_gh.py` stands in for `gh`
- `bench/` measures the map with headless Claude Code runs

## Rules of the design

- Nothing is ever added to or changed inside the repos a workspace manages.
- Clones stay real, independent git repos. No history rewriting or importing.
- Sync never rebases unless asked, and never discards local work.
- Generated files are deterministic from `monolit.toml` and `monolit.lock`.

## Things that are easy to get wrong

- Benchmark runs (`bench/run.py run`) spend the user's tokens. Ask before
  running one, and prefer `--model haiku`.
- Claude Code does not load `CLAUDE.md` for directories inside its session
  scratchpad, so benchmark workspaces must live elsewhere, such as `/tmp`.
- Search tools skip git-ignored directories. Any new code that git-ignores a
  clone must go through `manifest::ignore_clones`, which also writes `.ignore`.
- Tests assert on exact output text; when wording changes, update them together.
