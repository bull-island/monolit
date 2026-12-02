# Opinions: is this worth building?

Written 2026-12-02 by the agent that built most of it, at the owner's request,
so that the next agent does not assume the project is proven. These are
judgements, not facts. Revise them when evidence arrives.

## Verdict

Worth trying. Not yet proven. The first trial on a real workspace
(`HANDOFF.md`) is the verdict, and deleting features is an acceptable outcome.

## Why it was reasonable to build

- The problem is real: about ten separate repos, features that span them
  costing an agent many tokens, and clones going days without a pull.
- The owner's constraint is that colleagues must not have to change anything.
  That rules out the tools that solve this by restructuring (Nx, Turborepo,
  Bazel, a true monorepo).
- No existing tool known to the author combines a generated code map for
  agents, linked pull requests across repos, and cross-repo test selection,
  with nothing added to the repos. That is a claim from memory, not from a
  survey.

## Why to stay sceptical

- **The map does not save tokens or money, as measured.** See "What was
  measured" below. It saves turns and time. An earlier reading of 11-14% fewer
  tokens on Haiku did not reproduce.
- **Nothing has run on the owner's real repos.** The tests use four fixture
  repos of a few files each. One trial ran on ten public Python, TypeScript and
  Rust repos (about 5,800 files): sync, the dependency graph, test selection and
  Python linking worked, and it exposed three rough edges that were then fixed.
- **It grew fast.** Most commands were added in one day. Several were built
  on a guess, not on an observed need:
  - `refs` overlaps with a plain search.
  - `deps --suggest` was mostly noise on public repos until it was cut down to
    breaking-version differences; it may still be noise on real ones.
  - `schedule`, the session-start hook and the after-turn hook are three ways
    to run things in the background; a workspace probably wants one or two.
- **One maintainer.** It is a Rust tool of several thousand lines that only
  its owner uses.

## What was measured

2026-12-02, `bench/run.py`, five read-only questions over ten public Rust repos
(`bench/tasks-tokio-stack.toml`), five repeats each, 150 sessions, $3.00 in
total. Change relative to a plain folder of clones:

| | Haiku, full map | Haiku, lean map | Sonnet, full map | Sonnet, lean map |
|---|---|---|---|---|
| Tokens read | +4% | +9% | +12% | +9% |
| Cost | -1% | -5% | +17% | -4% |
| Turns | -21% | -23% | -14% | -22% |
| Tool calls | -24% | -26% | -18% | -27% |
| Time | -14% | -5% | -8% | -10% |

Every answer was correct in every condition. The lean map is the index and
connections without the per-repo file listings; the full map adds them
(`[map] layout = true` in `monolit.toml`).

What this supports:

- The map cuts searching: about a quarter fewer tool calls and a fifth fewer
  turns.
- It does not cut tokens. Its text sits in context on every turn, and on short
  questions that outweighs the searches saved.
- The per-repo file listings cost more than they return here. On Sonnet the
  full map cost 17% more than no map; the lean map cost 4% less.
- "Cheaper models benefit more" is not supported: the differences between
  Haiku and Sonnet are small and not in a consistent direction.

What it does not show: anything about harder tasks, edits, cross-repo
features, larger or non-Rust workspaces, or tasks a model gets wrong without
help. Both models scored 100% unaided, so these questions cannot show a gain in
correctness. Cost differences of a few percent are within the noise of five
repeats.

On this evidence the lean map was made the default the same day.

## What already exists

- Syncing and running commands across repos: `mani`, `meta`, Google's `repo`,
  `gita`. Any of them, or a short script on a timer, fixes stale clones.
- Orientation for an agent: a hand-written top-level `CLAUDE.md` describing
  each repo gives a good share of what the generated map gives, for an hour's
  work.

If the trial shows the map saves little on the real repos, one of those tools
plus a hand-written `CLAUDE.md` is the cheaper answer, and saying so is the
right call.

## A guess at what earns its place

Likely: `sync` and `status`, the code map and `find`, `test` with its
fingerprints, `feature` pull requests.

Unproven: everything else. Judge each by whether it is used during the trial.

## For the next agent

- Do not add features to this on a guess. Ask what was observed on the real
  workspace first.
- Prefer removing something unused to polishing it.
- If you measure, say what was measured and on what; do not round a modest
  result up.
