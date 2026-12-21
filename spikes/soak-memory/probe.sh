#!/bin/sh
# probe.sh - soak memory probe for mycoder (does one thing per run, records numbers).
#
# Runs one release-binary instance on a generated probe project, optionally opens
# a file every N seconds through the same `mycoder cli` control path
# scripts/bench.sh uses, and samples /proc/<pid>/status VmRSS plus
# /proc/<pid>/smaps_rollup every M seconds. At checkpoints it also dumps the top
# mappings from /proc/<pid>/smaps (aggregated by mapping name and individually
# for anonymous mappings) so growth can be classified: anonymous heap vs
# file-backed cache.
#
# Every run gets its own XDG data/config/state/cache dirs and control socket
# (MYCODER_GUI_SOCK), so runs never restore tabs from a previous run and never
# touch the user's profile or database.
#
# Usage:
#   spikes/soak-memory/probe.sh [options]
#
#   --seconds N           soak length (default 900 = 15 min; use 300 for the
#                         same length as scripts/bench.sh)
#   --open-every N        seconds between file opens (default 5, like bench)
#   --sample-every N      seconds between RSS samples (default 10)
#   --checkpoint-every N  seconds between smaps checkpoints (default 120)
#   --mode MODE           open   = open a new file every N s, never close (bench)
#                         repeat = re-open the same file every N s (no new tabs)
#                         idle   = open one file at t=0, then do nothing
#                         empty  = never open a file (project only)
#                         close  = open a file, then close its tab (Ctrl+W)
#   --files N             probe project size (default 64, like bench)
#   --after-close N       after the soak, close all tabs and keep sampling N s
#                         (implies the Close All Tabs chord Ctrl+K Ctrl+W)
#   --close-all-after     close all tabs at the end (no extra sampling unless
#                         --after-close is given)
#   --no-lsp              hide rust-analyzer (temp HOME + minimal PATH)
#   --project DIR         use an existing probe project instead of generating one
#   --binary PATH         binary to run (default ./target/release/mycoder)
#   --out DIR             result directory (default spikes/soak-memory/results/<stamp>)
#   --keep-gui            leave the GUI running at the end (prints the pid)
#   -h | --help
#
# Results: samples.csv (one row per sample), samples.log (same, human readable),
# checkpoints.txt (smaps dumps), summary.txt, gui.log, cli.log.
#
# Requires: python3 (socket wait only), the display the app needs, no other
# mycoder GUI on the same socket. Modes that close tabs also need cc + X11/XTest
# headers (sendkeys.c is compiled on demand).
set -eu
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
REPO_ROOT=$(CDPATH= cd -- "$SCRIPT_DIR/../.." && pwd)
cd "$REPO_ROOT"

BIN=./target/release/mycoder
SECONDS_SOAK=900
OPEN_EVERY=5
SAMPLE_EVERY=10
CHECKPOINT_EVERY=120
MODE=open
FILES=64
AFTER_CLOSE=0
CLOSE_ALL_AFTER=0
KEEP_GUI=0
NO_LSP=0
PROJECT=
OUT=

usage() {
  sed -n 's/^# \{0,1\}//; /^Usage:/,/^$/p' "$0" | sed '$d'
}

while [ $# -gt 0 ]; do
  case "$1" in
    --seconds) shift; SECONDS_SOAK=$1 ;;
    --open-every) shift; OPEN_EVERY=$1 ;;
    --sample-every) shift; SAMPLE_EVERY=$1 ;;
    --checkpoint-every) shift; CHECKPOINT_EVERY=$1 ;;
    --mode) shift; MODE=$1 ;;
    --files) shift; FILES=$1 ;;
    --after-close) shift; AFTER_CLOSE=$1; CLOSE_ALL_AFTER=1 ;;
    --close-all-after) CLOSE_ALL_AFTER=1 ;;
    --no-lsp) NO_LSP=1 ;;
    --project) shift; PROJECT=$1 ;;
    --binary) shift; BIN=$1 ;;
    --out) shift; OUT=$1 ;;
    --keep-gui) KEEP_GUI=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "probe: unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
  shift
done

case "$MODE" in
  open|repeat|idle|empty|close) ;;
  *) echo "probe: --mode must be open, repeat, idle, empty or close" >&2; exit 2 ;;
esac
for value in "$SECONDS_SOAK" "$OPEN_EVERY" "$SAMPLE_EVERY" "$CHECKPOINT_EVERY" "$FILES" "$AFTER_CLOSE"; do
  case "$value" in ''|*[!0-9]*) echo "probe: durations/counts must be whole numbers" >&2; exit 2 ;; esac
