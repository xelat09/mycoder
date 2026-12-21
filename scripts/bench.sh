#!/bin/sh
# bench.sh - performance baseline harness for mycoder.
#
# Measures three stages against the release binary and compares them with
# bench/baseline.json (machine-aware, relative + absolute tolerances):
#
#   1. STARTUP     cold start -> first render, median of 5 launches after 1 warm-up
#                  (reuses the MYCODER_STARTUP_LOG=1 probe from startup-time.sh).
#   2. IDLE MEMORY one file open, 3 s idle, RSS of the GUI process.
#   3. SOAK        5 minutes in one instance: open a file every 5 s through the
#                  existing CLI/control path, sample RSS every 10 s, report
#                  start/end/max and growth.
#
# Usage:
#   scripts/bench.sh                   # measure and compare with the baseline
#   scripts/bench.sh --save-baseline   # measure and re-record bench/baseline.json
#   scripts/bench.sh --quick           # skip the soak (startup + idle memory only)
#   scripts/bench.sh --no-build        # use the existing release binary
#   scripts/bench.sh --baseline PATH   # compare with another baseline file
#   scripts/bench.sh --soak-seconds N  # shorter soak for experiments (default 300)
#
# Requirements: cargo, python3, and the same display the app needs to start
# (scripts/startup-time.sh needs no more). No other mycoder GUI may be running.
#
# Exit codes: 0 pass (warnings allowed), 1 regression on the same machine,
#             2 usage / setup / measurement error.
#
# See docs/PERF.md for the baseline policy and for what is deliberately not
# measured (interaction latency, input-to-frame, ...).
set -eu
cd "$(dirname "$0")/.."

BIN=./target/release/mycoder
BASELINE=bench/baseline.json
QUICK=0
SAVE=0
NO_BUILD=0
SOAK_SECONDS=300
STARTUP_RUNS=5
OPEN_EVERY=5
SAMPLE_EVERY=10
SOAK_FILES=64

usage() {
  sed -n 's/^# \{0,1\}//; /^Usage:/,/^$/p' "$0" | sed '$d'
}

while [ $# -gt 0 ]; do
  case "$1" in
    --quick) QUICK=1 ;;
    --save-baseline) SAVE=1 ;;
    --no-build) NO_BUILD=1 ;;
    --baseline)
      shift
      [ $# -gt 0 ] || { echo "bench: --baseline needs a path" >&2; exit 2; }
      BASELINE=$1
      ;;
    --baseline=*) BASELINE=${1#*=} ;;
    --soak-seconds)
      shift
      [ $# -gt 0 ] || { echo "bench: --soak-seconds needs a number" >&2; exit 2; }
      SOAK_SECONDS=$1
      ;;
    --soak-seconds=*) SOAK_SECONDS=${1#*=} ;;
    -h|--help) usage; exit 0 ;;
    *) echo "bench: unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

case "$SOAK_SECONDS" in
  ''|*[!0-9]*) echo "bench: --soak-seconds must be a whole number" >&2; exit 2 ;;
esac
[ "$SOAK_SECONDS" -gt 0 ] || { echo "bench: --soak-seconds must be greater than 0" >&2; exit 2; }

for tool in cargo python3; do
  command -v "$tool" >/dev/null 2>&1 || { echo "bench: $tool is required" >&2; exit 2; }
done

WORK=$(mktemp -d "${TMPDIR:-/tmp}/mycoder-bench.XXXXXX")
RESULTS=$WORK/results.tsv
: > "$RESULTS"

STARTUP_PID=
MEMORY_PID=
SOAK_PID=

