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

- **The evidence is thin.** The one measurement is the code map reading
  11-14% fewer tokens and taking about 20% fewer turns, on Haiku only, against
  a stand-in workspace of public Rust repos. That is modest. Other models were
  not re-measured after the search fix.
- **Nothing has run on real repos.** Every test uses four fixture repos of a
  few files each.
- **It grew fast.** Most commands were added in one day. Several were built
  on a guess, not on an observed need:
  - `refs` overlaps with a plain search.
  - `deps --suggest` may be noise on real repos.
  - `schedule`, the session-start hook and the after-turn hook are three ways
    to run things in the background; a workspace probably wants one or two.
- **One maintainer.** It is a Rust tool of several thousand lines that only
  its owner uses.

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