done
[ "$SECONDS_SOAK" -gt 0 ] || { echo "probe: --seconds must be > 0" >&2; exit 2; }
[ "$FILES" -gt 0 ] || { echo "probe: --files must be > 0" >&2; exit 2; }
[ -x "$BIN" ] || { echo "probe: $BIN is missing (build it: cargo build --release -p mycoder)" >&2; exit 2; }
command -v python3 >/dev/null 2>&1 || { echo "probe: python3 is required" >&2; exit 2; }

STAMP=$(date +%Y%m%d-%H%M%S)
OUT=${OUT:-$SCRIPT_DIR/results/$STAMP-$MODE}
mkdir -p "$OUT"
WORK=$OUT/work
mkdir -p "$WORK"
SAMPLES=$OUT/samples.csv
LOG=$OUT/samples.log
CHECKPOINTS=$OUT/checkpoints.txt
SUMMARY=$OUT/summary.txt
: > "$SAMPLES"
: > "$LOG"
: > "$CHECKPOINTS"

# Isolate the instance: own profile dirs and own control socket. Without this a
# new GUI restores the previous run's tabs (making a per-tab cache look flat).
export XDG_DATA_HOME=$WORK/xdg/data
export XDG_CONFIG_HOME=$WORK/xdg/config
export XDG_STATE_HOME=$WORK/xdg/state
export XDG_CACHE_HOME=$WORK/xdg/cache
export MYCODER_GUI_SOCK=$WORK/gui.sock
export MYCODER_NO_UPDATE_CHECK=1
mkdir -p "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME"
if [ "$NO_LSP" -eq 1 ]; then
  mkdir -p "$WORK/home"
  export HOME=$WORK/home
  export PATH=/usr/bin:/bin
  echo "probe: LSP hidden (temp HOME, minimal PATH)"
fi

SOCK=$MYCODER_GUI_SOCK
GUI_PID=
SENDKEYS=

