#!/usr/bin/env python3
"""Measure fixed workloads in the desktop application and offscreen renderer."""

import argparse
import datetime
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import time
import uuid


ROOT = Path(__file__).resolve().parents[4]
WORKLOADS = ("simple", "medium", "complex")
BUILD_DIRECTORY = ROOT / "target" / "perf-index"


def cpu_seconds(value):
    days, separator, rest = value.partition("-")
    total = float(days) * 86400 if separator else 0.0
    clock = 0.0
    for part in (rest if separator else value).split(":"):
        clock = clock * 60 + float(part)
    return total + clock


def process_sample(pid):
    started = time.time()
    try:
        result = subprocess.run(
            ["ps", "-p", str(pid), "-o", "time=", "-o", "rss="],
            capture_output=True, text=True, timeout=2, check=True,
        )
        cpu, rss = result.stdout.split()
        return {
            "unix": (started + time.time()) / 2,
            "cpu_seconds": cpu_seconds(cpu),
            "rss_kib": int(rss),
        }
    except (OSError, subprocess.SubprocessError, ValueError):
        return None


def process_load(samples, start, end):
    selected = [
        sample for sample in samples
        if start is not None and end is not None and start <= sample["unix"] <= end
    ]
    rss = max((sample["rss_kib"] for sample in selected), default=None)
    cpu = None
    if len(selected) >= 2:
        duration = selected[-1]["unix"] - selected[0]["unix"]
        used = selected[-1]["cpu_seconds"] - selected[0]["cpu_seconds"]
        if duration > 0 and used >= 0:
            cpu = 100 * used / duration
    return {
        "cpu_percent_one_core": cpu,
        "peak_rss_mib": rss / 1024 if rss is not None else None,
        "process_samples": len(selected),
    }


def stop_child(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)


def measure(mode, workload, repeat, options, output):
    stem = f"{mode}-{workload}-{repeat}"
    result_path = output / f"{stem}.json"
    config_path = output / f"{stem}-config.json"
    config = {
        "workload": workload,
        "output": str(result_path),
        "warmup_seconds": options.warmup,
        "seconds": options.seconds,
        "size": options.size,
        "javascript": options.backend == "javascript",
    }
    config_path.write_text(json.dumps(config), encoding="utf-8")
    binary = BUILD_DIRECTORY / "release"
    command = (
        [str(binary / "hydra"), "--perf-index", str(config_path)]
        if mode == "desktop"
        else [str(binary / "examples" / "compute_perf_index"), str(config_path)]
    )
    samples = []
    report = {"error": None, "statistics": None}
    process = None
    with (output / f"{stem}.log").open("w", encoding="utf-8") as log:
        try:
            process = subprocess.Popen(command, cwd=ROOT, stdout=log, stderr=log)
            deadline = time.monotonic() + options.warmup + options.seconds + 30
            while process.poll() is None:
                if time.monotonic() >= deadline:
                    raise TimeoutError("Measurement exceeded its process deadline")
                sample = process_sample(process.pid)
                if sample is not None:
                    samples.append(sample)
                time.sleep(0.25)
            if result_path.exists():
                report = json.loads(result_path.read_text(encoding="utf-8"))
            if process.returncode != 0:
                report["error"] = f"Process exited with code {process.returncode}; see {stem}.log"
            elif report.get("error") is None and not report.get("statistics"):
                report["error"] = f"No frame statistics; see {stem}.log"
        except (OSError, ValueError, TimeoutError) as error:
            report["error"] = str(error)
        finally:
            if process is not None:
                stop_child(process)
    report["load"] = process_load(
        samples, report.get("measurement_start_unix"), report.get("measurement_end_unix")
    )
    report["process_samples"] = samples
    report["repeat"] = repeat
    return report


def summarize(mode, workload, runs):
    passed = [run for run in runs if not run.get("error") and run.get("statistics")]
    row = {"mode": mode, "workload": workload, "passed": len(passed), "selected": len(runs)}
    for key in ("mean_fps", "median_fps", "p05_fps", "p95_frame_ms"):
        values = [run["statistics"][key] for run in passed]
        row[key] = statistics.median(values) if values else None
    for key in ("cpu_percent_one_core", "peak_rss_mib"):
        values = [run["load"][key] for run in passed if run["load"][key] is not None]
        row[key] = (
            (max(values) if key == "peak_rss_mib" else statistics.median(values))
            if values else None
        )
    row["errors"] = [run["error"] for run in runs if run.get("error")]
    row["runs"] = runs
    return row


def table(rows):
    lines = [
        "| Mode | Script | Runs | Mean FPS | Median FPS | Low 5% FPS | Frame p95 (ms) | CPU % (one core) | Peak RSS (MiB) |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for row in rows:
        values = [
            "Desktop paint" if row["mode"] == "desktop" else "Offscreen throughput",
            row["workload"], f'{row["passed"]}/{row["selected"]}',
        ]
        for key in ("mean_fps", "median_fps", "p05_fps", "p95_frame_ms",
                    "cpu_percent_one_core", "peak_rss_mib"):
            value = row[key]
            values.append(f"{value:.2f}" if value is not None else "N/A")
        lines.append("| " + " | ".join(values) + " |")
    return "\n".join(lines)


def command_text(command):
    result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True, check=True)
    return result.stdout.strip()


