#!/usr/bin/env python3
"""Measure what monolit's code map saves.

Puts the same read-only questions to headless Claude Code in several copies of
a workspace (a plain directory of clones, and one or more set up with monolit)
and compares tokens, cost, turns and correctness.

    uv run bench/run.py run --workspace plain=DIR --workspace mapped=DIR --tasks FILE --out DIR
    uv run bench/run.py report --tasks FILE --out DIR

The first workspace named is the baseline the others are compared with. Every
run spends tokens on your account. `--max-usd` caps each one, and a run that
already has a result in --out is skipped, so an interrupted benchmark can be
resumed. Every copy gets identical flags: the only difference between the
conditions is what monolit wrote into the workspace.

Keep the workspaces out of any Claude Code scratchpad directory: Claude Code
does not load CLAUDE.md there, which silently turns a mapped copy into another
plain one.
"""

import argparse
import json
import os
import statistics
import subprocess
import tomllib
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import Any

# Read-only tools, the same in every condition. `monolit` is always allowed;
# only a mapped workspace tells the agent it exists.
ALLOWED_TOOLS = [
    "Read",
    "Grep",
    "Glob",
    "Bash(monolit find:*)",
    "Bash(monolit refs:*)",
    "Bash(monolit deps:*)",
    "Bash(monolit status:*)",
    "Bash(ls:*)",
    "Bash(wc:*)",
    "Bash(rg:*)",
    "Bash(grep:*)",
    "Bash(git log:*)",
    "Bash(git grep:*)",
]

PROMPT_SUFFIX = (
    "\n\nThis is a read-only investigation: change nothing. Shell commands other than "
    "read-only lookups are blocked. Answer concisely, with file paths."
)

# What the report compares, with the label and number format of each.
METRICS = [
    ("context", "tokens read", "{:,.0f}"),
    ("new", "of which new", "{:,.0f}"),
    ("output", "tokens written", "{:,.0f}"),
    ("cost", "cost $", "{:.3f}"),
    ("turns", "turns", "{:.1f}"),
    ("tools", "tool calls", "{:.1f}"),
    ("secs", "seconds", "{:.0f}"),
]


@dataclass
class Task:
    name: str
    prompt: str
    expect: list[str]


@dataclass
class Run:
    task: str
    condition: str
    values: dict[str, float]
    monolit_calls: int
    denied: int
    score: float


def load_tasks(path: Path) -> list[Task]:
    with path.open("rb") as file:
        data = tomllib.load(file)
    return [
        Task(task["name"], task["prompt"].strip(), task["expect"])
        for task in data["task"]
    ]


def named_workspace(text: str) -> tuple[str, Path]:
    name, separator, directory = text.partition("=")
    if not separator or not name.isidentifier():
        raise argparse.ArgumentTypeError(f"expected NAME=DIR, got {text!r}")
    return name, Path(directory)


def read_events(path: Path) -> list[dict[str, Any]]:
    if not path.exists():
        return []
    lines = path.read_text().splitlines()
    return [json.loads(line) for line in lines if line.startswith("{")]


def final_result(events: list[dict[str, Any]]) -> dict[str, Any] | None:
    """The closing event of a finished session, or None if it never got there."""
    results = [event for event in events if event.get("type") == "result"]
    return results[-1] if results else None


def terminal_environment() -> dict[str, str]:
    """The environment without what Claude Code sets for its own child processes.

    Launched from inside a Claude Code session, the benchmark would otherwise
    pass that session's effort level and identity on to every run.
    """
    inherited = ("CLAUDECODE", "CLAUDE_CODE_", "CLAUDE_EFFORT", "CLAUDE_PID")
    return {
        name: value
        for name, value in os.environ.items()
        if not name.startswith(inherited)
    }


def run_one(
    args: argparse.Namespace, task: Task, condition: str, workspace: Path, repeat: int
) -> None:
    path = args.out / f"{task.name}.{condition}.{repeat}.jsonl"
    if final_result(read_events(path)) is not None:
        return
    command = [
        "claude",
        "-p",
        task.prompt + PROMPT_SUFFIX,
        "--model",
        args.model,
        "--effort",
        args.effort,
        "--output-format",
        "stream-json",
        "--verbose",
        "--no-session-persistence",
        # No user settings, MCP servers or skills: they would add the same
        # overhead to every condition and could act outside the workspace.
        "--setting-sources",
        "project",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--tools",
        "Read,Grep,Glob,Bash",
        "--allowedTools",
        ",".join(ALLOWED_TOOLS),
        "--permission-mode",
        "dontAsk",
        "--max-budget-usd",
        str(args.max_usd),
    ]
    with path.open("w") as stream:
        subprocess.run(
            command,
            cwd=workspace,
            env=terminal_environment(),
            stdin=subprocess.DEVNULL,
            stdout=stream,
            stderr=subprocess.DEVNULL,
            check=False,
            timeout=args.timeout,
        )
    print(f"finished {path.name}", flush=True)


def run(args: argparse.Namespace) -> None:
    args.out.mkdir(parents=True, exist_ok=True)
    tasks = [
        task
        for task in load_tasks(args.tasks)
        if not args.only or task.name in args.only
    ]
    workspaces: list[tuple[str, Path]] = args.workspace
    # Conditions sit next to each other and take turns going first, so none
    # of them systematically runs with a warmer prompt cache.
    jobs = [
        (task, *workspaces[(position + repeat) % len(workspaces)], repeat)
        for repeat in range(1, args.repeats + 1)
        for task in tasks
        for position in range(len(workspaces))
    ]
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        futures = [pool.submit(run_one, args, *job) for job in jobs]
        for future in futures:
            future.result()
    args.baseline = workspaces[0][0]
    report(args)


