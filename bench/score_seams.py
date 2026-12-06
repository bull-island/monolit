#!/usr/bin/env python3
"""Score monolit's seams against history.

`monolit deps --seams` says which files of a consumer repo take which
definitions from a producer repo. If that is worth showing to an agent while it
edits, it should already have been true of past work: when a change touched
both repos, the consumer files that changed should be among the ones the seams
name for the producer files that changed.

    uv run bench/score_seams.py WORKSPACE
    uv run bench/score_seams.py WORKSPACE --ticket '[A-Z][A-Z0-9]+-[0-9]+' --since '2 years ago'
    uv run bench/score_seams.py WORKSPACE --show 5

It costs no tokens and sends nothing anywhere: it reads the output of
`monolit deps --seams --json` and each repo's `git log`. `--show` prints commit
subjects and file names from the repos, so mind where that output goes.

How it works
- A change set is the commits that share a ticket id (`--ticket`, a regular
  expression matched against the subject), or else the commits one author made
  within `--hours` of each other, across all repos.
- For each change set that changed code on both sides of a dependency, in the
  language of that dependency, two lists of consumer files are compared with
  the consumer files that did change:
    seams      the files that use a definition from a producer file that changed
    importers  every file that uses anything from the producer: what knowing
               only "this repo depends on that one" would give
- Recall is the share of the changed consumer files a list named. Precision is
  the share of a list that did change.

What it cannot tell you
- The seams are today's, the history is older: files since moved or deleted
  count as missed, which understates the seams.
- Without ticket ids, an author's unrelated commits on one day are one change
  set, which adds noise in both directions.
- Only declared package dependencies have seams. Change sets that touched two
  repos with no dependency between them are counted separately: that count is
  the work that crosses a boundary monolit does not know about, such as an
  HTTP API or a generated file.
"""

import argparse
import json
import re
import subprocess
import sys
import tomllib
from collections import defaultdict
from dataclasses import dataclass, field
from pathlib import Path

# The file types monolit parses, by the kind of package their code takes. A
# boundary is in one of them, and a changed file of another could never be on it.
LANGUAGES = [
    {".rs"},
    {".py", ".pyi"},
    {".ts", ".mts", ".cts", ".tsx", ".js", ".mjs", ".cjs", ".jsx"},
]


@dataclass(frozen=True)
class Commit:
    repo: str
    author: str
    time: int
    subject: str
    files: frozenset[str]


@dataclass
class ChangeSet:
    key: str
    commits: list[Commit] = field(default_factory=list)

    def files(self, repo: str) -> set[str]:
        """The files it changed in one repo, relative to that repo."""
        return {
            file
            for commit in self.commits
            if commit.repo == repo
            for file in commit.files
        }

    def repos(self) -> set[str]:
        return {commit.repo for commit in self.commits}


@dataclass
class Tally:
    """What two lists of consumer files got right, summed over change sets."""

    sets: int = 0
    changed: int = 0
    named: dict[str, int] = field(default_factory=lambda: {"seams": 0, "importers": 0})
    right: dict[str, int] = field(default_factory=lambda: {"seams": 0, "importers": 0})
    sets_with_a_hit: int = 0

    def add(self, other: "Tally") -> None:
        self.sets += other.sets
        self.changed += other.changed
        self.sets_with_a_hit += other.sets_with_a_hit
        for which in self.named:
            self.named[which] += other.named[which]
            self.right[which] += other.right[which]


def run(command: list[str], cwd: Path) -> str:
    try:
        done = subprocess.run(
            command, cwd=cwd, check=False, capture_output=True, text=True
        )
    except FileNotFoundError:
        sys.exit(f"{command[0]} is not installed, or not on PATH")
    if done.returncode:
        sys.exit(f"`{' '.join(command)}` failed in {cwd}:\n{done.stderr.strip()}")
    return done.stdout


