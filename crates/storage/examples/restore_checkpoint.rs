//! Development tool: write a checkpoint back to real files (`cargo run -p storage --example restore_checkpoint -- <db> <id>`).
fn main() {
    let mut args = std::env::args().skip(1);
    let db = args
        .next()
        .expect("Usage: restore_checkpoint <db> <checkpoint id>");
    let id: i64 = args
        .next()
        .and_then(|value| value.parse().ok())
        .expect("invalid id");
    let storage = storage::Storage::open(std::path::Path::new(&db)).expect("cannot open DB");
    let blobs = storage::default_blobs_dir().expect("blob dir");
    let files = storage
        .load_checkpoint(id, &blobs)
        .expect("cannot read checkpoint");
    for (path, content) in files {
        match content {
            Some(content) => {
                std::fs::write(&path, content).expect("restore failed");
                println!("Restored: {}", path.display());
            }
            None => {
                let _ = std::fs::remove_file(&path);
                println!(
                    "Deleted (did not exist at checkpoint time): {}",
                    path.display()
                );
            }
        }
    }
}
