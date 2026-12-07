#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["pillow"]
# ///
"""Record the README's terminal GIFs from real runs against the fixture repos.

    cargo build --release && uv run docs/demos.py [scene...]

Every command shown is run, in a throwaway workspace that fixtures/make.sh
builds, and its output is drawn as it came. Four things differ from a terminal:
the workspace's path is shown as ~/work, long lines are broken at a space, a
few words are coloured, and the window grows so that nothing scrolls away.
Needs macOS's Menlo font, and cargo for the scene that runs the fixtures' tests.
"""

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

REPO = Path(__file__).resolve().parent.parent
MENLO = "/System/Library/Fonts/Menlo.ttc"

COLS, MIN_ROWS = 104, 24
SCALE = 2
FONT_PX = 15 * SCALE
CELL_W, CELL_H = 9 * SCALE, 22 * SCALE
PAD = 16 * SCALE
BAR = 34 * SCALE
WIDTH = COLS * CELL_W + 2 * PAD

BACKGROUND, BAR_COLOUR, BORDER = "#0b1021", "#111832", "#232b4d"
COLOURS = {
    "out": "#c8cee8",
    "path": "#5eead4",
    "prompt": "#818cf8",
    "typed": "#ffffff",
    "note": "#7d86ad",
    "ok": "#86efac",
    "bad": "#fca5a5",
    "warn": "#fcd34d",
    "hint": "#a5b4fc",
}
FACES = {"typed": 1, "note": 2}

# Colour only: no character of the output is changed.
HIGHLIGHTS = [
    (re.compile(r"\bFAILED\b.*|^error.*"), "bad"),
    (re.compile(r"^== .* ==$|\b\d+ behind [\w/.-]+"), "warn"),
    (re.compile(r"\bpassed\b( already in this state)?|\bup to date\b"), "ok"),
    (re.compile(r"`[^`]+`"), "hint"),
]

SETUP = "cd work && monolit init >/dev/null && monolit sync >/dev/null"


UPSTREAM_MOVES = """
set -e
cd src/work/frontend
printf '\\nexport const VERSION = "2";\\n' >> src/index.ts
git commit -qam 'Export the version'
printf '// reviewed\\n' >> src/api/client.ts
git commit -qam 'Note the review'
git push -q origin main
"""


@dataclass
class Step:
    shown: str
    run: str | None = None
    note: bool = False


def note(text: str) -> Step:
    return Step(f"# {text}", note=True)


def cmd(shown: str, run: str | None = None) -> Step:
    return Step(shown, run or shown)


@dataclass
class Scene:
    steps: list[Step]
    prep: list[str] = field(default_factory=list)


SCENES = {
    "start": Scene(
        [
            note("four ordinary clones, side by side"),
            cmd("ls", run="ls -C"),
            cmd("monolit init"),
            cmd("monolit sync"),
            cmd("monolit deps"),
        ]
    ),
    "map": Scene(
        [
            note("where is it defined, who uses it, and what crosses the boundary?"),
            cmd("monolit find validate"),
            cmd("monolit refs validate_name"),
            cmd("monolit deps --seams"),
        ],
        prep=[SETUP],
    ),
    "test": Scene(
        [
            note("rename a function in the library"),
            cmd("perl -pi -e 's/validate_name/check_name/' shared-lib/src/*.rs"),
            cmd("monolit test --quiet"),
            note(
                "the backend still calls the old name: fix it, and only what changed runs again"
            ),
            cmd("perl -pi -e 's/validate_name/check_name/' backend/src/*.rs"),
            cmd("monolit test --quiet"),
        ],
        prep=[SETUP, "cd work && monolit test --quiet shared-lib >/dev/null"],
    ),
    "next": Scene(
        [
            note("upstream moved while two repos were mid-edit"),
            cmd("monolit sync"),
            cmd("monolit next"),
            cmd("monolit snapshot"),
            cmd("monolit next"),
        ],
        prep=[
            SETUP,
            UPSTREAM_MOVES,
            "printf '\\n// local: show stock levels\\n' >> work/frontend/src/index.ts",
            "printf '// kept in step by monolit\\n' >> work/backend/src/openapi.rs",
        ],
    ),
}


