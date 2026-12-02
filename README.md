# monolit

Work across many git repositories as if they were one, without asking anyone to move.

A monolit workspace is a directory of ordinary clones plus a small top-level
repository that records which repos belong, which commits they were last synced
at, and a generated code map that lets a coding agent find its way around all of
them without reading everything.

## Why not a real monorepo, or a stitched one

- **Zero footprint.** The original repos, and the people working in them, never
  have to know monolit exists. Nothing is added to them and nothing changes for
  anyone who does not opt in.
- **Real clones, not rewritten history.** Each repo stays an independent clone,
  so pull requests are native, IDEs that show per-repo git state keep working,
  and there is no history import to keep in sync or split back out.
- **Ignored by git, visible to search.** The top-level repo git-ignores the
  clones, and a `.ignore` file un-ignores them for ripgrep-based search tools
  (Claude Code's Grep among them), which would otherwise find nothing in any
  repo when searching from the top.
- **The top level is the timeline.** `monolit.lock` records the upstream commit
  of every repo at each sync. Commit it, and the top-level repo's own history
  answers "what did the whole system look like then".

## Install

```sh
cargo install --git https://github.com/bull-island/monolit   # needs Rust: https://rustup.rs
cargo install --path .                                       # or, from a clone of this repo
```

### First run on a folder of clones you already have

```sh
cd ~/work                # the folder that holds your clones
monolit init             # adopts every clone found here; writes monolit.toml
monolit sync             # fetch, record commits, generate the map
monolit deps             # which repo uses which package from which other repo
monolit status
```

What this touches: `init` and `sync` write only at the top level of the folder
(`monolit.toml`, `monolit.lock`, `CLAUDE.md`, `.claude/rules/`, `.gitignore`,
`.ignore`, `.monolit/`), and make the folder a git repo of its own if it is not
one. Inside your clones, `sync` fetches, and fast-forwards a checkout only when
it is clean and on its tracked branch; branches with work on them are reported,
not moved. No file is added to any clone and nothing is pushed.

## Use

```sh
mkdir work && cd work
monolit init                      # or run it in a directory that already holds clones: they are adopted
monolit add git@github.com:acme/backend.git
monolit add git@github.com:acme/frontend.git
monolit sync                      # clone, record commits in monolit.lock, generate the map
```

| Command | What it does |
|---|---|
| `monolit init` | Create `monolit.toml` here, adopting any clones already in the directory. |
| `monolit add <url> [--name N] [--branch B]` | Register a repo and git-ignore its directory. |
| `monolit sync [--rebase] [--no-map] [--commit]` | Clone or fetch every repo, fast-forward what is safe, write `monolit.lock`, refresh the map; `--commit` commits the generated files. |
| `monolit status` | Each repo's branch, distance from upstream and uncommitted changes, without fetching. |
| `monolit schedule install [--every MINUTES]` / `status` / `remove` | Run `monolit sync` on a timer in the background (macOS). |
| `monolit hook install` / `remove` | Sync in the background whenever a Claude Code session starts in this workspace. |
| `monolit map` | Regenerate the code map from the commits in `monolit.lock`. |
| `monolit find <name>` | File, line and signature of every definition matching a name, across all repos. |
| `monolit feature start <name> <repo>...` | Create the feature's branch in those repos and a brief at `features/<name>.md`. |
| `monolit feature pr <name> [--ready] [--force] [--title T]` | Push, and open a linked pull request in every repo that has commits. |
| `monolit feature status [name]` | Commits, push state, and each pull request's stage, checks and review. |
| `monolit feature finish <name>` | Delete the branch wherever its pull request has merged. |
| `monolit deps` | Which repos depend on which, and how far each git pin has fallen behind. |
| `monolit test [--dry-run] [--force] [repo...]` | Run the tests of the repos with local changes and of every repo that depends on them, skipping any that already passed in their current state. |
| `monolit link` / `monolit unlink` | Make Rust consumers build against the sibling clones, and undo it. |
| `monolit artifact check` / `update` | Compare, or regenerate, copies of files one repo generates for others. |

### What sync will and will not do

- A clean checkout of the tracked branch is fast-forwarded.
- A checkout on another branch is reported as behind; its local copy of the
  tracked branch is fast-forwarded in the background.
- `--rebase` rebases a checked-out branch that has fallen behind. A rebase that
  conflicts is rolled back, and a checkout with uncommitted changes is never
  rebased.
- One unreachable repo does not stop the others; the command exits non-zero and
  that repo keeps its last locked commit.
- Two syncs never overlap in one workspace: the second fails at once rather
  than wait.
- `--commit` then commits what sync generated in the top-level repo
  (`monolit.lock`, the map in `CLAUDE.md` and `.claude/rules/monolit-*.md`,
  `.gitignore` and `.ignore`) and nothing else: other staged or modified files
  stay as they were. It says so and commits nothing when those files did not
  change, and fails before fetching if the workspace root is not a git
  repository. It is opt-in; plain `sync` and the scheduled run never commit.

### Keeping clones current without thinking about it

```sh
monolit schedule install            # sync now, then every 60 minutes
monolit schedule install --every 15 # change the interval
monolit schedule status             # is it installed, and what did the last run log
monolit schedule remove
```

The scheduled run is the plain `monolit sync`: it never rebases and leaves
in-flight work alone. Output is appended to `.monolit/sync.log`, which is
emptied when it passes 1 MiB.

On macOS the job is a launchd agent in `~/Library/LaunchAgents`, not a cron
entry, because a cron job cannot reach the SSH agent. It runs with the `PATH`
of the shell that installed it, and with git and ssh set to fail rather than
wait on a credential prompt, so a repo whose credentials are not available
unattended shows as `FAILED` in the log. It runs the `monolit` binary that
installed it; reinstall the schedule if that binary moves. Other platforms are
not supported yet.

### Syncing when a Claude Code session starts

```sh
monolit hook install   # add the hook to .claude/settings.json
monolit hook remove    # take out only that entry
```

The hook is a `SessionStart` hook for new and resumed sessions, marked
`async` so the session does not wait for the network. It runs the same safe
sync as `schedule run`, with git and ssh set to fail rather than wait on a
credential prompt, and appends its output to `.monolit/sync.log` so nothing is
added to the model's context. Other settings and hooks in the file are kept,
installing twice leaves one entry, and it runs the `monolit` binary that
installed it.

## Features: one change across several repos

A feature is a branch of the same name in each repo it touches. There is no
other state, so a branch created in your IDE counts as much as one created by
`monolit feature start`.

```sh
monolit feature start orders-v2 backend frontend   # branch both from their upstream, write the brief
$EDITOR features/orders-v2.md                      # title, summary, a section per repo, private notes
# ...commit in backend/ and frontend/ as usual...
monolit feature pr orders-v2                       # push; one draft pull request per repo, cross-linked
monolit feature status                             # where each pull request stands
monolit feature finish orders-v2                   # after merging: delete the finished branches
```

- **The brief seeds the descriptions.** A new pull request gets the brief's
  `Summary`, then the section named after its repo, then a list of the
  feature's other pull requests. `Notes` never leaves the file; it is there so
  that work can be picked up again without re-exploring.
- **Descriptions stay yours.** After a pull request exists, monolit only
  rewrites the list of links, between two markers. Edits made on GitHub survive.
- **Nothing is reopened or lost.** A branch whose pull request has merged is
  not pushed again. `finish` deletes a branch only when its tip is exactly the
  commit that was merged and nothing is uncommitted.
- **Rebased branches need `--force`**, which pushes with `--force-with-lease`.

Pull requests go through the GitHub CLI (`gh`), using your own login.

## How the repos connect

monolit reads `Cargo.toml`, `package.json` and `pyproject.toml` in every repo.
When one repo requires a package another repo publishes, by version or by git
pin, that is a dependency. `monolit deps` lists them, the code map tells an
agent what a change will affect, and pull requests of a feature are listed in
the order they have to merge: producers first.

### Building against a local change

```sh
monolit link      # Rust consumers now build against the sibling clones
monolit unlink    # back to the versions they declare
```

`link` writes a `[patch]` table to `.cargo/config.toml` at the top of the
workspace. Cargo reads that file for every repo beneath it, so a consumer picks
up your uncommitted change to a library next door and nothing inside either
repo is modified. Two things to know while linked: a consumer's `Cargo.lock`
records the local path, which you should not commit, and building the library
itself prints a harmless "patch was not used" warning. Linking for Python,
JavaScript and C++ is not built yet.

### Testing only what a change can reach

```sh
monolit test --dry-run     # which repos would be tested, and why
monolit test               # run them, producers first
monolit test backend       # as if backend had changed: it and everything downstream
monolit test --force       # rerun even what already passed
```

`monolit test` finds the repos with local commits or uncommitted edits, adds
every repo that depends on them (through packages or artifact copies, however
indirectly), and runs each one's test command, producers first. A failure does
not stop the rest; the command exits non-zero if any failed.

A repo whose tests already passed in its current state is not run again. The
state is a fingerprint of the repo's test command, its content (the commit plus
uncommitted and untracked files; git-ignored files do not count), and the
content of every repo it depends on. Fingerprints of passing runs are kept in
`.monolit/tested.json`. So running `monolit test` twice costs nothing the
second time, and editing a consumer does not rerun its producers. The check
knows nothing outside the repos: after changing a toolchain or a service the
tests call, use `--force`.

