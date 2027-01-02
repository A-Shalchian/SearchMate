//! The parts of the computer, and which of them can be changed for better ones.
//!
//! The main board keeps a table of itself (SMBIOS, DMTF document DSP0134) that says how much memory it takes.
//! `limits` has what the makers of the processors say. Together they work for every computer, without the internet.

use crate::computer::{Parts, firmware, size};
use crate::limits::{self, Limit};
use crate::program::{Line, line, text};
use crate::wide;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::IOCTL_DISK_GET_DRIVE_GEOMETRY_EX;
use windows_sys::Win32::System::Power::*;

const GB: u64 = 1 << 30;

/// One thing in the table of the main board.
pub struct Entry<'a> {
    pub kind: u8,
    bytes: &'a [u8],
    texts: Vec<String>,
}

impl Entry<'_> {
    pub fn byte(&self, at: usize) -> u8 {
        self.bytes.get(at).copied().unwrap_or(0)
    }

    pub fn number(&self, at: usize) -> u64 {
        u16::from_le_bytes([self.byte(at), self.byte(at + 1)]) as u64
    }

    pub fn long(&self, at: usize) -> u64 {
        self.number(at) | self.number(at + 2) << 16
    }

    pub fn words(&self, at: usize) -> String {
        (self.byte(at) as usize).checked_sub(1).and_then(|i| self.texts.get(i)).cloned().unwrap_or_default()
    }
}

pub fn entries(table: &[u8]) -> Vec<Entry<'_>> {
    const HEADER: usize = 8;
    let mut all = Vec::new();
    let mut rest = table.get(HEADER..).unwrap_or_default();
    while let [kind, len, ..] = *rest {
        let Some((bytes, after)) = rest.split_at_checked(len as usize).filter(|_| len >= 4) else { break };
        let end = after.windows(2).position(|w| w == [0, 0]).map_or(after.len(), |i| i + 2);
        let texts = after[..end].split(|&b| b == 0).map(|t| String::from_utf8_lossy(t).trim().to_owned()).collect();
        all.push(Entry { kind, bytes, texts });
        rest = &after[end..];
    }
    all
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stick {
    pub place: String,
    /// 0 when the place is empty.
    pub bytes: u64,
    pub kind: u8,
    pub form: u8,
    pub speed: u64,
    pub maker: String,
    pub number: String,
}

impl Stick {
    fn read(entry: &Entry) -> Stick {
        let bytes = match entry.number(0x0C) {
            0 | 0xFFFF => 0,
            0x7FFF => entry.long(0x1C) << 20,
            n if n & 0x8000 != 0 => (n & 0x7FFF) << 10,
            n => n << 20,
        };
        Stick {
            place: entry.words(0x10),
            bytes,
            kind: entry.byte(0x12),
            form: entry.byte(0x0E),
            speed: [entry.number(0x20), entry.number(0x15)].into_iter().find(|&s| s != 0).unwrap_or(0),
            maker: entry.words(0x17),
            number: entry.words(0x1A),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self.kind {
            0x13 => "DDR2",
            0x18 => "DDR3",
            0x1A => "DDR4",
            0x1D => "LPDDR3",
            0x1E => "LPDDR4",
            0x22 => "DDR5",
            0x23 => "LPDDR5",
            _ => "",
        }
    }

    /// LPDDR chips are soldered, also when the table calls them a stick.
    fn is_soldered(&self) -> bool {
        matches!(self.form, 0x05 | 0x0B | 0x10) || matches!(self.kind, 0x1B..=0x1E | 0x23)
    }

    fn form(&self) -> &'static str {
        match self.form {
            0x0D => "SO-DIMM",
            0x09 => "DIMM",
            _ => "",
        }
    }

    /// The biggest stick that shops sell.
    fn biggest(&self) -> Option<u64> {
        Some(match self.kind {
            0x18 => 8,
            0x1A => 32,
            0x22 => 64,
            _ => return None,
        })
    }

    pub fn line(&self) -> Line {
        if self.bytes == 0 {
            return line(&self.place, "Empty");
        }
        let speed = if self.speed > 0 { format!("{} MT/s", self.speed) } else { String::new() };
        line(&self.place, joined(&[&size(self.bytes), self.kind(), &speed, &self.maker, &self.number]))
    }
}

