use searchmate_core::places::{BIN_NAME, is_bin};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Tab {
    pub path: PathBuf,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
}

impl Tab {
    pub fn new(path: PathBuf) -> Tab {
        Tab { path, back: Vec::new(), forward: Vec::new() }
    }

    pub fn title(&self) -> String {
        title(&self.path)
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    pub fn go(&mut self, path: PathBuf) {
        if path != self.path {
            self.back.push(std::mem::replace(&mut self.path, path));
            self.forward.clear();
        }
    }

    pub fn go_back(&mut self) -> bool {
        let Some(p) = self.back.pop() else { return false };
        self.forward.push(std::mem::replace(&mut self.path, p));
        true
    }

    pub fn go_forward(&mut self) -> bool {
        let Some(p) = self.forward.pop() else { return false };
        self.back.push(std::mem::replace(&mut self.path, p));
        true
    }
}

pub fn title(path: &Path) -> String {
    if is_bin(path) {
        return BIN_NAME.to_owned();
    }
    path.file_name().map(|n| n.to_string_lossy().trim_start_matches("phone:").to_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history() {
        let mut t = Tab::new("C:\\".into());
        t.go("C:\\a".into());
        t.go("C:\\a".into());
        t.go("C:\\b".into());
        assert!(t.go_back() && t.path == Path::new("C:\\a"));
        assert!(t.go_back() && t.path == Path::new("C:\\"));
        assert!(!t.go_back());
        assert!(t.go_forward() && t.path == Path::new("C:\\a"));
        t.go("C:\\c".into());
        assert!(!t.go_forward());
        assert_eq!(Tab::new("C:\\".into()).title(), "C:\\");
    }
}