def parse_run(path: Path, task: Task, condition: str) -> Run | None:
    events = read_events(path)
    result = final_result(events)
    if result is None:
        return None
    usage = list(result.get("modelUsage", {}).values())
    tool_uses = [
        block
        for event in events
        if event.get("type") == "assistant"
        for block in event["message"]["content"]
        if block.get("type") == "tool_use"
    ]
    monolit_calls = [
        block
        for block in tool_uses
        if str(block["input"].get("command", "")).startswith("monolit")
    ]
    # Uncached input plus cache writes: what the session newly pulled in.
    new = sum(
        model["inputTokens"] + model["cacheCreationInputTokens"] for model in usage
    )
    answer = str(result.get("result") or "").lower()
    found = [text for text in task.expect if text.lower() in answer]
    return Run(
        task=task.name,
        condition=condition,
        values={
            # Everything the model read across all its turns, cached or not.
            "context": new + sum(model["cacheReadInputTokens"] for model in usage),
            "new": new,
            "output": sum(model["outputTokens"] for model in usage),
            "cost": sum(model["costUSD"] for model in usage),
            "turns": result.get("num_turns", 0),
            "tools": len(tool_uses),
            "secs": result.get("duration_ms", 0) / 1000,
        },
        monolit_calls=len(monolit_calls),
        denied=len(result.get("permission_denials", [])),
        score=len(found) / len(task.expect),
    )


def collect(args: argparse.Namespace) -> list[Run]:
    runs = []
    for task in load_tasks(args.tasks):
        for path in sorted(args.out.glob(f"{task.name}.*.*.jsonl")):
            condition = path.name.split(".")[-3]
            parsed = parse_run(path, task, condition)
            if parsed is not None:
                runs.append(parsed)
    return runs


def mean(values: list[float]) -> float:
    return statistics.fmean(values) if values else 0.0


def report(args: argparse.Namespace) -> None:
    runs = collect(args)
    if not runs:
        print("no finished runs yet")
        return
    found = sorted({run.condition for run in runs})
    baseline = args.baseline if args.baseline in found else found[0]
    conditions = [baseline] + [
        condition for condition in found if condition != baseline
    ]
    tasks = list(dict.fromkeys(run.task for run in runs))

    print(
        f"{'task':<16}{'condition':<10}{'runs':>5}"
        + "".join(f"{label:>15}" for _, label, _ in METRICS)
        + f"{'monolit':>9}{'correct':>9}"
    )
    totals: dict[str, dict[str, float]] = {condition: {} for condition in conditions}
    for task in tasks:
        for condition in conditions:
            cell = [
                run for run in runs if run.task == task and run.condition == condition
            ]
            if not cell:
                continue
            row = {
                key: mean([run.values[key] for run in cell]) for key, _, _ in METRICS
            }
            row["score"] = mean([run.score for run in cell])
            for key, value in row.items():
                totals[condition][key] = totals[condition].get(key, 0.0) + value
            print(
                f"{task:<16}{condition:<10}{len(cell):>5}"
                + "".join(f"{form.format(row[key]):>15}" for key, _, form in METRICS)
                + f"{mean([run.monolit_calls for run in cell]):>9.1f}{row['score']:>9.0%}"
            )

    print(
        f"\nsummed over {len(tasks)} tasks (mean of the repeats), relative to {baseline}:"
    )
    print(f"{'':<16}" + "".join(f"{condition:>24}" for condition in conditions))
    for key, label, form in METRICS:
        cells = []
        for condition in conditions:
            value, base = (
                totals[condition].get(key, 0.0),
                totals[baseline].get(key, 0.0),
            )
            versus = (
                f" ({(value - base) / base:+.0%})"
                if base and condition != baseline
                else ""
            )
            cells.append(f"{form.format(value) + versus:>24}")
        print(f"{label:<16}" + "".join(cells))
    scores = [
        f"{totals[condition].get('score', 0.0) / len(tasks):>24.0%}"
        for condition in conditions
    ]
    print(f"{'correct':<16}" + "".join(scores))
    denied = sum(run.denied for run in runs)
    if denied:
        print(f"\n{denied} tool calls were denied by the read-only allowlist")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("run", "report"):
        command = commands.add_parser(name)
        command.add_argument(
            "--tasks", type=Path, required=True, help="TOML file of tasks"
        )
        command.add_argument(
            "--out", type=Path, required=True, help="directory for results"
        )
    commands.choices["report"].add_argument(
        "--baseline", default="plain", help="condition the others are compared with"
    )
    runner = commands.choices["run"]
    runner.add_argument(
        "--workspace",
        type=named_workspace,
        action="append",
        required=True,
        metavar="NAME=DIR",
        help="a copy of the workspace to test; give the baseline first",
    )
    runner.add_argument("--model", default="opus")
    runner.add_argument("--effort", default="high")
    runner.add_argument("--repeats", type=int, default=3)
    runner.add_argument("--jobs", type=int, default=3, help="sessions to run at once")
    runner.add_argument(
        "--max-usd", type=float, default=3.0, help="spending cap per session"
    )
    runner.add_argument(
        "--timeout",
        type=int,
        default=1800,
        help="seconds before a session is abandoned",
    )
    runner.add_argument("--only", nargs="*", help="run only the named tasks")
    args = parser.parse_args()
    run(args) if args.command == "run" else report(args)


if __name__ == "__main__":
    main()
