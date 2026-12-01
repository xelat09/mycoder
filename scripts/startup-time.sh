#!/bin/sh
# Startup timing (cold start → first render). Budget: ~80% of Zed (docs/ARCHITECTURE §8 / CLAUDE.md performance budget).
# With MYCODER_STARTUP_LOG=1, the app prints `startup_ms=<n>` to stdout on the first render.
# Usage: scripts/startup-time.sh [runs=5]
set -eu
cd "$(dirname "$0")/.."

RUNS="${1:-5}"
BIN=./target/release/mycoder
PROBE=/tmp/mycoder-startup-probe.txt

echo "Building the release binary..."
cargo build --release -p mycoder >/dev/null 2>&1
printf 'mycoder startup probe\n%s\n' "$(seq 1 200 | tr '\n' ' ')" > "$PROBE"

run_once() {
  log=$(mktemp)
  MYCODER_STARTUP_LOG=1 "$BIN" "$PROBE" >"$log" 2>/dev/null &
  pid=$!
  # Wait for the first-render log line (up to ~10s)
  waited=0
  while [ "$waited" -lt 400 ]; do
    if grep -q startup_ms "$log" 2>/dev/null; then break; fi
    sleep 0.025
    waited=$((waited + 1))
  done
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  grep -o 'startup_ms=[0-9.]*' "$log" 2>/dev/null | head -1 | cut -d= -f2
  rm -f "$log"
}

echo "Startup time (cold start → first render, ${RUNS} runs):"
total=0
count=0
for run in $(seq 1 "$RUNS"); do
  ms=$(run_once)
  if [ -n "${ms:-}" ]; then
    printf '  run %s: %s ms\n' "$run" "$ms"
    total=$(awk -v t="$total" -v m="$ms" 'BEGIN { print t + m }')
    count=$((count + 1))
  else
    printf '  run %s: (measurement failed)\n' "$run"
  fi
done

if [ "$count" -gt 0 ]; then
  awk -v t="$total" -v c="$count" 'BEGIN { printf "Average: %.1f ms (%d/%d runs succeeded)\n", t / c, c, '"$RUNS"' }'
fi
