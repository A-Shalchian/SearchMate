//! Reads a drive's file table through a helper process that has admin rights.
//!
//! The helper is this same program started with `HELPER_ARG`. It can only read file names from a
//! drive letter it is given, and it exits when the pipe to the explorer closes.

use crate::index::{Index, Record};
use crate::shell::wide;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_HANDLE_EOF, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_SHARE_READ, FILE_SHARE_WRITE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{FSCTL_ENUM_USN_DATA, MFT_ENUM_DATA_V0};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_NOWAIT, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, SetNamedPipeHandleState,
};
use windows_sys::Win32::System::Threading::{GetProcessId, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};

pub const HELPER_ARG: &str = "--drive-reader";
const PIPE_PREFIX: &str = "\\\\.\\pipe\\searchmate-";
const BUFFER: usize = 1 << 20;
const FAILED: u32 = u32::MAX;
const ROOT_ID: u64 = 5;
const ID_MASK: u64 = 0xFFFF_FFFF_FFFF;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

pub struct Helper(File);

impl Helper {
    /// Shows the Windows permission prompt. Fails if the user says no.
    pub fn start(owner: isize) -> io::Result<Helper> {
        Self::launch(owner, "runas")
    }

    /// Same helper without admin rights. Windows then refuses the drive, which tests that path.
    #[doc(hidden)]
    pub fn start_unelevated(program: &str) -> io::Result<Helper> {
        Self::launch_program(0, "open", program)
    }

    fn launch(owner: isize, verb: &str) -> io::Result<Helper> {
        let program = std::env::current_exe()?;
        Self::launch_program(owner, verb, &program.to_string_lossy())
    }

    fn launch_program(owner: isize, verb: &str, program: &str) -> io::Result<Helper> {
        let mut random = [0u8; 16];
        unsafe { BCryptGenRandom(null_mut(), random.as_mut_ptr(), 16, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        let id: String = random.iter().map(|b| format!("{b:02x}")).collect();
        unsafe {
            let raw = CreateNamedPipeW(
                wide(&format!("{PIPE_PREFIX}{id}")).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                BUFFER as u32,
                BUFFER as u32,
                0,
                null(),
            );
            if raw == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let pipe = File::from_raw_handle(raw as _);

            let (verb, program, args) = (wide(verb), wide(program), wide(&format!("{HELPER_ARG} {id}")));
            let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
            info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
            info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
            info.hwnd = owner as _;
            info.lpVerb = verb.as_ptr();
            info.lpFile = program.as_ptr();
            info.lpParameters = args.as_ptr();
            if ShellExecuteExW(&mut info) == 0 {
                return Err(io::Error::last_os_error());
            }
            let process = OwnedHandle::from_raw_handle(info.hProcess as _);
            let started = Instant::now();
            loop {
                if ConnectNamedPipe(raw, null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED {
                    let mut client = 0;
                    GetNamedPipeClientProcessId(raw, &mut client);
                    if client != 0 {
                        if client != GetProcessId(process.as_raw_handle() as _) {
                            return Err(io::Error::other("Another program answered instead of the helper"));
                        }
                        break;
                    }
                }
                if WaitForSingleObject(process.as_raw_handle() as _, 15) != WAIT_TIMEOUT || started.elapsed() > CONNECT_TIMEOUT {
                    return Err(io::Error::other("The helper closed before it was ready"));
                }
            }
            let mode = PIPE_READMODE_BYTE | PIPE_WAIT;
            SetNamedPipeHandleState(raw, &mode, null(), null());
            Ok(Helper(pipe))
        }
    }

    pub fn index(&mut self, letter: char) -> io::Result<Index> {
        self.0.write_all(&[letter as u8])?;
        let records = read_records(&mut self.0)?;
        Ok(Index::from_records(&format!("{letter}:\\"), ROOT_ID, &records))
    }
}

pub fn read_records(from: &mut impl Read) -> io::Result<Vec<Record>> {
    let mut records = Vec::new();
    let mut buffer = Vec::new();
    loop {
        let mut len = [0; 4];
        from.read_exact(&mut len)?;
        match u32::from_le_bytes(len) {
            0 => return Ok(records),
            FAILED => {
                from.read_exact(&mut len)?;
                return Err(io::Error::from_raw_os_error(i32::from_le_bytes(len)));
            }
            n if n as usize > BUFFER => return Err(io::Error::other("The helper sent something unexpected")),
            n => {
                buffer.resize(n as usize, 0);
                from.read_exact(&mut buffer)?;
                parse(&buffer, &mut records);
            }
        }
    }
}

/// Layout is USN_RECORD_V2. Lengths come from the drive, so every read is bounds checked.
fn parse(mut data: &[u8], out: &mut Vec<Record>) {
    const DIRECTORY: u32 = 0x10;
    let u16_at = |d: &[u8], at: usize| Some(u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |d: &[u8], at: usize| Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?));
    let u64_at = |d: &[u8], at: usize| Some(u64::from_le_bytes(d.get(at..at + 8)?.try_into().ok()?));
    let read = |r: &[u8]| {
        let (len, start) = (u16_at(r, 56)? as usize, u16_at(r, 58)? as usize);
        let units = r.get(start..start + len)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
        let name: String = char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
        Some(Record {
            id: u64_at(r, 8)? & ID_MASK,
            parent: u64_at(r, 16)? & ID_MASK,
            is_dir: u32_at(r, 52)? & DIRECTORY != 0,
            name: name.into(),
        })
    };
    while let Some(len) = u32_at(data, 0).map(|n| n as usize).filter(|&n| n >= 60 && n <= data.len()) {
        if u16_at(data, 4) == Some(2) {
            out.extend(read(&data[..len]));
        }
        data = &data[len..];
    }
}

/// Runs in the helper process.
pub fn serve(id: &str) -> io::Result<()> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::other("Bad pipe name"));
    }
    // Without this limit, whoever owns the other end of the pipe could act with this process's admin rights.
    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
        .open(format!("{PIPE_PREFIX}{id}"))?;
    loop {
        let mut letter = [0];
        pipe.read_exact(&mut letter)?;
        if !letter[0].is_ascii_uppercase() {
            return Err(io::Error::other("Not a drive letter"));
        }
        match read_table(letter[0] as char, &mut |data| send(&mut pipe, data)) {
            Ok(()) => pipe.write_all(&0u32.to_le_bytes())?,
            Err(e) => {
                pipe.write_all(&FAILED.to_le_bytes())?;
                pipe.write_all(&e.raw_os_error().unwrap_or(1).to_le_bytes())?;
            }
        }
        crate::idle::enter();
    }
}

