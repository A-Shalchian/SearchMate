use std::collections::HashMap;
use std::time::Instant;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;

const TOO_SMALL: i32 = 0xC000_0004_u32 as i32;

/// One reading of a process, straight from Windows.
#[derive(Clone, Debug, Default)]
pub struct Raw {
    pub pid: u32,
    pub name: String,
    /// In units of 100 ns.
    pub cpu: u64,
    pub started: u64,
    pub memory: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub name: String,
    pub pids: Vec<u32>,
    /// In percent of the whole computer.
    pub cpu: f32,
    pub memory: u64,
    /// The start of the first process, to be sure that a number was not given to another program since.
    pub started: Vec<u64>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sort {
    Name,
    Cpu,
    Memory,
}

/// `SYSTEM_PROCESS_INFORMATION` hides these fields behind reserved names. Their places are the same in all 64-bit versions.
const PRIVATE_SET: usize = 8;
const CREATED: usize = 32;
const USER_TIME: usize = 40;
const KERNEL_TIME: usize = 48;

pub fn read(buffer: &mut Vec<u64>) -> Vec<Raw> {
    let mut needed = 0;
    loop {
        let bytes = (buffer.len() * 8) as u32;
        let status = unsafe { NtQuerySystemInformation(SystemProcessInformation, buffer.as_mut_ptr().cast(), bytes, &mut needed) };
        if status == TOO_SMALL {
            buffer.resize(needed as usize / 8 + 8192, 0);
        } else if status < 0 {
            return Vec::new();
        } else {
            break;
        }
    }
    let mut found = Vec::with_capacity(400);
    let mut at = buffer.as_ptr() as *const u8;
    loop {
        unsafe {
            let info = &*(at as *const SYSTEM_PROCESS_INFORMATION);
            let number = |place: usize| *(at.add(place) as *const u64);
            let pid = info.UniqueProcessId as usize as u32;
            if pid != 0 {
                let name = &info.ImageName;
                let name = if name.Buffer.is_null() {
                    String::from("System")
                } else {
                    String::from_utf16_lossy(std::slice::from_raw_parts(name.Buffer, name.Length as usize / 2))
                };
                found.push(Raw {
                    pid,
                    name,
                    cpu: number(USER_TIME) + number(KERNEL_TIME),
                    started: number(CREATED),
                    memory: number(PRIVATE_SET),
                });
            }
            if info.NextEntryOffset == 0 {
                return found;
            }
            at = at.add(info.NextEntryOffset as usize);
        }
    }
}

#[derive(Default)]
pub struct Sampler {
    buffer: Vec<u64>,
    before: HashMap<(u32, u64), u64>,
    taken: Option<Instant>,
    cores: u64,
}

impl Sampler {
    pub fn sample(&mut self) -> Vec<(Raw, f32)> {
        if self.cores == 0 {
            self.cores = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1) as u64;
        }
        let raw = read(&mut self.buffer);
        let room = self.taken.replace(Instant::now()).map_or(0, |t| t.elapsed().as_nanos() as u64 / 100) * self.cores;
        let before = std::mem::take(&mut self.before);
        self.before = raw.iter().map(|r| ((r.pid, r.started), r.cpu)).collect();
        raw.into_iter()
            .map(|r| {
                let used = before.get(&(r.pid, r.started)).map_or(0, |b| r.cpu.saturating_sub(*b));
                let cpu = if room == 0 { 0.0 } else { (used as f64 * 100.0 / room as f64).min(100.0) as f32 };
                (r, cpu)
            })
            .collect()
    }
}

/// Programs with the same name in one row, like a browser with its many helpers.
pub fn group(all: &[(Raw, f32)], find: &str) -> Vec<Row> {
    let find = find.to_lowercase();
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut rows: Vec<Row> = Vec::new();
    for (raw, cpu) in all {
        let key = raw.name.to_lowercase();
        if !key.contains(&find) && raw.pid.to_string() != find {
            continue;
        }
        let i = *places.entry(key).or_insert_with(|| {
            let name = raw.name.strip_suffix(".exe").unwrap_or(&raw.name).to_owned();
            rows.push(Row { name, ..Row::default() });
            rows.len() - 1
        });
        rows[i].pids.push(raw.pid);
        rows[i].started.push(raw.started);
        rows[i].cpu += cpu;
        rows[i].memory += raw.memory;
    }
    rows
}

pub fn sort(rows: &mut [Row], by: Sort, backwards: bool) {
    rows.sort_by(|a, b| {
        let names = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
        let order = match by {
            Sort::Name => names(),
            Sort::Cpu => b.cpu.total_cmp(&a.cpu).then_with(|| b.memory.cmp(&a.memory)),
            Sort::Memory => b.memory.cmp(&a.memory),
        };
        if backwards { order.reverse() } else { order }.then_with(names)
    });
}

/// Ending one of these stops Windows at once, or signs the user out.
const VITAL: [&str; 11] =
    ["system", "registry", "memory compression", "secure system", "smss", "csrss", "wininit", "winlogon", "services", "lsass", "dwm"];

pub fn is_vital(row: &Row) -> bool {
    VITAL.contains(&row.name.to_lowercase().as_str())
}

#[derive(Debug, PartialEq)]
pub enum Ended {
    All,
    NotAllowed,
    Failed,
}

/// Windows keeps a program that has ended for as long as another one looks at it, and refuses to end it again.
unsafe fn is_over(process: HANDLE) -> bool {
    let mut code = 0;
    unsafe { GetExitCodeProcess(process, &mut code) != 0 && code != STILL_ACTIVE as u32 }
}

pub fn end(row: &Row) -> Ended {
    if is_vital(row) {
        return Ended::NotAllowed;
    }
    let mut result = Ended::All;
    for (&pid, &started) in row.pids.iter().zip(&row.started) {
        if pid == std::process::id() {
            continue;
        }
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                result = match GetLastError() {
                    ERROR_ACCESS_DENIED => Ended::NotAllowed,
                    ERROR_INVALID_PARAMETER => result,
                    _ => Ended::Failed,
                };
                continue;
            }
            let (mut made, mut a, mut b, mut c) = Default::default();
            GetProcessTimes(process, &mut made, &mut a, &mut b, &mut c);
            let made = (made.dwHighDateTime as u64) << 32 | made.dwLowDateTime as u64;
            if made == started && TerminateProcess(process, 1) == 0 && !is_over(process) {
                result = Ended::Failed;
            }
            CloseHandle(process);
        }
    }
    result
}

pub fn path_of(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        (ok != 0).then(|| String::from_utf16_lossy(&path[..len as usize]))
    }
}

/// Used and total memory of the computer.
pub fn memory() -> (u64, u64) {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m) };
    (m.ullTotalPhys - m.ullAvailPhys, m.ullTotalPhys)
}

pub fn size(bytes: u64) -> String {
    let mb = bytes as f64 / 1048576.0;
    if mb >= 1024.0 { format!("{:.1} GB", mb / 1024.0) } else if mb >= 100.0 { format!("{mb:.0} MB") } else { format!("{mb:.1} MB") }
}
