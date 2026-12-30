//! Admission checks for mutations only. Never force other programs to close.
use crate::platform;
use anyhow::{Context, Result};
use std::{
    fmt, io,
    os::windows::io::{FromRawHandle, OwnedHandle},
    path::Path,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_LOCK_VIOLATION, ERROR_NO_MORE_FILES, ERROR_SHARING_VIOLATION, INVALID_HANDLE_VALUE,
    },
    System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    },
};

#[derive(Debug)]
enum Blocked {
    GameRunning,
    CannotCheckGame,
    CannotReplaceFile,
}

impl fmt::Display for Blocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::GameRunning => "VaM.exe is running. Close VaM and check again.",
            Self::CannotCheckGame => "Cannot verify whether VaM is running.",
            Self::CannotReplaceFile => "File is in use or cannot be replaced.",
        })
    }
}
impl std::error::Error for Blocked {}

/// Match only the executable basename. The launcher, helper and paths merely
/// containing "VaM" do not represent a running instance of the game.
fn is_vam(name: &[u16]) -> bool {
    let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())];
    name.len() == 7
        && name
            .iter()
            .zip(b"vam.exe")
            .all(|(&c, &v)| c <= 127 && (c as u8).eq_ignore_ascii_case(&v))
}

fn vam_running() -> io::Result<bool> {
    // SAFETY: Processes only; no process is opened or modified. The snapshot is
    // owned for the whole enumeration and closed on every return path.
    let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let _owner = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the sized entry and snapshot are live for all calls.
    if unsafe { Process32FirstW(handle, &mut entry) } == 0 {
        return Err(io::Error::last_os_error());
    }
    loop {
        if is_vam(&entry.szExeFile) {
            return Ok(true);
        }
        if unsafe { Process32NextW(handle, &mut entry) } == 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                Ok(false)
            } else {
                Err(error)
            };
        }
    }
}

fn require_closed(running: io::Result<bool>) -> Result<()> {
    if running.context(Blocked::CannotCheckGame)? {
        return Err(Blocked::GameRunning.into());
    }
    Ok(())
}

pub fn check_vam() -> Result<()> {
    // The developer-only validation executable and library unit tests are
    // isolated from the user's game. The application cannot compile with
    // synthetic-fixtures enabled. The process integration test links the
    // normal library and exercises the real snapshot.
    if cfg!(any(test, feature = "synthetic-fixtures")) {
        require_closed(Ok(false))
    } else {
        require_closed(vam_running())
    }
}

pub fn check_target(path: &Path) -> Result<()> {
    platform::probe_replace(path).context(Blocked::CannotReplaceFile)
}

pub fn is_blocked(error: &anyhow::Error) -> bool {
    error.is::<Blocked>()
        || error.chain().any(|cause| {
            cause
                .downcast_ref::<io::Error>()
                .and_then(io::Error::raw_os_error)
                .is_some_and(|code| {
                    matches!(code as u32, ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
                })
        })
}

/// Shared resource failures stop repacking; sharing conflicts on an individual
/// package are recoverable and do not prevent processing the next package.
pub(crate) fn stops_repacking(error: &anyhow::Error) -> bool {
    if matches!(
        error.downcast_ref::<Blocked>(),
        Some(Blocked::GameRunning | Blocked::CannotCheckGame)
    ) {
        return true;
    }
    error.chain().any(|cause| {
        matches!(
            cause
                .downcast_ref::<io::Error>()
                .and_then(io::Error::raw_os_error),
            // Disk full, disconnected drive/share, "not ready", quota exceeded.
            Some(39 | 112 | 15 | 21 | 53 | 55 | 64 | 67 | 1117 | 1167 | 1295 | 1816)
        )
    }) || error.to_string().starts_with("Insufficient disk space:")
        || error.to_string().starts_with("Backup move needs review:")
        || error.to_string().starts_with("Cannot record backup move")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_process_and_failed_enumeration_are_blocking() {
        for (name, expected) in [
            ("VaM.exe", true),
            ("VAM.EXE\0extra", true),
            ("VaM_Updater.exe", false),
            ("MyVaM.exe", false),
            ("VaM.exe.bak", false),
        ] {
            let found = is_vam(&name.encode_utf16().collect::<Vec<_>>());
            assert_eq!(found, expected);
            assert_eq!(require_closed(Ok(found)).is_err(), expected);
        }
        assert!(is_blocked(
            &require_closed(Err(io::ErrorKind::PermissionDenied.into())).unwrap_err()
        ));
        assert!(stops_repacking(&require_closed(Ok(true)).unwrap_err()));
        assert!(stops_repacking(
            &require_closed(Err(io::ErrorKind::PermissionDenied.into())).unwrap_err()
        ));
        assert!(stops_repacking(&io::Error::from_raw_os_error(112).into()));
        assert!(!stops_repacking(&io::Error::from_raw_os_error(32).into()));
        assert!(is_blocked(&require_closed(Ok(true)).unwrap_err()));
        vam_running().unwrap();
    }

    #[test]
    fn replace_probe_respects_windows_sharing_without_changing_source() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Sample.1.var");
        std::fs::write(&path, b"immutable").unwrap();
        let original = platform::fingerprint(&path).unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        assert!(is_blocked(&check_target(&path).unwrap_err()));
        assert!(!stops_repacking(&check_target(&path).unwrap_err()));
        drop(held);
        let _guard = platform::source_guard(&path).unwrap();
        check_target(&path).unwrap();
        assert_eq!(platform::fingerprint(&path).unwrap(), original);
    }
}
