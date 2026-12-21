# Performance baseline

`scripts/bench.sh` measures three performance stages of the release binary and
compares them with a recorded baseline (`bench/baseline.json`). It guards
against performance regressions: a change that makes startup or memory worse
should be visible before it ships, not after.

The harness is POSIX `sh` plus `python3` (used only to read and write the JSON
baseline). It builds the release binary by default.

## Stages

### 1. STARTUP

Cold start → first render, in milliseconds. The script builds
`target/release/mycoder`, launches it once with a probe file as a warm-up
(discarded), then launches it five more times and records the **median**. The
number comes from the existing `MYCODER_STARTUP_LOG=1` probe: the app prints
`startup_ms=<n>` on the first render, the same probe
[`startup-time.sh`](../scripts/startup-time.sh) uses.

### 2. IDLE MEMORY

One file open, three seconds idle, then the RSS of the GUI process (MB). This is
the same shape as [`memory-usage.sh`](../scripts/memory-usage.sh) and answers
"what does an empty window with one file cost?".

### 3. SOAK (5 minutes)

One GUI instance is launched with a probe project (64 small Rust files). For
five minutes the harness opens a different file every 5 seconds through the
existing CLI/control path (`mycoder cli <path>` → the GUI's control socket, the
same path `mycodercli` uses), and samples RSS every 10 seconds. It reports:

- **start** – RSS after the window is up and idle for 2 s,
- **end** – RSS at the deadline,
- **max** – the highest sample (catches peaks between opens),
- **growth** – `end - start`, the accumulation over the soak.

This catches per-tab/per-document leaks that a single idle sample misses. The
soak needs no display beyond what the app already needs to start.

## Running

```sh
scripts/bench.sh                  # measure and compare with bench/baseline.json
scripts/bench.sh --save-baseline  # measure and re-record bench/baseline.json
scripts/bench.sh --quick          # skip the soak (startup + idle memory only)
scripts/bench.sh --baseline FILE  # compare with another baseline
scripts/bench.sh --no-build       # use the existing release binary
scripts/bench.sh --soak-seconds N # shorter soak for experiments (default 300)
```

Requirements and good practice:

- No other mycoder GUI may be running: the database has an exclusive lock and
  the soak must open files in *its own* instance. The script refuses to start
  otherwise.
- The same display the app needs to start (no more than
  `startup-time.sh` already needs).
- An idle machine. Startup is tens of milliseconds, so a busy machine moves it
  by more than a real regression would. Run it twice before believing a FAIL.
- The first launch after a build is the warm-up; the release binary and probe
  file are in the page cache afterwards, so the numbers are warm-cache numbers.

Exit codes: `0` pass (warnings allowed), `1` regression on the baseline
machine, `2` usage/setup/measurement error.

## Baseline policy

`bench/baseline.json` is a **budget**, not a snapshot of the last run. It stores
the stage values, the tolerances, and machine info (hostname, kernel, CPU cores,
architecture, CPU model).

- **Machine-aware.** A baseline is only enforced on the machine that recorded
  it. Same hostname, kernel and CPU count → a stage over tolerance is a FAIL
  (exit 1). A different machine, kernel or CPU count → the same numbers are
  reported as WARN and never fail the run. A laptop baseline must not fail CI on
  another machine.
- **Relative and absolute tolerances.** A stage is out of tolerance only when
  it exceeds **both**:

  ```text
  allowed = max(baseline * (1 + relative), baseline + absolute)
  ```

  The absolute floor keeps a 5 ms startup wiggle from failing a 40 ms baseline;
  the relative term keeps a 1 MB wiggle from failing a 200 MB RSS baseline.
  Requiring both means noise must be large in both senses before it counts.
  Tolerances live in the JSON next to the values they apply to.
- **Never silently lower a budget.** The baseline is rewritten only by an
  explicit `--save-baseline`; a passing run never tightens it. Every save prints
  `old → new` for each stage and marks values that went **higher** (possible
  regression being blessed) and **lower** (budget tightened, confirm it is
  stable). `--quick` keeps the previous soak values when the machine and soak
  length match instead of dropping them. Do not hand-edit values down to make a
  run pass; re-record deliberately, on an idle machine, and only when the new
  number is the one you mean to defend.

## What is NOT measured

- **Interaction latency / input-to-frame**: keystroke → paint, click → response,
  scroll smoothness, frame rate or jank. The soak counts file opens but does not
  time them.
- **Feature latency**: LSP, agent/ACP turns, search, save-to-disk, project
  switching. Only startup, idle RSS and soak RSS are covered.
- **Long-session memory**: the soak is five minutes with small files; it does
  not model hours of editing, huge files, terminals or an agent session.
- **Cold-disk startup**: after the warm-up everything is in the page cache.
- **Power, GPU or rendering quality.**
