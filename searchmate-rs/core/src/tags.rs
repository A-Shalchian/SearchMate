use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const COLORS: u8 = 6;

/// Color tags by path. They live in our own file and never touch the tagged files.
#[derive(Default, Debug, PartialEq, Clone)]
pub struct Tags(HashMap<PathBuf, u8>);

impl Tags {
    pub fn parse(text: &str) -> Tags {
        let one = |line: &str| {
            let (color, path) = line.split_once(' ')?;
            color.parse().ok().filter(|c| (1..=COLORS).contains(c)).map(|c| (PathBuf::from(path), c))
        };
        Tags(text.lines().filter_map(one).collect())
    }

    pub fn to_text(&self) -> String {
        let mut lines: Vec<String> = self.0.iter().map(|(path, color)| format!("{color} {}\n", path.display())).collect();
        lines.sort();
        lines.concat()
    }

    pub fn get(&self, path: &Path) -> u8 {
        self.0.get(path).copied().unwrap_or(0)
    }

    /// 0 removes the tag.
    pub fn set(&mut self, path: PathBuf, color: u8) {
        if color == 0 {
            self.0.remove(&path);
        } else {
            self.0.insert(path, color);
        }
    }

    pub fn with(&self, color: u8) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = self.0.iter().filter(|(_, c)| **c == color).map(|(p, _)| p.clone()).collect();
        found.sort();
        found
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Tags follow a file or folder that was moved or renamed, and everything inside it.
    pub fn moved(&mut self, pairs: &[(PathBuf, PathBuf)]) -> bool {
        let mut new = Vec::new();
        self.0.retain(|path, color| {
            let to = pairs.iter().find_map(|(from, to)| {
                let rest = path.strip_prefix(from).ok()?;
                Some(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) })
            });
            match to {
                Some(to) => {
                    new.push((to, *color));
                    false
                }
                None => true,
            }
        });
        let any = !new.is_empty();
        self.0.extend(new);
        any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_follow_moves() {
        let mut tags = Tags::parse("1 C:\\a\\x y.txt\n3 C:\\ab\n9 C:\\bad\njunk\n");
        assert_eq!(tags.get(Path::new("C:\\a\\x y.txt")), 1);
        assert_eq!(tags.get(Path::new("C:\\bad")), 0);
        assert!(tags.moved(&[("C:\\a".into(), "D:\\b".into())]));
        assert_eq!(tags.with(1), [PathBuf::from("D:\\b\\x y.txt")]);
        assert_eq!(tags.get(Path::new("C:\\ab")), 3);
        assert!(!tags.moved(&[("C:\\zzz".into(), "D:\\b".into())]));
        assert_eq!(Tags::parse(&tags.to_text()), tags);
        tags.set("C:\\ab".into(), 0);
        assert!(tags.with(3).is_empty());
    }
}
