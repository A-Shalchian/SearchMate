use std::ptr::null_mut;
use windows_sys::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
use windows_sys::Win32::System::SystemServices::HEAP_OPTIMIZE_RESOURCES_INFORMATION;
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetProcessInformation,
};

/// Call after dropping whatever the hidden window does not need. Freed heap blocks stay
/// cached by the allocator, and unused pages stay in RAM, until Windows is told to take them.
pub fn enter() {
    unsafe {
        let info = HEAP_OPTIMIZE_RESOURCES_INFORMATION { Version: 1, Flags: 0 };
        HeapSetInformation(null_mut(), HeapOptimizeResources, &info as *const _ as _, size_of_val(&info));
        set_efficiency_mode(true);
        K32EmptyWorkingSet(GetCurrentProcess());
    }
}

pub fn leave() {
    unsafe { set_efficiency_mode(false) };
}

unsafe fn set_efficiency_mode(on: bool) {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
        StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &state as *const _ as _,
            size_of_val(&state) as u32,
        );
    }
}

pub fn process_memory_mb() -> (f64, f64) {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size_of_val(&c) as u32) };
    let mb = |b: usize| b as f64 / 1_048_576.0;
    (mb(c.WorkingSetSize), mb(c.PagefileUsage))
}
