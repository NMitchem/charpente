#!/usr/bin/env python3
"""`cargo test --workspace --no-fail-fast`, with the test binaries running side by side.

    scripts/test.py                   the whole suite
    scripts/test.py -p charpente      any `cargo test` arguments, `--` included
    scripts/test.py --part 2/4        one of four parts that together are the suite (CI)
    scripts/test.py --cores 4         as if this machine had four cores

`cargo test` runs one test binary at a time, and most of the slow ones spend their time in a
single long test on a single core. This script runs that same cargo command, but sets cargo's
`runner` so that each test binary is noted down instead of started. It then starts them itself,
longest first, with the arguments, directory and environment cargo gave each one. Doctests are
not noted down: cargo runs them during its own pass.

A run is green only if cargo's pass succeeded, every binary cargo announced was started, and
each one exited 0 AND printed its result line. That is stricter than `cargo test`, which passes
a binary that calls `exit(0)` halfway. Each binary's output is printed whole when it ends, so
`grep -c "^test result: ok"` counts what it counts in a `cargo test` log.

Exit codes: 0 green, 101 a failure, 2 usage, 130 interrupted.
"""
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import time

# Seconds, and cores kept busy, for each binary worth scheduling with care. Anything not named
# counts as (1, 1). A stale entry costs time, never coverage. The seconds are the longer of two
# figures: the median of eight CI runs (2026-12-02 to 12-21), and the time the binary takes in
# this script with the others beside it on 12 cores (2026-12-23), where trybuild, intents and
# verdict take two to three times what they take alone. The cores are CPU time over elapsed
# time, from this script's own report. ALONE takes the whole machine: those tests judge real
# elapsed time.
ALONE = 10_000
COST = {
    "charpente-cli::demo": (121, 4),
    "charpente-macros::trybuild": (111, 1),
    "charpente-cli::new": (109, 4),
    "charpente::replication": (71, 2),
    "charpente::intents": (60, 1),
    "charpente-cli::verdict": (57, 2),
    "charpente::archive": (55, 2),
    "charpente::clock": (51, 2),
    "charpente::auth": (44, 1),
    "charpente-cli::cli": (32, 2),
    "charpente-sim::drive": (22, 2),
    "charpente-cli::charpente": (20, 2),
    "edge-harness::unopenable_store": (13, 2),
    "charpente::outbound": (11, 1),
    "charpente-sim::determinism": (10, 1),
    "charpente-cli::restore": (8, 1),
    "invoicing::sim": (8, 8),
    "bench-harness::phase_trace": (7, ALONE),
    "charpente-cli::repro_meta": (6, 1),
    "charpente-cli::genclient": (6, 1),
    "charpente::realtime": (6, 2),
    "charpente::kernel": (6, 3),
    "merge-fixture::sim": (5, 2),
    "bench-harness::bench_harness": (1, ALONE),
    "bench-harness::harness": (1, ALONE),
}

COLOUR = re.compile(r"\x1b\[[0-9;]*m")
RESULT = re.compile(r"^(?:test|sim) result: ", re.M)
START_OR_RESULT = re.compile(r"^(?:running \d+ tests?$|test result: )", re.M)
COUNTS = re.compile(
    r"^(?:test|sim) result: [\w ]+\. (\d+) passed; (\d+) failed(?:; (\d+) ignored)?", re.M
)


def note_down(folder, argv):
    """The `runner` half: cargo starts this in place of each test binary."""
    if os.path.basename(argv[0]).startswith("rust_out"):  # a doctest
        os.execv(argv[0], argv)
    note = {"argv": argv, "cwd": os.getcwd(), "env": dict(os.environ)}
    with open(os.path.join(folder, os.path.basename(argv[0])), "x") as f:
        json.dump(note, f)


def ask_cargo(cargo_args, folder):
    """Builds, runs the doctests, and returns cargo's exit code and the binaries it announced."""
    host = re.search(r"^host: (\S+)", subprocess.check_output(["rustc", "-vV"], text=True), re.M)[1]
    variable = f"CARGO_TARGET_{host.upper().replace('-', '_')}_RUNNER"
    env = dict(os.environ)
    own_runner = env.pop(variable, None)
    runner = json.dumps([sys.executable, os.path.abspath(__file__), "--note-down", folder])
    split = cargo_args.index("--") if "--" in cargo_args else len(cargo_args)
    command = ["cargo", "test", *cargo_args[:split], "--no-fail-fast"]
    command += ["--config", f"target.{host}.runner={runner}", *cargo_args[split:]]
    cargo = subprocess.Popen(command, env=env, stderr=subprocess.PIPE, text=True)
    announced = {}
    try:
        for line in cargo.stderr:
            plain = COLOUR.sub("", line).rstrip()
            running = re.match(r"\s+Running (.+) \((.+)\)$", plain)
            if running:
                announced[os.path.basename(running[2])] = plain
            else:
                print(line, end="", file=sys.stderr, flush=True)
        code = cargo.wait()
    except KeyboardInterrupt:
        cargo.terminate()
        sys.exit(130)

    jobs = []
    for name in os.listdir(folder):
        with open(os.path.join(folder, name)) as f:
            job = json.load(f)
        # The tests see the runner the caller set, and run under it, as they do under cargo.
        if own_runner is not None:
            job["env"][variable] = own_runner
            job["argv"] = own_runner.split() + job["argv"]
        job["title"] = announced.pop(name, None)
        if job["title"] is None:
            sys.exit(f"test.py: cargo started {name} without announcing it; fix note_down's rule")
        job["name"] = f"{job['env']['CARGO_PKG_NAME']}::{name.rsplit('-', 1)[0]}"
        # Its source tells a package's lib from its main.rs. Cargo's hash would too, but may
        # differ between machines, and the CI parts must agree on the order.
        job["key"] = (job["name"], job["title"].rsplit(" (", 1)[0].split("Running ")[1])
        job["seconds"], job["cores"] = COST.get(job["name"], (1, 1))
        jobs.append(job)
    if announced and code == 0:
        sys.exit(f"test.py: cargo announced {sorted(announced)} but never started them")
    jobs.sort(key=lambda job: (-job["seconds"], job["key"]))
    return code, jobs


