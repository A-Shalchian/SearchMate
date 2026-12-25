//! Lets the file explorer ask the search bar's index, so that the names of all files are in memory only once.

use crate::index::{Index, IndexHandle};
use crate::query::Query;
use crate::shell::wide;
use crate::{search_where, single};
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::FromRawHandle;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};

const BUFFER: u32 = 64 << 10;
const MAX_QUERY: usize = 4 << 10;
const MAX_PATH: usize = 128 << 10;
const MAX_FOUND: usize = 100_000;
const NOT_READY: u32 = u32::MAX;
const WAIT: Duration = Duration::from_millis(500);

fn pipe_name() -> String {
    format!("\\\\.\\pipe\\{}", single::name("searchmate-files"))
}

/// Answers questions from other SearchMate programs of this user until this program ends.
/// Calls `answered` after each one.
pub fn serve(index: IndexHandle, answered: impl Fn() + Send + 'static) {
    let name = pipe_name();
    std::thread::spawn(move || {
        let raw = unsafe {
            CreateNamedPipeW(
                wide(&name).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                BUFFER,
                BUFFER,
                0,
                null(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return;
        }
        let mut pipe = unsafe { File::from_raw_handle(raw as _) };
        while unsafe { ConnectNamedPipe(raw, null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED } {
            // The other side can close at any time, and that is no reason to stop serving.
            let _ = answer(&mut pipe, &index);
            answered();
            unsafe { windows_sys::Win32::System::Pipes::DisconnectNamedPipe(raw) };
        }
    });
}

fn answer(pipe: &mut File, index: &IndexHandle) -> io::Result<()> {
    let query = Query::parse(&read_text(pipe, MAX_QUERY)?);
    if index.rebuild_in().is_some_and(|wait| wait.is_zero()) {
        index.build_in_background(|_| {});
    }
    let index = index.get();
    let mut out = BufWriter::with_capacity(BUFFER as usize, &mut *pipe);
    if index.entries.is_empty() {
        out.write_all(&NOT_READY.to_le_bytes())?;
    } else {
        let hits = search_where(&index, &query.names, MAX_FOUND, |name, is_dir| query.fits_name(name, is_dir));
        out.write_all(&(hits.len() as u32).to_le_bytes())?;
        out.write_all(&(index.entries.len() as u32).to_le_bytes())?;
        for hit in hits {
            out.write_all(&[hit.is_dir as u8])?;
            write_text(&mut out, &hit.path)?;
        }
    }
    out.flush()?;
    drop(out);
    // Closing the pipe throws away what was not read yet, so this waits until the other side has everything.
    pipe.read_exact(&mut [0])
}

/// The files whose names fit, as a small index of their own. Fails when no search bar is running or it is not ready.
pub fn ask(query: &str) -> io::Result<Index> {
    let started = Instant::now();
    let mut pipe = loop {
        // Without this limit, whoever owns the other end of the pipe could act as this process.
        let open = OpenOptions::new().read(true).write(true).custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION).open(pipe_name());
        match open {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && started.elapsed() < WAIT => {
                std::thread::sleep(Duration::from_millis(5));
            }
            result => break result?,
        }
    };
    write_text(&mut pipe, query)?;
    let mut from = BufReader::with_capacity(BUFFER as usize, &mut pipe);
    let count = read_number(&mut from)?;
    if count == NOT_READY || count as usize > MAX_FOUND {
        return Err(io::Error::other("The search bar is still reading the folders"));
    }
    let files = read_number(&mut from)? as usize;
    let mut found = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let mut is_dir = [0];
        from.read_exact(&mut is_dir)?;
        found.push((read_text(&mut from, MAX_PATH)?, is_dir[0] != 0));
    }
    drop(from);
    let _ = pipe.write_all(&[0]);
    Ok(Index::from_paths(found.iter().map(|(path, is_dir)| (path.as_str(), *is_dir)), files))
}

fn write_text(to: &mut impl Write, text: &str) -> io::Result<()> {
    to.write_all(&(text.len() as u32).to_le_bytes())?;
    to.write_all(text.as_bytes())
}

fn read_number(from: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    from.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_text(from: &mut impl Read, max: usize) -> io::Result<String> {
    let len = read_number(from)? as usize;
    if len > max {
        return Err(io::Error::other("The other side sent something unexpected"));
    }
    let mut bytes = vec![0; len];
    from.read_exact(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
