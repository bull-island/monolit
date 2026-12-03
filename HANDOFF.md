# Handoff: first trial on a real workspace

Written 2026-12-02 on the development laptop, for a Claude Code session on the
laptop that holds the real repos. Read `CLAUDE.md`, `README.md` and
`OPINIONS.md` first; the last says what is unproven and why this trial decides
what stays.

## This repo is public

Do not put anything from the work repos into this repository: no repo names,
URLs, code, file paths, package names or command output. That applies to
commits, test fixtures, this file and any findings file. Describe a problem in
general terms ("a Python repo with a `src/` layout and two packages") and
reproduce it with the fixtures in `fixtures/repos/`.

## Where things stand

Everything in the README is built, and `cargo test` passes (65 unit and 68
end-to-end tests) against four small fixture repos.

Beyond the fixtures, one sandbox trial ran on ten public Python, TypeScript and
Rust repos (about 5,800 files, cloned from GitHub). There, `init`, parallel
`sync`, the map, `deps`, `find`, `refs`, test selection and Python linking all
worked, and three rough edges were fixed. The benchmark was also re-run;
`OPINIONS.md` has the numbers. In short: the map saves turns, not tokens, and
the leaner map is now the default.

Since then a working day ran in place on the real workspace (the second set
of findings below), and what it asked for was built: snapshots, units, the
leak guard, checks and timings, modes and `next`. All of that is tested on the
fixtures only.

Still never exercised for real:

- **Everything built after the working day.** Snapshots and restore, units,
  `guard`, `check` (in the background too), `timings`, modes and `next` have
  run only against the fixtures.
