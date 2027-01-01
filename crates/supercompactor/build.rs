//! Gives the crate a digest of its own sources, which names the directory of its cache. So a
//! version that reads transcripts differently never goes on from what another one found.

use std::hash::DefaultHasher;
use std::hash::Hash as _;
use std::hash::Hasher as _;
use std::io;
use std::path::Path;

/// Takes in the Rust files below `directory`, in the order of their names.
fn add(directory: &Path, hasher: &mut DefaultHasher) -> io::Result<()> {
    let mut entries: Vec<_> = directory.read_dir()?.collect::<Result<_, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);

    for path in entries.iter().map(std::fs::DirEntry::path) {
        if path.is_dir() {
            add(&path, hasher)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            path.hash(hasher);
            std::fs::read(&path)?.hash(hasher);
        }
    }

    Ok(())
}

fn main() -> io::Result<()> {
    let mut hasher = DefaultHasher::new();
    add(Path::new("src"), &mut hasher)?;

    println!("cargo::rerun-if-changed=src");
    println!("cargo::rustc-env=SOURCES={:016x}", hasher.finish());

    Ok(())
}