cleanup() {
  for pid in "$STARTUP_PID" "$MEMORY_PID" "$SOAK_PID"; do
    if [ -n "$pid" ]; then
      kill "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
  done
  STARTUP_PID=
  MEMORY_PID=
  SOAK_PID=
  if [ "${MYCODER_BENCH_KEEP:-0}" = 1 ]; then
    echo "bench: kept working files in $WORK" >&2
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# ---------------------------------------------------------------------------
# Small helpers
# ---------------------------------------------------------------------------

# Append one measured stage value (stage<TAB>value).
record() {
  printf '%s\t%s\n' "$1" "$2" >> "$RESULTS"
}

# Median of the numbers on stdin (one per line), one decimal.
median() {
  sort -n | awk '
    { value[NR] = $1 }
    END {
      if (NR == 0) exit 1
      if (NR % 2 == 1) printf "%.1f\n", value[(NR + 1) / 2]
      else printf "%.1f\n", (value[NR / 2] + value[NR / 2 + 1]) / 2
    }'
}

rss_kb_of() {
  ps -o rss= -p "$1" 2>/dev/null | tr -d ' '
}

kb_to_mb() {
  awk -v kb="$1" 'BEGIN { printf "%.1f", kb / 1024 }'
}

# Same place as crates/paths/src/paths.rs runtime_socket_on() picks.
socket_path() {
  if [ -n "${MYCODER_GUI_SOCK:-}" ]; then
    printf '%s\n' "$MYCODER_GUI_SOCK"
  elif [ -n "${XDG_RUNTIME_DIR:-}" ]; then
    printf '%s\n' "$XDG_RUNTIME_DIR/mycoder/gui.sock"
  else
    printf '%s\n' "$HOME/.mycoder/gui.sock"
  fi
}

# Can we connect to a live control listener at $1? (A stale socket file fails.)
socket_connectable() {
  python3 - "$1" <<'PY'
import socket
import sys

sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
sock.settimeout(1.0)
try:
    sock.connect(sys.argv[1])
except OSError:
    sys.exit(1)
PY
}

# Wait up to $1 seconds until the GUI at pid $2 is listening.
wait_for_socket() {
  wait_deadline=$(( $(date +%s) + $1 ))
  while [ "$(date +%s)" -lt "$wait_deadline" ]; do
    kill -0 "$2" 2>/dev/null || return 1
    if socket_connectable "$SOCK"; then
      return 0
    fi
    sleep 0.5
  done
  return 1
}

# Run a command with a watchdog ($1 = seconds). Output goes to $WORK/cmd.log.
run_with_timeout() {
  timeout_seconds=$1
  shift
  "$@" > "$WORK/cmd.log" 2>&1 &
  timeout_pid=$!
  ( sleep "$timeout_seconds"; kill "$timeout_pid" 2>/dev/null ) &
  watchdog_pid=$!
  timeout_status=0
  wait "$timeout_pid" || timeout_status=$?
  kill "$watchdog_pid" 2>/dev/null || true
  wait "$watchdog_pid" 2>/dev/null || true
  return "$timeout_status"
}

machine_info() {
  HOSTNAME=$(hostname 2>/dev/null || uname -n)
  CPU_CORES=$(getconf _NPROCESSORS_ONLN 2>/dev/null || nproc 2>/dev/null || echo 0)
  KERNEL=$(uname -r)
  ARCH=$(uname -m)
  CPU_MODEL=
  if [ -r /proc/cpuinfo ]; then
    CPU_MODEL=$(awk -F': ' '/^model name/ { print $2; exit }' /proc/cpuinfo)
  elif command -v sysctl >/dev/null 2>&1; then
    CPU_MODEL=$(sysctl -n machdep.cpu.brand_string 2>/dev/null || true)
  fi
  [ -n "$CPU_MODEL" ] || CPU_MODEL=unknown
  export BENCH_HOSTNAME="$HOSTNAME" BENCH_CORES="$CPU_CORES" \
    BENCH_KERNEL="$KERNEL" BENCH_ARCH="$ARCH" BENCH_CPU_MODEL="$CPU_MODEL"
}

check_no_running_gui() {
  SOCK=$(socket_path)
  if socket_connectable "$SOCK"; then
    cat >&2 <<EOF
bench: a mycoder GUI is already running ($SOCK).
Close it first: the benchmark needs its own instance (the database has an
exclusive lock, and the soak would otherwise open tabs in your window).
EOF
    exit 2
  fi
}

build_release() {
  echo "== BUILD: cargo build --release -p mycoder =="
  if ! cargo build --release -p mycoder > "$WORK/build.log" 2>&1; then
    cat "$WORK/build.log" >&2
    echo "bench: release build failed" >&2
    exit 2
  fi
  [ -x "$BIN" ] || { echo "bench: $BIN is missing after the build" >&2; exit 2; }
}

# ---------------------------------------------------------------------------
# Stage 1: STARTUP
# ---------------------------------------------------------------------------

# One launch -> startup_ms on stdout (empty if the probe never fired).
startup_once() {
  startup_log=$WORK/startup.log
  : > "$startup_log"
  MYCODER_STARTUP_LOG=1 MYCODER_NO_UPDATE_CHECK=1 \
    "$BIN" "$WORK/startup-probe.txt" > "$startup_log" 2>/dev/null &
  STARTUP_PID=$!
  waited=0
  while [ "$waited" -lt 400 ]; do
    grep -q startup_ms "$startup_log" 2>/dev/null && break
    sleep 0.025
    waited=$((waited + 1))
  done
  kill "$STARTUP_PID" 2>/dev/null || true
  wait "$STARTUP_PID" 2>/dev/null || true
  STARTUP_PID=
  grep -o 'startup_ms=[0-9.]*' "$startup_log" 2>/dev/null | head -1 | cut -d= -f2
}

measure_startup() {
  echo "== STARTUP: cold start -> first render, median of $STARTUP_RUNS launches (after 1 warm-up) =="
  printf 'mycoder startup probe\n%s\n' "$(seq 1 200 | tr '\n' ' ')" > "$WORK/startup-probe.txt"

  # Warm-up: prime the page cache, then discard the number.
  startup_once >/dev/null || true

  : > "$WORK/startup-values"
  run=0
  while [ "$run" -lt "$STARTUP_RUNS" ]; do
    run=$((run + 1))
    ms=$(startup_once || true)
    if [ -z "$ms" ]; then
      echo "  run $run: measurement failed (no startup_ms line)" >&2
      exit 2
    fi
    printf '  run %s: %s ms\n' "$run" "$ms"
    printf '%s\n' "$ms" >> "$WORK/startup-values"
  done

  startup_median=$(median < "$WORK/startup-values")
  echo "  median: $startup_median ms"
  record startup_ms "$startup_median"
}

# ---------------------------------------------------------------------------
# Stage 2: IDLE MEMORY
# ---------------------------------------------------------------------------

measure_idle_memory() {
  echo "== IDLE MEMORY: one file open, 3 s idle, RSS =="
  printf 'fn main() {\n    println!("hello");\n}\n' > "$WORK/memory-probe.rs"
  MYCODER_NO_UPDATE_CHECK=1 "$BIN" "$WORK/memory-probe.rs" >/dev/null 2>&1 &
  MEMORY_PID=$!
  sleep 3
  idle_kb=
  if kill -0 "$MEMORY_PID" 2>/dev/null; then
    idle_kb=$(rss_kb_of "$MEMORY_PID")
  fi
  kill "$MEMORY_PID" 2>/dev/null || true
  wait "$MEMORY_PID" 2>/dev/null || true
  MEMORY_PID=
  if [ -z "$idle_kb" ]; then
    echo "  measurement failed (the GUI exited before RSS could be read)" >&2
    exit 2
  fi
  idle_mb=$(kb_to_mb "$idle_kb")
  echo "  idle RSS: $idle_mb MB"
  record idle_rss_mb "$idle_mb"
}

# ---------------------------------------------------------------------------
# Stage 3: SOAK
# ---------------------------------------------------------------------------

generate_soak_project() {
  soak_project=$WORK/soak-project
  mkdir -p "$soak_project"
  file_index=0
  while [ "$file_index" -lt "$SOAK_FILES" ]; do
    file_index=$((file_index + 1))
    {
      printf '// soak probe file %02d\n' "$file_index"
      line_index=0
      while [ "$line_index" -lt 40 ]; do
        line_index=$((line_index + 1))
        printf 'fn soak_%02d_%02d() -> u32 { %d }\n' "$file_index" "$line_index" "$line_index"
      done
    } > "$(printf '%s/soak_%02d.rs' "$soak_project" "$file_index")"
  done
}

# Open one file in the running GUI through `mycoder cli` (the control path).
open_file() {
  if ! socket_connectable "$SOCK"; then
    echo "  ! control socket is gone; stopping file opens" >&2
    return 1
  fi
  run_with_timeout 20 "$BIN" cli "$1" || true
  if grep -q 'started mycoder' "$WORK/cmd.log" 2>/dev/null; then
    echo "  ! the CLI could not reach the GUI and spawned a new instance; stopping file opens" >&2
    return 1
  fi
  if grep -q 'opened in the running mycoder' "$WORK/cmd.log" 2>/dev/null \
    || grep -q 'brought the running mycoder to the front' "$WORK/cmd.log" 2>/dev/null; then
    return 0
  fi
  echo "  ! open failed: $(head -2 "$WORK/cmd.log" 2>/dev/null | tr '\n' ' ')" >&2
  return 1
}

measure_soak() {
  echo "== SOAK: ${SOAK_SECONDS}s, open a file every ${OPEN_EVERY}s, sample RSS every ${SAMPLE_EVERY}s =="
  generate_soak_project
  MYCODER_NO_UPDATE_CHECK=1 "$BIN" "$soak_project" > "$WORK/soak-gui.log" 2>&1 &
  SOAK_PID=$!

  if ! wait_for_socket 20 "$SOAK_PID"; then
    echo "  the GUI did not open its control socket" >&2
    tail -n 10 "$WORK/soak-gui.log" >&2 || true
    exit 2
  fi
  sleep 2

  if ! kill -0 "$SOAK_PID" 2>/dev/null; then
    echo "  the GUI exited before the soak started" >&2
    tail -n 10 "$WORK/soak-gui.log" >&2 || true
    exit 2
  fi

  start_kb=$(rss_kb_of "$SOAK_PID")
  if [ -z "$start_kb" ]; then
    echo "  could not read the starting RSS" >&2
    exit 2
  fi
  max_kb=$start_kb
  opened=0
  attempts=0

  soak_start=$(date +%s)
  deadline=$((soak_start + SOAK_SECONDS))
  next_open=$((soak_start + OPEN_EVERY))
  next_sample=$((soak_start + SAMPLE_EVERY))
  echo "  t=0s start RSS $(kb_to_mb "$start_kb") MB"

  while :; do
    now=$(date +%s)
    [ "$now" -ge "$deadline" ] && break
    sleep 1
    now=$(date +%s)

    if ! kill -0 "$SOAK_PID" 2>/dev/null; then
      echo "  the GUI exited during the soak" >&2
      tail -n 10 "$WORK/soak-gui.log" >&2 || true
      exit 2
    fi

    if [ "$now" -ge "$next_open" ]; then
      attempts=$((attempts + 1))
      file_number=$(( (attempts - 1) % SOAK_FILES + 1 ))
      file=$(printf '%s/soak_%02d.rs' "$soak_project" "$file_number")
      if open_file "$file"; then
        opened=$((opened + 1))
      fi
      next_open=$((now + OPEN_EVERY))
    fi

    if [ "$now" -ge "$next_sample" ]; then
      sample_kb=$(rss_kb_of "$SOAK_PID")
      if [ -n "$sample_kb" ] && [ "$sample_kb" -gt "$max_kb" ]; then
        max_kb=$sample_kb
      fi
      echo "  t=$((now - soak_start))s RSS $(kb_to_mb "${sample_kb:-0}") MB (opens: $opened ok / $attempts)"
      next_sample=$((now + SAMPLE_EVERY))
    fi
  done

  end_kb=$(rss_kb_of "$SOAK_PID")
  if [ -z "$end_kb" ]; then
    echo "  could not read the ending RSS" >&2
    exit 2
  fi
  [ "$end_kb" -gt "$max_kb" ] && max_kb=$end_kb

  kill "$SOAK_PID" 2>/dev/null || true
  wait "$SOAK_PID" 2>/dev/null || true
  SOAK_PID=

  if [ "$opened" -eq 0 ]; then
    echo "  no file was opened during the soak" >&2
    exit 2
  fi

  growth_kb=$((end_kb - start_kb))
  echo "  soak start:  $(kb_to_mb "$start_kb") MB"
  echo "  soak end:    $(kb_to_mb "$end_kb") MB"
  echo "  soak max:    $(kb_to_mb "$max_kb") MB"
  echo "  soak growth: $(kb_to_mb "$growth_kb") MB over ${SOAK_SECONDS}s ($opened files opened)"
  record soak_start_rss_mb "$(kb_to_mb "$start_kb")"
  record soak_end_rss_mb "$(kb_to_mb "$end_kb")"
  record soak_max_rss_mb "$(kb_to_mb "$max_kb")"
  record soak_growth_mb "$(kb_to_mb "$growth_kb")"
  record soak_opens "$opened"
}

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------

print_results() {
  echo
  echo "== MEASURED =="
  awk -F'\t' '{ printf "  %-20s %s\n", $1, $2 }' "$RESULTS"
}

# Save or compare the baseline. Both modes share the same reader; the JSON is
# written by python3 so the shell never parses it.
baseline_tool() {
  BENCH_MODE=$1 \
  BENCH_SOAK_SECONDS=$SOAK_SECONDS \
  BENCH_QUICK=$QUICK \
  python3 - "$BASELINE" "$RESULTS" <<'PY'
import datetime
import json
import os
import sys

baseline_path, results_path = sys.argv[1], sys.argv[2]
mode = os.environ["BENCH_MODE"]
quick = os.environ.get("BENCH_QUICK") == "1"
soak_seconds = int(os.environ.get("BENCH_SOAK_SECONDS", "0") or 0)

# Default policy per stage: (relative, absolute). A stage is out of tolerance
# only when it exceeds BOTH: allowed = max(base * (1 + relative), base + absolute).
DEFAULT_TOLERANCES = {
    "startup_ms": (0.15, 25.0),
    "idle_rss_mb": (0.10, 20.0),
    "soak_start_rss_mb": (0.10, 20.0),
    "soak_end_rss_mb": (0.10, 40.0),
    "soak_max_rss_mb": (0.10, 40.0),
    "soak_growth_mb": (0.40, 20.0),
}
SOAK_STAGES = [key for key in DEFAULT_TOLERANCES if key.startswith("soak_")]


def read_results(path):
    values = {}
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.rstrip("\n")
            if not line:
                continue
            key, _, value = line.partition("\t")
            if key in DEFAULT_TOLERANCES:
                values[key] = float(value)
    return values


def load_baseline(path):
    try:
        with open(path, encoding="utf-8") as handle:
            data = json.load(handle)
    except FileNotFoundError:
        return None
    except (OSError, ValueError) as error:
        print("bench: cannot read %s: %s" % (path, error), file=sys.stderr)
        return None
    return data if isinstance(data, dict) else None


def current_machine():
    return {
        "hostname": os.environ.get("BENCH_HOSTNAME", "unknown"),
        "kernel": os.environ.get("BENCH_KERNEL", "unknown"),
        "cpu_cores": int(os.environ.get("BENCH_CORES", "0") or 0),
        "arch": os.environ.get("BENCH_ARCH", "unknown"),
        "cpu_model": os.environ.get("BENCH_CPU_MODEL", "unknown"),
    }


def tolerance_for(key, tolerances):
    entry = tolerances.get(key)
    if isinstance(entry, dict):
        return float(entry.get("relative", 0)), float(entry.get("absolute", 0))
    return DEFAULT_TOLERANCES.get(key, (0.15, 0.0))


def fmt(value):
    return "-" if value is None else "%.1f" % value


values = read_results(results_path)
machine = current_machine()

if mode == "save":
    old = load_baseline(baseline_path)
    old_stages = (old or {}).get("stages") or {}
    old_machine = (old or {}).get("machine") or {}

    saved = dict(values)
    # --quick must not destroy the soak budget of a matching baseline.
    if soak_seconds and old_stages and not any(key in saved for key in SOAK_STAGES):
        same_machine = old_machine.get("hostname") == machine["hostname"] \
            and old_machine.get("kernel") == machine["kernel"]
        old_seconds = (old or {}).get("soak_seconds")
        if same_machine and old_seconds == soak_seconds:
            for key in SOAK_STAGES:
                if key in old_stages:
                    saved[key] = old_stages[key]
            print("  note: --quick kept the soak values from the previous baseline")
        else:
            print("  warning: dropping soak values from the previous baseline (machine or soak length changed)")

    tolerances = {}
    old_tolerances = (old or {}).get("tolerances") or {}
    for key in DEFAULT_TOLERANCES:
        relative, absolute = tolerance_for(key, old_tolerances)
        if key not in old_tolerances:
            relative, absolute = DEFAULT_TOLERANCES[key]
        tolerances[key] = {"relative": relative, "absolute": absolute}

    data = {
        "version": 1,
        "recorded_at": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "soak_seconds": soak_seconds if any(key in saved for key in SOAK_STAGES) else None,
        "machine": machine,
        "tolerances": tolerances,
        "stages": saved,
    }
    os.makedirs(os.path.dirname(baseline_path) or ".", exist_ok=True)
    with open(baseline_path, "w", encoding="utf-8") as handle:
        json.dump(data, handle, indent=2, sort_keys=True)
        handle.write("\n")

    print("== BASELINE SAVED: %s ==" % baseline_path)
    print("  machine: %s (%s cores, kernel %s, %s)" % (
        machine["hostname"], machine["cpu_cores"], machine["kernel"], machine["arch"]))
    for key in DEFAULT_TOLERANCES:
        if key not in saved:
            continue
        note = ""
        if key in old_stages:
            previous = float(old_stages[key])
            if saved[key] > previous:
                note = "  (higher - verify this is not a regression)"
            elif saved[key] < previous:
                note = "  (lower - budget tightened, check it is stable)"
            print("  %-20s %s -> %s%s" % (key, fmt(previous), fmt(saved[key]), note))
        else:
            print("  %-20s %s" % (key, fmt(saved[key])))
    sys.exit(0)

# --- compare ---------------------------------------------------------------
baseline = load_baseline(baseline_path)
if baseline is None:
    print("bench: no readable baseline at %s" % baseline_path, file=sys.stderr)
    print("       record one first: scripts/bench.sh --save-baseline", file=sys.stderr)
    sys.exit(2)

stages = baseline.get("stages") or {}
tolerances = baseline.get("tolerances") or {}
base_machine = baseline.get("machine") or {}
base_seconds = baseline.get("soak_seconds")

same_host = base_machine.get("hostname") == machine["hostname"]
same_env = (
    same_host
    and base_machine.get("kernel") == machine["kernel"]
    and int(base_machine.get("cpu_cores") or 0) == machine["cpu_cores"]
)

print("== BASELINE COMPARISON ==")
print("  baseline: %s" % baseline_path)
print("  recorded: %s on %s (%s cores, kernel %s)" % (
    baseline.get("recorded_at", "?"),
    base_machine.get("hostname", "?"),
    base_machine.get("cpu_cores", "?"),
    base_machine.get("kernel", "?")))
if not same_host:
    print("  WARN: different machine (%s -> %s): regressions are warnings only" % (
        base_machine.get("hostname", "?"), machine["hostname"]))
elif not same_env:
    print("  WARN: kernel or CPU count changed since the baseline: regressions are warnings only")
else:
    print("  machine: same as baseline")

print("  %-20s %10s %10s %10s %9s  %s" % (
    "stage", "baseline", "current", "allowed", "delta", "status"))

failures = 0
warnings = 0
skips = 0
for key in DEFAULT_TOLERANCES:
    base = stages.get(key)
    current = values.get(key)
    base = None if base is None else float(base)

    if current is None:
        skips += 1
        status = "skipped (--quick)" if quick and key.startswith("soak_") else "not measured"
        print("  %-20s %10s %10s %10s %9s  %s" % (
            key, fmt(base), "-", "-", "-", status))
        continue
    if base is None:
        skips += 1
        print("  %-20s %10s %10s %10s %9s  %s" % (
            key, "-", fmt(current), "-", "-", "new (not in baseline)"))
        continue
    if key.startswith("soak_") and base_seconds and base_seconds != soak_seconds:
        skips += 1
        print("  %-20s %10s %10s %10s %9s  %s" % (
            key, fmt(base), fmt(current), "-", "-",
            "skip (baseline soak %ss != %ss)" % (base_seconds, soak_seconds)))
        continue

    relative, absolute = tolerance_for(key, tolerances)
    allowed = max(base * (1 + relative), base + absolute)
    delta = "-" if base == 0 else "%+.0f%%" % ((current - base) / base * 100)

    if current > allowed:
        if same_env:
            status = "FAIL"
            failures += 1
        else:
            status = "WARN"
            warnings += 1
    else:
        status = "ok"
    print("  %-20s %10s %10s %10s %9s  %s" % (
        key, fmt(base), fmt(current), fmt(allowed), delta, status))

print("  policy: out of tolerance only above max(base*(1+rel), base+abs); tolerances in %s" % baseline_path)
skipped = "" if skips == 0 else " (%d stage(s) skipped)" % skips
if failures:
    print("  result: FAIL - %d stage(s) regressed on this machine%s" % (failures, skipped))
    sys.exit(1)
if warnings:
    print("  result: WARN - %d stage(s) over tolerance, but not on the baseline machine%s" % (warnings, skipped))
    sys.exit(0)
print("  result: PASS%s" % skipped)
PY
}

machine_info
check_no_running_gui
if [ "$NO_BUILD" -eq 1 ]; then
  echo "== BUILD: skipped (--no-build), using $BIN =="
  [ -x "$BIN" ] || { echo "bench: $BIN is missing (build it first)" >&2; exit 2; }
else
  build_release
fi
measure_startup
measure_idle_memory
if [ "$QUICK" -eq 1 ]; then
  echo "== SOAK: skipped (--quick) =="
else
  measure_soak
fi
print_results

status=0
if [ "$SAVE" -eq 1 ]; then
  baseline_tool save || status=$?
else
  baseline_tool compare || status=$?
fi
exit "$status"
