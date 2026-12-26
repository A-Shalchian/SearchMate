use crate::index::Index;
use crate::query::Query;
use rayon::prelude::*;
use std::os::windows::fs::MetadataExt;

#[derive(Clone, Debug)]
pub struct Hit {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub score: u32,
}

pub fn search(index: &Index, query: &str, max: usize) -> Vec<Hit> {
    if query.trim().is_empty() { Vec::new() } else { search_where(index, query, max, |_, _| true) }
}

/// Only entries that `fits` accepts, by lowercase name and whether it is a folder. An empty query gives all of them.
pub fn search_where(index: &Index, query: &str, max: usize, fits: impl Fn(&str, bool) -> bool + Sync) -> Vec<Hit> {
    best(index, query, max, fits).into_iter().map(|found| hit(index, found)).collect()
}

fn hit(index: &Index, (score, i): (u32, usize)) -> Hit {
    let e = &index.entries[i];
    Hit { name: index.name(e).to_owned(), path: index.path(e), is_dir: e.is_dir, score }
}

/// Scores and places in the index, best first.
fn best(index: &Index, query: &str, max: usize, fits: impl Fn(&str, bool) -> bool + Sync) -> Vec<(u32, usize)> {
    let terms: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_owned).collect();

    let mut scored: Vec<(u32, usize)> = index
        .entries
        .par_iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let name = index.lower(e);
            let s = if terms.is_empty() { 1 } else { score(name, &terms) };
            (s > 0 && fits(name, e.is_dir)).then_some((s, i))
        })
        .collect();

    let by_score = |a: &(u32, usize), b: &(u32, usize)| b.0.cmp(&a.0).then(a.1.cmp(&b.1));
    if scored.len() > max {
        scored.select_nth_unstable_by(max, by_score);
        scored.truncate(max);
    }
    scored.sort_unstable_by(by_score);
    scored
}

/// For the search bar, with the same filters as in the file explorer except `text:`, which takes too long while typing.
/// Sizes and dates have to be read from the disk, so those searches can take seconds. `stop` ends them early.
pub fn search_query(index: &Index, query: &str, max: usize, only_folders: bool, stop: impl Fn() -> bool) -> Vec<Hit> {
    const AT_ONCE: usize = 1024;
    let query = Query::parse(query);
    if query.is_empty() || query.text.is_some() {
        return Vec::new();
    }
    let fits = |name: &str, is_dir: bool| (is_dir || !only_folders) && query.fits_name(name, is_dir);
    if !query.needs_disk() {
        return search_where(index, &query.names, max, fits);
    }
    let on_disk = |hit: &Hit| std::fs::metadata(&hit.path).is_ok_and(|m| query.fits_disk(m.file_size(), m.last_write_time()));
    let mut hits = Vec::new();
    for some in best(index, &query.names, usize::MAX, fits).chunks(AT_ONCE) {
        if hits.len() >= max || stop() {
            break;
        }
        hits.par_extend(some.par_iter().map(|&found| hit(index, found)).filter(on_disk));
    }
    hits.truncate(max);
    hits
}

/// How well a lowercase name fits all of the lowercase words. 0 means it does not.
pub fn score(name: &str, terms: &[String]) -> u32 {
    let mut total = 0u32;
    for term in terms {
        let tl = term.len() as u32;
        total += if name == term {
            1000
        } else if name.starts_with(term.as_str()) {
            500 + tl * 10
        } else if after_separator(name, term) {
            300 + tl * 5
        } else if name.contains(term.as_str()) {
            100 + tl * 2
        } else if fuzzy(name, term) {
            50
        } else {
            return 0;
        };
    }
    total + 50u32.saturating_sub(name.chars().count() as u32)
}

fn after_separator(name: &str, term: &str) -> bool {
    let bytes = name.as_bytes();
    name.match_indices(term)
        .any(|(i, _)| i > 0 && matches!(bytes[i - 1], b' ' | b'_' | b'-' | b'.'))
}

fn fuzzy(name: &str, term: &str) -> bool {
    let mut it = term.chars().peekable();
    for c in name.chars() {
        match it.peek() {
            Some(&t) if t == c => {
                it.next();
            }
            None => return true,
            _ => {}
        }
    }
    it.peek().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_order() {
        let t = |q: &str| vec![q.to_string()];
        assert!(score("readme", &t("readme")) > score("readme.md", &t("readme")));
        assert!(score("readme.md", &t("read")) > score("my-readme.md", &t("read")));
        assert!(score("my-readme.md", &t("read")) > score("myreadme.md", &t("read")));
        assert!(score("myreadme.md", &t("read")) > score("r_e_a_d.txt", &t("read")));
        assert_eq!(score("hello.txt", &t("xyz")), 0);
    }

    #[test]
    fn sizes_are_checked_for_every_file() {
        let root = std::env::temp_dir().join(format!("sm-sizes-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let big = root.join("a file with a long name.bin");
        std::fs::write(&big, vec![0; 2 << 20]).unwrap();
        let path = |i: usize| root.join(format!("{i}.bin")).to_string_lossy().into_owned();
        let mut paths: Vec<String> = (0..6000).map(path).collect();
        paths.push(big.to_string_lossy().into_owned());
        let index = Index::from_paths(paths.iter().map(|p| (p.as_str(), false)), 0);
        let found = search_query(&index, "bin size:>1mb", 100, false, || false);
        assert_eq!(found.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(), [big.to_string_lossy()]);
        assert!(search_query(&index, "bin size:>1mb", 100, false, || true).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn multi_term_requires_all() {
        let t = vec!["foo".to_string(), "bar".to_string()];
        assert!(score("foo_bar.rs", &t) > 0);
        assert_eq!(score("foo.rs", &t), 0);
    }
}
