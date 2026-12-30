---
name: compute-perf-index
description: Measure desktop FPS, offscreen throughput, CPU usage, and memory for simple, medium, and complex workloads. Present a comparison table.
---

# Compute performance index

Measure the standalone application and offscreen renderer using three fixed, authored workloads.
Frames per second (FPS) measures frame rate.
Central processing unit (CPU) usage measures processor load.
Do not modify the engine or scripts to improve results.
Interpret `$ARGUMENTS` as supported runner options, not shell commands.

## Workloads

- Simple: one animated oscillator.
- Medium: an oscillator with rotation, symmetry, and noise modulation.
- Complex: four outputs with modulation, feedback, blending, and a native blur pass.

Use the bundled scripts, not downloaded gallery files.
For example, the complex workload measures feedback without opening a camera.

## Run

Use the repository root.
Keep application windows visible and uncovered during desktop measurements.
Do not run builds, tests, other benchmarks, or agent workloads during measurement.
Do not close or control existing user windows.
The runner closes only windows it starts.
It uses isolated sessions and does not save over the user's session.

Run:

```bash
python3 .github/skills/compute-perf-index/scripts/compute_perf_index.py
```

The runner builds release executables with the `gui,javascript` features.
It uses `target/perf-index`, leaving the normal application executable unchanged.
It disables device features and uses Rhai by default.
Each workload runs in both modes, with three fresh processes per mode.
Each process warms up for three seconds, then measures for ten seconds.
A complete default run takes roughly four minutes, excluding compilation.

Supported options:

- `--backend rhai|javascript`: select the scripting backend.
- `--mode both|desktop|offscreen`: select measurement modes.
- `--size WIDTHxHEIGHT`: set synthesis dimensions, up to 1920-by-1080 pixels.
- `--seconds N`: measure for 0.5-60 seconds per process.
- `--warmup N`: warm up for 0-30 seconds.
- `--repeats N`: use one through five fresh processes.
- `--output PATH`: create a new report directory.
- `--skip-build`: reuse executables only when the user explicitly requests an existing build.

For example, `--backend javascript --seconds 5 --repeats 2` measures JavaScript with two repeats.
Do not silently shorten requested runs or increase limits after failures.
Offscreen measurement currently requires macOS.
Keep unsupported or failed modes in the table instead of discarding them.
Process CPU and memory measurements require the operating system's `ps` command.
Unavailable metrics remain `N/A`; never replace them with zero.

## Interpret measurements

Desktop FPS counts completed background paint callbacks with the normal editor and sidebar visible.
It includes interface updates and display pacing, but does not measure physical display scanout.
The window size uses logical pixels; reports also record physical window dimensions.
Offscreen throughput renders at the same synthesis dimensions without a desktop interface or presentation pacing.
It waits for graphics completion after every frame.
These modes measure different workloads; do not treat their difference as isolated interface overhead.
For example, 120 offscreen frames per second does not prove a 120-frame-per-second desktop display.

Mean FPS divides measured frame count by total measured interval time.
Median FPS inverts the median frame interval.
Low 5% FPS inverts the nearest-rank 95th percentile frame interval.
Frame p95 reports that interval in milliseconds.
Repeat statistics use medians; peak resident memory uses the maximum.
For example, a 20-millisecond p95 frame interval gives a low-5% rate of 50 FPS.

CPU usage divides process CPU time by wall time during the measured phase.
One fully occupied processor core equals 100%; multithreaded processes can exceed 100%.
Resident set size (RSS) measures process memory reported by the operating system, not total graphics memory.
CPU and resident memory use quarter-second samples during the measured phase.
Peak RSS is the largest observed sample, not an exact allocation peak.
For example, 150% CPU means approximately one and a half occupied cores.
Do not invent graphics utilization or a composite score from these metrics.

## Present

Lead with the comparison table:

| Mode | Script | Runs | Mean FPS | Median FPS | Low 5% FPS | Frame p95 (ms) | CPU % (one core) | Peak RSS (MiB) |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Desktop paint | Simple | successful/selected | measured | measured | measured | measured | measured | measured |
| Offscreen throughput | Simple | successful/selected | measured | measured | measured | measured | measured | measured |

Include equivalent rows for medium and complex workloads.
Define resident set size (RSS) once when presenting results.
State backend, resolution, warmup, duration, repeats, build revision, dirty state, and graphics device.
Report failures and missing metrics beside successful-run counts.
Do not claim complete coverage when a repeat fails.
Mention display pacing when desktop FPS remains similar across workloads.
Avoid interpreting small differences as improvements without comparable repeated measurements.

Reports include JavaScript Object Notation (JSON), Markdown, logs, and raw samples.
The runner saves them outside the repository by default.
Give the report directory and summarize the largest workload differences.
Exit code 1 means measurements failed; exit code 2 means setup failed.
Do not publish reports or create commits unless requested.
