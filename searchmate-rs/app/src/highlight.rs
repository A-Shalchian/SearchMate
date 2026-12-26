use slint::Color;

const PLAIN: u32 = 0xffd4d4d8;
const WORD: u32 = 0xffc4a7fa;
const TEXT: u32 = 0xff86dfb0;
const NOTE: u32 = 0xff7f8794;
const NUMBER: u32 = 0xfff5b87a;
const CALL: u32 = 0xff8fc1ff;

const KEYWORDS: &[&str] = &[
    "abstract", "and", "as", "async", "await", "bool", "break", "case", "catch", "char", "class", "const", "continue", "crate",
    "def", "default", "del", "delete", "do", "double", "elif", "else", "enum", "except", "export", "extends", "extern", "false",
    "False", "final", "finally", "float", "fn", "for", "from", "func", "function", "go", "if", "impl", "implements", "import", "in",
    "int", "interface", "is", "lambda", "let", "long", "loop", "match", "mod", "move", "mut", "namespace", "new", "nil", "None",
    "not", "null", "or", "package", "pass", "private", "protected", "pub", "public", "raise", "return", "Self", "self", "short",
    "static", "struct", "super", "switch", "this", "throw", "trait", "true", "True", "try", "type", "typeof", "undefined", "unsafe",
    "use", "using", "var", "void", "where", "while", "with", "yield",
];

#[derive(Clone, Copy, PartialEq)]
struct Style {
    line: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
}

fn style(ext: &str) -> Option<Style> {
    const C: Style = Style { line: &["//"], block: Some(("/*", "*/")) };
    Some(match ext {
        "rs" | "js" | "ts" | "tsx" | "jsx" | "go" | "c" | "cpp" | "h" | "hpp" | "cs" | "java" | "kt" | "swift" | "slint" | "mjs"
        | "cjs" | "scss" => C,
        "php" => Style { line: &["//", "#"], ..C },
        "css" => Style { line: &[], ..C },
        "py" | "rb" | "sh" | "toml" | "yaml" | "yml" | "ps1" => Style { line: &["#"], block: None },
        "sql" | "lua" => Style { line: &["--"], block: None },
        "json" => Style { line: &[], block: None },
        "html" | "xml" | "svg" | "vue" | "svelte" | "astro" => Style { line: &[], block: Some(("<!--", "-->")) },
        _ => return None,
    })
}

pub type Spans = Vec<(String, Color)>;

/// One list of colored pieces for each line, or `None` for files that are not code.
/// Every piece is drawn on its own, so a file with too much on the screen at once gets no colors.
pub fn lines(text: &str, ext: &str) -> Option<Vec<Spans>> {
    const LONGEST: usize = 5000;
    const ON_SCREEN: usize = 60;
    const MOST_PIECES: usize = 5000;
    let style = style(ext)?;
    if text.lines().any(|line| line.len() > LONGEST) {
        return None;
    }
    let mut in_block = false;
    let lines: Vec<Spans> = text.lines().map(|line| one(line, style, &mut in_block)).collect();
    let too_many = lines.chunks(ON_SCREEN).any(|part| part.iter().map(Vec::len).sum::<usize>() > MOST_PIECES);
    (!too_many).then_some(lines)
}

fn one(line: &str, style: Style, in_block: &mut bool) -> Spans {
    let mut out: Vec<(String, u32)> = Vec::new();
    let mut add = |text: &str, color: u32| match out.last_mut() {
        Some((last, c)) if *c == color => last.push_str(text),
        _ if text.is_empty() => {}
        _ => out.push((text.to_owned(), color)),
    };
    let mut rest = line;
    while let Some(c) = rest.chars().next() {
        if let Some((open, close)) = style.block {
            if *in_block || rest.starts_with(open) {
                let from = if *in_block { 0 } else { open.len() };
                let end = rest[from..].find(close).map(|i| from + i + close.len());
                *in_block = end.is_none();
                let end = end.unwrap_or(rest.len());
                add(&rest[..end], NOTE);
                rest = &rest[end..];
                continue;
            }
        }
        if style.line.iter().any(|s| rest.starts_with(s)) {
            add(rest, NOTE);
            break;
        }
        let (len, color) = if matches!(c, '"' | '\'' | '`') {
            quoted(rest, c)
        } else if c.is_ascii_digit() {
            (run(rest, |c| c.is_ascii_alphanumeric() || c == '.' || c == '_'), NUMBER)
        } else if c.is_alphabetic() || c == '_' {
            let len = run(rest, |c| c.is_alphanumeric() || c == '_');
            let word = &rest[..len];
            let color = if KEYWORDS.contains(&word) {
                WORD
            } else if rest[len..].starts_with('(') {
                CALL
            } else {
                PLAIN
            };
            (len, color)
        } else {
            (c.len_utf8(), PLAIN)
        };
        add(&rest[..len], color);
        rest = &rest[len..];
    }
    out.into_iter().map(|(text, color)| (text, Color::from_argb_encoded(on_background(color)))).collect()
}

fn on_background(color: u32) -> u32 {
    match color {
        _ if crate::look::is_dark() => color,
        PLAIN => 0xff27272a,
        WORD => 0xff7c3aed,
        TEXT => 0xff15803d,
        NOTE => 0xff6b7280,
        NUMBER => 0xffb45309,
        _ => 0xff1d4ed8,
    }
}

fn run(text: &str, fits: impl Fn(char) -> bool) -> usize {
    text.find(|c| !fits(c)).unwrap_or(text.len())
}

fn quoted(text: &str, quote: char) -> (usize, u32) {
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        if c == quote && !escaped {
            // Rust lifetimes and apostrophes look like an open quote, so short single quotes only.
            return (i + 1, TEXT);
        }
        escaped = c == '\\' && !escaped;
    }
    if quote == '\'' { (1, PLAIN) } else { (text.len(), TEXT) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors(line: &str, ext: &str) -> Vec<(String, u32)> {
        lines(line, ext).unwrap().remove(0).into_iter().map(|(t, c)| (t, c.as_argb_encoded())).collect()
    }

    #[test]
    fn colors_code() {
        let spans = colors("let x = call(\"a // b\", 42); // é note", "rs");
        assert_eq!(spans[0], ("let".into(), WORD));
        assert!(spans.contains(&("call".into(), CALL)) && spans.contains(&("\"a // b\"".into(), TEXT)));
        assert!(spans.contains(&("42".into(), NUMBER)));
        assert_eq!(spans.last().unwrap(), &("// é note".into(), NOTE));
        assert_eq!(spans.iter().map(|s| s.0.as_str()).collect::<String>(), "let x = call(\"a // b\", 42); // é note");
    }

    #[test]
    fn block_notes_cross_lines() {
        let all = lines("a /* b\nc\nd */ e", "js").unwrap();
        assert_eq!(all[1][0].1.as_argb_encoded(), NOTE);
        assert_eq!(all[2][1].1.as_argb_encoded(), PLAIN);
        assert!(lines("x", "txt").is_none());
        assert!(lines(&format!("{}\n", "1,".repeat(2000)).repeat(50), "json").is_none());
        assert!(lines(&"1,".repeat(3000), "json").is_none() && lines(&"1,\n".repeat(3000), "json").is_some());
    }
}
