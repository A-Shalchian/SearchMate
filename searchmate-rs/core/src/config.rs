use serde_json::Value;
use std::path::PathBuf;

/// Settings saved by SearchMate 1.x, so nobody has to set up their folders again.
#[derive(Default, Debug)]
pub struct Old {
    pub paths: Vec<PathBuf>,
    pub excludes: Vec<String>,
    pub hotkey: Option<String>,
}

/// Where settings live. SEARCHMATE_CONFIG points it somewhere else for testing.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("SEARCHMATE_CONFIG").map(PathBuf::from).or_else(|| Some(dirs::config_dir()?.join(crate::NAME)))
}

pub fn old() -> Old {
    let file = dir().map(|d| d.join("config.json"));
    file.and_then(|f| std::fs::read_to_string(f).ok()).map(|t| parse(&t)).unwrap_or_default()
}

fn parse(text: &str) -> Old {
    let Ok(all) = serde_json::from_str::<Value>(text) else { return Old::default() };
    let list = |key: &str| -> Vec<String> {
        all[key].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect()
    };
    Old {
        paths: list("searchPaths").into_iter().map(PathBuf::from).collect(),
        excludes: list("excludePatterns"),
        hotkey: all["hotkey"].as_str().map(str::to_owned),
    }
}
