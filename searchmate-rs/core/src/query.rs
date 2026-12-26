use std::time::SystemTime;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Storage::FileSystem::FileTimeToLocalFileTime;

const TICKS_PER_DAY: u64 = 864_000_000_000;
const DAYS_1601_TO_1970: i64 = 134_774;

/// A search like `report type:pdf size:>10mb date:week text:"net income"`.
#[derive(Default, Debug, PartialEq, Clone)]
pub struct Query {
    pub names: String,
    pub text: Option<String>,
    types: Vec<String>,
    /// `type:folder` and `type:file`, next to the endings in `types`.
    any_folder: bool,
    any_file: bool,
    size: Option<(u64, u64)>,
    days: Option<(u64, u64)>,
    /// Why a filter can't be used.
    pub problem: Option<String>,
}

impl Query {
    pub fn parse(input: &str) -> Query {
        Query::parse_on(input, local_day(now()))
    }

    fn parse_on(input: &str, today: u64) -> Query {
        let mut query = Query::default();
        let mut names = Vec::new();
        for word in words(input) {
            let found = word.split_once(':').is_some_and(|(key, value)| query.add(&key.to_lowercase(), value, today));
            if !found {
                names.push(word.replace('"', ""));
            }
        }
        query.names = names.join(" ");
        query
    }

    /// False when the word is not a filter, so `c:foo` still searches for that name.
    fn add(&mut self, key: &str, value: &str, today: u64) -> bool {
        let value = value.trim_matches('"');
        if value.is_empty() {
            return matches!(key, "type" | "ext" | "size" | "date" | "text");
        }
        match key {
            "type" | "ext" => {
                for kind in value.to_lowercase().split(',') {
                    match kind.trim_start_matches('.') {
                        "folder" | "folders" => self.any_folder = true,
                        "file" | "files" => self.any_file = true,
                        kind => self.types.extend(group(kind).iter().map(|s| (*s).to_owned()).chain([kind.to_owned()])),
                    }
                }
            }
            "size" => match range(value, size) {
                Some(size) => self.size = Some(size),
                None => {
                    self.problem = Some(format!("Can't read the size {value}. Try size:>10mb"));
                    return false;
                }
            },
            "date" => match date(value, today) {
                Some(days) => self.days = Some(days),
                None => {
                    self.problem = Some(format!("Can't read the date {value}. Try date:week or date:2025-03-14"));
                    return false;
                }
            },
            "text" => self.text = Some(value.to_owned()),
            _ => return false,
        }
        true
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && !self.has_filter()
    }

    pub fn has_filter(&self) -> bool {
        self.text.is_some() || self.has_type() || self.needs_disk()
    }

    fn has_type(&self) -> bool {
        self.any_folder || self.any_file || !self.types.is_empty()
    }

    /// Sizes and dates are not in the index, so these searches have to look at each file.
    pub fn needs_disk(&self) -> bool {
        self.size.is_some() || self.days.is_some()
    }

    pub fn fits_name(&self, lower_name: &str, is_dir: bool) -> bool {
        if is_dir {
            return self.text.is_none() && self.size.is_none() && (self.any_folder || !self.has_type());
        }
        self.any_file
            || !self.has_type()
            || lower_name.rsplit_once('.').is_some_and(|(_, ext)| self.types.iter().any(|t| t == ext))
    }

    pub fn fits_disk(&self, size: u64, modified: u64) -> bool {
        self.size.is_none_or(|(min, max)| (min..=max).contains(&size))
            && self.days.is_none_or(|(first, last)| (first..=last).contains(&local_day(modified)))
    }
}

