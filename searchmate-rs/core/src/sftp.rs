use std::io::{self, BufReader, BufWriter, ErrorKind, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PART: u32 = 32 << 10;
const WINDOW: usize = 32;
const MAX_PACKET: usize = 1 << 20;

const INIT: u8 = 1;
const OPEN: u8 = 3;
const CLOSE: u8 = 4;
const READ: u8 = 5;
const WRITE: u8 = 6;
const OPENDIR: u8 = 11;
const READDIR: u8 = 12;
const REMOVE: u8 = 13;
const MKDIR: u8 = 14;
const REALPATH: u8 = 16;
const STAT: u8 = 17;
const RENAME: u8 = 18;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAMES: u8 = 104;
const ATTRIBUTES: u8 = 105;

const END: u32 = 1;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: u64,
}

/// Talks to the server through Windows' own `ssh`, which handles keys, passwords files and known servers.
pub struct Sftp {
    child: Child,
    input: BufWriter<ChildStdin>,
    output: BufReader<ChildStdout>,
    errors: Arc<Mutex<String>>,
    next: u32,
}

impl Sftp {
    pub fn connect(server: &str) -> io::Result<Sftp> {
        let (host, port) = split_server(server)?;
        let own = PathBuf::from("C:\\Windows\\System32\\OpenSSH\\ssh.exe");
        let mut command = Command::new(if own.is_file() { own } else { "ssh".into() });
        command.args(["-oBatchMode=yes", "-oConnectTimeout=10", "-oServerAliveInterval=15"]);
        if let Some(port) = port {
            command.arg(format!("-p{port}"));
        }
        command.args(["-s", "--", host, "sftp"]);
        Sftp::start(command)
    }