monolit decides which repos run. What runs inside a repo is its `test` command
in `monolit.toml`, or the one its build files imply, so a selective runner
narrows it further:

```toml
[repos.py-client]
url = "git@github.com:acme/py-client.git"
test = "uv run pytest --testmon"
```

A consumer's tests only see a local change in its producer when the two are
linked, so `monolit test` links them for the run:

- **Rust** consumers are linked as `monolit link` does, and unlinked afterwards
  unless linking was already on. Cargo may leave a consumer's `Cargo.lock`
  modified, which makes that repo count as changed next time;
  `git checkout Cargo.lock` clears it.
- **Python** consumers run with the changed producers' source directories
  (`src/` if the package has one, else its root) at the front of `PYTHONPATH`,
  which Python searches before installed packages. Nothing is installed and no
  virtualenv is touched. This covers pure-Python code only: a producer's
  compiled extensions, entry points, or newly added dependencies still come
  from whatever version the consumer has installed.
- **npm** consumers cannot be linked yet and are listed, as are artifact copies
  that may need `monolit artifact update`.

### Generated files copied between repos

Some connections are files rather than packages: a spec generated by one repo
and committed by the repos that consume it. Declare one in `monolit.toml`:

```toml
[[artifacts]]
name = "openapi"
from = "backend"
command = "cargo run --quiet --bin gen-openapi"   # its output is the artifact; or use: path = "openapi.json"
copies = ["frontend/openapi.json", "py-client/openapi.json"]
```