fn words(input: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quoted = false;
    for c in input.chars() {
        quoted ^= c == '"';
        if c.is_whitespace() && !quoted {
            out.push(String::new());
        } else {
            out.last_mut().unwrap().push(c);
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

fn group(kind: &str) -> &'static [&'static str] {
    match kind.trim_end_matches('s') {
        "image" | "picture" | "photo" => &["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "heic", "tif", "tiff", "avif"],
        "video" => &["mp4", "mov", "mkv", "avi", "webm", "wmv", "m4v"],
        "audio" | "music" => &["mp3", "wav", "flac", "ogg", "m4a", "aac", "wma"],
        "doc" | "document" => &["pdf", "docx", "txt", "md", "rtf", "odt", "xls", "xlsx", "csv", "ppt", "pptx"],
        "zip" | "archive" => &["rar", "7z", "tar", "gz", "xz"],
        "code" => &[
            "rs", "js", "ts", "tsx", "jsx", "py", "go", "c", "cpp", "h", "hpp", "cs", "java", "kt", "swift", "php", "rb", "json",
            "toml", "yaml", "yml", "html", "css", "sql", "sh", "ps1", "astro", "vue", "svelte", "slint",
        ],
        _ => &[],
    }
}

/// `>5`, `<5`, `2-5`, or `5` meaning at least five.
fn range(value: &str, one: fn(&str) -> Option<u64>) -> Option<(u64, u64)> {
    if let Some(v) = value.strip_prefix('<') {
        return Some((0, one(v)?));
    }
    if let Some((a, b)) = value.split_once('-') {
        return Some((one(a)?, one(b)?));
    }
    Some((one(value.trim_start_matches(['>', '=']))?, u64::MAX))
}

fn size(text: &str) -> Option<u64> {
    let text = text.to_lowercase();
    let digits = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let number: f64 = text[..digits].parse().ok()?;
    let unit = match text[digits..].trim_end_matches('b') {
        "" => 1u64,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        "t" => 1 << 40,
        _ => return None,
    };
    Some((number * unit as f64) as u64)
}

fn date(value: &str, today: u64) -> Option<(u64, u64)> {
    let since = |days: u64| Some((today.saturating_sub(days), u64::MAX));
    match value.to_lowercase().as_str() {
        "today" => return since(0),
        "yesterday" => return Some((today - 1, today - 1)),
        "week" => return since(7),
        "month" => return since(31),
        "year" => return since(366),
        _ => {}
    }
    if let Some(v) = value.strip_prefix('>') {
        return Some((period(v)?.0, u64::MAX));
    }
    if let Some(v) = value.strip_prefix('<') {
        return Some((0, period(v)?.0.saturating_sub(1)));
    }
    period(value)
}

/// First and last day of `2025`, `2025-03` or `2025-03-14`.
fn period(text: &str) -> Option<(u64, u64)> {
    let parts: Vec<i64> = text.split('-').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let (first, next) = match parts[..] {
        [y] if (1601..=9999).contains(&y) => (day(y, 1, 1), day(y + 1, 1, 1)),
        [y, m] if (1601..=9999).contains(&y) && (1..=12).contains(&m) => {
            (day(y, m, 1), day(y, m, 1) + days_in(y, m))
        }
        [y, m, d] if (1601..=9999).contains(&y) && (1..=12).contains(&m) && (1..=days_in(y, m)).contains(&d) => (day(y, m, d), day(y, m, d) + 1),
        _ => return None,
    };
    Some((first as u64, next as u64 - 1))
}

fn days_in(y: i64, m: i64) -> i64 {
    let (next_y, next_m) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    day(next_y, next_m, 1) - day(y, m, 1)
}

/// Days since 1601-01-01, the start of Windows file times.
fn day(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468 + DAYS_1601_TO_1970
}

fn now() -> u64 {
    let since_1970 = SystemTime::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos() as u64 / 100;
    since_1970 + DAYS_1601_TO_1970 as u64 * TICKS_PER_DAY
}

fn local_day(ticks: u64) -> u64 {
    let utc = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut local = utc;
    unsafe { FileTimeToLocalFileTime(&utc, &mut local) };
    ((local.dwHighDateTime as u64) << 32 | local.dwLowDateTime as u64) / TICKS_PER_DAY
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_and_names() {
        let q = Query::parse("net report type:pdf,image size:>10mb text:\"two words\"");
        assert_eq!((q.names.as_str(), q.text.as_deref()), ("net report", Some("two words")));
        assert!(q.fits_name("a.pdf", false) && q.fits_name("a.png", false));
        assert!(!q.fits_name("a.txt", false) && !q.fits_name("pdf", true) && !q.fits_name("pdf", false));
        assert!(q.fits_disk(11 << 20, 0) && !q.fits_disk(9 << 20, 0));
        assert_eq!(Query::parse("c:foo size:big").names, "c:foo size:big");
        assert!(Query::parse("type:").is_empty());
        assert!(Query::parse("type:folder").fits_name("x", true));
        assert!(Query::parse("type:folders").fits_name("x", true) && !Query::parse("type:folders").fits_name("x.txt", false));
        assert!(Query::parse("type:files").fits_name("x", false) && !Query::parse("type:files").fits_name("x", true));
        let both = Query::parse("type:folder,pdf");
        assert!(both.fits_name("x", true) && both.fits_name("a.pdf", false) && !both.fits_name("a.txt", false));
        assert!(Query::parse("size:big").problem.is_some() && q.problem.is_none());
        assert_eq!(Query::parse("size:1k-2k").size, Some((1024, 2048)));
        assert_eq!(Query::parse("size:<1.5kb").size, Some((0, 1536)));
    }

    #[test]
    fn dates() {
        assert_eq!(day(1970, 1, 1), DAYS_1601_TO_1970);
        assert_eq!(day(1601, 1, 1), 0);
        assert_eq!(period("2024-02"), Some((day(2024, 2, 1) as u64, day(2024, 2, 29) as u64)));
        assert_eq!(period("2025-12").unwrap().1, day(2025, 12, 31) as u64);
        assert_eq!(period("2025-13"), None);
        assert_eq!((period("2024-02-30"), period("2023-02-29"), period("2025-12-32")), (None, None, None));
        assert!(period("2024-02-29").is_some() && period("2025-12-31").is_some());
        assert!(Query::parse("date:2024-02-31").problem.unwrap().contains("2024-02-31"));
        let q = Query::parse_on("date:week", 1000);
        assert_eq!(q.days, Some((993, u64::MAX)));
        assert!(Query::parse("date:today").fits_disk(0, now()));
        assert!(!Query::parse("date:<2020").fits_disk(0, now()));
    }
}