def split_in_parts(jobs, parts):
    """Longest first, each into the part with the least work so far. It depends on nothing but
    the list and COST, so every CI job computes the same split."""
    assert len({job["key"] for job in jobs}) == len(jobs)
    split = [[] for _ in range(parts)]
    for job in jobs:
        min(split, key=lambda part: sum(j["seconds"] for j in part)).append(job)
    assert sorted(j["key"] for part in split for j in part) == sorted(j["key"] for j in jobs)
    return split


def cut_short(output):
    """Whether a run in `output` started and printed no result. One result line is not enough: a
    test that runs a cargo test of its own prints that one's lines among the binary's."""
    unfinished = 0
    for line in START_OR_RESULT.findall(output):
        unfinished = unfinished + 1 if line.startswith("running") else max(0, unfinished - 1)
    return unfinished > 0 or not RESULT.search(output)


def finish(job, status, usage):
    job["took"] = time.monotonic() - job["started"]
    job["cpu"] = usage.ru_utime + usage.ru_stime
    job["log"].seek(0)
    output = job["log"].read().decode(errors="replace")
    job["log"].close()
    if os.WIFSIGNALED(status):
        job["problem"] = f"killed by {signal.Signals(os.WTERMSIG(status)).name}"
    elif os.WEXITSTATUS(status) != 0:
        job["problem"] = f"exit code {os.WEXITSTATUS(status)}"
    elif cut_short(output):
        job["problem"] = "exited 0 without printing its result line, so its tests did not all run"
    # The last one: a test that runs a cargo test of its own prints that one's line first.
    job["counts"] = [tuple(int(n or 0) for n in c) for c in COUNTS.findall(output)[-1:]]
    print(f"{job['title']}\n{output}", flush=True)


def run(jobs, cores):
    waiting, running, free = list(jobs), {}, cores
    try:
        while waiting or running:
            job = next((j for j in waiting if min(j["cores"], cores) <= free), None)
            if job:
                waiting.remove(job)
                job["log"] = tempfile.TemporaryFile()
                job["started"] = time.monotonic()
                try:
                    process = subprocess.Popen(
                        job["argv"], cwd=job["cwd"], env=job["env"],
                        stdout=job["log"], stderr=subprocess.STDOUT,
                    )
                except OSError as error:
                    job["problem"] = f"never started: {error}"
                    continue
                running[process.pid] = (job, process)
                free -= min(job["cores"], cores)
                continue
            pid, status, usage = os.wait4(-1, 0)
            job, process = running.pop(pid)
            process.returncode = status  # reaped here, so Popen must not wait for it again
            free += min(job["cores"], cores)
            finish(job, status, usage)
    except KeyboardInterrupt:
        for job, process in running.values():
            process.terminate()
            job["problem"] = "interrupted while running"
            job["log"].seek(0)
            print(f"{job['title']}\n{job['log'].read().decode(errors='replace')}")
        for job in waiting:
            job["problem"] = "interrupted before it started"
        return False
    return True


def main(args):
    began = time.monotonic()
    cores, part, parts = os.cpu_count(), 1, 1
    try:
        while args and args[0] in ("--cores", "--part"):
            if args[0] == "--cores":
                cores = int(args[1])
            else:
                part, parts = map(int, args[1].split("/"))
            args = args[2:]
        assert cores >= 1 and 1 <= part <= parts
    except (AssertionError, IndexError, ValueError):
        print(__doc__, file=sys.stderr)
        return 2
    signal.signal(signal.SIGTERM, signal.default_int_handler)

    with tempfile.TemporaryDirectory() as folder:
        code, every = ask_cargo(args or ["--workspace"], folder)
    if not every:
        print("test.py: cargo started no test binary", file=sys.stderr)
        return code or 101
    built = time.monotonic()
    jobs = split_in_parts(every, parts)[part - 1]
    completed = run(jobs, cores)

    print("binaries that took a second or more (started at, seconds, cores busy):")
    timed = [job for job in jobs if "took" in job]
    for job in sorted((j for j in timed if j["took"] >= 1), key=lambda job: -job["took"]):
        at = job["started"] - built
        print(f"  {at:6.1f} {job['took']:6.1f} {job['cpu'] / job['took']:5.1f}  {job['name']}")
    passed, failed, ignored = (sum(c[i] for j in timed for c in j["counts"]) for i in range(3))
    of = f" of {len(every)} (part {part} of {parts})" if parts > 1 else ""
    print(
        f"{len(jobs)} test binaries{of}: {passed} passed, {failed} failed, {ignored} ignored. "
        f"Build and doctests {built - began:.0f} s, tests {time.monotonic() - built:.0f} s."
    )
    problems = [job for job in jobs if "problem" in job]
    for job in problems:
        print(f"FAILED {' '.join(job['key'])}: {job['problem']}")
    if code:
        print(f"FAILED cargo's own pass (build and doctests): exit code {code}")
    if not completed:
        return 130
    return 101 if problems or code else 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["--note-down"]:
        note_down(sys.argv[2], sys.argv[3:])
    else:
        sys.exit(main(sys.argv[1:]))
