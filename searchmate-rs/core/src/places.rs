use std::path::{Path, PathBuf};
use windows_registry::CURRENT_USER;

/// Stands for the Recycle Bin, which has no folder of its own.
pub const BIN: &str = "shell:RecycleBinFolder";
pub const BIN_NAME: &str = "Recycle Bin";

pub fn is_bin(path: &Path) -> bool {
    path == Path::new(BIN)
}

/// Desktop, Documents, Downloads, Pictures, Music and Videos, with their names.
pub fn folders() -> Vec<(&'static str, PathBuf)> {
    let home = dirs::home_dir().unwrap_or_default();
    let unused = !onedrive_in_use();
    [
        ("Desktop", dirs::desktop_dir()),
        ("Documents", dirs::document_dir()),
        ("Downloads", dirs::download_dir()),
        ("Pictures", dirs::picture_dir()),
        ("Music", dirs::audio_dir()),
        ("Videos", dirs::video_dir()),
    ]
    .into_iter()
    .filter_map(|(name, path)| Some((name, path?)))
    .map(|(name, path)| (name, if unused { outside_onedrive(&path, &home).unwrap_or(path) } else { path }))
    .collect()
}

/// Whether this is a folder of a OneDrive that nobody is signed in to.
pub fn is_left_over(path: &Path) -> bool {
    dirs::home_dir().is_some_and(|home| outside_onedrive(path, &home).is_some()) && !onedrive_in_use()
}

/// Windows keeps pointing Documents into OneDrive after OneDrive is gone.
fn outside_onedrive(path: &Path, home: &Path) -> Option<PathBuf> {
    let mut parts = path.strip_prefix(home).ok()?.components();
    let first = parts.next()?.as_os_str().to_string_lossy().to_lowercase();
    if first != "onedrive" && !first.starts_with("onedrive - ") {
        return None;
    }
    let local = home.join(parts.as_path());
    local.is_dir().then_some(local)
}

fn onedrive_in_use() -> bool {
    let Ok(accounts) = CURRENT_USER.open("Software\\Microsoft\\OneDrive\\Accounts") else { return false };
    let Ok(names) = accounts.keys() else { return false };
    names.into_iter().any(|name| accounts.open(&name).and_then(|a| a.get_string("UserFolder")).is_ok_and(|f| !f.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_over_onedrive_folders_become_the_plain_ones() {
        let home = std::env::temp_dir().join(format!("searchmate-places-{}", std::process::id()));
        std::fs::create_dir_all(home.join("Documents")).unwrap();
        let find = |p: &str| outside_onedrive(&home.join(p), &home);
        assert_eq!(find("OneDrive\\Documents"), Some(home.join("Documents")));
        assert_eq!(find("OneDrive - School\\Documents"), Some(home.join("Documents")));
        assert_eq!(find("OneDrive\\Pictures"), None, "no plain folder to use");
        assert_eq!(find("Documents"), None);
        assert_eq!(outside_onedrive(Path::new("D:\\OneDrive\\Documents"), &home), None);
        std::fs::remove_dir_all(home).unwrap();
    }
}
