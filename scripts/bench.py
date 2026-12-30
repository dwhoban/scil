#!/usr/bin/env python3
"""Time how long it takes to list a repository's skills.

Usage: python3 -I scripts/bench.py [--runs N] [--npx N] [--repo owner/repo]

Build first with `cargo build --release`. Each cold run uses one GitHub API request, and so
does each recheck; without GITHUB_TOKEN there are 60 an hour. --npx also times `npx skills`.
"""
import argparse, os, pathlib, re, statistics, subprocess, tempfile, time

parser = argparse.ArgumentParser()
parser.add_argument("--runs", type=int, default=10)
parser.add_argument("--npx", type=int, default=0)
parser.add_argument("--repo", default="cloudposse/atmos")
args = parser.parse_args()
scil = pathlib.Path(__file__).resolve().parent.parent / "target/release/scil"


def timed(command, env=None, cwd=None):
    start = time.perf_counter()
    result = subprocess.run(command, env={**os.environ, **(env or {})}, cwd=cwd, capture_output=True, text=True, stdin=subprocess.DEVNULL)
    elapsed = (time.perf_counter() - start) * 1000
    if result.returncode:
        raise SystemExit(f"{command} failed:\n{result.stderr}")
    return elapsed, result.stderr


def report(name, times):
    print(f"{name:28} median {statistics.median(times):8.0f} ms   min {min(times):.0f}   max {max(times):.0f}   n={len(times)}")


browse = [str(scil), "browse", args.repo, "--json", "--timings"]
cold, listed, recheck, offline = [], [], [], []
with tempfile.TemporaryDirectory() as tmp:
    for run in range(args.runs):
        env = {"SCIL_CACHE_DIR": f"{tmp}/{run}"}
        elapsed, stderr = timed(browse, env)
        cold.append(elapsed)
        listed.append(float(re.search(r"listed ([\d.]+)", stderr)[1]))
    print("cold runs in order:", " ".join(f"{t:.0f}" for t in cold))
    report("cold index", cold)
    report("  names and paths known", listed)
    for _ in range(min(args.runs, 5)):
        recheck.append(timed(browse, env)[0])
    report("reopen, checking for changes", recheck)
    for _ in range(args.runs):
        offline.append(timed([*browse, "--offline"], env)[0])
    report("reopen, no network", offline)
    if args.npx:
        npx = ["npx", "-y", "skills@latest"]
        timed([*npx, "--version"], cwd=tmp)
        command = [*npx, "add", args.repo, "--list"]
        times = [timed(command, {"DO_NOT_TRACK": "1"}, tmp)[0] for _ in range(args.npx)]
        report("npx skills add --list", times)
        print(f"scil is {statistics.median(times) / statistics.median(cold):.0f}x faster")
