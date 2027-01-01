//! What the makers of processors say about them, because the main board often says only a part.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit {
    /// The most memory that it works with. 0 when the maker does not say it.
    pub gb: u32,
    pub year: u16,
    /// It is on Microsoft's list for Windows 11.
    pub eleven: bool,
}

pub fn of(processor: &str) -> Option<Limit> {
    let name = plain(processor);
    rows(include_str!("limits.txt")).find(|(_, names)| names.iter().any(|n| is_in(&name, n))).map(|r| r.0)
}

pub fn rows(list: &str) -> impl Iterator<Item = (Limit, Vec<String>)> {
    list.lines().filter(|l| !l.starts_with('#')).filter_map(|l| {
        let (about, names) = l.split_once(" : ")?;
        let mut about = about.split(' ');
        let limit = Limit { gb: about.next()?.parse().ok()?, year: about.next()?.parse().ok()?, eleven: about.next()? == "yes" };
        Some((limit, names.split(", ").flat_map(endings).collect()))
    })
}

fn endings(name: &str) -> Vec<String> {
    let name = name.to_uppercase();
    match name.trim_end_matches(']').split_once('[') {
        Some((start, ends)) => ends.split('|').map(|end| format!("{start}{end}")).collect(),
        None => vec![name],
    }
}

fn plain(name: &str) -> String {
    name.replace("(R)", " ").replace("(TM)", " ").to_uppercase().split_whitespace().filter(|&w| w != "PRO").collect::<Vec<_>>().join(" ")
}

fn is_in(name: &str, looked_for: &str) -> bool {
    let (name, looked_for): (Vec<&str>, Vec<&str>) = (name.split(' ').collect(), looked_for.split(' ').collect());
    name.windows(looked_for.len()).any(|words| words.iter().zip(&looked_for).all(|(a, b)| is_like(a, b)))
}

fn is_like(word: &str, pattern: &str) -> bool {
    word.len() == pattern.len() && word.bytes().zip(pattern.bytes()).all(|(w, p)| if p == b'#' { w.is_ascii_digit() } else { w == p })
}
