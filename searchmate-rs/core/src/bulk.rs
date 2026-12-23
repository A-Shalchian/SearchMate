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
    let sources: HashSet<String> = pairs.iter().map(|(from, _)| key(from)).collect();
    let mut targets = HashSet::new();
    for (_, to) in pairs {
        let name = to.file_name().unwrap_or_default().to_string_lossy();
        if let Err(why) = check_name(&name) {
            return Some(why.to_owned());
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
                        let _ = rename(&aside, from);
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
            let _ = rename(&now, &from);
        }
    }
    report
}