def environment(root: Path, monolit: Path) -> dict[str, str]:
    return os.environ | {
        "PATH": f"{monolit.parent}{os.pathsep}{os.environ['PATH']}",
        "COLUMNS": str(COLS),
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_AUTHOR_NAME": "Demo",
        "GIT_AUTHOR_EMAIL": "demo@example.invalid",
        "GIT_COMMITTER_NAME": "Demo",
        "GIT_COMMITTER_EMAIL": "demo@example.invalid",
        "GIT_AUTHOR_DATE": "2026-06-01T09:00:00Z",
        "GIT_COMMITTER_DATE": "2026-06-01T09:00:00Z",
        "CARGO_HOME": str(root / "cargo"),
        "CARGO_TERM_COLOR": "never",
        "MONOLIT_NOW": "1798797600",
    }


def build_workspace(root: Path, env: dict[str, str]) -> None:
    subprocess.run(
        [REPO / "fixtures/make.sh", root / "src"], check=True, capture_output=True
    )
    (root / "work").mkdir()
    for repo in ["backend", "frontend", "py-client", "shared-lib"]:
        upstream = root / "src/upstream" / f"{repo}.git"
        subprocess.run(
            ["git", "clone", "--quiet", upstream, root / "work" / repo],
            check=True,
            env=env,
        )


Row = list[tuple[str, str]]


