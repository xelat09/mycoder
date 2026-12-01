//! Micro-benchmarks for the editing core (M13; CI guard for the performance budget).
//! No criterion dependency — direct Instant timing (zero dependencies, run in release).
//! Exceeding the budget exits 1, so CI fails. The budget approximates the editing core's share of the "~80% of Zed" target.
//!
//! Run: `cargo run --release -p editor_core --example bench_editor`

use editor_core::{Buffer, Selection};
use std::time::Instant;

/// (name, measured µs, budget µs).
struct Row(&'static str, u128, u128);

fn main() {
    let mut rows = Vec::new();

    // Insert one character into a 10k-line buffer (core work for one keystroke).
    let base: String = (0..10_000)
        .map(|i| format!("line {i} — \u{3053}\u{3093}\u{306b}\u{3061}\u{306f} world\n"))
        .collect();
    let mut buffer = Buffer::from_str(&base);
    let middle = base.len() / 2;
    buffer.set_selections(vec![Selection::cursor(middle)]);
    let started = Instant::now();
    for _ in 0..100 {
        buffer.insert("x");
    }
    rows.push(Row(
        "insert×100 (10k lines)",
        started.elapsed().as_micros() / 100,
        1_000,
    ));

    // 100 undo/redo operations.
    let started = Instant::now();
    for _ in 0..100 {
        buffer.undo();
    }
    for _ in 0..100 {
        buffer.redo();
    }
    rows.push(Row(
        "undo+redo×100",
        started.elapsed().as_micros() / 200,
        1_000,
    ));

    // snapshot (the cost of a clone, called once per render).
    let started = Instant::now();
    for _ in 0..20 {
        let snapshot = buffer.snapshot();
        std::hint::black_box(snapshot.line_count());
    }
    rows.push(Row(
        "snapshot×20 (10k lines)",
        started.elapsed().as_micros() / 20,
        5_000,
    ));

    // 1000 byte→point conversions (gutter/wrap coordinate calculations).
    let snapshot = buffer.snapshot();
    let started = Instant::now();
    for index in 0..1_000usize {
        let byte = (index * 37) % snapshot.len_bytes();
        std::hint::black_box(snapshot.byte_to_point(snapshot.clip_offset(byte)));
    }
    rows.push(Row(
        "byte_to_point×1000",
        started.elapsed().as_micros() / 1_000,
        500,
    ));

    let mut failed = false;
    println!("editor_core bench (budget = CI guard, µs/op)");
    for Row(name, actual, budget) in &rows {
        let mark = if actual > budget {
            failed = true;
            "FAIL"
        } else {
            "ok"
        };
        println!("  {mark:4} {name:24} {actual:>8} µs (budget {budget} µs)");
    }
    if failed {
        eprintln!("Performance budget exceeded (CLAUDE.md: core share of the ~80% of Zed target)");
        std::process::exit(1);
    }
}
