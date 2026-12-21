use super::*;

// ── Performance measurement (ignored in normal test runs; run with
// `cargo test -p editor_core --release -- --ignored --nocapture`) ──

#[test]
#[ignore = "for performance measurement"]
fn bench_insert_and_undo_throughput() {
    use std::time::Instant;
    let operations = 100_000;
    let mut buffer = Buffer::new();

    let start = Instant::now();
    for _ in 0..operations {
        buffer.insert("x");
    }
    let insert_elapsed = start.elapsed();

    let start = Instant::now();
    for _ in 0..operations {
        buffer.undo();
    }
    let undo_elapsed = start.elapsed();

    eprintln!(
        "insert: {:.0} ops/s ({:.1}ms/{} runs) / undo: {:.0} ops/s ({:.1}ms)",
        operations as f64 / insert_elapsed.as_secs_f64(),
        insert_elapsed.as_secs_f64() * 1000.0,
        operations,
        operations as f64 / undo_elapsed.as_secs_f64(),
        undo_elapsed.as_secs_f64() * 1000.0,
    );
    assert_eq!(buffer.text(), "");
}

#[test]
#[ignore = "for performance measurement"]
fn bench_edit_on_large_buffer() {
    use std::time::Instant;
    let line = "The quick brown fox jumps over the lazy dog ※€ mix.\n";
    let text = line.repeat(15_000); // ~1MB+
    let mut buffer = Buffer::from_str(&text);
    let len = buffer.len_bytes();
    buffer.set_selections(vec![Selection::cursor(len / 2)]);

    let cycles = 10_000;
    let start = Instant::now();
    for _ in 0..cycles {
        buffer.insert("※");
        buffer.delete_backward();
    }
    let elapsed = start.elapsed();

    eprintln!(
        "large buffer ({} bytes): {:.0} edit-cycles/s ({:.1}ms/{} runs)",
        len,
        cycles as f64 / elapsed.as_secs_f64(),
        elapsed.as_secs_f64() * 1000.0,
        cycles,
    );
}
