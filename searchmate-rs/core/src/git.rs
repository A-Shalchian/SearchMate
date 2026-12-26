use std::collections::{BTreeSet, HashMap};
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
    let mut quiet = vec!["core.fsmonitor=false".to_owned()];
    for name in own_filters(dir)? {
        quiet.extend([format!("filter.{name}.clean="), format!("filter.{name}.process="), format!("filter.{name}.required=false")]);
    }
    let run = |args: &[&str]| {
        let out = git(dir).args(quiet.iter().flat_map(|q| ["-c", q])).args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let prefix = run(&["rev-parse", "--show-prefix"])?;
    // Looking inside a submodule would follow the settings of that repository too.
    let status = run(&["status", "--porcelain=v1", "-z", "--branch", "--untracked-files=normal", "--ignore-submodules=dirty", "--", "."])?;
    Some(parse(&status, prefix.trim_end_matches('\n')))
}

/// A repository's own settings can name programs for git to run, and looking at a folder must not start them.
/// Fetching missing files is one way to do that, so it is off.
fn git(dir: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("--no-optional-locks").current_dir(dir).creation_flags(CREATE_NO_WINDOW);
    git.env("GIT_ALLOW_PROTOCOL", "none").env("GIT_NO_LAZY_FETCH", "1");
    git
}

/// The filters set by the repository and not by the user. `None` when they can't all be turned off.
fn own_filters(dir: &Path) -> Option<BTreeSet<String>> {
    const NOTHING_FOUND: i32 = 1;
    let out = git(dir).args(["config", "--null", "--show-scope", "--name-only", "--get-regexp", "^filter\\."]).output().ok()?;
    match out.status.code()? {
        0 => {}
        NOTHING_FOUND => return Some(BTreeSet::new()),
        _ => return None,
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let mut names = BTreeSet::new();
    let mut parts = text.split_terminator('\0');
    while let (Some(scope), Some(key)) = (parts.next(), parts.next()) {
        let Some((name, _)) = key.strip_prefix("filter.").and_then(|k| k.rsplit_once('.')) else { continue };
        if matches!(scope, "system" | "global") {
            continue;
        }
        // `git -c` would take the part after the = for the value.
        if name.contains('=') {
            return None;
        }
        names.insert(name.to_owned());
    }
    Some(names)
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
    #[test]
    fn looking_at_a_folder_starts_no_program_from_it() {
        let root = std::env::temp_dir().join(format!("sm-git-{}", std::process::id()));
        let marker = root.join("ran.txt");
        let ran = format!("echo ran >> '{}'", marker.to_string_lossy().replace('\\', "/"));
        let make = |name: &str| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let at = dir.clone();
            let git = move |args: &[&str]| {
                let out = Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "protocol.file.allow=always"]).args(args).current_dir(&at).output().unwrap();
                assert!(out.status.success(), "{args:?} {}", String::from_utf8_lossy(&out.stderr));
            };
            git(&["init", "-q"]);
            std::fs::write(dir.join(".gitattributes"), "*.txt filter=x\n").unwrap();
            std::fs::write(dir.join("a.txt"), "one").unwrap();
            git(&["add", "."]);
            git(&["commit", "-qm", "x"]);
            (dir, git)
        };
        let clean = format!("{ran}; cat");
        let touch = |dir: &Path| std::fs::write(dir.join("a.txt"), "two").unwrap();

        let (dir, git) = make("filter");
        git(&["config", "filter.x.clean", &clean]);
        git(&["config", "filter.x.required", "true"]);
        git(&["config", "core.fsmonitor", &ran]);
        touch(&dir);
        assert_eq!(state(&dir).unwrap().marks.get("a.txt"), Some(&Mark::Changed));
        assert!(!marker.exists(), "a filter ran");

        std::fs::write(dir.join(".gitattributes"), "*.txt filter=x=y\n").unwrap();
        git(&["config", "filter.x=y.clean", &clean]);
        assert_eq!(state(&dir), None);
        assert!(!marker.exists(), "a filter with an odd name ran");

        let (inner, _) = make("inner");
        let (outer, git) = make("outer");
        git(&["submodule", "--quiet", "add", &inner.to_string_lossy().replace('\\', "/"), "sub"]);
        git(&["commit", "-qm", "sub"]);
        let sub = outer.join("sub");
        for (key, value) in [("filter.x.clean", &clean), ("core.fsmonitor", &ran)] {
            assert!(Command::new("git").args(["config", key, value]).current_dir(&sub).status().unwrap().success());
        }
        touch(&sub);
        assert_eq!(state(&outer).unwrap().marks.get("sub"), None);
        assert!(!marker.exists(), "a submodule's filter ran");

        let (dir, git) = make("fetch");
        for (key, value) in [("extensions.partialClone", "origin"), ("remote.origin.promisor", "true"), ("protocol.ext.allow", "always")] {
            git(&["config", key, value]);
        }
        git(&["config", "remote.origin.url", &format!("ext::sh -c {}", ran.replace(' ', "% "))]);
        let id = Command::new("git").args(["rev-parse", "HEAD^{tree}"]).current_dir(&dir).output().unwrap();
        let id = String::from_utf8(id.stdout).unwrap();
        let object = dir.join(".git").join("objects").join(&id[..2]).join(id[2..].trim());
        crate::fileops::rename(&object, &root.join("missing")).unwrap();
        state(&dir);
        assert!(!marker.exists(), "a fetch ran");

        // Git makes its files read-only, and Windows does not delete those.
        let _ = Command::new("cmd").args(["/D", "/C", "rd", "/S", "/Q"]).arg(&root).status();
    }
}
