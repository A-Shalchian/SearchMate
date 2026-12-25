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
        .into_iter()
        .map(|(score, i)| {
            let e = &index.entries[i];
            Hit { name: index.name(e).to_owned(), path: index.path(e), is_dir: e.is_dir, score }
        })
        .collect()
}

/// For the search bar, with the same filters as in the file explorer except `text:`, which takes too long while typing.
pub fn search_query(index: &Index, query: &str, max: usize, only_folders: bool) -> Vec<Hit> {
    const MOST_READ: usize = 5000;
    let query = Query::parse(query);
    if query.is_empty() || query.text.is_some() {
        return Vec::new();
    }
    let fits = |name: &str, is_dir: bool| (is_dir || !only_folders) && query.fits_name(name, is_dir);
    if !query.needs_disk() {
        return search_where(index, &query.names, max, fits);
    }
    let on_disk = |hit: &Hit| std::fs::metadata(&hit.path).is_ok_and(|m| query.fits_disk(m.file_size(), m.last_write_time()));
    let mut hits: Vec<Hit> = search_where(index, &query.names, MOST_READ, fits).into_par_iter().filter(on_disk).collect();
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
    fn multi_term_requires_all() {
        let t = vec!["foo".to_string(), "bar".to_string()];
        assert!(score("foo_bar.rs", &t) > 0);
        assert_eq!(score("foo.rs", &t), 0);
    }
}
