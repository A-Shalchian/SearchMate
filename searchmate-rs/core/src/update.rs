use crate::shell::wide;
use std::ffi::c_void;
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA512_ALG_HANDLE, BCryptHash};

const HOST: &str = "github.com";
const LATEST: &str = "/A-Shalchian/SearchMate/releases/latest/download/";
const MAX_BYTES: usize = 200 << 20;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    file: String,
    sha512: String,
}

/// Asks GitHub for the newest release. `None` means this is already the newest.
pub fn check() -> io::Result<Option<Update>> {
    let text = String::from_utf8_lossy(&get(&format!("{LATEST}latest.yml"))?).into_owned();
    let update = parse(&text).ok_or_else(|| io::Error::other("The update file makes no sense"))?;
    Ok(newer(&update.version, VERSION).then_some(update))
}

/// Downloads the installer, checks it, and starts it. The installer replaces this program, so quit right after.
/// It also closes every explorer window, so it waits for their file work. `on_wait` is called when it has to.
/// Fails with `ResourceBusy` while another window or the tray is already installing.
pub fn install(update: &Update, on_wait: impl FnOnce()) -> io::Result<()> {
    let _alone = crate::working::Working::alone("SearchMate.Updating")
        .ok_or_else(|| io::Error::new(io::ErrorKind::ResourceBusy, "The update is already on its way"))?;
    let data = get(&format!("{LATEST}{}", update.file))?;
    if base64(&sha512(&data)) != update.sha512 {
        return Err(io::Error::other("The download is damaged. Try again later."));
    }
    let dir = std::env::temp_dir().join(format!("SearchMate-{}", update.version));
    std::fs::create_dir_all(&dir)?;
    let file: PathBuf = dir.join(&update.file);
    std::fs::write(&file, data)?;
    crate::working::wait_for_all(on_wait);
    Command::new(file).args(["--updated", "/S", "--force-run"]).spawn()?;
    crate::toast::clear();
    Ok(())
}

fn parse(text: &str) -> Option<Update> {
    let value = |key: &str| {
        let line = text.lines().find_map(|l| l.strip_prefix(key))?;
        Some(line.trim().trim_matches(['\'', '"']).to_owned())
    };
    let update = Update { version: value("version:")?, file: value("path:")?, sha512: value("sha512:")? };
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || ".-_ ".contains(c)) && !s.contains("..");
    (plain(&update.version) && plain(&update.file) && update.file.ends_with(".exe")).then_some(update)
}

fn newer(a: &str, b: &str) -> bool {
    let key = |v: &str| {
        let (numbers, beta) = v.split_once('-').map_or((v, None), |(n, b)| (n, Some(b.to_owned())));
        let numbers: Vec<u32> = numbers.split('.').map(|n| n.parse().unwrap_or(0)).collect();
        let beta_number = beta.as_ref().and_then(|b| b.rsplit('.').next()?.parse::<u32>().ok()).unwrap_or(0);
        (numbers, beta.is_none(), beta_number)
    };
    key(a) > key(b)
}

fn sha512(data: &[u8]) -> [u8; 64] {
    let mut out = [0u8; 64];
    unsafe { BCryptHash(BCRYPT_SHA512_ALG_HANDLE, null_mut(), 0, data.as_ptr(), data.len() as u32, out.as_mut_ptr(), 64) };
    out
}

fn base64(data: &[u8]) -> String {
    const SET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, &b| n << 8 | b as u32) << (8 * (3 - chunk.len()));
        for i in 0..4 {
            out.push(if i <= chunk.len() { SET[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> io::Result<Handle> {
        if handle.is_null() { Err(io::Error::last_os_error()) } else { Ok(Handle(handle)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn get(path: &str) -> io::Result<Vec<u8>> {
    let ok = |done: i32| if done == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
    let path = wide(&path.replace(' ', "%20"));
    unsafe {
        let session = Handle::new(WinHttpOpen(wide(crate::NAME).as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0))?;
        let server = Handle::new(WinHttpConnect(session.0, wide(HOST).as_ptr(), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            server.0, wide("GET").as_ptr(), path.as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE,
        ))?;
        ok(WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0))?;
        ok(WinHttpReceiveResponse(request.0, null_mut()))?;
        let (mut status, mut size) = (0u32, 4u32);
        ok(WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status as *mut u32 as _,
            &mut size,
            null_mut(),
        ))?;
        if status != 200 {
            return Err(io::Error::other(format!("GitHub answered {status}")));
        }
        let mut data = Vec::new();
        let mut buffer = vec![0u8; 64 << 10];
        loop {
            let mut read = 0;
            ok(WinHttpReadData(request.0, buffer.as_mut_ptr() as _, buffer.len() as u32, &mut read))?;
            if read == 0 {
                return Ok(data);
            }
            data.extend_from_slice(&buffer[..read as usize]);
            if data.len() > MAX_BYTES {
                return Err(io::Error::other("The download is too large"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("2.0.0", "1.4.4") && newer("1.10.0", "1.9.9") && newer("2.0.0", "2.0.0-beta.1"));
        assert!(newer("2.0.0-beta.10", "2.0.0-beta.2"));
        assert!(!newer("1.4.4", "2.0.0-beta.1") && !newer("2.0.0", "2.0.0"));
    }

    #[test]
    fn reads_the_update_file() {
        let text = "version: 2.1.0\nfiles:\n  - url: a.exe\n    sha512: no\npath: SearchMate-Setup-2.1.0.exe\nsha512: ab==\n";
        assert_eq!(parse(text), Some(Update { version: "2.1.0".into(), file: "SearchMate-Setup-2.1.0.exe".into(), sha512: "ab==".into() }));
        assert_eq!(parse(&text.replace("path: ", "path: ../")), None);
        assert_eq!(base64(b"ab"), "YWI=");
        assert!(base64(&sha512(b"abc")).starts_with("3a81oZNherrMQXNJriBBMRLm"));
    }

    #[test]
    #[ignore = "uses the internet"]
    fn asks_github() {
        let text = String::from_utf8(get(&format!("{LATEST}latest.yml")).unwrap()).unwrap();
        assert!(parse(&text).is_some(), "{text}");
    }
}
