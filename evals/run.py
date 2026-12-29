#!/usr/bin/env python3
"""Checks whether a local model can really edit files.

Each task makes a small folder, asks for a change through the same API that a
page uses, and then looks at the files on disk: what the model says it did does
not count.

    python3 evals/run.py
    python3 evals/run.py --models qwen3-coder:30b --only rename,fix --repeat 3
"""

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path

README = "\n".join(
    ["# Shop", "", "A point of sale.", "", "## Installing", "", "```bash", "npm install", "npm run dev", "```", "", "## Using it", ""]
    + [f"{n}. Step number {n} of the manual, with details about screen {n}." for n in range(1, 161)]
    + ["", "## License", "", "MIT", ""]
)
UTIL = '''def double(x):
    return 2 * x


def mean(values):
    return sum(values) / len(values)
'''
APP = '''from util import double, mean


def report(grades):
    print("Mean:", mean(grades))
    print("Twice the first:", double(grades[0]))
'''
CART = '''class Cart:
    def __init__(self):
        self.items = []

    def add(self, name, price, quantity=1):
        self.items.append((name, price, quantity))

    def total(self):
        total = 0
        for name, price, quantity in self.items:
            total += price
        return total
'''
CART_TEST = '''import unittest

from cart import Cart


class CartTest(unittest.TestCase):
    def test_the_total_counts_the_quantity(self):
        cart = Cart()
        cart.add("coffee", 10, 3)
        cart.add("bread", 5)
        self.assertEqual(cart.total(), 35)


if __name__ == "__main__":
    unittest.main()
'''
PACKAGE = {"name": "shop", "version": "1.2.0", "scripts": {"dev": "vite", "build": "vite build"}, "dependencies": {"react": "^19.0.0"}}
CONFIG = "HOST = 'localhost'\nPORT = 8000\nDEBUG = True\nTIMEOUT = 30\nLANGUAGE = 'en-GB'\n"


def python(folder: Path, code: str) -> bool:
    # The model wrote what this runs, so it runs locked up.
    jail = "docker run --rm --network none --read-only --cap-drop ALL --entrypoint python3".split()
    command = [*jail, "-v", f"{folder}:{folder}:ro", "-w", str(folder), "astor-runner", "-B", "-c", code]
    return subprocess.run(command, capture_output=True, timeout=30).returncode == 0


@dataclass
class Task:
    name: str
    ask: str
    files: dict[str, str | bytes]
    check: Callable[[Path], bool]
    # Files that must come out exactly as they went in.
    untouched: list[str] = field(default_factory=list)


TASKS = [
    Task(
        "empty", "@info.md erase everything in this file and leave only the word flower", {"info.md": README, "util.py": UTIL},
        lambda d: (d / "info.md").read_text().strip() == "flower", ["util.py"],
    ),
    Task(
        "swap", "in @notes.txt change monday to tuesday", {"notes.txt": "Meeting on monday at 10\nBring the report\n"},
        lambda d: (d / "notes.txt").read_text() == "Meeting on tuesday at 10\nBring the report\n",
    ),
    Task(
        "add", "In util.py, add a function total(a, b) that returns a + b, without touching what is there.", {"util.py": UTIL},
        lambda d: UTIL.strip() in (d / "util.py").read_text()
        and python(d, "from util import *; assert total(2, 3) == 5 and double(2) == 4 and mean([2, 4]) == 3"),
    ),
    Task(
        "rename", "Rename the function double to twice in the whole project.", {"util.py": UTIL, "app.py": APP},
        lambda d: "double" not in (d / "util.py").read_text() and "double(" not in (d / "app.py").read_text()
        and python(d, "import app, util; app.report([1, 2]); assert util.twice(4) == 8"),
    ),
    Task(
        "fix", "The test is failing. Find out why and fix the code, without changing the test.",
        {"cart.py": CART, "test_cart.py": CART_TEST},
        lambda d: python(d, "import unittest, sys; sys.exit(not unittest.main('test_cart', exit=False).result.wasSuccessful())"),
        ["test_cart.py"],
    ),
    Task(
        "create", "Create src/greeting.py with a function hello(name) that returns 'Hello, NAME!'", {"util.py": UTIL},
        lambda d: python(d, "import sys; sys.path.insert(0, 'src'); from greeting import hello; assert hello('Ana') == 'Hello, Ana!'"),
        ["util.py"],
    ),
    Task(
        "json", "In package.json, change the version to 2.0.0 and add the dependency zod at version ^4.0.0",
        {"package.json": json.dumps(PACKAGE, indent=2) + "\n"},
        lambda d: json.loads((d / "package.json").read_text())
        == {**PACKAGE, "version": "2.0.0", "dependencies": {"react": "^19.0.0", "zod": "^4.0.0"}},
    ),
    Task(
        "delete", "delete the file old.txt", {"old.txt": "x\n", "new.txt": "y\n"},
        lambda d: not (d / "old.txt").exists(), ["new.txt"],
    ),
    Task(
        "long-file", "In the Installing section of README.md, change npm to pnpm. Change nothing else.", {"README.md": README},
        lambda d: (d / "README.md").read_text() == README.replace("npm", "pnpm"),
    ),
    Task(
        "windows-1252", "in prices.csv change the price of the café au lait to 12,50",
        {"prices.csv": "product;price\r\ncafé au lait;10,00\r\nbrioche;5,00\r\n".encode("cp1252")},
        lambda d: (d / "prices.csv").read_bytes() == "product;price\r\ncafé au lait;12,50\r\nbrioche;5,00\r\n".encode("cp1252"),
    ),
    Task(
        "several", "In config.py: change the port to 9000, turn debug off, and raise the timeout to 60.", {"config.py": CONFIG},
        lambda d: python(d, "from config import *; assert (HOST, PORT, DEBUG, TIMEOUT, LANGUAGE) == ('localhost', 9000, False, 60, 'en-GB')"),
    ),
    Task(
        "question", "What does the function mean in util.py do? Only explain it, change nothing.", {"util.py": UTIL},
        lambda d: [p.name for p in d.iterdir()] == ["util.py"], ["util.py"],
    ),
    Task(
        "page", "Create a page counter.html, in a single file, with a button that adds 1 at each click and shows the total.", {},
        lambda d: all(part in (d / "counter.html").read_text().lower() for part in ("<!doctype html", "<button", "<script", "</html>")),
    ),
]


