use crate::fileops::{Report, check_name, rename};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub enum Rule {
    Replace { find: String, with: String },
    Number { base: String, start: usize },
}

pub fn split_name(name: &str, is_dir: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && !is_dir => name.split_at(dot),
        _ => (name, ""),
    }
}

pub fn new_names(items: &[(String, bool)], rule: &Rule) -> Vec<String> {
    let digits = match rule {
        Rule::Number { start, .. } => (start + items.len().saturating_sub(1)).to_string().len(),
        Rule::Replace { .. } => 0,
    };
    let rename_one = |(i, (name, is_dir)): (usize, &(String, bool))| {
        let (stem, ext) = split_name(name, *is_dir);
        match rule {
            Rule::Replace { find, .. } if find.is_empty() => name.clone(),
            Rule::Replace { find, with } => format!("{}{ext}", stem.replace(find.as_str(), with)),
            Rule::Number { base, start } => format!("{base} {:0digits$}{ext}", start + i),
        }
    };
    items.iter().enumerate().map(rename_one).collect()
}

/// The first reason this set of renames can't go ahead, checked before any file is touched.
pub fn problem(pairs: &[(PathBuf, PathBuf)]) -> Option<String> {
    const MOST: usize = 255;
    let sources: HashSet<String> = pairs.iter().map(|(from, _)| key(from)).collect();
    let mut targets = HashSet::new();
    for (_, to) in pairs {
        let name = to.file_name().unwrap_or_default().to_string_lossy();
        if let Err(why) = check_name(&name) {
            return Some(why.to_owned());
        }
        if name.encode_utf16().count() > MOST {
            return Some(format!("{}\u{2026} is too long. A name can have {MOST} characters", name.chars().take(40).collect::<String>()));
        }
        if !targets.insert(key(to)) {
            return Some(format!("Two items would be called {name}"));
        }
        if !sources.contains(&key(to)) && std::fs::symlink_metadata(to).is_ok() {
            return Some(format!("{name} already exists here"));
        }
    }
    None
}

fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

/// Files that swap names (a to b, b to a) first step aside to a temporary name.
pub fn rename_all(pairs: &[(PathBuf, PathBuf)]) -> Report {
    let mut report = Report::default();
    let pairs: Vec<&(PathBuf, PathBuf)> = pairs.iter().filter(|(from, to)| from != to).collect();
    let owned: Vec<(PathBuf, PathBuf)> = pairs.iter().map(|p| (*p).clone()).collect();
    if let Some(why) = problem(&owned) {
        report.failed.push((owned[0].0.clone(), why));
        return report;
    }
    let targets: HashSet<String> = owned.iter().map(|(_, to)| key(to)).collect();
    let mut parked: HashMap<&Path, PathBuf> = HashMap::new();
    for (i, (from, to)) in owned.iter().enumerate() {
        if targets.contains(&key(from)) && key(from) != key(to) {
            let aside = from.with_file_name(format!("~searchmate-{}-{i}", std::process::id()));
            match rename(from, &aside) {
                Ok(()) => drop(parked.insert(from, aside)),
                Err(e) => {
                    report.failed.push((from.clone(), e.to_string()));
                    for (from, aside) in parked {
                        put_back(&aside, from, &mut report);
                    }
                    return report;
                }
            }
        }
    }
    let mut left_behind = Vec::new();
    for (from, to) in &owned {
        let now = parked.get(from.as_path()).unwrap_or(from);
        match rename(now, to) {
            Ok(()) => report.finished.push((from.clone(), to.clone())),
            Err(e) => {
                report.failed.push((from.clone(), e.to_string()));
                left_behind.push((now.clone(), from.clone()));
            }
        }
    }
    for (now, from) in left_behind {
        if now != from {
            give_back(&from, &mut report);
            put_back(&now, &from, &mut report);
        }
    }
    report
}

/// Says which name the item has now if its old one can't be given back.
fn put_back(now: &Path, old: &Path, report: &mut Report) {
    if rename(now, old).is_ok() {
        return;
    }
    let why = format!("It is called {} now", now.file_name().unwrap_or_default().to_string_lossy());
    match report.failed.iter_mut().find(|(path, _)| path == old) {
        Some((_, text)) => *text = format!("{text}. {why}"),
        None => report.failed.push((old.to_owned(), why)),
    }
}

/// Frees an old name that another item took over, by giving that item its own old name back too.
fn give_back(name: &Path, report: &mut Report) {
    let Some(i) = report.finished.iter().position(|(_, to)| key(to) == key(name)) else { return };
    let (from, to) = report.finished.remove(i);
    give_back(&from, report);
    match rename(&to, &from) {
        Ok(()) => report.failed.push((from, "Its new name is still used by an item that could not be renamed".into())),
        Err(_) => report.finished.push((from, to)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_swap_leaves_every_file_with_a_real_name() {
        let root = std::env::temp_dir().join(format!("sm-swap-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| root.join(n));
        [&a, &b, &c, &d].iter().for_each(|p| std::fs::write(p, p.file_name().unwrap().as_encoded_bytes()).unwrap());
        let long = root.join("x".repeat(300));
        assert!(problem(&[(a.clone(), long)]).unwrap().contains("too long"));

        // Nobody may move or delete c, so it can't make room for b.
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&c).unwrap();
        let report = rename_all(&[(a.clone(), b.clone()), (b.clone(), c.clone()), (c.clone(), a.clone())]);
        assert!(report.finished.is_empty() && report.failed.len() == 1, "{report:?}");
        drop(held);

        let gone = root.join("missing\\e");
        let report = rename_all(&[(d.clone(), a.clone()), (a.clone(), b.clone()), (b.clone(), gone)]);
        assert!(report.finished.is_empty() && report.failed.len() == 3, "{report:?}");
        for path in [&a, &b, &c, &d] {
            assert_eq!(std::fs::read(path).unwrap(), path.file_name().unwrap().as_encoded_bytes());
        }
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 4);
        std::fs::remove_dir_all(root).unwrap();
    }
}
