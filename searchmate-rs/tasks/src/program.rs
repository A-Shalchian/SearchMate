//! What is known about one program, for the panel next to the list.

use crate::list::{self, Raw, Row};
use crate::wide;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use windows_sys::Wdk::System::Threading::NtQueryInformationProcess;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Globalization::{DATE_SHORTDATE, GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// A line without a value is a heading.
pub type Line = (String, String);

pub fn line(label: &str, value: impl Into<String>) -> Line {
    (label.to_owned(), value.into())
}

pub fn all_as_text(lines: &[Line]) -> String {
    let text: String = lines.iter().map(|(label, value)| match (&label[..], &value[..]) {
        (label, "") => format!("\r\n{label}\r\n"),
        ("", value) => format!("{value}\r\n"),
        (label, value) => format!("{label}: {value}\r\n"),
    }).collect();
    text.trim().to_owned()
}

/// One line gives only its value, ready to paste in a search. A heading stands for everything below it.
pub fn as_text(lines: &[Line], chosen: &[usize]) -> String {
    let is_heading = |i: usize| lines[i].1.is_empty();
    match *chosen {
        [one] if !is_heading(one) => return lines[one].1.clone(),
        _ => {}
    }
    let mut all: Vec<usize> = Vec::new();
    for &i in chosen {
        all.push(i);
        if is_heading(i) {
            all.extend((i + 1..lines.len()).take_while(|&next| !is_heading(next)));
        }
    }
    all.sort_unstable();
    all.dedup();
    all_as_text(&all.into_iter().map(|i| lines[i].clone()).collect::<Vec<_>>())
}

/// The part that stays the same while a program runs, so it is read only once.
#[derive(Default)]
pub struct About {
    pub process: (u32, u64),
    title: String,
    file: Vec<Line>,
    start: Vec<Line>,
    command: String,
}

/// The process that started the others with the same name.
pub fn main_process<'a>(row: &Row, all: &'a [(Raw, f32)]) -> Option<&'a Raw> {
    let mut mine = all.iter().map(|r| &r.0).filter(|r| row.pids.contains(&r.pid));
    mine.clone().find(|r| !row.pids.contains(&r.parent)).or_else(|| mine.next())
}

impl About {
    /// What to show until `read` is done. That can take long when the file is on a network drive.
    pub fn waiting(row: &Row, main: &Raw) -> About {
        About { process: (main.pid, main.started), title: row.name.clone(), ..About::default() }
    }

