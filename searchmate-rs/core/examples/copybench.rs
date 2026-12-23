use searchmate_core::fileops::{Mode, Progress, paste};
use std::fs;
use std::path::Path;
use std::time::Instant;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::Shell::{
    FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName,
};
use windows::core::HSTRING;

fn windows_copy(from: &Path, to: &Path) -> windows::core::Result<()> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(FOF_NOCONFIRMATION | FOF_NOCONFIRMMKDIR)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(from), None)?;
        let folder: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(to), None)?;
        op.CopyItem(&item, &folder, None, None)?;
        op.PerformOperations()
    }
}

fn main() {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let base = std::env::temp_dir().join(format!("searchmate-bench-{}", std::process::id()));
    let small = base.join("small");
    for d in 0..40 {
        let dir = small.join(d.to_string());
        fs::create_dir_all(&dir).unwrap();
        for f in 0..75 {
            fs::write(dir.join(format!("{f}.txt")), vec![b'x'; 8192]).unwrap();
        }
    }
    let large = base.join("large");
    fs::create_dir(&large).unwrap();
    let block: Vec<u8> = (0..1 << 20).map(|i: u32| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    fs::write(large.join("one.bin"), block.repeat(1024)).unwrap();

    for (name, source) in [("3,000 files of 8 KB", &small), ("one 1 GB file", &large)] {
        let (mut ours, mut theirs) = (Vec::new(), Vec::new());
        for run in 0..3 {
            for engine in [run % 2, 1 - run % 2] {
                let to = base.join("to");
                fs::create_dir(&to).unwrap();
                let t = Instant::now();
                if engine == 0 {
                    let r = paste(&[source.clone()], &to, Mode::Copy, 0, &Progress::default());
                    assert!(r.failed.is_empty(), "{r:?}");
                    ours.push(t.elapsed().as_millis());
                } else {
                    windows_copy(source, &to).unwrap();
                    theirs.push(t.elapsed().as_millis());
                }
                fs::remove_dir_all(&to).unwrap();
            }
        }
        println!("{name}: ours {ours:?} ms, Windows copy engine {theirs:?} ms");
    }
    fs::remove_dir_all(&base).unwrap();
}
