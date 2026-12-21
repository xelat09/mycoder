# Soak memory spike

**Question:** does mycoder's RSS grow without bound during long sessions, or is the
growth a bounded cache?

**Method:** release binary, one GUI process, a probe project of generated Rust files.
`scripts/bench.sh` first showed ~18 MB over 5 minutes. `probe.sh` (this folder) then
sampled `VmRSS` and `/proc/<pid>/smaps_rollup` every 10 s while opening a file every 5 s,
in several modes. LSP runs were mixed except for the no-LSP control. No allocator
profiler was available (`heaptrack`/`valgrind` are not installed).

## Numbers

| Run | Duration | Files / opens | RSS start → end | Anonymous growth | Note |
|---|---|---|---|---|---|
| empty (no opens) | 600 s | 0 | 149.6 → 151.2 MB | +1.5 MB | idle is stable |
| idle (one tab) | 600 s | 1 | 149.9 → 156.4 MB | +4.1 MB | one-time warm-up |
| open, 64 files | 1200 s | 240 opens | 147.6 → 166.6 MB | +17.3 MB | **flat after ~400 s** |
| open, 128 files | 700 s | 140 opens | 151.8 → 188.6 MB | +35.1 MB | scales with distinct files |
| open, no LSP | 300 s | 60 opens | 138.2 → 160.1 MB | +20.3 MB | LSP is not the driver |
| open + close | 360 s | 72 open/close | 147.8 → 163.2 MB | +13.9 MB | closing does not release |
| open then close all | 300 s + 120 s | 60 opens | 151.0 → 169.6 MB | +16.9 MB | no return to start |

The 20-minute run's RSS curve is the decisive evidence: slope `+0.032 MB/s` in the first
half, `+0.0001 MB/s` in the second half. The 128-file run costs about 0.29 MB per
distinct file, i.e. the plateau scales with the number of distinct files, not with time.

## Answer

**A bounded per-file cache, not an unbounded leak.** Base footprint ~140 MB; each
distinct file ever opened adds ~0.3 MB (buffer, highlighter, line-width and highlight
caches, per-tab subscriptions); the total plateaus once the file set has been seen. Idle
memory is stable. The growth is anonymous heap, not file-backed cache.

One policy gap: a closed tab does not release its share, so the footprint tracks the
number of distinct files *ever* opened in the session, not the number open now.

**Confidence:** high on "plateaus, not unbounded" (20-minute flat curve, two file counts,
no-LSP control); medium on the exact owner attribution (sampling only).

## Next action

If the high-water mark matters, add an eviction policy for closed/inactive tabs (drop
highlighter and line caches) and re-run `probe.sh`. Otherwise keep `bench/baseline.json`,
which already fails on same-machine regressions.

**Reproduce:** `spikes/soak-memory/probe.sh --seconds 300 --mode open` (after
`cargo build --release -p mycoder`).