    pub fn read(row: &Row, main: &Raw, all: &[(Raw, f32)]) -> About {
        let path = list::path_of(main.pid);
        let mut about = About { process: (main.pid, main.started), title: row.name.clone(), ..About::default() };
        if let Some(path) = &path {
            let text = version_texts(path);
            let known = |key: &str| text.get(key).filter(|t| !t.is_empty()).cloned();
            about.title = known("FileDescription").unwrap_or(about.title);
            for (label, key) in [("Made by", "CompanyName"), ("Product", "ProductName"), ("Version", "FileVersion")] {
                about.file.extend(known(key).map(|value| line(label, value)));
            }
            about.file.push(line("File", path));
            if let Ok(file) = std::fs::metadata(path) {
                about.file.push(line("File size", list::size(file.len())));
            }
        }
        if main.started > 0 {
            about.start.push(line("Started", when(main.started)));
        }
        let parent = all.iter().map(|r| &r.0).find(|r| r.pid == main.parent && r.started <= main.started);
        about.start.extend(parent.map(|p| line("Started by", list::short(&p.name))));
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, main.pid);
            if !process.is_null() {
                match owner(process) {
                    Some((user, admin)) => {
                        about.start.push(line("User", user));
                        about.start.push(line("Rights", if admin { "Administrator" } else { "Normal" }));
                    }
                    None => about.start.push(line("User", "Only shown with administrator rights")),
                }
                let (mut kind, mut native) = (0, 0);
                if IsWow64Process2(process, &mut kind, &mut native) != 0 {
                    about.start.push(line("Kind", if kind == 0 { "64-bit" } else { "32-bit" }));
                }
                about.command = command_line(process).unwrap_or_default();
                CloseHandle(process);
            }
        }
        about
    }

    pub fn lines(&self, row: &Row, main: &Raw, all: &[(Raw, f32)], gpu_memory: &HashMap<u32, u64>) -> Vec<Line> {
        let mine: Vec<&(Raw, f32)> = all.iter().filter(|r| row.pids.contains(&r.0.pid)).collect();
        let sum = |of: fn(&Raw) -> u64| mine.iter().map(|r| of(&r.0)).sum::<u64>();
        let (titles, stuck) = windows_of(&row.pids);
        let state = match () {
            _ if stuck => "Not responding",
            _ if !mine.is_empty() && mine.iter().all(|r| r.0.paused) => "Paused by Windows",
            _ => "Running",
        };
        let mut lines = vec![line(&self.title, "")];
        lines.extend(self.file.iter().cloned());
        lines.push(line("Right now", ""));
        lines.push(line("State", state));
        lines.push(line("CPU", format!("{:.1}%", row.cpu)));
        lines.push(line("CPU time", duration(sum(|r| r.cpu) / 10_000_000)));
        lines.push(line("Memory", list::size(row.memory)));
        lines.push(line("With shared memory", list::size(sum(|r| r.working_set))));
        lines.push(line("Reserved memory", list::size(sum(|r| r.committed))));
        lines.push(line("Graphics", format!("{:.1}%", row.gpu)));
        lines.push(line("Graphics memory", list::size(row.pids.iter().filter_map(|p| gpu_memory.get(p)).sum())));
        lines.push(line("Read and write", list::rate(row.io)));
        lines.push(line("Read since start", list::size(sum(|r| r.read))));
        lines.push(line("Written since start", list::size(sum(|r| r.written))));
        lines.push(line("Processes", row.pids.len().to_string()));
        lines.push(line("Threads", sum(|r| r.threads as u64).to_string()));
        lines.push(line("Handles", sum(|r| r.handles as u64).to_string()));
        lines.push(line("Priority", priority(main.priority)));
        lines.push(line("Start", ""));
        lines.extend(self.start.iter().cloned());
        if main.started > 0 {
            lines.push(line("Running for", duration(now().saturating_sub(main.started) / 10_000_000)));
        }
        if !self.command.is_empty() {
            lines.push(line("Command", &self.command));
        }
        if !titles.is_empty() {
            lines.push(line("Open windows", ""));
            lines.extend(titles.into_iter().enumerate().map(|(i, title)| line(&(i + 1).to_string(), title)));
        }
        let services = services(&row.pids);
        if !services.is_empty() {
            lines.push(line("Windows services in it", ""));
            lines.extend(services.into_iter().map(|(pid, name)| line(&pid.to_string(), name)));
        }
        lines.push(line("Processes by number", ""));
        let mut parts = mine;
        parts.sort_by_key(|r| std::cmp::Reverse(r.0.memory));
        lines.extend(parts.into_iter().map(|(r, cpu)| line(&r.pid.to_string(), format!("{}, {cpu:.1}% CPU, {} threads", list::size(r.memory), r.threads))));
        lines
    }
}

pub fn duration(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60);
    match () {
        _ if days > 0 => format!("{days} d {hours} h {minutes} min"),
        _ if hours > 0 => format!("{hours} h {minutes} min"),
        _ if minutes > 0 => format!("{minutes} min {} s", seconds % 60),
        _ => format!("{seconds} s"),
    }
}

fn priority(base: i32) -> &'static str {
    match base {
        ..=5 => "Low",
        6..=7 => "Below normal",
        8..=9 => "Normal",
        10..=12 => "Above normal",
        13..=15 => "High",
        _ => "Highest",
    }
}

fn now() -> u64 {
    let mut now = FILETIME::default();
    unsafe { GetSystemTimeAsFileTime(&mut now) };
    (now.dwHighDateTime as u64) << 32 | now.dwLowDateTime as u64
}

fn when(time: u64) -> String {
    let time = FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let (mut date, mut clock) = ([0u16; 80], [0u16; 80]);
    unsafe {
        FileTimeToSystemTime(&time, &mut utc);
        SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local);
        GetDateFormatEx(null(), DATE_SHORTDATE, &local, null(), date.as_mut_ptr(), 80, null());
        GetTimeFormatEx(null(), TIME_NOSECONDS, &local, null(), clock.as_mut_ptr(), 80);
    }
    format!("{} {}", text(&date), text(&clock))
}

/// The text up to the closing zero.
pub fn text(from: &[u16]) -> String {
    String::from_utf16_lossy(&from[..from.iter().position(|&c| c == 0).unwrap_or(from.len())])
}

/// # Safety
/// `from` is null or ends with a zero.
pub unsafe fn text_at(from: *const u16) -> String {
    if from.is_null() {
        return String::new();
    }
    unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(from, (0..).take_while(|&i| *from.add(i) != 0).count())) }
}