fn joined(words: &[&str]) -> String {
    words.iter().filter(|w| !w.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// What the main board says about itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Board {
    pub chassis: u8,
    pub socket: u8,
    /// The most memory it takes, in bytes. 0 when it does not say.
    pub most: u64,
    pub sticks: Vec<Stick>,
    /// The kind of each slot for cards, and whether it is free.
    pub slots: Vec<(u8, bool)>,
}

impl Board {
    pub fn read(table: &[u8]) -> Board {
        const SYSTEM_MEMORY: u8 = 3;
        const ELSEWHERE: u64 = 0x8000_0000;
        let all = entries(table);
        let mut board = Board::default();
        let mut arrays = Vec::new();
        for entry in all.iter().filter(|e| e.kind == 16 && e.byte(5) == SYSTEM_MEMORY) {
            arrays.push(entry.number(2));
            board.most += match entry.long(7) {
                ELSEWHERE => entry.long(0x0F) | entry.long(0x13) << 32,
                kilobytes => kilobytes << 10,
            };
        }
        for entry in &all {
            match entry.kind {
                3 if board.chassis == 0 => board.chassis = entry.byte(5) & 0x7F,
                4 if board.socket == 0 => board.socket = entry.byte(0x19),
                9 => board.slots.push((entry.byte(5), entry.byte(7) == 3)),
                17 if arrays.is_empty() || arrays.contains(&entry.number(4)) => board.sticks.push(Stick::read(entry)),
                _ => {}
            }
        }
        board
    }

    fn is_portable(&self) -> bool {
        matches!(self.chassis, 0x08..=0x0B | 0x0E | 0x1E..=0x20)
    }

    /// All-in-one, mini and stick computers are built like laptops inside.
    fn is_small(&self) -> bool {
        matches!(self.chassis, 0x0D | 0x22..=0x24)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Drive {
    pub name: String,
    pub bytes: u64,
    pub bus: u32,
    /// None when Windows does not know.
    pub spins: Option<bool>,
}

impl Drive {
    fn is_soldered(&self) -> bool {
        matches!(self.bus, 12 | 13 | 19)
    }

    fn is_outside(&self) -> bool {
        matches!(self.bus, 4 | 7)
    }

    fn kind(&self) -> &'static str {
        match (self.bus, self.spins) {
            (17, _) => "NVMe SSD",
            (12 | 13, _) => "eMMC",
            (19, _) => "UFS",
            (7, _) => "USB",
            (_, Some(true)) => "hard disk",
            (_, Some(false)) => "SATA SSD",
            _ => "",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Battery {
    pub name: String,
    /// In mWh.
    pub new: u32,
    pub now: u32,
    pub rounds: u32,
}

impl Battery {
    fn health(&self) -> Option<u32> {
        (self.new > 0 && self.now > 0).then(|| (self.now as u64 * 100 / self.new as u64).min(100) as u32)
    }
}

/// Everything that the advice depends on.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub board: Board,
    pub processor: String,
    pub is_virtual: bool,
    pub is_portable: bool,
    pub drives: Vec<Drive>,
    pub battery: Option<Battery>,
    /// How much of the memory is in use, in percent.
    pub memory_used: u64,
}

pub struct Hardware {
    pub lines: Vec<Line>,
    /// Words that find the page of the maker.
    pub search: String,
}

impl Hardware {
    pub fn read() -> Hardware {
        let parts = Parts::read();
        let board = Board::read(&firmware());
        let is_portable = board.is_portable() || !board.is_small() && matches!(board.chassis, 0..=2) && is_mobile();
        let (used, total) = crate::list::memory();
        let found = Found {
            processor: parts.processor_name().to_owned(),
            is_virtual: is_virtual(&format!("{} {}", parts.maker(), parts.model())),
            is_portable,
            drives: drives(),
            battery: battery(),
            memory_used: used * 100 / total.max(1),
            board,
        };
        let mut lines = vec![line("Computer", "")];
        lines.extend(parts.system.iter().cloned());
        lines.push(line("Processor", ""));
        lines.extend(parts.processor.iter().cloned());
        lines.push(line("Memory", ""));
        let all: u64 = found.board.sticks.iter().map(|s| s.bytes).sum();
        if all > 0 {
            lines.push(line("Together", size(all)));
        }
        lines.extend(found.board.sticks.iter().enumerate().map(|(i, s)| line(&format!("Place {}", i + 1), s.line().1)));
        lines.push(line("Graphics", ""));
        for (name, more) in &parts.graphics {
            lines.push(line("Name", name));
            lines.extend(more.iter().cloned());
        }
        lines.push(line("Drives", ""));
        for drive in &found.drives {
            lines.push(line("Name", joined(&[&drive.name, drive.kind()])));
            lines.push(line("Size", format!("{} GB on the box, {} in Windows", (drive.bytes as f64 / 1e9).round(), size(drive.bytes))));
        }
        let screens = screens();
        if !screens.is_empty() {
            lines.push(line("Screens", ""));
            lines.extend(screens);
        }
        if let Some(battery) = &found.battery {
            lines.push(line("Battery", ""));
            lines.extend(battery_lines(battery));
        }
        let cards = network_cards();
        if !cards.is_empty() {
            lines.push(line("Network cards", ""));
            lines.extend(cards.into_iter().map(|c| line("Name", c)));
        }
        lines.extend(advice(&found));
        let search = format!("{} {} {} maximum memory upgrade", parts.maker(), parts.family(), parts.model());
        Hardware { lines, search }
    }
}

fn is_virtual(name: &str) -> bool {
    let name = name.to_lowercase();
    ["virtual", "vmware", "qemu", "kvm", "parallels"].iter().any(|v| name.contains(v))
}

pub fn advice(found: &Found) -> Vec<Line> {
    let mut lines = vec![line("What you can change", "")];
    if found.is_virtual {
        lines.push(line("Parts", "This is a virtual computer. Its parts are set in the program that runs it."));
        return lines;
    }
    let limit = limits::of(&found.processor);
    lines.extend(memory(&found.board, limit));
    lines.push(drive(found));
    lines.push(graphics(found));
    lines.push(processor(found));
    if let Some(health) = found.battery.as_ref().and_then(Battery::health) {
        lines.push(line("Battery", format!("It still holds {health}% of what it held when it was new.")));
    }
    lines.push(line("Is it too old?", ""));
    if let Some(limit) = limit {
        lines.push(line("Processor from", limit.year.to_string()));
        let eleven = if limit.eleven { "Yes, the processor is on Microsoft's list." } else { "No, the processor is not on Microsoft's list." };
        lines.push(line("Made for Windows 11", eleven));
    }
    let worth = worth_changing(found, limit);
    for (i, what) in worth.iter().enumerate() {
        lines.push(line(if i == 0 { "Worth changing" } else { "" }, what));
    }
    if worth.is_empty() {
        lines.push(line("Worth changing", "Nothing has to be changed."));
    }
    lines
}

/// Memory comes in whole numbers, except on computers that keep a part for themselves.
fn whole(bytes: u64) -> String {
    if bytes % GB == 0 { format!("{} GB", bytes / GB) } else { size(bytes) }
}

fn memory(board: &Board, limit: Option<Limit>) -> Vec<Line> {
    let mut lines = Vec::new();
    let filled: Vec<&Stick> = board.sticks.iter().filter(|s| s.bytes > 0).collect();
    let have: u64 = filled.iter().map(|s| s.bytes).sum();
    let Some(stick) = filled.iter().find(|s| !s.is_soldered()).or(filled.first()) else {
        return vec![line("Memory", "The main board does not say.")];
    };
    let soldered: u64 = filled.iter().filter(|s| s.is_soldered()).map(|s| s.bytes).sum();
    let free = board.sticks.iter().filter(|s| s.bytes == 0).count() as u64;
    // Boards with LPDDR chips often list places that are not there.
    if soldered == have && (free == 0 || stick.kind != 0x1A && stick.kind != 0x22 && stick.kind != 0x18) {
        lines.push(line("Memory", format!("No. The {} are soldered to the main board.", whole(have))));
        return lines;
    }
    let places = filled.iter().filter(|s| !s.is_soldered()).count() as u64 + free;
    let board_says = Some(board.most).filter(|&m| m >= have);
    let processor_says = limit.map(|l| l.gb as u64 * GB).filter(|&m| m >= have);
    let shops_say = stick.biggest().map(|b| soldered + places * b * GB);
    let most = if board_says.is_none() && processor_says.is_none() { None } else { [board_says, processor_says, shops_say].into_iter().flatten().min() };
    let Some(most) = most else {
        lines.push(line("Memory", format!("Yes, but the main board does not say how much. You have {}.", whole(have))));
        return lines;
    };
    if most <= have {
        lines.push(line("Memory", format!("No need. {} is the most it takes.", whole(have))));
        return lines;
    }
    lines.push(line("Memory", format!("Yes, up to {}. You have {} now.", whole(most), whole(have))));
    let fits: Vec<String> = [4, 8, 16, 24, 32, 48, 64]
        .into_iter()
        .filter(|&s| stick.biggest().is_none_or(|b| s <= b) && (stick.kind == 0x22 || s != 24 && s != 48))
        .map(|s| (s, soldered + places * s * GB))
        .filter(|&(_, all)| all > have && all <= most)
        .map(|(s, all)| {
            let plus = if soldered > 0 { "soldered + " } else { "" };
            format!("{} GB ({plus}{places} x {s} GB)", all / GB)
        })
        .collect();
    if !fits.is_empty() {
        lines.push(line("Sizes that fit", fits.join(", ")));
    }
    let speed = if stick.speed > 0 { format!("{} MT/s", stick.speed) } else { String::new() };
    let buy = joined(&[stick.kind(), stick.form(), &speed]);
    if !buy.is_empty() {
        lines.push(line("What to buy", buy));
    }
    let free = match free {
        0 => "all full, so old sticks have to come out".into(),
        free => format!("{free} free"),
    };
    lines.push(line("Places for sticks", format!("{places}, {free}")));
    let says = |who: &str, much: Option<u64>| format!("{who} says {}", much.map_or("nothing".into(), whole));
    lines.push(line("Checked with", format!("{}, {}", says("the main board", board_says), says("the maker of the processor", processor_says))));
    lines
}

fn drive(found: &Found) -> Line {
    const M2_FOR_DRIVES: u8 = 0x17;
    let inside: Vec<&Drive> = found.drives.iter().filter(|d| !d.is_outside()).collect();
    let says = if inside.is_empty() {
        "Windows does not say what is inside."
    } else if inside.iter().all(|d| d.is_soldered()) {
        "No. It is soldered to the main board."
    } else if found.board.slots.contains(&(M2_FOR_DRIVES, true)) {
        "Yes, for a bigger one. There is also a free M.2 place for a second one."
    } else {
        "Yes, for a bigger one. Windows can't see if there is a free place for a second one. The maker's page says it."
    };
    line("Drive", says)
}

fn graphics(found: &Found) -> Line {
    let slot = |kinds: &[u8]| found.board.slots.iter().any(|s| kinds.contains(&s.0));
    let says = if slot(&[0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E]) {
        "Maybe. The main board has a place for MXM cards, but few are sold."
    } else if found.is_portable {
        "No. In a laptop the graphics chip is soldered to the main board."
    } else if found.board.is_small() {
        "No. There is no room for a card in this kind of computer."
    } else if slot(&[0xAA, 0xB0, 0xB6, 0xBD, 0xC3]) {
        "Yes. There is a place for a full-size card. Check the room in the case and the power supply first."
    } else {
        "The main board does not say if it has a place for a full-size card."
    };
    line("Graphics", says)
}

fn processor(found: &Found) -> Line {
    let socket = match found.board.socket {
        0x24 => "LGA1155",
        0x2D => "LGA1150",
        0x31 => "AM4",
        0x32 => "LGA1151",
        0x3E => "LGA1200",
        0x40 => "LGA1700",
        0x49 => "AM5",
        _ => "",
    };
    line("Processor", if matches!(found.board.socket, 0x16 | 0x1F | 0x21 | 0x27) {
        "Maybe. It sits in a socket, but only old processors fit.".into()
    } else if found.is_portable {
        "No. In a laptop it is soldered to the main board.".into()
    } else if !socket.is_empty() {
        format!("Yes, for another one with socket {socket} that is on the list of the main board's maker.")
    } else {
        "The main board does not say.".into()
    })
}

const NEARLY_FULL: u64 = 80;

fn worth_changing(found: &Found, limit: Option<Limit>) -> Vec<String> {
    let mut worth: Vec<String> = Vec::new();
    let inside = || found.drives.iter().filter(|d| !d.is_outside());
    if inside().next().is_some() && inside().all(|d| d.spins == Some(true)) {
        worth.push("The hard disk, for an SSD. This makes the biggest difference.".into());
    }
    let have: u64 = found.board.sticks.iter().map(|s| s.bytes).sum();
    let can = memory(&found.board, limit).first().is_some_and(|l| l.1.starts_with("Yes"));
    if have > 0 && have <= 8 * GB {
        worth.push(if can { "The memory. 8 GB or less fills up fast." } else { "The memory is small, but it can't be changed." }.into());
    } else if can && found.memory_used >= NEARLY_FULL {
        worth.push(format!("The memory, if it is often this full. {}% is in use now.", found.memory_used));
    }
    if found.battery.as_ref().and_then(Battery::health).is_some_and(|h| h < 60) {
        worth.push("The battery. It lost a lot of what it could hold.".into());
    }
    if limit.is_some_and(|l| !l.eleven) {
        worth.push("The computer, some day. Windows 10 no longer gets free updates, and the processor is too old for Windows 11.".into());
    }
    worth
}

fn battery_lines(battery: &Battery) -> Vec<Line> {
    let hours = |mwh: u32| format!("{:.1} Wh", mwh as f64 / 1000.0);
    let mut lines = vec![line("Name", &battery.name)];
    if battery.health().is_some() {
        lines.push(line("When new", hours(battery.new)));
        lines.push(line("Now", hours(battery.now)));
    }
    if battery.rounds > 0 {
        lines.push(line("Charged", format!("{} times", battery.rounds)));
    }
    lines.retain(|l| !l.1.is_empty());
    lines
}

fn is_mobile() -> bool {
    [PlatformRoleMobile, PlatformRoleSlate].contains(&unsafe { PowerDeterminePlatformRoleEx(POWER_PLATFORM_ROLE_V2) })
}

struct Handle(HANDLE);

impl Handle {
    fn open(path: &[u16], access: u32) -> Option<Handle> {
        let handle = unsafe { CreateFileW(path.as_ptr(), access, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut()) };
        (handle != INVALID_HANDLE_VALUE).then_some(Handle(handle))
    }

    /// The number of bytes of the answer.
    fn ask<Q, A>(&self, code: u32, question: &Q, answer: &mut A) -> Option<usize> {
        let mut len = 0;
        let (q, a) = (size_of::<Q>() as u32, size_of::<A>() as u32);
        let ok = unsafe { DeviceIoControl(self.0, code, (question as *const Q).cast(), q, (answer as *mut A).cast(), a, &mut len, null_mut()) };
        (ok != 0).then_some(len as usize)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn drives() -> Vec<Drive> {
    const QUERY_PROPERTY: u32 = 0x002D_1400;
    const SEEK_PENALTY: u32 = 7;
    const MOST: u32 = 32;
    (0..MOST).filter_map(|i| {
        let handle = Handle::open(&wide(&format!("\\\\.\\PhysicalDrive{i}")), 0)?;
        let mut about = [0u8; 1024];
        handle.ask(QUERY_PROPERTY, &[0u32; 3], &mut about)?;
        let number = |at: usize| u32::from_le_bytes([about[at], about[at + 1], about[at + 2], about[at + 3]]);
        let words = |at: usize| match number(at) as usize {
            0 => String::new(),
            from => String::from_utf8_lossy(about.get(from..).unwrap_or_default().split(|&b| b == 0).next().unwrap_or_default()).trim().to_owned(),
        };
        let mut geometry = [0u64; 32];
        const SIZE: usize = 3;
        let bytes = handle.ask(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &(), &mut geometry).map_or(0, |_| geometry[SIZE]);
        let mut seek = [0u8; 12];
        let spins = handle.ask(QUERY_PROPERTY, &[SEEK_PENALTY, 0, 0], &mut seek).filter(|&len| len >= 9).map(|_| seek[8] != 0);
        Some(Drive { name: joined(&[words(12).as_str(), &words(16)].map(|w| if w == "NVMe" { "" } else { w })), bytes, bus: number(28), spins })
    }).filter(|d| d.bytes > 0).collect()
}

fn battery() -> Option<Battery> {
    unsafe {
        let mut len = 0;
        if CM_Get_Device_Interface_List_SizeW(&mut len, &GUID_DEVICE_BATTERY, null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return None;
        }
        let mut paths = vec![0u16; len as usize];
        if CM_Get_Device_Interface_ListW(&GUID_DEVICE_BATTERY, null(), paths.as_mut_ptr(), len, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS {
            return None;
        }
        paths.split(|&c| c == 0).filter(|p| !p.is_empty()).find_map(|path| {
            let path: Vec<u16> = path.iter().copied().chain([0]).collect();
            let handle = Handle::open(&path, GENERIC_READ | GENERIC_WRITE)?;
            let mut tag = 0u32;
            handle.ask(IOCTL_BATTERY_QUERY_TAG, &0u32, &mut tag)?;
            let question = |what| BATTERY_QUERY_INFORMATION { BatteryTag: tag, InformationLevel: what, AtRate: 0 };
            let mut about = BATTERY_INFORMATION::default();
            handle.ask(IOCTL_BATTERY_QUERY_INFORMATION, &question(BatteryInformation), &mut about)?;
            // Without this the numbers have no unit that means anything.
            if about.Capabilities & BATTERY_CAPACITY_RELATIVE != 0 {
                return None;
            }
            let mut name = [0u16; 128];
            let _ = handle.ask(IOCTL_BATTERY_QUERY_INFORMATION, &question(BatteryDeviceName), &mut name);
            Some(Battery { name: text(&name), new: about.DesignedCapacity, now: about.FullChargedCapacity, rounds: about.CycleCount })
        })
    }
}

fn screens() -> Vec<Line> {
    let mut lines = Vec::new();
    unsafe {
        for i in 0.. {
            let mut card = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            if EnumDisplayDevicesW(null(), i, &mut card, 0) == 0 {
                break;
            }
            let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
            if card.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP == 0 || EnumDisplaySettingsW(card.DeviceName.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) == 0 {
                continue;
            }
            const WITH_PATH: u32 = 1;
            let mut screen = DISPLAY_DEVICEW { cb: size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            let found = EnumDisplayDevicesW(card.DeviceName.as_ptr(), 0, &mut screen, WITH_PATH) != 0;
            let (name, inches) = if found { about_screen(&screen_data(&text(&screen.DeviceID))) } else { Default::default() };
            let inches = inches.map_or(String::new(), |i| format!("{i:.1} inch"));
            lines.push(line("Name", joined(&[if name.is_empty() { "Screen" } else { &name }, &inches])));
            lines.push(line("Picture", format!("{} x {} at {} Hz", mode.dmPelsWidth, mode.dmPelsHeight, mode.dmDisplayFrequency)));
        }
    }
    lines
}

/// What the screen says about itself (EDID). The path is `\\?\DISPLAY#model#place#{kind}`.
fn screen_data(path: &str) -> Vec<u8> {
    let mut parts = path.trim_start_matches("\\\\?\\").split('#');
    let (Some(root), Some(model), Some(place)) = (parts.next(), parts.next(), parts.next()) else { return Vec::new() };
    crate::computer::registry(&format!("SYSTEM\\CurrentControlSet\\Enum\\{root}\\{model}\\{place}\\Device Parameters"), "EDID")
}

/// The name, and the size from corner to corner.
pub fn about_screen(data: &[u8]) -> (String, Option<f64>) {
    const NAME: u8 = 0xFC;
    const WORDS: u8 = 0xFE;
    if data.len() < 128 {
        return Default::default();
    }
    let note = |kind: u8| {
        let notes = data[54..126].chunks_exact(18).filter(|n| n[..3] == [0, 0, 0] && n[3] == kind);
        notes.map(|n| String::from_utf8_lossy(n[5..].split(|&b| b == b'\n').next().unwrap_or_default()).trim().to_owned()).rfind(|n| !n.is_empty())
    };
    let centimeters = [data[21] as f64, data[22] as f64];
    let high = data[68] as u32;
    let millimeters = [data[66] as u32 | high >> 4 << 8, data[67] as u32 | (high & 15) << 8].map(|n| n as f64 / 10.0);
    // Some screens write the shape of the picture here, as 16 by 9, so the two have to agree.
    let agree = millimeters.iter().zip(centimeters).all(|(a, b)| (a - b).abs() <= 1.0);
    let [wide, tall] = if agree { millimeters } else { centimeters };
    let inches = (wide > 0.0 && tall > 0.0).then(|| wide.hypot(tall) / 2.54);
    (note(NAME).or_else(|| note(WORDS)).unwrap_or_default(), inches)
}

fn network_cards() -> Vec<String> {
    let mut names = Vec::new();
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = null_mut();
        if GetIfTable2(&mut table) != 0 {
            return names;
        }
        for card in std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) {
            let flags = card.InterfaceAndOperStatusFlags._bitfield;
            let (hardware, filter) = (flags & 1 != 0, flags & 2 != 0);
            let name = text(&card.Description);
            if hardware && !filter && !names.contains(&name) {
                names.push(name);
            }
        }
        FreeMibTable(table.cast());
    }
    names
}

pub fn for_address(words: &str) -> String {
    words.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}
