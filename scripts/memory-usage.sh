#!/bin/sh
# Measure idle memory (M13 · terminal-stack-2026 §4 "weapons for the layer bought with RAM").
# Open one file with the release binary, wait idle for a few seconds, then read RSS.
# Usage: scripts/memory-usage.sh [wait seconds=6]
set -eu
cd "$(dirname "$0")/.."

WAIT="${1:-6}"
BIN=./target/release/mycoder
PROBE=/tmp/mycoder-memory-probe.rs
[ -x "$BIN" ] || { echo "First run: cargo build --release -p mycoder"; exit 1; }
printf 'fn main() {\n    println!("hello");\n}\n' > "$PROBE"

MYCODER_NO_UPDATE_CHECK=1 "$BIN" "$PROBE" >/dev/null 2>&1 &
PID=$!
sleep "$WAIT"
RSS_KB=$(ps -o rss= -p "$PID" | tr -d ' ')
kill "$PID" 2>/dev/null || true
echo "idle RSS: $((RSS_KB / 1024)) MB (after ${WAIT}s, with ${PROBE} displayed)"
