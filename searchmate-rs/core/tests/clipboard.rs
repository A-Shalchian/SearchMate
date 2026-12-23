use searchmate_core::clipboard;
use std::path::PathBuf;
use std::ptr::null;
use windows_sys::Win32::System::StationsAndDesktops::{CreateWindowStationW, SetProcessWindowStation};

#[test]
fn files_round_trip_without_touching_the_real_clipboard() {
    // Each window station has its own clipboard.
    unsafe {
        let station = CreateWindowStationW(null(), 0, 0x37f, null());
        assert!(!station.is_null() && SetProcessWindowStation(station) != 0);
    }
    assert!(clipboard::files().is_none());
    let paths = vec![PathBuf::from("C:\\a b\\one.txt"), PathBuf::from("D:\\\u{fc}n\u{ef}code\\two")];
    assert!(clipboard::set_files(&paths, false));
    assert_eq!(clipboard::files(), Some((paths.clone(), false)));
    assert!(clipboard::set_files(&paths, true));
    assert_eq!(clipboard::files(), Some((paths, true)));
    clipboard::clear();
    assert!(clipboard::files().is_none());
}