def read_seams(
    workspace: Path, monolit: str
) -> dict[tuple[str, str], dict[str, set[str]]]:
    """(producer, consumer) -> producer file -> the consumer files that use something defined in it.

    Files are relative to their own repo.
    """
    seams = json.loads(run([monolit, "deps", "--seams", "--json"], workspace))
    edges: dict[tuple[str, str], dict[str, set[str]]] = defaultdict(
        lambda: defaultdict(set)
    )
    for seam in seams:
        producer, consumer = seam["producer"], seam["consumer"]
        defined = seam["defined"]["file"].removeprefix(f"{producer}/")
        for place in seam["used"] + seam["implemented"]:
            edges[(producer, consumer)][defined].add(
                place["file"].removeprefix(f"{consumer}/")
            )
    return edges


def read_commits(
    workspace: Path, repo: str, since: str, max_files: int
) -> list[Commit]:
    """The repo's commits on its checked-out branch, leaving out merges, imports and sweeping ones."""
    log = run(
        [
            "git",
            "log",
            # One parent exactly: a merge repeats its branches, and a first commit imports, it changes nothing.
            "--min-parents=1",
            "--max-parents=1",
            f"--since={since}",
            "--name-only",
            "--format=%x00%ae%x1f%at%x1f%s",
        ],
        workspace / repo,
    )
    commits = []
    for entry in log.split("\x00")[1:]:
        header, _, names = entry.partition("\n")
        author, time, subject = header.split("\x1f", 2)
        files = frozenset(name for name in names.splitlines() if name)
        # A commit that touches hundreds of files is a reformat or a vendored update, not a change.
        if 0 < len(files) <= max_files:
            commits.append(Commit(repo, author, int(time), subject, files))
    return commits


def group(
    commits: list[Commit], ticket: re.Pattern[str] | None, hours: float
) -> list[ChangeSet]:
    """Commits that belong to one piece of work: by ticket id, else by author and time."""
    by_ticket: dict[str, ChangeSet] = {}
    by_author: dict[str, list[Commit]] = defaultdict(list)
    for commit in commits:
        found = ticket.search(commit.subject) if ticket else None
        if found:
            by_ticket.setdefault(
                found.group(0), ChangeSet(found.group(0))
            ).commits.append(commit)
        else:
            by_author[commit.author].append(commit)

    sets = list(by_ticket.values())
    for author, theirs in by_author.items():
        theirs.sort(key=lambda commit: commit.time)
        current: ChangeSet | None = None
        for commit in theirs:
            if current is None or commit.time - current.commits[-1].time > hours * 3600:
                current = ChangeSet(f"{author} at {commit.time}")
                sets.append(current)
            current.commits.append(commit)
    return sets


def score(
    change: ChangeSet, producer: str, consumer: str, edges: dict[str, set[str]]
) -> Tally | None:
    """How well the seams of one boundary name what one change set did to the consumer.

    Nothing, if the change set did not change code of the boundary's language on
    both sides: a version bump or a README is no change to an interface.
    """
    spoken = {Path(file).suffix for file in edges}
    suffixes = set().union(*(language for language in LANGUAGES if language & spoken))
    changed = {file for file in change.files(consumer) if Path(file).suffix in suffixes}
    produced = {
        file for file in change.files(producer) if Path(file).suffix in suffixes
    }
    if not changed or not produced:
        return None
    lists = {
        "seams": set().union(*(edges.get(file, set()) for file in produced)),
        "importers": set().union(*edges.values()),
    }
    tally = Tally(sets=1, changed=len(changed))
    for which, named in lists.items():
        tally.named[which] = len(named)
        tally.right[which] = len(named & changed)
    tally.sets_with_a_hit = int(tally.right["seams"] > 0)
    return tally


def share(part: int, whole: int) -> str:
    return f"{100 * part / whole:.0f}%" if whole else "-"


def row(label: str, tally: Tally) -> list[str]:
    cells = [
        label,
        str(tally.sets),
        share(tally.sets_with_a_hit, tally.sets),
        str(tally.changed),
    ]
    for which in ("seams", "importers"):
        named, right = tally.named[which], tally.right[which]
        cells += [
            str(named),
            str(right),
            share(right, tally.changed),
            share(right, named),
        ]
    return cells