    pub fn start(mut command: Command) -> io::Result<Sftp> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        let errors: Arc<Mutex<String>> = Arc::default();
        let (mut from, to) = (child.stderr.take().unwrap(), errors.clone());
        std::thread::spawn(move || {
            let mut buffer = [0u8; 1024];
            while let Ok(n) = from.read(&mut buffer) {
                if n == 0 {
                    return;
                }
                let mut text = to.lock().unwrap();
                if text.len() < 8192 {
                    text.push_str(&String::from_utf8_lossy(&buffer[..n]));
                }
            }
        });
        let input = BufWriter::new(child.stdin.take().unwrap());
        let output = BufReader::with_capacity(256 << 10, child.stdout.take().unwrap());
        let mut sftp = Sftp { child, input, output, errors, next: 0 };
        let hello = sftp.send_raw(INIT, &3u32.to_be_bytes()).and_then(|()| sftp.flush()).and_then(|()| sftp.receive());
        match hello {
            Ok(_) => Ok(sftp),
            Err(e) => {
                let _ = sftp.child.wait();
                std::thread::sleep(std::time::Duration::from_millis(50));
                Err(explain(&sftp.errors.lock().unwrap(), e))
            }
        }
    }

    fn send_raw(&mut self, kind: u8, body: &[u8]) -> io::Result<()> {
        self.input.write_all(&(body.len() as u32 + 1).to_be_bytes())?;
        self.input.write_all(&[kind])?;
        self.input.write_all(body)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.input.flush()
    }

    fn receive(&mut self) -> io::Result<(u8, Body)> {
        let mut head = [0u8; 5];
        self.output.read_exact(&mut head)?;
        let len = u32::from_be_bytes(head[..4].try_into().unwrap()) as usize;
        if len == 0 || len > MAX_PACKET {
            return Err(io::Error::other("The server sent something that is not SFTP"));
        }
        let mut data = vec![0u8; len - 1];
        self.output.read_exact(&mut data)?;
        Ok((head[4], Body { data, at: 0 }))
    }

    fn send(&mut self, kind: u8, body: &[&[u8]]) -> io::Result<u32> {
        self.next = self.next.wrapping_add(1);
        let mut all = self.next.to_be_bytes().to_vec();
        body.iter().for_each(|part| all.extend_from_slice(part));
        self.send_raw(kind, &all)?;
        Ok(self.next)
    }

    fn ask(&mut self, kind: u8, body: &[&[u8]]) -> io::Result<(u8, Body)> {
        let id = self.send(kind, body)?;
        self.flush()?;
        let (kind, mut body) = self.receive()?;
        if body.u32()? != id {
            return Err(io::Error::other("The server's answers are out of order"));
        }
        if kind == STATUS {
            let code = body.u32()?;
            if code != 0 {
                return Err(status(code, body.text().unwrap_or_default()));
            }
        }
        Ok((kind, body))
    }

    pub fn real_path(&mut self, path: &str) -> io::Result<String> {
        let (_, mut body) = self.ask(REALPATH, &[&string(path)])?;
        body.u32()?;
        body.text()
    }

    pub fn entry(&mut self, path: &str) -> io::Result<Entry> {
        let (kind, mut body) = self.ask(STAT, &[&string(path)])?;
        if kind != ATTRIBUTES {
            return Err(io::Error::other("The server gave no details"));
        }
        let a = body.attributes()?;
        let name = path.rsplit('/').next().unwrap_or_default().to_owned();
        Ok(Entry { name, is_dir: a.is_dir, is_link: false, size: a.size, modified: a.modified })
    }

    pub fn list(&mut self, path: &str) -> io::Result<Vec<Entry>> {
        let handle = self.handle(OPENDIR, &[&string(path)])?;
        let mut out = Vec::new();
        loop {
            match self.ask(READDIR, &[&bytes(&handle)]) {
                Ok((NAMES, mut body)) => {
                    for _ in 0..body.u32()? {
                        let name = body.text()?;
                        body.text()?;
                        let attributes = body.attributes()?;
                        if name == "." || name == ".." || name.contains(['/', '\\']) {
                            continue;
                        }
                        let is_dir = attributes.is_dir
                            || attributes.is_link && self.entry(&format!("{}/{name}", path.trim_end_matches('/'))).is_ok_and(|e| e.is_dir);
                        out.push(Entry { name, is_dir, is_link: attributes.is_link, size: attributes.size, modified: attributes.modified });
                    }
                }
                Ok(_) => return Err(io::Error::other("The server sent no list")),
                Err(e) if e.kind() == ErrorKind::UnexpectedEof && e.get_ref().is_some() => break,
                Err(e) => {
                    let _ = self.ask(CLOSE, &[&bytes(&handle)]);
                    return Err(e);
                }
            }
        }
        self.ask(CLOSE, &[&bytes(&handle)])?;
        Ok(out)
    }

    fn handle(&mut self, kind: u8, body: &[&[u8]]) -> io::Result<Vec<u8>> {
        match self.ask(kind, body)? {
            (HANDLE, mut body) => body.bytes(),
            _ => Err(io::Error::other("The server didn't open it")),
        }
    }

    /// `step` gets the size of each part and stops the transfer by returning false.
    pub fn download(&mut self, path: &str, to: &mut impl Write, mut step: impl FnMut(u64) -> bool) -> io::Result<()> {
        let handle = self.handle(OPEN, &[&string(path), &1u32.to_be_bytes(), &0u32.to_be_bytes()])?;
        let done = self.read_all(&handle, to, &mut step);
        let closed = self.ask(CLOSE, &[&bytes(&handle)]);
        done.and(closed.map(drop))
    }

    fn read_all(&mut self, handle: &[u8], to: &mut impl Write, step: &mut impl FnMut(u64) -> bool) -> io::Result<()> {
        let mut offset = 0u64;
        loop {
            let mut wanted = Vec::with_capacity(WINDOW);
            for i in 0..WINDOW as u64 {
                let at = offset + i * PART as u64;
                wanted.push(self.send(READ, &[&bytes(handle), &at.to_be_bytes(), &PART.to_be_bytes()])?);
            }
            self.flush()?;
            // Every answer has to be read, even after an error, or the next request would get it.
            let (mut end, mut short, mut failed) = (false, false, None);
            for id in wanted {
                let (kind, mut body) = self.receive()?;
                if body.u32()? != id {
                    return Err(io::Error::other("The server's answers are out of order"));
                }
                if end || short || failed.is_some() {
                    continue;
                }
                if kind == DATA {
                    let data = body.bytes()?;
                    offset += data.len() as u64;
                    short = data.len() < PART as usize;
                    let kept = to.write_all(&data);
                    if let Err(e) = kept {
                        failed = Some(e);
                    } else if !step(data.len() as u64) {
                        failed = Some(ErrorKind::Interrupted.into());
                    }
                } else {
                    match body.u32()? {
                        END => end = true,
                        code => failed = Some(status(code, body.text().unwrap_or_default())),
                    }
                }
            }
            if let Some(e) = failed {
                return Err(e);
            }
            if end {
                return Ok(());
            }
        }
    }

    /// Fails when the file is already there.
    pub fn upload(&mut self, from: &mut impl Read, path: &str, mut step: impl FnMut(u64) -> bool) -> io::Result<()> {
        const WRITE_NEW: u32 = 0x2 | 0x8 | 0x20;
        let handle = self.handle(OPEN, &[&string(path), &WRITE_NEW.to_be_bytes(), &0u32.to_be_bytes()])?;
        let mut offset = 0u64;
        let mut buffer = vec![0u8; PART as usize];
        let mut result = Ok(());
        while result.is_ok() {
            let mut sent = 0;
            for _ in 0..WINDOW {
                match from.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        self.send(WRITE, &[&bytes(&handle), &offset.to_be_bytes(), &bytes(&buffer[..n])])?;
                        offset += n as u64;
                        sent += 1;
                        if !step(n as u64) {
                            result = Err(ErrorKind::Interrupted.into());
                            break;
                        }
                    }
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                }
            }
            self.flush()?;
            for _ in 0..sent {
                let (_, mut body) = self.receive()?;
                body.u32()?;
                let code = body.u32()?;
                if code != 0 && result.is_ok() {
                    result = Err(status(code, body.text().unwrap_or_default()));
                }
            }
            if sent == 0 {
                break;
            }
        }
        let result = result.and(self.ask(CLOSE, &[&bytes(&handle)]).map(drop));
        if result.is_err() {
            // The file was made a moment ago by this call, so nobody loses anything.
            let _ = self.ask(REMOVE, &[&string(path)]);
        }
        result
    }

    pub fn new_folder(&mut self, path: &str) -> io::Result<()> {
        self.ask(MKDIR, &[&string(path), &0u32.to_be_bytes()]).map(drop)
    }

    pub fn rename(&mut self, from: &str, to: &str) -> io::Result<()> {
        self.ask(RENAME, &[&string(from), &string(to)]).map(drop)
    }
}

