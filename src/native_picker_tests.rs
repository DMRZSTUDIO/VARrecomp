use super::*;
use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName};
use windows_sys::Win32::{
    Foundation::HWND,
    System::Threading::{CREATE_NO_WINDOW, GetCurrentThreadId},
    UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, EnumThreadWindows, GW_OWNER, GetClassNameW, GetWindow,
        GetWindowThreadProcessId, IDCANCEL, IsWindowVisible, PostMessageW, WM_COMMAND,
        WS_OVERLAPPEDWINDOW,
    },
};

struct OwnedWindow {
    owner: isize,
    thread: u32,
    sent: bool,
}
unsafe extern "system" fn cancel_own_picker(hwnd: HWND, state: isize) -> i32 {
    // EnumThreadWindows calls this synchronously. The state pointer is valid for
    // the duration of enumeration. Never target any other process, thread or owner.
    let state = unsafe { &mut *(state as *mut OwnedWindow) };
    let mut pid = 0;
    let mut class = [0u16; 32];
    unsafe {
        if GetWindowThreadProcessId(hwnd, &mut pid) == state.thread
            && pid == std::process::id() && GetWindow(hwnd, GW_OWNER) as isize == state.owner
            && IsWindowVisible(hwnd) != 0
            && GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32) == 6
            && class[..6] == [35,51,50,55,55,48] // "#32770": native common dialog
            && PostMessageW(hwnd, WM_COMMAND, IDCANCEL as usize, 0) != 0
        {
            state.sent = true;
            return 0;
        }
    }
    1
}

#[test]
#[ignore = "Opt-in: briefly opens and cancels this test process's isolated native folder picker"]
fn native_owned_dialog_cancel() {
    const CHILD: &str = "VARRECOMP_TEST_NATIVE_OWNED_PICKER_0_9";
    const NAME: &str = "platform::shortcut::picker_smoke::native_owned_dialog_cancel";
    if std::env::var_os(CHILD).is_none() {
        use std::os::windows::process::CommandExt;
        // Bound even a hung Shell extension. Only our own isolated child is killed on timeout.
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", NAME, "--test-threads=1"])
            .env(CHILD, "1")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let start = Instant::now();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(
                    status.success(),
                    "Native picker smoke child failed: {status}"
                );
                return;
            }
            if start.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "Only the test child was terminated: no verified own-dialog cancellation in 20s"
                );
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    let fixture = tempfile::tempdir().unwrap();
    // The predefined STATIC class can supply a hidden, process-local owner without registering a class.
    let owner = unsafe {
        CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            windows_sys::w!("VARrecomp isolated smoke owner"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            64,
            64,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    } as isize;
    assert_ne!(owner, 0);
    let tid = unsafe { GetCurrentThreadId() };
    let cancel = thread::spawn(move || {
        let mut state = OwnedWindow {
            owner,
            thread: tid,
            sent: false,
        };
        let start = Instant::now();
        while !state.sent && start.elapsed() < Duration::from_secs(12) {
            unsafe {
                EnumThreadWindows(tid, Some(cancel_own_picker), &mut state as *mut _ as isize);
            }
            thread::sleep(Duration::from_millis(50));
        }
        state.sent
    });
    let result = show_folder_picker(Some(owner), |d| {
        let path = wide(fixture.path().as_os_str())?;
        unsafe {
            // Disjoint from the normal application and its Shell navigation history.
            d.SetClientGuid(&windows::core::GUID::from_u128(
                0x90d80bca_4bd3_4d91_8d25_ae4869db191e,
            ))?;
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
            d.SetFolder(&item)?;
        }
        Ok(())
    });
    unsafe {
        DestroyWindow(owner as HWND);
    }
    assert!(
        cancel.join().unwrap(),
        "No visible native dialog had the expected owner and class"
    );
    assert_eq!(
        result.unwrap(),
        None,
        "Native cancellation must not select a folder"
    );
}
