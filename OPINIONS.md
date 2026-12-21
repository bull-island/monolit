# Opinions: is this worth building?

Written 2026-12-02 by the agent that built most of it, at the owner's request,
so that the next agent does not assume the project is proven. These are
judgements, not facts. Revise them when evidence arrives.

## Remit

Set by the owner on 2026-12-14:

> monolit lets a coding agent work safely and effectively across a company's many
> separate repos, and carry one feature through several of them, with nothing added
> to the repos and nothing asked of anyone else.

The first half is what the week of use showed being used. Carrying one feature
through several repos is the half without evidence yet; the trial of a
feature in worktrees, below, is its test. A proposed feature that serves
neither half is outside the remit.

## Verdict

Worth trying. Not yet proven. Trial on a real workspace is the verdict, and
deleting features is an acceptable outcome.

Revised 2026-12-03, after a working day on the real workspace: the plumbing
earned its place and the guidance did not. See "What the first working day
showed" below. What was built in answer to that day is itself untried.

Revised 2026-12-14, after a week of it there: what runs by itself is used, and
what an agent has to think of is not. The symbol index and its three commands
were removed on that evidence. See "What a week of use showed" below.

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
- **Little has run on the owner's real repos.** The tests use four fixture
  repos of a few files each. One trial ran on ten public Python, TypeScript and
  Rust repos (about 5,800 files): sync, the dependency graph, test selection and
  Python linking worked, and it exposed three rough edges that were then fixed.
  One working day then ran in place on the real workspace, and used five
  commands (below).
- **It grew fast.** Most commands were added in one day. Several were built
  on a guess, not on an observed need:
  - `refs` overlaps with a plain search. (Removed 2026-12-14.)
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
(`[map] layout = true` in `monolit.toml`, an option removed on 2026-12-14).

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

## What the first working day showed

2026-12-03: one working day in the owner's real workspace, monolit installed in
place. Eleven clones, three of them carrying a long-lived branch each with
thousands of lines of uncommitted work. An agent did the coding, with
subagents. One day, one workspace, one agent: an observation, not a
measurement.

