use super::*;

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "mycoder_editor_core_{}_{}.txt",
        tag,
        std::process::id()
    ))
}

mod editing;
mod integrity;
mod lines;
mod performance;
