pub mod actions;
pub mod apps;
pub mod archive;
pub mod bulk;
pub mod clipboard;
pub mod compare;
pub mod config;
pub mod dragdrop;
pub mod drive;
pub mod dupes;
pub mod fileops;
pub mod git;
pub mod glass;
pub mod handover;
pub mod hotkey;
pub mod icon;
pub mod inbox;
pub mod idle;
pub mod index;
pub mod inside;
pub mod letters;
pub mod written;
pub mod work;
pub mod word;
pub mod shrink;
pub mod pen;
pub mod ink;
pub mod face;
pub mod menus;
pub mod metrics;
pub mod openers;
pub mod pages;
pub mod phone;
pub mod photo;
pub mod places;
pub mod play;
pub mod print;
pub mod query;
pub mod recycle_bin;
pub mod ruled;
pub mod search;
pub mod sftp;
pub mod share;
pub mod shell;
pub mod single;
pub mod sizes;
pub mod space;
pub mod system;
pub mod tags;
pub mod toast;
pub mod tray;
pub mod unpack;
pub mod update;
pub mod verbs;
pub mod watch;
pub mod win_e;
pub mod winmenu;
pub mod working;

pub const NAME: &str = "SearchMate";

pub use index::{Entry, Index, IndexHandle};
pub use search::{score as score_name, search, search_query, search_where, Hit};

pub fn file_badge(name: &str, is_dir: bool) -> (&'static str, [u8; 3]) {
    if is_dir {
        return ("DIR", [96, 165, 250]);
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" | "heic" => ("IMG", [244, 114, 182]),
        "mp4" | "mov" | "mkv" | "avi" | "webm" => ("VID", [251, 146, 60]),
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => ("AUD", [250, 204, 21]),
        "pdf" => ("PDF", [248, 113, 113]),
        "doc" | "docx" | "txt" | "md" | "rtf" | "odt" => ("DOC", [147, 197, 253]),
        "xls" | "xlsx" | "csv" => ("XLS", [74, 222, 128]),
        "ppt" | "pptx" => ("PPT", [251, 146, 60]),
        "zip" | "rar" | "7z" | "tar" | "gz" => ("ZIP", [168, 162, 158]),
        "rs" | "js" | "ts" | "tsx" | "jsx" | "py" | "go" | "c" | "cpp" | "h" | "cs" | "java" | "json" | "toml"
        | "yaml" | "yml" | "html" | "css" => ("</>", [167, 139, 250]),
        _ => ("FILE", [161, 161, 170]),
    }
}
