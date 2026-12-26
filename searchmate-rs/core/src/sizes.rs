use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Total size of everything inside a folder. Links are not followed, so nothing is counted twice.
pub fn folder_size(dir: &Path, cancel: &AtomicBool) -> u64 {
    let Ok(entries) = std::fs::read_dir(crate::fileops::real(dir)) else { return 0 };
    if cancel.load(Relaxed) {
        return 0;
    }
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut total = 0;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            folders.push(entry.path());
        } else if !meta.is_symlink() {
            total += meta.len();
        }
    }
    total + folders.par_iter().map(|dir| folder_size(dir, cancel)).sum::<u64>()
}