impl Drop for Sftp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Attributes {
    size: u64,
    is_dir: bool,
    is_link: bool,
    modified: u64,
}

struct Body {
    data: Vec<u8>,
    at: usize,
}

impl Body {
    fn take(&mut self, n: usize) -> io::Result<&[u8]> {
        let part = self.data.get(self.at..self.at.saturating_add(n)).ok_or(ErrorKind::InvalidData)?;
        self.at += n;
        Ok(part)
    }

    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let n = self.u32()? as usize;
        self.take(n).map(<[u8]>::to_vec)
    }

    fn text(&mut self) -> io::Result<String> {
        self.bytes().map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    fn attributes(&mut self) -> io::Result<Attributes> {
        let flags = self.u32()?;
        let size = if flags & 1 != 0 { self.u64()? } else { 0 };
        if flags & 2 != 0 {
            self.take(8)?;
        }
        let mode = if flags & 4 != 0 { self.u32()? } else { 0 };
        let modified = if flags & 8 != 0 {
            self.u32()?;
            self.u32()? as u64
        } else {
            0
        };
        if flags & 0x8000_0000 != 0 {
            for _ in 0..self.u32()? {
                self.bytes()?;
                self.bytes()?;
            }
        }
        Ok(Attributes { size, is_dir: mode & 0o170000 == 0o040000, is_link: mode & 0o170000 == 0o120000, modified })
    }
}

fn bytes(data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(data);
    out
}

fn string(text: &str) -> Vec<u8> {
    bytes(text.as_bytes())
}

fn status(code: u32, text: String) -> io::Error {
    let kind = match code {
        END => ErrorKind::UnexpectedEof,
        2 => ErrorKind::NotFound,
        3 => ErrorKind::PermissionDenied,
        _ => ErrorKind::Other,
    };
    io::Error::new(kind, if text.is_empty() { format!("The server refused ({code})") } else { text })
}

