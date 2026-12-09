//! Dev tool: dumps the contents of the hot_exit table (`cargo run -p storage --example dump_hot_exit -- <db>`).
fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("Usage: dump_hot_exit <db path>");
    let storage =
        storage::Storage::open(std::path::Path::new(&path)).expect("Could not open the DB");
    let rows = storage.load_hot_exit_all().expect("Could not read");
    println!("{} rows", rows.len());
    for (scope, path, content) in rows {
        let head: String = content.chars().take(60).collect();
        println!("[{scope}] {} :: {head}", path.display());
    }
}