fn send(to: &mut impl Write, data: &[u8]) -> io::Result<()> {
    to.write_all(&(data.len() as u32).to_le_bytes())?;
    to.write_all(data)
}

fn read_table(letter: char, on_data: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
    let volume =
        OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(format!("\\\\.\\{letter}:"))?;
    let mut query = MFT_ENUM_DATA_V0 { StartFileReferenceNumber: 0, LowUsn: 0, HighUsn: i64::MAX };
    let mut buffer = vec![0u8; BUFFER];
    loop {
        let mut len = 0;
        let ok = unsafe {
            DeviceIoControl(
                volume.as_raw_handle() as _,
                FSCTL_ENUM_USN_DATA,
                &query as *const _ as _,
                size_of_val(&query) as u32,
                buffer.as_mut_ptr() as _,
                BUFFER as u32,
                &mut len,
                null_mut(),
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(ERROR_HANDLE_EOF as i32) { Ok(()) } else { Err(e) };
        }
        let len = len as usize;
        if len <= 8 {
            return Ok(());
        }
        query.StartFileReferenceNumber = u64::from_le_bytes(buffer[..8].try_into().unwrap());
        on_data(&buffer[8..len])?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: u64, parent: u64, is_dir: bool, name: &str) -> Vec<u8> {
        let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let len = (60 + name.len()).next_multiple_of(8);
        let mut r = vec![0u8; len];
        r[0..4].copy_from_slice(&(len as u32).to_le_bytes());
        r[4..6].copy_from_slice(&2u16.to_le_bytes());
        r[8..16].copy_from_slice(&(id | 7 << 48).to_le_bytes());
        r[16..24].copy_from_slice(&(parent | 3 << 48).to_le_bytes());
        r[52..56].copy_from_slice(&(if is_dir { 0x10u32 } else { 0x20 }).to_le_bytes());
        r[56..58].copy_from_slice(&(name.len() as u16).to_le_bytes());
        r[58..60].copy_from_slice(&60u16.to_le_bytes());
        r[60..60 + name.len()].copy_from_slice(&name);
        r
    }

    #[test]
    fn builds_paths_from_the_file_table() {
        let table = [
            record(5, 5, true, "."),
            record(0, 5, false, "$MFT"),
            record(90, 80, false, "Deep File.TXT"),
            record(80, 70, true, "inner"),
            record(70, 5, true, "Outer"),
            record(60, 5, true, "$Recycle.Bin"),
            record(61, 60, false, "deleted.txt"),
            record(62, 70, true, "node_modules"),
            record(63, 62, false, "junk.js"),
            record(64, 999, false, "orphan"),
            record(65, 66, true, "loop a"),
            record(66, 65, true, "loop b"),
            record(100, 5, false, "top.txt"),
        ];
        let mut stream = Vec::new();
        for part in table.chunks(4) {
            send(&mut stream, &part.concat()).unwrap();
        }
        stream.extend(0u32.to_le_bytes());
        let records = read_records(&mut &stream[..]).unwrap();
        let index = Index::from_records("C:\\", ROOT_ID, &records);
        let mut paths: Vec<String> = index.entries.iter().map(|e| index.path(e)).collect();
        paths.sort();
        assert_eq!(paths, ["C:\\Outer", "C:\\Outer\\inner", "C:\\Outer\\inner\\Deep File.TXT", "C:\\top.txt"]);
    }

    #[test]
    fn broken_data_is_ignored() {
        let mut out = Vec::new();
        parse(&[1, 2, 3], &mut out);
        let mut r = record(90, 5, false, "x");
        r[56..58].copy_from_slice(&u16::MAX.to_le_bytes());
        parse(&r, &mut out);
        parse(&record(90, 5, false, "x")[..40], &mut out);
        assert!(out.is_empty());
    }
}