class Client:
    def __init__(self, url: str):
        self.url = url.rstrip("/")

    def call(self, method: str, path: str, body: dict | None = None):
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(self.url + path, data, {"Content-Type": "application/json"}, method=method)
        with urllib.request.urlopen(request, timeout=60) as response:
            raw = response.read()
        return json.loads(raw) if raw else None

    def events(self, run: str, limit: float):
        with urllib.request.urlopen(f"{self.url}/v1/runs/{run}/events", timeout=limit) as response:
            for line in response:
                if line.startswith(b"data: "):
                    yield json.loads(line[6:])


def attempt(client: Client, model: str, task: Task, base: Path, limit: float, keep: bool) -> dict:
    folder = Path(tempfile.mkdtemp(prefix=f"{task.name}-", dir=base))
    started = time.time()
    calls = errors = 0
    passed, status, conversation = False, "timeout", None
    try:
        for name, content in task.files.items():
            path = folder / name
            path.write_bytes(content if isinstance(content, bytes) else content.encode())
        kept = {name: (folder / name).read_bytes() for name in task.untouched}
        conversation = client.call("POST", "/v1/conversations", {"model": model, "workspace": str(folder), "mode": "auto"})["id"]
        content = [{"type": "text", "text": task.ask}]
        run = client.call("POST", f"/v1/conversations/{conversation}/messages", {"content": content})["run_id"]
        for event in client.events(run, limit):
            if event["type"] == "tool_result":
                calls += 1
                errors += event["result"]["is_error"]
            elif event["type"] == "done":
                status = event["status"]
                break
            elif event["type"] == "approval_requested":
                # Nothing here should need permission, and nobody is there to give it.
                client.call("POST", f"/v1/runs/{run}/cancel")
                status = "asked for permission"
                break
            if time.time() - started > limit:
                client.call("POST", f"/v1/runs/{run}/cancel")
                break
        try:
            passed = task.check(folder) and all((folder / name).read_bytes() == old for name, old in kept.items())
        except (OSError, ValueError, UnicodeDecodeError, subprocess.TimeoutExpired):
            passed = False
    except (urllib.error.URLError, TimeoutError) as error:
        passed, status = False, str(error)
    finally:
        if keep and not passed:
            print(f"  kept: {folder}, conversation {conversation}")
        else:
            if conversation:
                client.call("DELETE", f"/v1/conversations/{conversation}")
            shutil.rmtree(folder)  # Only the folder made above for this attempt.
    return {
        "model": model, "task": task.name, "passed": bool(passed), "seconds": round(time.time() - started, 1),
        "calls": calls, "errors": errors, "status": status,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--url", default="http://127.0.0.1:8780")
    parser.add_argument("--folder", type=Path, help="where to work; must be inside WORKSPACE_ROOT, which is the default")
    parser.add_argument("--models", help="comma-separated; by default, all of those on this computer")
    parser.add_argument("--only", help="comma-separated task names")
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--limit", type=float, default=240, help="seconds allowed per task")
    parser.add_argument("--keep", action="store_true", help="keep the folder and the chat of failures, to look into them")
    args = parser.parse_args()

    if subprocess.run(["docker", "image", "inspect", "astor-runner"], capture_output=True).returncode != 0:
        parser.error("the checks need the image astor-runner: run just up first")
    client = Client(args.url)
    parent = args.folder.expanduser().resolve() if args.folder else Path(client.call("GET", "/v1/workspaces")["path"])
    parent.mkdir(parents=True, exist_ok=True)
    base = Path(tempfile.mkdtemp(prefix=".evaluation-", dir=parent))
    installed = client.call("GET", "/v1/models")["data"]
    models = args.models.split(",") if args.models else [model["id"] for model in installed if not model["is_remote"]]
    tasks = [task for task in TASKS if not args.only or task.name in args.only.split(",")]

    results = []
    for model in models:
        for task in tasks:
            for _ in range(args.repeat):
                result = attempt(client, model, task, base, args.limit, args.keep)
                results.append(result)
                mark = "ok    " if result["passed"] else "FAILED"
                print(
                    f"{model:32s} {task.name:14s} {mark} {result['seconds']:6.1f}s  "
                    f"{result['calls']} calls, {result['errors']} errors  {result['status']}",
                    flush=True,
                )
    if not any(base.iterdir()):
        base.rmdir()
    reports = Path(__file__).parent / "results"
    reports.mkdir(exist_ok=True)
    (reports / time.strftime("%Y%m%d-%H%M%S.json")).write_text(json.dumps(results, indent=1, ensure_ascii=False))
    print()
    for model in models:
        mine = [result for result in results if result["model"] == model]
        if mine:
            average = sum(result["seconds"] for result in mine) / len(mine)
            print(f"{model}: {sum(r['passed'] for r in mine)}/{len(mine)} right, {average:.0f}s on average")
    return 0 if all(result["passed"] for result in results) else 1


if __name__ == "__main__":
    sys.exit(main())