def print_table(rows: list[list[str]]) -> None:
    widths = [max(len(row[column]) for row in rows) for column in range(len(rows[0]))]
    for cells in rows:
        print(
            "  ".join(cell.ljust(width) for cell, width in zip(cells, widths)).rstrip()
        )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument(
        "workspace",
        type=Path,
        help="a monolit workspace, mapped by the current monolit",
    )
    parser.add_argument(
        "--since",
        default="12 months ago",
        help="how far back to read history (git's --since)",
    )
    parser.add_argument(
        "--ticket", help="regular expression for a ticket id in a commit subject"
    )
    parser.add_argument(
        "--hours",
        type=float,
        default=12,
        help="one author's commits this close together are one change",
    )
    parser.add_argument(
        "--max-files",
        type=int,
        default=100,
        help="leave out commits that touch more files than this",
    )
    parser.add_argument(
        "--show",
        type=int,
        default=0,
        help="print this many of the scored change sets in detail",
    )
    parser.add_argument("--monolit", default="monolit", help="the monolit to run")
    parser.add_argument("--json", action="store_true", help="print the totals as JSON")
    args = parser.parse_args()

    edges = read_seams(args.workspace, args.monolit)
    if not edges:
        parser.exit(
            1,
            "no seams in this workspace: run `monolit map`, then `monolit deps --seams`\n",
        )
    manifest = tomllib.loads((args.workspace / "monolit.toml").read_text())
    repos = sorted(
        repo
        for repo in manifest.get("repos", {})
        if (args.workspace / repo / ".git").exists()
    )
    commits = [
        commit
        for repo in repos
        for commit in read_commits(args.workspace, repo, args.since, args.max_files)
    ]
    sets = group(commits, re.compile(args.ticket) if args.ticket else None, args.hours)
    across = [change for change in sets if len(change.repos()) > 1]

    per_boundary: dict[tuple[str, str], Tally] = defaultdict(Tally)
    scored: list[tuple[ChangeSet, str, str, Tally]] = []
    outside = 0
    for change in across:
        touched = [pair for pair in edges if set(pair) <= change.repos()]
        outside += not touched
        for producer, consumer in touched:
            tally = score(change, producer, consumer, edges[(producer, consumer)])
            if tally:
                per_boundary[(producer, consumer)].add(tally)
                scored.append((change, producer, consumer, tally))
    total = Tally()
    for tally in per_boundary.values():
        total.add(tally)

    if args.json:
        print(
            json.dumps(
                {
                    "commits": len(commits),
                    "change_sets": len(sets),
                    "across_repos": len(across),
                    "across_repos_with_no_dependency": outside,
                    "scored": total.sets,
                    "scored_with_a_hit": total.sets_with_a_hit,
                    "consumer_files_changed": total.changed,
                    "named": total.named,
                    "right": total.right,
                }
            )
        )
        return

    print(
        f"{len(commits)} commits since {args.since} in {len(repos)} repos, in {len(sets)} change sets"
    )
    print(f"{len(across)} change sets touched more than one repo")
    print(
        f"  {outside} of them touched no two repos with a dependency between them: no seam could have named those"
    )
    if not total.sets:
        print("none touched both sides of a dependency, so there is nothing to score")
        return
    print()
    header = ["producer -> consumer", "sets", "hit", "changed"]
    header += [
        "seams named",
        "right",
        "recall",
        "precision",
        "importers named",
        "right",
        "recall",
        "precision",
    ]
    rows = [header]
    rows += [
        row(f"{producer} -> {consumer}", tally)
        for (producer, consumer), tally in sorted(per_boundary.items())
    ]
    rows.append(row("all", total))
    print_table(rows)
    print()
    print(
        "sets: change sets that changed code in both repos. hit: those where the seams named a file that did change."
    )
    print(
        "changed: files of code changed on the consumer's side. recall: the share of those a list named."
    )
    print("precision: the share of a list that did change.")

    for change, producer, consumer, tally in scored[: args.show]:
        print(
            f"\n{change.key}: {producer} -> {consumer}, seams right on {tally.right['seams']} of {tally.changed}"
        )
        for commit in change.commits:
            if commit.repo in (producer, consumer):
                print(f"  {commit.repo}: {commit.subject}")
                for file in sorted(commit.files):
                    print(f"    {file}")


if __name__ == "__main__":
    main()
