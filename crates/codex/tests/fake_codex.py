#!/usr/bin/env python3
"""Fake `codex app-server` for tests/fake.rs. Never shipped.

Run through a symlink named `codex` in a per-test directory holding a `fixture` file (the path of
the NDJSON to replay); the client's lines are appended to `in.log` there. The script is never
written at test time, so exec cannot hit "text file busy". A process started with OpenAI as its
model provider (`-c model_provider="openai"`) replays `fixture.openai` instead. A fixture with `restart`
markers has a part for each process that replays it, in order; the last part serves the rest. The
arguments of every `app-server` are appended to `args.log`; `debug models --bundled` prints a catalog.

Walks a fixture in order. An `in` entry blocks until the client sends a line (appended to in.log);
an `out` entry is written to stdout, and a response's `id` is rewritten to the id the client really
used for the matching `in` request. EOF on stdin ends the process with 0, as the real codex does.
`meta` entries: {"sleep": s}, {"wait_for": name} (until the test makes that file next to `in.log`),
{"stderr": text}, {"exit": code}, {"hang": true} (ignore stdin EOF),
{"spawn_bg": true} (start a long `sleep` in this process group and write its pid to `bg.pid`).
Anything else in `meta` (argv, exit_code) is ignored.
"""
import json
import os
import subprocess
import sys
import time

if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.0.0-fake")
    sys.exit(0)

if sys.argv[1:] == ["debug", "models", "--bundled"]:
    print('{"models":[{"slug":"fake"}]}')
    sys.exit(0)

here = os.path.dirname(sys.argv[0])
with open(os.path.join(here, "args.log"), "a") as f:
    f.write(json.dumps(sys.argv[1:]) + "\n")
log = os.path.join(here, "in.log")
name = "fixture.openai" if 'model_provider="openai"' in sys.argv else "fixture"
fixture = open(os.path.join(here, name)).read().strip()
with open(os.path.join(here, "replayed.log"), "a+") as f:
    f.seek(0)
    before = f.read().splitlines().count(fixture)
    f.write(fixture + "\n")
parts = [[]]
for raw in open(fixture):
    if raw.strip():
        entry = json.loads(raw)
        if entry["dir"] == "meta" and "restart" in entry["frame"]:
            parts.append([])
        else:
            parts[-1].append(entry)
idmap = {}


def read():
    line = sys.stdin.readline()
    if not line:
        return None
    with open(log, "a") as f:
        f.write(line)
    return json.loads(line)


for entry in parts[min(before, len(parts) - 1)]:
    d, frame = entry["dir"], entry["frame"]
    if d == "meta":
        if "sleep" in frame:
            time.sleep(frame["sleep"])
        if "wait_for" in frame:
            while not os.path.exists(os.path.join(here, frame["wait_for"])):
                time.sleep(0.01)
        if "stderr" in frame:
            sys.stderr.write(frame["stderr"] + "\n")
            sys.stderr.flush()
        if frame.get("spawn_bg"):
            bg = subprocess.Popen(
                ["sleep", "300"],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            tmp = os.path.join(here, "bg.pid.tmp")
            with open(tmp, "w") as f:
                f.write(str(bg.pid))
            os.replace(tmp, os.path.join(here, "bg.pid"))
        if "exit" in frame:
            sys.exit(frame["exit"])
        if frame.get("hang"):
            while True:
                time.sleep(1)
    elif d == "in":
        got = read()
        if got is None:
            sys.exit(0)
        if "method" in frame and "id" in frame and "id" in got:
            idmap[frame["id"]] = got["id"]
    else:
        if "method" not in frame and frame.get("id") in idmap:
            frame = {**frame, "id": idmap[frame["id"]]}
        sys.stdout.write(json.dumps(frame) + "\n")
        sys.stdout.flush()

while read() is not None:
    pass
