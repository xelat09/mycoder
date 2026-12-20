use super::*;

#[test]
fn file_operations_create_rename_duplicate() {
    let dir = std::env::temp_dir().join(format!("mycoder_fileops_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let folder = dir.join("sub");
    create_dir_local(&folder).unwrap();
    assert!(folder.is_dir());
    assert!(create_dir_local(&folder).is_err()); // existing is an error

    let file = folder.join("a.rs");
    create_file_local(&file).unwrap();
    assert!(file.is_file());
    assert!(create_file_local(&file).is_err());

    let renamed = folder.join("b.rs");
    rename_local(&file, &renamed).unwrap();
    assert!(renamed.exists() && !file.exists());
    std::fs::write(&renamed, "x").unwrap();
    let copy1 = duplicate_local(&renamed).unwrap();
    assert_eq!(copy1.file_name().unwrap().to_str().unwrap(), "b copy.rs");
    let copy2 = duplicate_local(&renamed).unwrap();
    assert_eq!(copy2.file_name().unwrap().to_str().unwrap(), "b copy 2.rs");
    // Overwrite refused
    assert!(rename_local(&copy1, &copy2).is_err());

    // Copy from outside (Finder D&D): files and folders recursively; same name refused.
    let inbox = dir.join("inbox");
    create_dir_local(&inbox).unwrap();
    let copied = copy_into_local(&renamed, &inbox).unwrap();
    assert_eq!(copied, inbox.join("b.rs"));
    assert!(copied.is_file() && renamed.is_file()); // source remains (copy, not move)
    assert!(copy_into_local(&renamed, &inbox).is_err()); // same name isn't overwritten
    let copied_dir = copy_into_local(&folder, &inbox).unwrap();
    assert!(copied_dir.join("b.rs").is_file()); // folders are copied with their contents

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn trash_output_parser_reads_the_destination() {
    let original = Path::new("/tmp/a \"quoted\" name.txt");
    let printed =
        "# Moved \"/tmp/a \"quoted\" name.txt\" to \"/Users/me/.Trash/a \"quoted\" name 2.txt\"\n";
    assert_eq!(
        parse_trash_destination(printed, original),
        Some(PathBuf::from("/Users/me/.Trash/a \"quoted\" name 2.txt"))
    );
    // Even with a different original spelling, pick it up at the last ` to `.
    assert_eq!(
        parse_trash_destination(
            "# Moved \"/private/tmp/b.txt\" to \"/Users/me/.Trash/b.txt\"",
            Path::new("/tmp/b.txt")
        ),
        Some(PathBuf::from("/Users/me/.Trash/b.txt"))
    );
    assert_eq!(parse_trash_destination("", original), None);
}