**Used, at the moment of need:** `add`, `sync`, `status`, `artifact check`,
and `--help` on each. A hint printed by `sync` in its own output ("`monolit
sync --rebase` rebases it") was read and understood.

**Not used once, although the generated `CLAUDE.md` block told the agent to:**
`find`, `refs`, `test`, `deps`, `feature`. The agent searched with its own
tools and ran each repo's native check and test commands, because the
workspace's own quality doc and each repo's instructions gave exact commands,
and those won.

What this supports:

- The scepticism above about commands built on a guess. `refs` and `deps
  --suggest` were already doubted; `find` and `test`, listed below as likely
  to earn their place, went unused as well.
- Standing instructions do not make an agent use a command. Nine bullets of
  equal weight in the block were followed by none. The one piece of guidance
  that demonstrably landed was a hint in a command's own output. The benchmark
  had already shown that the block's text costs tokens on every turn; the day
  showed that most of it bought nothing.
- What was missing was protection, not navigation. All the day's work existed
  only as uncommitted changes, guarded by patch files saved by hand; a log of
  which piece of work touched which files was written by hand afterwards; the
  tool's own name leaked into two repos' docstrings and was caught by the
  owner, not by a tool; work was briefly duplicated across a second branch and
  worktree per repo.
- A command an agent must remember to call will not be called. Anything
  protective has to run from the timer or a hook.

What it does not show: that `find`, `refs`, `test` or `deps` are useless. They
were not tried, which is different from tried and found wanting, and in
prototype mode (one uncommitted branch per repo) `feature` had no part to
play. But "unused when the agent had another way" is the result so far.

What was built in answer (snapshots, units, the leak guard, checks and
timings, modes, `next`, a shorter block) follows the two lessons: it runs
from hooks and the timer, and it teaches through output. **None of it has run
on the real workspace.** It was built in one session, on the fixtures, by the
same kind of agent whose guesses the day had just disproved. Treat every part
of it as unproven until it has been seen to help, and note in particular:

- The hooks (session start, after a turn, before a tool call) have been run
  through a shell in tests, never by a live Claude Code session.
- The background check's claim to outlive a session is untested outside the
  test's own process tree.
- Whether an agent reads `next` at the start of a session, as it read `sync`'s
  hint, is the bet the whole of the last feature rests on.

If the same day were repeated and `check`, `test` and `find` were still not
used, the honest step is to remove them from the block entirely and judge
again whether they stay in the tool.

## What a week of use showed

2026-12-07 to 2026-12-14: the same workspace, by then fifteen repos, with the
hooks and the timer installed. Read back from `monolit usage`, `monolit
timings`, the sync log and the sessions' transcripts. One workspace and one
user, and nothing typed at a terminal is in the record: counts, not a
comparison.

**What runs by itself is the tool.** Of 1,816 runs, 1,346 were hooks and 237
the timer: 87%. The after-turn check ran 651 times and held a turn 12 times.
The leak guard ran 651 times and caught one leak.

**What the agent chose to run** was mostly the checks and what goes with
them: `check` 57 times, 23 of them failing; `hold` and `release` 19 times
each. `unit start` and `unit done` ran 16 times each, none after the third
day. `test` ran 28 times, 26 of them in the first two days.

**The index was not used.** `find` ran 5 times and `refs` never. In twelve
days of transcripts the agent searched by hand 6,360 times, 848 of them from
the workspace's top folder, and ran `find` or `refs` 9 times. `deps --seams` ran 11
times, ten on the day a session was changing it; `adrs` ran 7 times, all on
the day it arrived. A command run only while it is being built has not been
used.

On that, the owner had the symbol index removed on 2026-12-14, with `find`,
`refs`, `deps --seams`, the file listings and the parser under them: 3,300 of
the tool's 15,500 lines, and the 16 crates the parser brought in. The map keeps the parts that
load by themselves: the block and the rule files.

**Never run in the last seven days:** every `feature`, `link`, `snapshot` and
`artifact` command, and `timings`. These are not all alike. Snapshots were
taken by the hooks and the timer all week and nobody needed one back, which is
what insurance looks like and is evidence neither way. `feature` and `link` do
nothing unless called, and were not called. They are still in the tool;
whether they stay is not decided.

**The automatic merge of the default branch mostly waits.** Of 221 automatic
syncs, 201 were held: 115 by a listening port, 86 by an agent at work. 2
merges went through and 8 were refused for a conflict. So far it reports drift
more than it removes it.

**The block grew back.** 4,383 bytes for fifteen repos. The test that caps it
at 1,700 runs on four. Its table and connections grow with the repos, and a
line per repo with decision records was added in the week.

What this supports:

- The second lesson of the first day, now with numbers: a command an agent
  must remember to call will not be called, and what is protective has to run
  from a hook or the timer.
- Navigation was a guess that did not hold. Given a search tool and an index,
  the agent searched.
- A week's usage record is enough to decide a removal, and it costs nothing
  to keep.

What it does not show:

- That the hand searches would have been slower or dearer with the index. It
  shows only that the agent did not reach for it.
- That tests are run often enough. The after-turn test hook is not installed
  there, and the agent's own `test` runs fell from 21 on the first day to none
  in the last three.
- Anything about a second user or a second workspace.

## Trials, and what would count

From 2026-12-14 a change made on a guess is a trial: what would count as it
working is written here before it is built, and the weekly report
(`monolit usage --report`) decides.

- **A port held per repo** (2026-12-14). One server held every repo's
  checkout. It has worked if, once the port is named on its repo, the reports
  show runs where that repo is held and others are fast-forwarded or merged,
  and fewer repos behind their upstream at the week's end. It has not if most
  runs are still held whole, by an agent at work: then the port was never the
  hold that mattered.
- **A feature in worktrees** (2026-12-14, to be judged on the reports up to
  2027-01-31). In the week measured, no `feature` command was run, two
  tickets spanned two and three repos on branches made by hand, and seven
  worktrees were made by hand. `feature start --worktree` puts a feature's
  branches in `worktrees/<feature>/<repo>` and leaves the clones alone. It has
  worked if the reports show a ticket that spans repos started this way at
  least twice, with `feature pr` run for one of them. It has not if worktrees
  are still made by hand and `feature start` stays at zero: then `feature`
  is removed, as the lookups were.
- **Slices** (2026-12-21, to be judged on the reports up to 2027-01-31). The
  workspace this is measured in keeps a `slices/` folder by hand, and a
  section of its own `CLAUDE.md` that says what a slice is and which one is
  active. `slice new` and `[slices]` make that a thing monolit knows: the
  generated block names the active slice in one line. It has worked if that
  hand-written section can be deleted and a second slice is declared this
  way. It has not if the entry is written once and nothing reads it: then
  the line costs every turn its bytes for nothing, and it goes. The report
  cannot say whether an agent read the slice's `CLAUDE.md`; the owner can.
- **The page** (2026-12-21, to be judged on the reports up to 2027-01-31). In
  the week measured, two working branches went four days without their
  default branch. Every session was told so as it started, by `next`, and no
  agent acted: it was not what any of them had been asked to do. The person
  was told nothing. `monolit page` puts the same findings where a person
  looks. It has worked if a refused merge is cleared within a day: the
  report's "the oldest has stood for" stays at 0 or 1, and its count of timer
  runs that wrote the page red falls week on week. It has not if merges stand
  refused for days as before, or if `page` is never run and the file never
  opened: then a person does not look at a page either, and it is removed.
- **A notification for what is new on the page** (2026-12-21, judged with the
  page). A page is only looked at when something sends a person to it. The
  timer posts one notification when the page gains a finding that will not
  pass by itself. It has worked if the report's count of notifications is a
  few a week and refused merges are cleared within the day they are told. It
  has not if it is turned off (`[page] notify = false`), or if the count runs
  to several a day: then it is telling of things nobody needs to act on, and
  which findings it tells of is cut again before anything else is added.
- **A dot in the menu bar** (2026-12-21, judged with the page). It was to wait
  until the page was shown to be looked at. The owner chose to build it at
  once: a notification is gone in seconds, and a dot that stays red in sight
  may be what sends a person to the page at all. `monolit menubar install`
  adds it, as a script the system already has the means to run. It has worked
  if the report counts pages `opened from the menu bar` in most weeks, and
  refused merges are cleared within a day of turning the dot red. It has not
  if that count stays at zero while merges stand refused: then a red dot is
  passed over as the log was, and it is removed.

- **Worktrees measured against their base** (2026-12-21, judged on the reports
  up to 2027-01-31). The code meant for review is written in worktrees, eight
  of them in the week measured, and nothing watched them: a sync moves the
  clones and leaves worktrees alone, as it should, since moving one is a push
  to an open pull request. Now a sync asks, for each, whether the branch it is
  built on would still merge, and says so when it would not, or when the
  branch below in a stack has moved. It has worked if the reports count
  worktrees found to conflict, or behind the branch they are stacked on, and
  those findings are gone within a day or two: they were acted on before a
  reviewer met them. It has not if the count of bases guessed is most of them
  and the findings are wrong for it, or if findings stand for a week: then it
  is noise beside what the forge already shows on the pull request, and it is
  removed.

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

Before the working day: likely `sync` and `status`, the code map and `find`,
`test` with its fingerprints, `feature` pull requests; everything else
unproven.

After it: `sync`, `status`, `add` and `artifact check` were used and earned
their place. `find`, `test` and `feature` were not used; they are now guesses
like the rest. Snapshots and units answer problems that were observed, which
is a better start than a guess, but they have not been seen to work there.

Judge each by whether it is used in the next week on the real workspace.

After that week: the hooks, the timer, `check`, `hold` and `release` earned
their place. `find` and `refs` did not and are gone. `feature`, `link` and
units after their first days are where `find` was a week ago.

## For the next agent

- Do not add features to this on a guess. Ask what was observed on the real
  workspace first.
- Do not add a command that relies on an agent remembering to call it. Run it
  from a hook or the timer, or make an existing command's output point to it.
- Do not add text to the generated `CLAUDE.md` block. It was cut for a reason.
- Prefer removing something unused to polishing it.
- If you measure, say what was measured and on what; do not round a modest
  result up.