/// `user@host` and the port from `user@host:22`.
fn split_server(server: &str) -> io::Result<(&str, Option<u16>)> {
    let (host, port) = match server.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (host, Some(port.parse().map_err(|_| io::Error::other("That port is not a number"))?)),
        _ => (server, None),
    };
    let fine = |c: char| c.is_alphanumeric() || "@.-_:[]".contains(c);
    if host.is_empty() || host.starts_with('-') || !host.chars().all(fine) {
        return Err(io::Error::other("That is not a server name"));
    }
    Ok((host, port))
}

fn explain(ssh_said: &str, e: io::Error) -> io::Error {
    let last = ssh_said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().trim();
    if ssh_said.contains("Host key verification failed") {
        return io::Error::other("This server is new here. Connect once with ssh in a terminal and accept its key.");
    }
    if ssh_said.contains("Permission denied") {
        return io::Error::other("The server didn't accept your SSH key. Password sign-in isn't supported yet.");
    }
    if last.is_empty() { e } else { io::Error::other(last.to_owned()) }
}

pub fn is_remote(path: &Path) -> bool {
    path.to_string_lossy().starts_with("sftp:")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_names() {
        assert_eq!(split_server("me@host.example:2222").unwrap(), ("me@host.example", Some(2222)));
        assert_eq!(split_server("host").unwrap(), ("host", None));
        assert!(split_server("-oProxyCommand=calc").is_err());
        assert!(split_server("host;calc").is_err() && split_server("").is_err() && split_server("h:x").is_err());
    }

    fn local_server() -> Option<Command> {
        let exe = ["C:\\Program Files\\Git\\usr\\lib\\ssh\\sftp-server.exe"].iter().find(|p| Path::new(p).is_file())?;
        Some(Command::new(exe))
    }

    #[test]
    fn lists_and_moves_files() {
        let Some(server) = local_server() else { return eprintln!("skipped, no sftp-server here") };
        let dir = std::env::temp_dir().join(format!("sm-sftp-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        let big: Vec<u8> = (0..3_000_001u32).map(|i| (i * 7 % 251) as u8).collect();
        std::fs::write(dir.join("big.bin"), &big).unwrap();
        let text = dir.to_string_lossy().replace('\\', "/");
        let root = format!("/{}{}", text[..1].to_lowercase(), &text[2..]);

        let mut sftp = Sftp::start(server).unwrap();
        let mut entries = sftp.list(&root).unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(entries.iter().map(|e| (e.name.as_str(), e.is_dir)).collect::<Vec<_>>(), [("big.bin", false), ("inner", true)]);
        assert_eq!(entries[0].size, big.len() as u64);

        let (mut copy, mut seen) = (Vec::new(), 0);
        sftp.download(&format!("{root}/big.bin"), &mut copy, |n| { seen += n; true }).unwrap();
        assert!(copy == big && seen == big.len() as u64);
        let stopped = sftp.download(&format!("{root}/big.bin"), &mut Vec::new(), |_| false).unwrap_err();
        assert_eq!(stopped.kind(), ErrorKind::Interrupted);

        sftp.upload(&mut &big[..], &format!("{root}/inner/up.bin"), |_| true).unwrap();
        assert!(std::fs::read(dir.join("inner").join("up.bin")).unwrap() == big);
        assert!(sftp.upload(&mut &b"x"[..], &format!("{root}/inner/up.bin"), |_| true).is_err(), "nothing is overwritten");
        assert!(sftp.upload(&mut &big[..], &format!("{root}/half"), |_| false).is_err() && !dir.join("half").exists(), "no half files stay");
        assert!(std::fs::read(dir.join("inner").join("up.bin")).unwrap() == big);
        sftp.new_folder(&format!("{root}/made")).unwrap();
        sftp.rename(&format!("{root}/made"), &format!("{root}/named")).unwrap();
        assert!(dir.join("named").is_dir());
        assert_eq!(sftp.list(&format!("{root}/missing")).unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(sftp.list(&root).unwrap().len(), 3, "still works after errors");
        drop(sftp);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