def self_test():
    assert cpu_seconds("1:02.50") == 62.5
    assert cpu_seconds("01:02:03") == 3723
    assert cpu_seconds("2-01:02:03") == 176523
    samples = [
        {"unix": 0, "cpu_seconds": 0, "rss_kib": 999999},
        {"unix": 1, "cpu_seconds": 2, "rss_kib": 1024},
        {"unix": 3, "cpu_seconds": 3, "rss_kib": 2048},
    ]
    load = process_load(samples, 1, 3)
    assert load["cpu_percent_one_core"] == 50
    assert load["peak_rss_mib"] == 2
    assert process_load(samples, None, None)["cpu_percent_one_core"] is None
    success = {
        "error": None,
        "statistics": dict.fromkeys(("mean_fps", "median_fps", "p05_fps", "p95_frame_ms"), 10),
        "load": load,
    }
    row = summarize("desktop", "simple", [success, {"error": "failed"}])
    assert (row["passed"], row["selected"]) == (1, 2)
    assert "1/2" in table([row])
    print("Performance report self-tests passed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=float, default=10)
    parser.add_argument("--warmup", type=float, default=3)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--size", default="1280x720")
    parser.add_argument("--backend", choices=("rhai", "javascript"), default="rhai")
    parser.add_argument("--mode", choices=("both", "desktop", "offscreen"), default="both")
    parser.add_argument("--output", type=Path)
    parser.add_argument("--skip-build", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    options = parser.parse_args()
    if options.self_test:
        self_test()
        return 0
    try:
        options.size = [int(value) for value in options.size.lower().split("x")]
        valid_size = (len(options.size) == 2 and 64 <= options.size[0] <= 1920
                      and 64 <= options.size[1] <= 1080)
    except ValueError:
        valid_size = False
    if not valid_size or not math.isfinite(options.seconds) or not 0.5 <= options.seconds <= 60:
        parser.error("Use 64x64 through 1920x1080 pixels and 0.5-60 measurement seconds")
    if not math.isfinite(options.warmup) or not 0 <= options.warmup <= 30 or not 1 <= options.repeats <= 5:
        parser.error("Use 0-30 warmup seconds and 1-5 repeats")
    if not options.skip_build:
        subprocess.run(
            ["cargo", "build", "--release", "--target-dir", str(BUILD_DIRECTORY),
             "--no-default-features", "--features", "gui,javascript",
             "--bin", "hydra", "--example", "compute_perf_index"],
            cwd=ROOT, check=True, timeout=600,
        )
    suffix = datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    output = (options.output or Path.home() / ".cache" / "hydra-rust" / "perf-index"
              / f"{suffix}-{uuid.uuid4().hex[:8]}").resolve()
    output.mkdir(parents=True, exist_ok=False)
    environment = {
        "revision": command_text(["git", "rev-parse", "HEAD"]),
        "source_status": command_text(["git", "status", "--short"]),
        "rustc": command_text(["rustc", "--version"]),
        "platform": platform.platform(),
        "architecture": platform.machine(),
        "logical_processors": os.cpu_count(),
        "features": ["gui", "javascript"],
        "profile": "release",
    }
    modes = ("desktop", "offscreen") if options.mode == "both" else (options.mode,)
    rows = []
    for workload in WORKLOADS:
        for mode in modes:
            print(f"Measuring {workload}: {mode}", file=sys.stderr, flush=True)
            runs = [measure(mode, workload, repeat, options, output)
                    for repeat in range(1, options.repeats + 1)]
            rows.append(summarize(mode, workload, runs))
    report = {
        "schema_version": 1,
        "environment": environment,
        "settings": {
            "seconds": options.seconds, "warmup_seconds": options.warmup,
            "repeats": options.repeats, "size": options.size, "backend": options.backend,
            "script_sha256": {
                name: hashlib.sha256((Path(__file__).parent / f"{name}.hydra").read_bytes()).hexdigest()
                for name in WORKLOADS
            },
        },
        "rows": rows,
    }
    (output / "report.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    text = table(rows)
    text += "\n\nDesktop FPS counts paint callbacks, not display scanout."
    text += "\nOffscreen throughput waits for graphics completion and excludes the desktop interface."
    text += "\nCPU usage uses one core as 100%; resident memory is not total graphics memory."
    text += "\nRepeat columns use medians, except peak resident memory, which uses the maximum."
    for row in rows:
        for error in row["errors"]:
            text += f"\n{row['mode']}/{row['workload']}: {error}"
    (output / "report.md").write_text(text + "\n", encoding="utf-8")
    print(text)
    print(f"\nReports: {output}")
    return 1 if any(row["errors"] for row in rows) else 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, subprocess.SubprocessError) as error:
        print(f"compute-perf-index: {error}", file=sys.stderr)
        sys.exit(2)
