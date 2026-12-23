use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Mark {
    New,
    Changed,
    Conflict,
}

#[derive(Default, Debug, PartialEq, Clone)]
pub struct State {
    pub branch: String,
    /// Marks for the files and folders directly inside the folder that was asked about.
    pub marks: HashMap<String, Mark>,
}

pub fn in_repository(dir: &Path) -> bool {
    dir.ancestors().any(|d| d.join(".git").exists())
}

/// `None` when this is not a repository or git is not installed.
pub fn state(dir: &Path) -> Option<State> {
    if !in_repository(dir) {
        return None;
    }
    // A repository's own settings can name a program for fsmonitor, and looking at a folder must not start it.
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
            .args(args)
            .current_dir(dir)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let prefix = run(&["rev-parse", "--show-prefix"])?;
    let status = run(&["status", "--porcelain=v1", "-z", "--branch", "--untracked-files=normal", "--", "."])?;
    Some(parse(&status, prefix.trim_end_matches('\n')))
}

fn parse(status: &str, prefix: &str) -> State {
    let mut state = State::default();
    let mut parts = status.split('\0').filter(|p| !p.is_empty());
    while let Some(part) = parts.next() {
        if let Some(branch) = part.strip_prefix("## ") {
            let branch = branch.strip_prefix("No commits yet on ").unwrap_or(branch);
            state.branch = branch.split("...").next().unwrap_or_default().replace("HEAD (no branch)", "no branch");
            continue;
        }
        let (Some(code), Some(path)) = (part.get(..2), part.get(3..)) else { continue };
        if code.contains(['R', 'C']) {
            parts.next();
        }
        let Some(inside) = path.strip_prefix(prefix) else { continue };
        let Some(name) = inside.split('/').next().filter(|n| !n.is_empty()) else { continue };
        let mark = match code {
            "??" | "A " => Mark::New,
            "UU" | "AA" | "DD" | "AU" | "UA" | "DU" | "UD" => Mark::Conflict,
            _ => Mark::Changed,
        };
        // A folder that has a new file in it has changed. It is only new when git doesn't know it at all.
        let mark = if inside.trim_end_matches('/').contains('/') && mark == Mark::New { Mark::Changed } else { mark };
        let old = state.marks.entry(name.to_owned()).or_insert(mark);
        if mark > *old {
            *old = mark;
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_status() {
        let text = "## main...origin/main [ahead 1]\0 M src/a.rs\0?? src/new/\0?? src/b/c.rs\0R  src/to.rs\0src/from.rs\0UU src/bad.rs\0 M other.txt\0";
        let state = parse(text, "src/");
        assert_eq!(state.branch, "main");
        let mark = |n: &str| state.marks.get(n).copied();
        assert_eq!(mark("a.rs"), Some(Mark::Changed));
        assert_eq!(mark("new"), Some(Mark::New));
        assert_eq!(mark("b"), Some(Mark::Changed));
        assert_eq!(mark("to.rs"), Some(Mark::Changed));
        assert_eq!(mark("bad.rs"), Some(Mark::Conflict));
        assert_eq!(state.marks.len(), 5);
        assert_eq!(parse("## No commits yet on master\0", "").branch, "master");
    }
}