- **Every hook** (`monolit hook install`, with `--test`, `--check`, `--guard`,
  and prototype mode's refusal of new branches). Their commands were run
  through a shell in tests, never by a live Claude Code session. Whether a
  session really opens on `next`'s output, and whether a background check
  really outlives the session that started it, are both unverified.
- **Failing instead of waiting on a credential prompt**, in the scheduled sync
  and the hooks. Every remote tried so far was public or local.
- **Rust linking and artifacts** outside the fixtures.

Known and not fixed: with `[map] layout = true`, a repo map fills its space in
alphabetical order, so a `benchmarks/` directory can crowd out the main package.

## The trial

The work folder already holds the clones, inside a top-level folder opened in
IntelliJ. monolit adopts that in place; nothing needs setting up from scratch.

```sh
cargo install --git https://github.com/bull-island/monolit   # needs Rust: https://rustup.rs
cd <the folder that holds the clones>
monolit init
monolit sync
monolit status
monolit deps
monolit deps --suggest
```

Before `sync`, know what it does: it fetches every clone, and fast-forwards a
clone only when it is clean and on its tracked branch. Clones with work in
progress are reported and left alone. `init` and `sync` write only top-level
files, and add the clone directories to the top-level `.gitignore`.

Then, in rough order of interest:

1. **Does IntelliJ still show each repo's git state as before?** This must
   not change.
2. **`monolit deps`**: is the graph right? Does any frontend import a package
   published by a sibling repo? That decides whether JavaScript linking (top
   of the roadmap) is worth building.
3. **`monolit deps --suggest`**: useful, or too noisy?
4. **The map**: open the generated top-level `CLAUDE.md` and one
   `.claude/rules/monolit-<repo>.md`. Are the stack, description, build and
   test commands right for each repo? Try `monolit find <name>` and
   `monolit refs <name>` on names you know.
5. **`monolit test --dry-run`** after a small edit: are the right repos
   selected, with the right test commands? Then run it. Set `test = "..."`
   per repo in `monolit.toml` where the detected command is wrong.
6. **`monolit schedule install`**, then `monolit schedule status` after a
   run: did the fetches work unattended?
7. **`monolit hook install --test`**, then a Claude Code session that makes a
   failing change: does the failure come back to Claude, once?

To back out: `monolit schedule remove`, `monolit hook remove`, then delete
`monolit.toml`, `monolit.lock`, `.monolit/`, `.ignore`, `.claude/rules/monolit-*.md`
and the generated block in the top-level `CLAUDE.md`. The clones are untouched.

## Reporting back

Either works:

- **Fix it there.** Clone this repo on the work laptop, fix, run `cargo test`
  and `cargo clippy --all-targets -- -D warnings`, and push. Pushing needs a
  login for the `bull-island` GitHub account on that laptop.
- **Send findings back.** Fill in the section below (in a clone of this repo,
  or as a plain file carried over), keeping to the rule at the top.

### Findings

For each: what was run, what was expected, what happened, described without
anything private.

- **Trial setup.** Run on a sandbox mirror of the real workspace: ten clones
  (`git clone --local`, origin reset to the real remote, uncommitted work
  copied over), not in place. In place, `init` would `git init` the top-level
  folder, which is not a repo and is an IntelliJ project root; that was not
  tried, so item 1 (IntelliJ state) is untested. Worth a flag or a prompt
  before `init` creates a top-level repo.
- **`init`, `sync`, `status`: worked.** 10 repos adopted, sync in 12 s over
  SSH, 7,800 files parsed. Five clean clones were 6 to 57 commits behind, so
  stale clones are a real problem here. Clones on feature branches with work in
  progress were reported and left alone, as documented.
- **`deps`: right but incomplete.** It found the three real package edges (two
  Python, two npm, all from one SDK repo). It missed the edge that matters
  most day to day: a Python API repo whose generated OpenAPI spec is vendored
  into a TypeScript frontend repo. Declaring it as an `[[artifacts]]` entry
  (`path = ...`) fixed that, and `artifact check` reported the copy in step.
  No frontend imports an npm package published by a sibling other than the SDK,
  and that one is by released version, so JavaScript linking would not help
  this workspace yet.
- **`deps --suggest`: mostly noise.** One useful line (the SDK required at two
  different versions by two frontends). Then 54 "outside packages at
  different major versions" lines, all framework packages differing between
  two frontends that share no code and upgrade independently. Suggest
  limiting that section to outside packages that both sides also share with a
  common sibling, or dropping it.
- **The map: index useful, `find` not for current work.** Stack and
  description were right for 8 of 10 repos (an infrastructure repo of mostly
  Terraform was labelled Python; a GitOps repo "unknown"). Detected test
  commands were wrong for both active repos: the Python repo needs a task
  runner target with environment variables (`uv run pytest` from the repo
  root does not run its suite), and the frontend's `npm run test` runs every
  project. Per-repo `test =` overrides fixed both. `find` is built from the
  locked upstream commit, so on a feature branch every class added on the
  branch was "no definition matching", while `refs` (working tree) found them.
  The owner works almost entirely on such branches, so `find` should index the
  working tree, or fall back to it.
- **Generated block contradicts the hand-written top of `CLAUDE.md`.** The
  existing text says the folder is not a repo; the block says "the top-level
  repository tracks only the workspace files".
- **`test`: worked well, once configured.** Selection was right (changed
  repos, plus the frontend via the artifact edge). Full run 97 s; an unchanged
  rerun 1 s from the fingerprint cache. A deliberately failing test was
  reported as FAILED with exit non-zero. Two rough edges: (a) any change in
  the producer reruns the consumer's tests even when the vendored artifact did
  not change; fingerprinting the artifact copy instead of the whole producer
  would avoid that; (b) `--quiet` prints the last 40 lines, and with a
  verbose pytest config those were 38 PASSED lines and the 2 that mattered.
  Plain `test` (not via the hook) reruns a failure that has not changed;
  fine, but `--dry-run` could say which repos the cache will skip.
- **`schedule`: worked unattended.** Installed, ran at load under launchd,
  fetched all ten SSH remotes without a prompt, logged, removed cleanly.
- **Not tried:** the session-start and after-turn hooks (need a live session
  in the workspace), `feature`, Rust linking, and anything in place.

### Findings from a working day in place (2026-12-03)

The workspace: eleven clones in a folder that is an IDE project, three of them
on one long-lived branch each with thousands of lines of uncommitted work. An
agent did the coding, with subagents. What follows is the record.

- **Used:** `add`, `sync`, `status`, `artifact check`, and `--help` on each.
  The hint in `sync`'s output about `--rebase` was read and understood.
- **Not used once, though the generated block said to:** `find`, `refs`,
  `test`, `deps`, `feature`. The agent used its own search tools and the exact
  check and test commands in the workspace's own quality doc and each repo's
  instructions.
- **Uncommitted work had no protection.** All the day's work existed only as
  uncommitted changes; earlier sessions had saved patch files by hand before
  each piece of work. Answered by `snapshot`, on the timer and at session
  start.
- **The log of work was written by hand.** The owner wants one branch per
  repo, everything uncommitted, and a record of which piece of work touched
  which files, to cut branches along later. Answered by `unit`.
- **The tool's name leaked.** The agent recommended the artifact mechanism for
  a file shared between two repos, and docstrings telling colleagues to run a
  monolit command got into both. No colleague has monolit. The owner caught
  it. Answered by `guard`, which fails the turn.
- **`artifact update` left generated code stale.** It copied a vendored spec
  into the consumer, whose own generator then had to be rerun by hand before
  the consumer's drift check passed. Answered by `after`.
- **One artifact's error hid the other.** A newly declared artifact whose
  source did not exist yet stopped `artifact check` before it reached the
  second. Fixed: a row per artifact.
- **Cloning one repo moved two others.** `sync` was the only way to clone a
  newly added repo, and it fast-forwarded two unrelated clean clones. Answered
  by `sync <repo>`.
- **The new clone looked ignored in the IDE** until the IDE's list of git
  roots was edited by hand. Answered by `[ide] intellij = true`.
- **Work was duplicated** across a second branch and worktree per repo, which
  the owner had to ask to have removed; `status` showed neither. Answered by
  the counts in `status`, and by prototype mode.
- **Two branches were behind upstream with large uncommitted work on top,**
  and nothing said which files would collide. Answered by "changed on both
  sides" in `status`, from file names only.
- **Detection:** a Java service built with Gradle was "unknown" with no build
  or test command, beside the two mislabelled repos in the first findings.
  Both active repos' real commands live in a task runner. Answered in
  `detect`.
- **Typing each repo's checks by hand** went wrong on quoting a file list.
  Answered by `check` and `{files}`.

Things for the owner to do outside this repo:

- Name `monolit check <repo>` in the workspace's own quality doc as the way to
  run a repo's checks. That doc won over the generated block all day; unless
  it points at `check`, `check` will go unused and `timings` will stay empty.
- Set `mode = "prototype"`, then `monolit hook install --check --guard` and
  `monolit schedule install`, so the protective parts run without being asked.
- After a week, look at what was actually used and delete the rest.

## Decisions already made

- **Test selection is by input fingerprint**, as build systems do it: a repo
  is rerun when its content, its upstream repos' content or its test command
  changes. pytest-testmon and similar runners are optional per-repo `test`
  commands, not the foundation.
- **Nothing is ever added to or changed inside a managed repo.** No history
  rewriting or importing. Colleagues must not have to change anything.
- **JavaScript and TypeScript linking is deferred** until `monolit deps` on
  the real repos shows it is needed.
- **Decided by the owner on 2026-12-03.** Snapshots live under `.monolit/` in
  the workspace folder and are kept for 7 days. The leak guard fails the turn;
  it does not just warn. A check always runs to completion, and one that
  usually takes over two minutes runs in the background with changes
  coalesced. Timings are a table in the terminal first; no web page yet. His
  workspace runs in prototype mode for now.
- **Deferred until there is something to work from:** `unit branch <name>`
  (cutting a branch from a unit's patch; it needs an answer for units that
  share files) and `check --audit` (comparing local check results with CI's
  verdict on pushed commits; nothing is pushed in prototype mode).
- **Nothing new goes into the agent's standing context.** The benchmark showed
  text loaded every turn costs more than it saves, while on-demand lookups
  (`monolit find`) help. Any future index, such as a function-level call
  graph, stays on disk and is queried by a command.
- **A call graph would come from existing indexers, not be written here.**
  SCIP (`scip-code/scip`) is the candidate; its TypeScript and C++ indexers are
  maintained, the Python one has no releases, and each needs real setup. Build
  it only if the trial shows agents getting "what breaks if I change this"
  wrong.
- **Offered and not chosen:** running any command across repos.
- **Reversed on 2026-12-03:** "caching lint and build the way tests are
  cached" was offered and not chosen. After the first working day the owner
  asked for it: each repo may declare a `check`, `monolit check` runs and
  caches it as `monolit test` does its tests, and `monolit timings` reports
  how long each repo's checks and tests take.