class Screen:
    def __init__(self) -> None:
        self.rows: list[Row] = [[]]
        self.fonts = [
            ImageFont.truetype(MENLO, FONT_PX, index=face) for face in range(3)
        ]
        self.shots: list[tuple[list[Row], int, bool]] = []

    def write(self, text: str, style: str) -> None:
        for char in text:
            if char == "\n":
                self.rows.append([])
                continue
            if len(self.rows[-1]) == COLS:
                self.rows.append([])
            self.rows[-1].append((char, style))

    def write_output(self, text: str) -> None:
        for line in text.expandtabs(8).splitlines():
            styles = ["out"] * len(line)
            for pattern, style in HIGHLIGHTS:
                for match in pattern.finditer(line):
                    styles[match.start() : match.end()] = [style] * (
                        match.end() - match.start()
                    )
            cells = list(zip(line, styles, strict=True))
            while len(cells) > COLS:
                # Broken at a space where there is one, as a reader would break it.
                space = next(
                    (at for at in range(COLS, 0, -1) if cells[at][0] == " "), None
                )
                cut = COLS if space is None else space
                self.rows[-1] = cells[:cut]
                self.rows.append([])
                cells = cells[cut:] if space is None else cells[cut + 1 :]
            self.rows[-1] = cells
            self.rows.append([])

    def snap(self, millis: int, cursor: bool = True) -> None:
        self.shots.append(([row[:] for row in self.rows], millis, cursor))

    def draw(self, rows: list[Row], cursor: bool, height: int) -> Image.Image:
        image = Image.new("RGB", (WIDTH, height), BACKGROUND)
        draw = ImageDraw.Draw(image)
        draw.rectangle([0, 0, WIDTH, BAR], fill=BAR_COLOUR)
        draw.line([0, BAR, WIDTH, BAR], fill=BORDER, width=SCALE)
        draw.rectangle([0, 0, WIDTH - 1, height - 1], outline=BORDER, width=SCALE)
        for n, colour in enumerate(["#f87171", "#fcd34d", "#86efac"]):
            x, y, r = PAD + n * 20 * SCALE, BAR // 2, 6 * SCALE
            draw.ellipse([x, y - r, x + 2 * r, y + r], fill=colour)
        draw.text(
            (WIDTH // 2, BAR // 2),
            "~/work",
            font=self.fonts[0],
            fill="#7d86ad",
            anchor="mm",
        )

        for row, cells in enumerate(rows):
            y = BAR + PAD + row * CELL_H
            col = 0
            while col < len(cells):
                style = cells[col][1]
                end = col
                while end < len(cells) and cells[end][1] == style:
                    end += 1
                text = "".join(char for char, _ in cells[col:end])
                font = self.fonts[FACES.get(style, 0)]
                draw.text(
                    (PAD + col * CELL_W, y + 5 * SCALE),
                    text,
                    font=font,
                    fill=COLOURS[style],
                )
                col = end
        if cursor:
            x = PAD + len(rows[-1]) * CELL_W
            y = BAR + PAD + (len(rows) - 1) * CELL_H
            draw.rectangle(
                [x, y + 3 * SCALE, x + CELL_W, y + CELL_H - 2 * SCALE], fill="#818cf8"
            )
        return image

    def prompt(self) -> None:
        self.write("~/work", "path")
        self.write(" $ ", "prompt")

    def type(self, text: str, style: str, at_a_time: int) -> None:
        for start in range(0, len(text), at_a_time):
            self.write(text[start : start + at_a_time], style)
            self.snap(45)

    def save(self, path: Path) -> int:
        height = BAR + max(MIN_ROWS, len(self.rows)) * CELL_H + 2 * PAD
        # The finished screen is also the first frame: it is what shows where images do not play.
        shots = [(self.shots[-1][0], 1500, True), *self.shots]
        # One palette for every frame, taken from a strip of them, so no frame carries its own.
        sample = shots[:: max(1, len(shots) // 12)]
        strip = Image.new("RGB", (WIDTH, height * len(sample)))
        for n, (rows, _, cursor) in enumerate(sample):
            strip.paste(self.draw(rows, cursor, height), (0, n * height))
        palette = strip.quantize(
            colors=96, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE
        )
        frames = [
            self.draw(rows, cursor, height).quantize(
                palette=palette, dither=Image.Dither.NONE
            )
            for rows, _, cursor in shots
        ]
        frames[0].save(
            path,
            save_all=True,
            append_images=frames[1:],
            duration=[millis for _, millis, _ in shots],
            loop=0,
            disposal=1,
        )
        return len(frames)


def record(name: str, scene: Scene, monolit: Path, out: Path) -> None:
    # The same place every time: its path is in the fixtures' commits, and so in the hashes shown.
    root = Path(tempfile.gettempdir()).resolve() / "monolit-demo" / name
    shutil.rmtree(root, ignore_errors=True)
    root.mkdir(parents=True)
    env = environment(root, monolit)
    try:
        build_workspace(root, env)
        for line in scene.prep:
            subprocess.run(["sh", "-c", line], cwd=root, env=env, check=True)
        screen = Screen()
        for step in scene.steps:
            screen.prompt()
            screen.snap(500)
            screen.type(
                step.shown, "note" if step.note else "typed", 3 if step.note else 2
            )
            screen.snap(700 if step.note else 350)
            screen.write("\n", "out")
            if step.run:
                done = subprocess.run(
                    ["sh", "-c", step.run],
                    cwd=root / "work",
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    text=True,
                    check=False,
                )
                output = done.stdout.replace(str(root / "work"), "~/work").replace(
                    str(root), "~"
                )
                screen.write_output(output)
                screen.snap(min(900 + 60 * output.count("\n"), 2600), cursor=False)
        screen.prompt()
        screen.snap(3000)
        frames = screen.save(out / f"{name}.gif")
        size = (out / f"{name}.gif").stat().st_size
        print(f"{name}.gif: {frames} frames, {size / 1024:.0f} KB")
    finally:
        shutil.rmtree(root, ignore_errors=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "scenes",
        nargs="*",
        help=f"which to record (default: all of {', '.join(SCENES)})",
    )
    parser.add_argument(
        "--monolit",
        default=str(REPO / "target/release/monolit"),
        help="the monolit to record (default: this repo's release build)",
    )
    parser.add_argument("--out", type=Path, default=REPO / "docs/images")
    args = parser.parse_args()

    monolit = shutil.which(args.monolit)
    if monolit is None:
        sys.exit(f"no monolit at {args.monolit}: run `cargo build --release` first")
    unknown = [name for name in args.scenes if name not in SCENES]
    if unknown:
        sys.exit(
            f"no scene called {', '.join(unknown)}; there are: {', '.join(SCENES)}"
        )
    args.out.mkdir(parents=True, exist_ok=True)
    for name in args.scenes or SCENES:
        record(name, SCENES[name], Path(monolit).resolve(), args.out)


if __name__ == "__main__":
    main()