pub fn version_texts(path: &str) -> HashMap<&'static str, String> {
    let path = wide(path);
    let mut found = HashMap::new();
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), null_mut());
        let mut data = vec![0u64; size as usize / 8 + 1];
        if size == 0 || GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return found;
        }
        let ask = |place: &str| {
            let (mut at, mut len) = (null_mut(), 0);
            let ok = VerQueryValueW(data.as_ptr().cast(), wide(place).as_ptr(), &mut at, &mut len);
            (ok != 0 && len > 0).then_some((at as *const u16, len as usize))
        };
        let language = match ask("\\VarFileInfo\\Translation") {
            Some((at, 4..)) => format!("{:04x}{:04x}", *at, *at.add(1)),
            _ => "040904b0".into(),
        };
        for key in ["FileDescription", "CompanyName", "ProductName", "FileVersion"] {
            let value = [&language[..], "040904b0", "040904e4"].iter().find_map(|l| ask(&format!("\\StringFileInfo\\{l}\\{key}")));
            if let Some((at, len)) = value {
                found.insert(key, text(std::slice::from_raw_parts(at, len)).trim().to_owned());
            }
        }
    }
    found
}

/// The account a program runs under, and whether it has administrator rights.
unsafe fn owner(process: HANDLE) -> Option<(String, bool)> {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut len = 0;
        let mut raised = TOKEN_ELEVATION::default();
        GetTokenInformation(token, TokenElevation, (&raw mut raised).cast(), size_of::<TOKEN_ELEVATION>() as u32, &mut len);
        let mut user = [0u64; 32];
        let ok = GetTokenInformation(token, TokenUser, user.as_mut_ptr().cast(), size_of_val(&user) as u32, &mut len);
        CloseHandle(token);
        let (mut name, mut domain, mut a, mut b, mut kind) = ([0u16; 257], [0u16; 257], 257, 257, 0);
        let sid = (*(user.as_ptr() as *const TOKEN_USER)).User.Sid;
        if ok == 0 || LookupAccountSidW(null(), sid, name.as_mut_ptr(), &mut a, domain.as_mut_ptr(), &mut b, &mut kind) == 0 {
            return None;
        }
        Some((text(&name), raised.TokenIsElevated != 0))
    }
}

unsafe fn command_line(process: HANDLE) -> Option<String> {
    const COMMAND_LINE: i32 = 60;
    let mut buffer = vec![0u64; 8200];
    unsafe {
        let bytes = buffer.len() as u32 * 8;
        if NtQueryInformationProcess(process, COMMAND_LINE, buffer.as_mut_ptr().cast(), bytes, &mut 0) < 0 {
            return None;
        }
        let words = &*(buffer.as_ptr() as *const UNICODE_STRING);
        if words.Buffer.is_null() {
            return None;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(words.Buffer, words.Length as usize / 2)).trim().to_owned())
    }
}

struct Search<'a> {
    pids: &'a [u32],
    titles: Vec<String>,
    stuck: bool,
}

/// The titles of the open windows, and whether one of them has stopped answering.
fn windows_of(pids: &[u32]) -> (Vec<String>, bool) {
    unsafe extern "system" fn each(window: HWND, search: LPARAM) -> i32 {
        unsafe {
            let search = &mut *(search as *mut Search);
            let mut pid = 0;
            GetWindowThreadProcessId(window, &mut pid);
            if IsWindowVisible(window) != 0 && search.pids.contains(&pid) {
                search.stuck |= IsHungAppWindow(window) != 0;
                let mut title = [0u16; 256];
                // Asking its own window would ask this program itself in the middle of its work.
                if pid != GetCurrentProcessId() && GetWindowTextW(window, title.as_mut_ptr(), 256) > 0 {
                    search.titles.push(text(&title));
                }
            }
        }
        1
    }
    let mut search = Search { pids, titles: Vec::new(), stuck: false };
    unsafe { EnumWindows(Some(each), &raw mut search as LPARAM) };
    (search.titles, search.stuck)
}

fn services(pids: &[u32]) -> Vec<(u32, String)> {
    let mut found = Vec::new();
    unsafe {
        let manager = OpenSCManagerW(null(), null(), SC_MANAGER_ENUMERATE_SERVICE);
        if manager.is_null() {
            return found;
        }
        let (mut needed, mut count) = (0, 0);
        let mut buffer: Vec<u64> = Vec::new();
        for _ in 0..3 {
            let mut resume = 0;
            let bytes = buffer.len() as u32 * 8;
            let ok = EnumServicesStatusExW(
                manager, SC_ENUM_PROCESS_INFO, SERVICE_WIN32, SERVICE_ACTIVE, buffer.as_mut_ptr().cast(), bytes, &mut needed, &mut count, &mut resume, null(),
            );
            if ok != 0 {
                let all = std::slice::from_raw_parts(buffer.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW, count as usize);
                let mine = all.iter().filter(|s| pids.contains(&s.ServiceStatusProcess.dwProcessId));
                found = mine.map(|s| (s.ServiceStatusProcess.dwProcessId, text_at(s.lpDisplayName))).collect();
                break;
            }
            buffer.resize(buffer.len() + needed as usize / 8 + 512, 0);
        }
        CloseServiceHandle(manager);
    }
    found
}
