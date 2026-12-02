#!/usr/bin/env python3
"""Stand-in for the GitHub CLI in monolit's tests.

Implements the few `gh pr` calls monolit makes, keeping pull requests in the JSON
file named by $FAKE_GH_STATE so tests can inspect them and play GitHub's part
(merging, failing a check). Like GitHub, it will not open a pull request for a
branch that has not been pushed, and an open pull request follows its branch.
"""

import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any

STATE = Path(os.environ["FAKE_GH_STATE"])


def pushed_commit(branch: str) -> str | None:
    """The commit the clone last pushed for `branch`, if any."""
    ref = f"refs/remotes/origin/{branch}"
    result = subprocess.run(
        ["git", "rev-parse", "--verify", "--quiet", ref],
        check=False,
        capture_output=True,
        text=True,
    )
    return result.stdout.strip() if result.returncode == 0 else None


def flag(args: list[str], name: str) -> str:
    return args[args.index(name) + 1]


def by_number(prs: list[dict[str, Any]], number: str) -> dict[str, Any]:
    return next(pr for pr in prs if pr["number"] == int(number))


def main() -> None:
    args = sys.argv[1:]
    state: dict[str, Any] = (
        json.loads(STATE.read_text()) if STATE.exists() else {"prs": []}
    )
    repo = Path.cwd().name
    prs: list[dict[str, Any]] = [pr for pr in state["prs"] if pr["repo"] == repo]

    match args[:2]:
        case ["pr", "list"]:
            matching = [pr for pr in prs if pr["headRefName"] == flag(args, "--head")]
            for pr in matching:
                if pr["state"] == "OPEN":
                    pr["headRefOid"] = (
                        pushed_commit(pr["headRefName"]) or pr["headRefOid"]
                    )
            print(json.dumps(matching))
        case ["pr", "create"]:
            head = flag(args, "--head")
            commit = pushed_commit(head)
            if commit is None:
                sys.exit(f"fake gh: {head} has not been pushed")
            number = len(state["prs"]) + 1
            url = f"https://github.example/acme/{repo}/pull/{number}"
            state["prs"].append(
                {
                    "repo": repo,
                    "number": number,
                    "url": url,
                    "state": "OPEN",
                    "isDraft": "--draft" in args,
                    "headRefName": head,
                    "headRefOid": commit,
                    "baseRefName": flag(args, "--base"),
                    "title": flag(args, "--title"),
                    "body": sys.stdin.read(),
                    "reviewDecision": "REVIEW_REQUIRED",
                    "statusCheckRollup": [],
                }
            )
            print(url)
        case ["pr", "edit"]:
            by_number(prs, args[2])["body"] = sys.stdin.read()
        case ["pr", "ready"]:
            by_number(prs, args[2])["isDraft"] = False
        case _:
            sys.exit(f"fake gh: unsupported call {args}")

    STATE.write_text(json.dumps(state, indent=2))


if __name__ == "__main__":
    main()