```sh
monolit artifact check     # exits non-zero if any copy differs from what backend generates now
monolit artifact update    # regenerate the copies
```

The artifact is produced from the producer's working tree, so the copies can
follow a change before it is merged, and the updated copies are ordinary
changes to commit in each consumer. `command` runs through `sh` in the
producer, so treat `monolit.toml` with the same trust as a Makefile.

## The code map

`monolit map` (run by every sync) writes three layers, so an agent pays only for
what it needs:

1. **Index** — a block in the top-level `CLAUDE.md`: one row per repo with its
   stack, purpose, and build and test commands. Always in context. Anything you
   write outside the generated block is left alone.
2. **Repo maps** — `.claude/rules/monolit-<repo>.md`, scoped with `paths:` to
   that repo's files so it loads when the agent works there. Lists source files
   with their public definitions; a repo too large for that (about 150 lines) is
   summarised by directory instead.
3. **Symbol index** — `.monolit/cache/`, never loaded into context, queried
   with `monolit find`.

The map is built by parsing (tree-sitter: Rust, Python, TypeScript, JavaScript,
C and C++), so generating it costs no model tokens. Symbols are cached by git
blob hash, so a sync only re-parses files whose content changed. It is built
from the locked upstream commit rather than the working tree, so everyone on
the same lock gets the same map.

Stack, description and commands are detected from `Cargo.toml`,
`pyproject.toml`, `package.json` and `CMakeLists.txt` at the repo root. Override
any of them per repo in `monolit.toml`:

```toml
[repos.backend]
url = "git@github.com:acme/backend.git"
branch = "develop"
description = "Order API"
build = "make build"
test = "make test"
```

## Developing

```sh
cargo test                      # unit tests plus end-to-end tests against fixture repos
cargo clippy --all-targets -- -D warnings
fixtures/make.sh /tmp/play      # build the fixture upstream repos to experiment against
```

The fixtures are four small repos that model the ways repos depend on each
other: a Rust library, a Rust backend that pins it by git revision and
generates an OpenAPI spec, and a TypeScript frontend and a Python client that
each commit a copy of that spec. Pull request tests run against
`tests/fake_gh.py`, a stand-in for `gh`, so they never touch GitHub.

### Measuring what the map saves

`bench/run.py` puts the same read-only questions to headless Claude Code in two
copies of a workspace, one plain and one set up with monolit, and compares
tokens, cost, turns and whether the answers were right.

```sh
bench/setup-tokio-stack.sh /tmp/monolit-bench      # ten public Rust repos as a stand-in workspace
uv run bench/run.py run \
    --workspace plain=/tmp/monolit-bench/w1/workspace --workspace mapped=/tmp/monolit-bench/w2/workspace \
    --tasks bench/tasks-tokio-stack.toml --out /tmp/monolit-bench/results --model haiku
```

The first workspace named is the baseline; add more `--workspace` copies to
compare variants, such as one mapped with `monolit map --no-layout`.

Every run spends tokens on your account; `--max-usd` caps each one. To measure
your own workspace, make a second copy of it, run `monolit init` and
`monolit sync` in that copy, and write a tasks file of questions whose answers
you already know.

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