cleanup() {
  if [ -n "$GUI_PID" ] && [ "$KEEP_GUI" -eq 0 ]; then
    kill "$GUI_PID" 2>/dev/null || true
    wait "$GUI_PID" 2>/dev/null || true
    GUI_PID=
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# ---------------------------------------------------------------------------
# helpers
# ---------------------------------------------------------------------------

connectable() {
  python3 - "$SOCK" <<'PY'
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

wait_for_socket() {
  deadline=$(( $(date +%s) + $1 ))
  while [ "$(date +%s)" -lt "$deadline" ]; do
    kill -0 "$GUI_PID" 2>/dev/null || return 1
    connectable && return 0
    sleep 0.5
  done
  return 1
}

mb() {
  awk -v kb="$1" 'BEGIN { printf "%.1f", kb / 1024 }'
}

status_kb() { # $1 = field, e.g. VmRSS
  awk -v field="$1" '$1 == field ":" { print $2; exit }' "/proc/$GUI_PID/status" 2>/dev/null || true
}

rollup() { # prints: rss pss pss_anon pss_file pss_shmem shared_clean shared_dirty private_clean private_dirty anonymous swap
  awk '
    /^Rss:/ { rss=$2 }
    /^Pss:/ { pss=$2 }
    /^Pss_Anon:/ { pa=$2 }
    /^Pss_File:/ { pf=$2 }
    /^Pss_Shmem:/ { ps=$2 }
    /^Shared_Clean:/ { sc=$2 }
    /^Shared_Dirty:/ { sd=$2 }
    /^Private_Clean:/ { pc=$2 }
    /^Private_Dirty:/ { pd=$2 }
    /^Anonymous:/ { an=$2 }
    /^Swap:/ { sw=$2 }
    END { printf "%d %d %d %d %d %d %d %d %d %d %d", rss, pss, pa, pf, ps, sc, sd, pc, pd, an, sw }
  ' "/proc/$GUI_PID/smaps_rollup" 2>/dev/null || echo "0 0 0 0 0 0 0 0 0 0 0"
}

children_kb() {
  ps -eo pid=,ppid=,rss= 2>/dev/null | awk -v root="$GUI_PID" '
    { pid[NR]=$1; ppid[NR]=$2; rss[NR]=$3 }
    END {
      keep[root]=1
      changed=1
      while (changed) {
        changed=0
        for (i=1; i<=NR; i++) if (!keep[pid[i]] && keep[ppid[i]]) { keep[pid[i]]=1; changed=1 }
      }
      total=0
      for (i=1; i<=NR; i++) if (pid[i] != root && keep[pid[i]]) total += rss[i]
      print total+0
    }'
}

START_RSS= START_ANON= START_FILE= START_PSS= START_PD= START_SHARED=
END_RSS= END_ANON= END_FILE= END_PSS= END_PD= END_SHARED=
MAX_RSS=0
OPENS=0
OPENED=0
CLOSES=0

sample() { # $1 = phase
  phase=$1
  now=$(date +%s)
  t=$(( now - RUN_START ))
  rss=$(status_kb VmRSS); rss=${rss:-0}
  hwm=$(status_kb VmHWM); hwm=${hwm:-0}
  set -- $(rollup)
  urss=$1 upss=$2 upa=$3 upf=$4 ups=$5 usc=$6 usd=$7 upc=$8 upd=$9 uan=${10} uswap=${11}
  kids=$(children_kb)
  threads=$(awk '/^Threads:/ { print $2; exit }' "/proc/$GUI_PID/status" 2>/dev/null || echo 0)
  mappings=$(grep -c '^[0-9a-f]' "/proc/$GUI_PID/maps" 2>/dev/null || echo 0)
  printf '%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s\n' \
    "$t" "$phase" "$OPENS" "$rss" "$hwm" "$upss" "$upa" "$upf" "$ups" \
    "$usc" "$usd" "$upc" "$upd" "$uan" "$uswap" "$kids" "$threads" "$mappings" >> "$SAMPLES"
  printf 't=%ss %-11s open=%s/%s close=%s rss=%sMB pss=%s anon=%s file=%s priv_dirty=%s children=%sMB threads=%s maps=%s\n' \
    "$t" "$phase" "$OPENED" "$OPENS" "$CLOSES" "$(mb "$rss")" "$(mb "$upss")" \
    "$(mb "$uan")" "$(mb "$upf")" "$(mb "$upd")" "$(mb "$kids")" "$threads" "$mappings" >> "$LOG"
  if [ -z "$START_RSS" ]; then
    START_RSS=$rss START_ANON=$uan START_FILE=$upf START_PSS=$upss START_PD=$upd START_SHARED=$((usc + usd))
  fi
  END_RSS=$rss END_ANON=$uan END_FILE=$upf END_PSS=$upss END_PD=$upd END_SHARED=$((usc + usd))
  if [ "$rss" -gt "$MAX_RSS" ]; then MAX_RSS=$rss; fi
  echo "  t=${t}s $phase rss=$(mb "$rss")MB anon=$(mb "$uan") file=$(mb "$upf")"
}

dump_smaps() { # $1 = label; appends to checkpoints
  {
    echo "== checkpoint $1  t=$(( $(date +%s) - RUN_START ))s =="
    echo "rollup: $(awk '/^(Rss|Pss|Pss_Anon|Pss_File|Pss_Shmem|Shared_Clean|Shared_Dirty|Private_Clean|Private_Dirty|Anonymous|Swap):/ { printf "%s=%s ", $1, $2 }' "/proc/$GUI_PID/smaps_rollup" 2>/dev/null)"
    echo "-- aggregate by mapping name, top 12 by Anonymous (anon rss pss private_dirty name), kB --"
    smaps_aggregate | sort -k1,1nr | head -12
    echo "-- top 12 individual anonymous mappings (anonymous_kb range name), kB --"
    smaps_anon_ranges | sort -k1,1nr | head -12
    echo "-- aggregate by mapping name, top 8 by Rss (rss anon pss private_dirty name), kB --"
    smaps_aggregate | sort -k2,2nr | head -8
    echo "-- child processes --"
    ps -eo pid=,ppid=,rss=,comm= 2>/dev/null | awk -v root="$GUI_PID" '
      { pid[NR]=$1; ppid[NR]=$2; rss[NR]=$3; comm[NR]=$4 }
      END {
        keep[root]=1
        changed=1
        while (changed) {
          changed=0
          for (i=1; i<=NR; i++) if (!keep[pid[i]] && keep[ppid[i]]) { keep[pid[i]]=1; changed=1 }
        }
        for (i=1; i<=NR; i++) if (pid[i] != root && keep[pid[i]]) printf "  pid=%s rss=%sMB %s\n", pid[i], int(rss[i]/1024), comm[i]
      }'
    echo
  } >> "$CHECKPOINTS"
}

smaps_aggregate() {
  awk '
    /^[0-9a-f]+-[0-9a-f]+ / {
      name=$0
      sub(/^[0-9a-f]+-[0-9a-f]+ +[^ ]+ +[^ ]+ +[^ ]+ +[^ ]+ +/, "", name)
      if (name == "") name="(anonymous)"
      next
    }
    /^Rss:/ { rss[name]+=$2 }
    /^Pss:/ { pss[name]+=$2 }
    /^Anonymous:/ { anon[name]+=$2 }
    /^Private_Dirty:/ { pd[name]+=$2 }
    END { for (n in rss) printf "%d\t%d\t%d\t%d\t%s\n", anon[n]+0, rss[n]+0, pss[n]+0, pd[n]+0, n }
  ' "/proc/$GUI_PID/smaps"
}

smaps_anon_ranges() {
  awk '
    /^[0-9a-f]+-[0-9a-f]+ / {
      range=$1
      name=$0
      sub(/^[0-9a-f]+-[0-9a-f]+ +[^ ]+ +[^ ]+ +[^ ]+ +[^ ]+ +/, "", name)
      if (name == "") name="(anonymous)"
      next
    }
    /^Anonymous:/ && $2 > 0 { printf "%d\t%s\t%s\n", $2, range, name }
  ' "/proc/$GUI_PID/smaps"
}

run_cli() {
  if command -v timeout >/dev/null 2>&1; then
    timeout 20 "$BIN" cli "$1" > "$WORK/cli.log" 2>&1 || true
  else
    "$BIN" cli "$1" > "$WORK/cli.log" 2>&1 || true
  fi
}

open_file() {
  run_cli "$1"
  if grep -q 'started mycoder' "$WORK/cli.log" 2>/dev/null; then
    echo "  ! the CLI could not reach the GUI and spawned a new instance; stopping" >&2
    return 1
  fi
  grep -q 'opened in the running mycoder' "$WORK/cli.log" 2>/dev/null && return 0
  grep -q 'brought the running mycoder to the front' "$WORK/cli.log" 2>/dev/null && return 0
  echo "  ! open failed: $(head -2 "$WORK/cli.log" 2>/dev/null | tr '\n' ' ')" >&2
  return 1
}

build_sendkeys() {
  [ -n "$SENDKEYS" ] && return 0
  command -v cc >/dev/null 2>&1 || return 1
  [ -f "$SCRIPT_DIR/sendkeys.c" ] || return 1
  cc -O2 -o "$WORK/sendkeys" "$SCRIPT_DIR/sendkeys.c" -lX11 -lXtst 2>"$WORK/cc.log" || return 1
  SENDKEYS=$WORK/sendkeys
}

close_active_tab() {
  build_sendkeys || { echo "  ! cannot build sendkeys (cc or X11/XTest headers missing)" >&2; return 1; }
  "$SENDKEYS" "$GUI_PID" ctrl+w >/dev/null 2>&1
}

close_all_tabs() {
  build_sendkeys || return 1
  "$SENDKEYS" "$GUI_PID" ctrl+k ctrl+w >/dev/null 2>&1
}

# ---------------------------------------------------------------------------
# probe project + launch
# ---------------------------------------------------------------------------

if [ -z "$PROJECT" ]; then
  PROJECT=$WORK/probe-project
  mkdir -p "$PROJECT"
  index=0
  while [ "$index" -lt "$FILES" ]; do
    index=$((index + 1))
    file=$(printf '%s/probe_%03d.rs' "$PROJECT" "$index")
    {
      printf '// probe file %03d\n' "$index"
      line=0
      while [ "$line" -lt 40 ]; do
        line=$((line + 1))
        printf 'fn probe_%03d_%02d() -> u32 { %d }\n' "$index" "$line" "$line"
      done
    } > "$file"
  done
  echo "probe: generated $FILES files in $PROJECT"
fi

echo "probe: mode=$MODE seconds=$SECONDS_SOAK open_every=$OPEN_EVERY sample_every=$SAMPLE_EVERY files=$FILES"
echo "probe: binary=$BIN"
echo "probe: out=$OUT"

if connectable; then
  echo "probe: a mycoder GUI is already listening on $SOCK; close it first" >&2
  exit 2
fi

"$BIN" "$PROJECT" > "$WORK/gui.log" 2>&1 &
GUI_PID=$!
if ! wait_for_socket 20; then
  echo "probe: the GUI did not open its control socket" >&2
  tail -n 10 "$WORK/gui.log" >&2 || true
  exit 2
fi
sleep 2
kill -0 "$GUI_PID" 2>/dev/null || { echo "probe: the GUI exited before the soak started" >&2; exit 2; }

RUN_START=$(date +%s)
echo "t,phase,opens,rss_kb,hwm_kb,pss_kb,pss_anon_kb,pss_file_kb,pss_shmem_kb,shared_clean_kb,shared_dirty_kb,private_clean_kb,private_dirty_kb,anon_kb,swap_kb,children_kb,threads,mappings" > "$SAMPLES"

sample start
dump_smaps start

if [ "$MODE" = idle ]; then
  OPENS=$((OPENS + 1))
  open_file "$(printf '%s/probe_001.rs' "$PROJECT")" && OPENED=$((OPENED + 1)) || true
  sleep 1
fi

deadline=$(( RUN_START + SECONDS_SOAK ))
next_open=$RUN_START
next_sample=$RUN_START
next_checkpoint=$(( RUN_START + CHECKPOINT_EVERY ))

while :; do
  now=$(date +%s)
  [ "$now" -ge "$deadline" ] && break
  sleep 1
  now=$(date +%s)
  kill -0 "$GUI_PID" 2>/dev/null || { echo "probe: the GUI exited during the soak" >&2; tail -n 10 "$WORK/gui.log" >&2 || true; exit 2; }

  if [ "$now" -ge "$next_open" ] && [ "$MODE" != idle ] && [ "$MODE" != empty ]; then
    OPENS=$((OPENS + 1))
    if [ "$MODE" = repeat ]; then
      file_number=1
    else
      file_number=$(( (OPENS - 1) % FILES + 1 ))
    fi
    file=$(printf '%s/probe_%03d.rs' "$PROJECT" "$file_number")
    if open_file "$file"; then
      OPENED=$((OPENED + 1))
      if [ "$MODE" = close ]; then
        sleep 0.5
        if close_active_tab; then CLOSES=$((CLOSES + 1)); fi
      fi
    fi
    next_open=$((now + OPEN_EVERY))
  fi

  if [ "$now" -ge "$next_sample" ]; then
    sample soak
    next_sample=$((now + SAMPLE_EVERY))
  fi
  if [ "$now" -ge "$next_checkpoint" ]; then
    dump_smaps "soak-$((now - RUN_START))s"
    next_checkpoint=$((now + CHECKPOINT_EVERY))
  fi
done

sample soak-end
dump_smaps end

if [ "$CLOSE_ALL_AFTER" -eq 1 ]; then
  echo "probe: closing all tabs (Ctrl+K Ctrl+W)..."
  if close_all_tabs; then
    CLOSES=$((CLOSES + 1))
  else
    echo "probe: could not send the close chord" >&2
  fi
  close_start=$(date +%s)
  close_deadline=$(( close_start + AFTER_CLOSE ))
  next_sample=$close_start
  next_checkpoint=$close_start
  while [ "$(date +%s)" -lt "$close_deadline" ]; do
    sleep 1
    now=$(date +%s)
    kill -0 "$GUI_PID" 2>/dev/null || break
    if [ "$now" -ge "$next_sample" ]; then
      sample after-close
      next_sample=$((now + SAMPLE_EVERY))
    fi
    if [ "$now" -ge "$next_checkpoint" ]; then
      dump_smaps "after-close-$((now - close_start))s"
      next_checkpoint=$((now + CHECKPOINT_EVERY))
    fi
  done
  sample after-close-end
  dump_smaps after-close-end
fi

{
  echo "mode=$MODE seconds=$SECONDS_SOAK open_every=$OPEN_EVERY files=$FILES no_lsp=$NO_LSP gui_pid=$GUI_PID"
  echo "opens_attempted=$OPENS opens_ok=$OPENED closes_sent=$CLOSES"
  echo "rss_mb start=$(mb "$START_RSS") end=$(mb "$END_RSS") max=$(mb "$MAX_RSS") growth=$(mb $((END_RSS - START_RSS)))"
  echo "anon_mb start=$(mb "$START_ANON") end=$(mb "$END_ANON") growth=$(mb $((END_ANON - START_ANON)))"
  echo "file_mb start=$(mb "$START_FILE") end=$(mb "$END_FILE") growth=$(mb $((END_FILE - START_FILE)))"
  echo "pss_mb start=$(mb "$START_PSS") end=$(mb "$END_PSS") growth=$(mb $((END_PSS - START_PSS)))"
  echo "private_dirty_mb start=$(mb "$START_PD") end=$(mb "$END_PD") growth=$(mb $((END_PD - START_PD)))"
  echo "shared_mb start=$(mb "$START_SHARED") end=$(mb "$END_SHARED") growth=$(mb $((END_SHARED - START_SHARED)))"
} > "$SUMMARY"
cat "$SUMMARY"

if [ "$KEEP_GUI" -eq 1 ]; then
  echo "probe: keeping the GUI (pid $GUI_PID); stop it yourself"
  trap - EXIT
else
  kill "$GUI_PID" 2>/dev/null || true
  wait "$GUI_PID" 2>/dev/null || true
  GUI_PID=
fi
