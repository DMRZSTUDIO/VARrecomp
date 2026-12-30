//! Windows filesystem and shell primitives. Keeping a read guard open prevents
//! ordinary writes, not arbitrary third-party renames. Callers must still check
//! file identity and content immediately before and after publication.

use crate::model::Fingerprint;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io,
    mem::{offset_of, size_of, zeroed},
    os::windows::ffi::{OsStrExt, OsStringExt},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
        SetLastError,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_HIDDEN,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TEMPORARY,
        FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_WRITE_ATTRIBUTES, FileBasicInfo, FileIdInfo, FileRenameInfoEx, GetDiskFreeSpaceExW,
        GetFileAttributesW, GetFileInformationByHandle, GetFileInformationByHandleEx,
        INVALID_FILE_ATTRIBUTES, MoveFileExW, OPEN_EXISTING, SetFileAttributesW,
        SetFileInformationByHandle, SetFileTime,
    },
    System::Threading::CreateMutexW,
    UI::WindowsAndMessaging::{MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MessageBoxW},
};

const WINDOWS_EPOCH_100NS: i128 = 116_444_736_000_000_000;
const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;
const DELETE_ACCESS: u32 = 0x0001_0000;
pub const EXE_NAME: &str = concat!("VARrecomp ", env!("VARRECOMP_DISPLAY_VERSION"), ".exe");
pub const SHORTCUT_NAME: &str = concat!("VARrecomp ", env!("VARRECOMP_DISPLAY_VERSION"), ".lnk");
pub(crate) const VAM_PATCH_NOTES: &str = "https://cdn.virtamate.com/Release/VaM_PatchNotes.html";
pub(crate) const HUB_PROFILE: &str = "https://hub.virtamate.com/members/dmrz.157566/";

/// Only these built-in destinations may be opened from the program information page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectLink {
    Creator,
    Repository,
    Releases,
    Issues,
}

impl ProjectLink {
    pub(crate) const fn url(self) -> &'static str {
        match self {
            Self::Creator => HUB_PROFILE,
            Self::Repository => "https://github.com/DMRZSTUDIO/VARrecomp",
            Self::Releases => "https://github.com/DMRZSTUDIO/VARrecomp/releases/latest",
            Self::Issues => "https://github.com/DMRZSTUDIO/VARrecomp/issues",
        }
    }
}

/// Convert the file's instant with Windows' time zone and historical DST rules.
/// The numeric sort key remains UTC; rendered dates are never compared as text.
pub fn format_local_time(ns: i64) -> String {
    use windows_sys::Win32::{
        Foundation::SYSTEMTIME,
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx},
    };
    let ticks = (i128::from(ns).div_euclid(100) + WINDOWS_EPOCH_100NS) as u64;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let (mut utc, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // Both output buffers live through the calls; a null zone selects the user's zone.
    if unsafe {
        FileTimeToSystemTime(&file, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTimeEx(null(), &utc, &mut local) == 0
    } {
        return "—".into();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond
    )
}

/// Return physical work-area bounds (excluding taskbars) without creating a
/// window or changing display state. The caller supplies a point on a monitor.
pub fn monitor_work_area_at(point: [i32; 2]) -> Option<[f32; 4]> {
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint},
    };
    let mut info: MONITORINFO = unsafe { zeroed() };
    info.cbSize = size_of::<MONITORINFO>() as u32;
    // SAFETY: POINT is passed by value; info is a live, correctly sized buffer.
    let ok = unsafe {
        let monitor = MonitorFromPoint(
            POINT {
                x: point[0],
                y: point[1],
            },
            MONITOR_DEFAULTTONULL,
        );
        !monitor.is_null() && GetMonitorInfoW(monitor, &mut info) != 0
    };
    ok.then(|| {
        let rect = info.rcWork;
        [
            rect.left as f32,
            rect.top as f32,
            rect.right as f32,
            rect.bottom as f32,
        ]
    })
}

/// Owned Win32 handle. It cannot be cloned; dropping it releases the lock.
#[derive(Debug)]
pub struct Guard {
    handle: HANDLE,
}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: only successful CreateFile/CreateMutex handles enter Guard.
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

#[derive(Debug)]
pub struct SourceGuard {
    _read: Guard,
    _path: Guard,
}

fn wide(value: &OsStr) -> Result<Vec<u16>> {
    let mut value: Vec<u16> = value.encode_wide().collect();
    ensure!(!value.contains(&0), "A Windows path or string contains NUL");
    value.push(0);
    Ok(value)
}

fn extended_path(path: &Path) -> Result<Vec<u16>> {
    let absolute = std::path::absolute(path)?;
    let units: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    let verbatim = [92, 92, 63, 92];
    let unc = [92, 92];
    let value = if units.starts_with(&verbatim) {
        units
    } else if units.starts_with(&unc) {
        let mut prefix: Vec<u16> = "\\\\?\\UNC\\".encode_utf16().collect();
        prefix.extend_from_slice(&units[2..]);
        prefix
    } else {
        let mut prefix = verbatim.to_vec();
        prefix.extend_from_slice(&units);
        prefix
    };
    wide(&OsString::from_wide(&value))
}

fn open_handle(
    path: &Path,
    access: u32,
    share: u32,
    disposition: u32,
    flags: u32,
) -> Result<Guard> {
    let name = extended_path(path)?;
    // SAFETY: name is NUL terminated, the SECURITY_ATTRIBUTES/template are null.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            share,
            null(),
            disposition,
            flags,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error()).with_context(|| format!("Open {}", path.display()));
    }
    Ok(Guard { handle })
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let units: Vec<u16> = path.as_os_str().encode_wide().collect();
    let prefix: Vec<u16> = "\\\\?\\UNC\\".encode_utf16().collect();
    if units.starts_with(&prefix) {
        let mut normal = vec![92, 92];
        normal.extend_from_slice(&units[prefix.len()..]);
        PathBuf::from(OsString::from_wide(&normal))
    } else if units.starts_with(&[92, 92, 63, 92]) {
        PathBuf::from(OsString::from_wide(&units[4..]))
    } else {
        path
    }
}

/// Match Path.resolve() without leaving Rust's canonicalize `\\?\` prefix in
/// persisted folder keys. Missing final components are supported.
pub fn normalized_path(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    match fs::canonicalize(&absolute) {
        Ok(value) => Ok(strip_verbatim(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = absolute.parent().context("No existing ancestor for path")?;
            let name = absolute.file_name().context("Path has no filename")?;
            Ok(normalized_path(parent)?.join(name))
        }
        Err(error) => Err(error).with_context(|| format!("Resolve {}", path.display())),
    }
}

/// Windows folder keys use lower-case text and backslashes.
pub fn path_key(path: &Path) -> Result<String> {
    let normal = normalized_path(path)?;
    Ok(normal
        .to_str()
        .context("Path contains unsupported unpaired UTF-16 surrogates")?
        .replace('/', "\\")
        .to_lowercase())
}

pub fn is_redirected(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("Read attributes {}", path.display())),
    }
}

pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    let handle = open_handle(
        path,
        FILE_READ_ATTRIBUTES,
        SHARE_ALL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
    )?;
    Ok(handle_identity(&handle)?.0)
}

/// For the isolated folder benchmark only. Match the old successful
/// single-handle path, not a replacement probe plus a second metadata open.
#[cfg(feature = "synthetic-fixtures")]
pub fn benchmark_scan_identity_094(path: &Path) -> Result<Fingerprint> {
    let handle = replace_probe_handle(path)?;
    Ok(handle_identity(&handle)?.0)
}

fn handle_identity(handle: &Guard) -> Result<(Fingerprint, BY_HANDLE_FILE_INFORMATION)> {
    // SAFETY: all structures are plain ABI structs initialized to zero and
    // their exact sizes are passed to the Win32 API.
    let (mut old, mut basic, mut id): (BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_ID_INFO) =
        unsafe { (zeroed(), zeroed(), zeroed()) };
    if unsafe { GetFileInformationByHandle(handle.handle, &mut old) } == 0 {
        return Err(io::Error::last_os_error()).context("Read file identity");
    }
    if unsafe {
        GetFileInformationByHandleEx(
            handle.handle,
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error()).context("Read Windows ChangeTime");
    }
    let has_id = unsafe {
        GetFileInformationByHandleEx(
            handle.handle,
            FileIdInfo,
            (&mut id as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } != 0;
    let mut inode = if has_id {
        u128::from_le_bytes(id.FileId.Identifier)
    } else {
        0
    };
    if inode == 0 {
        inode = ((old.nFileIndexHigh as u128) << 32) | old.nFileIndexLow as u128;
    }
    let modified = (basic.LastWriteTime as i128 - WINDOWS_EPOCH_100NS) * 100;
    Ok((
        Fingerprint {
            size: ((old.nFileSizeHigh as u64) << 32) | old.nFileSizeLow as u64,
            modified_ns: i64::try_from(modified)
                .context("Modified date outside supported nanosecond range")?,
            changed_ns: u64::try_from(basic.ChangeTime)
                .context("Invalid Windows ChangeTime")?
                .checked_mul(100)
                .context("Windows ChangeTime overflow")?,
            device: if has_id {
                id.VolumeSerialNumber
            } else {
                old.dwVolumeSerialNumber as u64
            },
            inode,
        },
        old,
    ))
}

/// A deletion permit is bound to a specific, exclusively opened backup file.
/// It never resolves the path again to perform the destructive operation.
pub(crate) struct BackupDeletion {
    guard: Guard,
    read_only: bool,
}

impl BackupDeletion {
    pub(crate) fn pin(path: &Path, expected: &Fingerprint) -> Result<Self> {
        let name = path
            .file_name()
            .and_then(OsStr::to_str)
            .context("Missing backup filename")?
            .to_ascii_lowercase();
        ensure!(name.ends_with(".var.bak"), "Not a VAR backup");
        Self::pin_selected(path, expected, true)
    }

    fn pin_selected(path: &Path, expected: &Fingerprint, allow_read_only: bool) -> Result<Self> {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let guard = open_handle(
            path,
            GENERIC_READ_ACCESS | DELETE_ACCESS,
            0,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
        )?;
        let (actual, info) = handle_identity(&guard)?;
        ensure!(
            actual == *expected && actual.inode != 0,
            "File changed after selection"
        );
        ensure!(
            info.nNumberOfLinks == 1
                && info.dwFileAttributes
                    & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY)
                    == 0,
            "Cannot delete a linked or redirected file"
        );
        let read_only = info.dwFileAttributes & FILE_ATTRIBUTE_READONLY != 0;
        ensure!(
            allow_read_only || !read_only,
            "Cannot delete a read-only temporary file"
        );
        Ok(Self { guard, read_only })
    }

    pub(crate) fn commit(self) -> Result<()> {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
            FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FileDispositionInfo,
            FileDispositionInfoEx,
        };
        if self.read_only {
            // Limit the exception to this disposition on the pinned backup.
            // Never clear the attribute by path, even if the volume rejects it.
            let disposition = FILE_DISPOSITION_INFO_EX {
                Flags: FILE_DISPOSITION_FLAG_DELETE
                    | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
            };
            // SAFETY: this owned handle has DELETE access; the live structure
            // and its size match FileDispositionInfoEx.
            if unsafe {
                SetFileInformationByHandle(
                    self.guard.handle,
                    FileDispositionInfoEx,
                    (&disposition as *const FILE_DISPOSITION_INFO_EX).cast(),
                    size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
                )
            } == 0
            {
                return Err(io::Error::last_os_error()).context("Delete read-only backup");
            }
            return Ok(());
        }
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the owned handle has DELETE access and the disposition and size
        // use the ABI for FileDispositionInfo. The flag applies on handle close.
        if unsafe {
            SetFileInformationByHandle(
                self.guard.handle,
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error()).context("Set file deletion disposition");
        }
        Ok(())
    }
}

/// Recover only the exact temporary file recorded for this interrupted move.
/// The journal cannot turn a filename, alternate data stream or link into an
/// arbitrary delete operation, even if an unrelated file took over its name.
pub(crate) fn discard_temporary(path: &Path, expected: &Fingerprint) -> Result<()> {
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .context("Missing temporary filename")?;
    ensure!(
        name == ".varrecomp-move.tmp"
            || name
                .strip_prefix(".varrecomp-output-")
                .and_then(|s| s.strip_suffix(".tmp"))
                .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())),
        "Refusing to remove an unrecognized temporary file"
    );
    BackupDeletion::pin_selected(path, expected, false)?.commit()
}

pub fn path_guard(path: &Path) -> Result<Guard> {
    let path = normalized_path(path)?;
    let key = format!("{:x}", Sha256::digest(path_key(&path)?.as_bytes()));
    let lock = path
        .parent()
        .context("Source has no parent")?
        .join(format!(".varrecomp-lock-{}.tmp", &key[..24]));
    open_handle(
        &lock,
        GENERIC_READ_ACCESS | GENERIC_WRITE_ACCESS,
        0,
        CREATE_NEW,
        FILE_FLAG_DELETE_ON_CLOSE | FILE_ATTRIBUTE_HIDDEN,
    )
    .context("This file is already being processed, or its folder is not writable")
}

pub fn read_guard(path: &Path, allow_delete: bool) -> Result<Guard> {
    open_handle(
        path,
        GENERIC_READ_ACCESS,
        FILE_SHARE_READ | if allow_delete { FILE_SHARE_DELETE } else { 0 },
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
    )
}

/// Probe replace access without writing, locking out compatible readers, or
/// marking the target for deletion. The actual rename still checks sharing.
pub(crate) fn probe_replace(path: &Path) -> Result<()> {
    replace_probe_handle(path).map(drop)
}

fn replace_probe_handle(path: &Path) -> Result<Guard> {
    open_handle(
        path,
        GENERIC_READ_ACCESS | DELETE_ACCESS,
        FILE_SHARE_READ | FILE_SHARE_DELETE,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
    )
}

pub fn source_guard(path: &Path) -> Result<SourceGuard> {
    let path_guard = path_guard(path)?;
    let read_guard = read_guard(path, true)?;
    Ok(SourceGuard {
        _read: read_guard,
        _path: path_guard,
    })
}

/// The read-only opt-in never clears an attribute on disk before a commit.
/// Refuse links and require a matching, uniquely identified, regular file.
pub(crate) fn check_readonly_target(path: &Path, expected: &Fingerprint) -> Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let handle = open_handle(
        path,
        FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_DELETE,
        OPEN_EXISTING,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    let (actual, info) = handle_identity(&handle)?;
    ensure!(
        actual == *expected && actual.inode != 0,
        "VAR changed before replacement"
    );
    ensure!(
        info.nNumberOfLinks == 1
            && info.dwFileAttributes
                & (FILE_ATTRIBUTE_READONLY
                    | FILE_ATTRIBUTE_REPARSE_POINT
                    | FILE_ATTRIBUTE_DIRECTORY)
                == FILE_ATTRIBUTE_READONLY,
        "Refusing to replace a linked, redirected or changed read-only VAR"
    );
    Ok(())
}

/// Hold the actual rename source and both directories for the entire operation,
/// including a possible rollback. Do not clear the original's read-only bit.
pub(crate) struct MoveGuard {
    file: Guard,
    _source_dir: Guard,
    _destination_dir: Guard,
}

impl std::ops::Deref for MoveGuard {
    type Target = Guard;
    fn deref(&self) -> &Guard {
        &self.file
    }
}

fn pin_move_directory(directory: &Path, device: u64) -> Result<Guard> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
    };
    let guard = open_handle(
        directory,
        FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    let (actual, info) = handle_identity(&guard)?;
    ensure!(
        info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            == FILE_ATTRIBUTE_DIRECTORY
            && actual.device == device,
        "Backup moves require regular directories on the same volume"
    );
    Ok(guard)
}

fn verify_single_file(guard: &Guard, expected: &Fingerprint) -> Result<()> {
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
    let (actual, info) = handle_identity(guard)?;
    ensure!(
        actual == *expected && actual.inode != 0,
        "File changed or has no stable identity"
    );
    ensure!(
        info.nNumberOfLinks == 1
            && info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                == 0,
        "Refusing to move or replace a linked or redirected file"
    );
    Ok(())
}

/// DELETE access is required for a rename. Deny writers and other renames;
/// FileRenameInfoEx on this same handle cannot fall back to a copy.
pub(crate) fn pin_move(
    path: &Path,
    expected: &Fingerprint,
    destination_folder: &Path,
) -> Result<MoveGuard> {
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    let source = path.parent().context("Move source has no parent")?;
    let source_dir = pin_move_directory(source, expected.device)?;
    let destination_dir = pin_move_directory(destination_folder, expected.device)?;
    let file = open_handle(
        path,
        GENERIC_READ_ACCESS | DELETE_ACCESS,
        FILE_SHARE_READ,
        OPEN_EXISTING,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    verify_single_file(&file, expected)?;
    Ok(MoveGuard {
        file,
        _source_dir: source_dir,
        _destination_dir: destination_dir,
    })
}

pub(crate) fn verify_move_source(guard: &MoveGuard, expected: &Fingerprint) -> Result<()> {
    verify_single_file(guard, expected)
}

pub(crate) fn verify_replace_target(path: &Path, expected: &Fingerprint) -> Result<()> {
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    let guard = open_handle(
        path,
        FILE_READ_ATTRIBUTES,
        SHARE_ALL,
        OPEN_EXISTING,
        FILE_FLAG_OPEN_REPARSE_POINT,
    )?;
    verify_single_file(&guard, expected)
}

#[repr(C)]
struct RenameInformation {
    flags: u32,
    root_directory: HANDLE,
    file_name_length: u32,
    file_name: [u16; 1],
}

/// `tempfile` marks its Windows files TEMPORARY. Our protected/no-overwrite
/// rename implementations intentionally bypass `TempPath::persist`, so perform
/// its persistence step explicitly. Only the owned output is touched; preserve
/// unrelated attributes and flush the changed metadata before publication.
fn prepare_persistent_output(output: &Path) -> Result<()> {
    let name = extended_path(output)?;
    // SAFETY: name is a NUL-terminated UTF-16 path with a live backing buffer.
    let attributes = unsafe { GetFileAttributesW(name.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES {
        return Err(io::Error::last_os_error()).context("Read publication output attributes");
    }
    if attributes & FILE_ATTRIBUTE_TEMPORARY != 0 {
        let remaining = attributes & !FILE_ATTRIBUTE_TEMPORARY;
        let persistent = if remaining == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            remaining
        };
        if unsafe { SetFileAttributesW(name.as_ptr(), persistent) } == 0 {
            return Err(io::Error::last_os_error())
                .context("Clear temporary publication attribute");
        }
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(output)?
            .sync_all()?;
        let actual = unsafe { GetFileAttributesW(name.as_ptr()) };
        if actual == INVALID_FILE_ATTRIBUTES {
            return Err(io::Error::last_os_error()).context("Verify publication output attributes");
        }
        ensure!(
            actual & FILE_ATTRIBUTE_TEMPORARY == 0,
            "Publication output is still marked temporary"
        );
    }
    Ok(())
}

/// Atomic replacement without releasing the caller's source guard. Unsupported
/// filesystems fail closed; there is deliberately no unlocked rename fallback.
pub fn replace_file(output: &Path, target: &Path) -> Result<()> {
    let handle = guard_output(output)?;
    publish_guarded(&handle, target, true)
}

/// Seal a completed output against modification and rename BEFORE inspecting it.
/// The same handle, not a second lookup of the temporary path, commits the file.
pub fn guard_output(output: &Path) -> Result<Guard> {
    prepare_persistent_output(output)?;
    ensure!(
        !is_redirected(output)?,
        "Refusing a redirected temporary output"
    );
    let handle = open_handle(
        output,
        DELETE_ACCESS | GENERIC_READ_ACCESS,
        FILE_SHARE_READ,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
    )?;
    ensure!(
        !is_redirected(output)?,
        "Temporary output redirected while opening"
    );
    Ok(handle)
}

const RENAME_REPLACE: u32 = 0x01 | 0x02; // REPLACE_IF_EXISTS | POSIX_SEMANTICS

/// A zero flags value for an absent destination never overwrites a file that
/// appeared after preflight. No unlocked fallback for unsupported filesystems.
pub fn publish_guarded(output_handle: &Guard, target: &Path, replace: bool) -> Result<()> {
    publish_with_flags(
        output_handle,
        target,
        if replace { RENAME_REPLACE } else { 0 },
    )
}

/// FILE_RENAME_IGNORE_READONLY_ATTRIBUTE applies to this one atomic
/// replacement only. Unsupported volumes must fail without any fallback
/// that could leave a still-original file with altered attributes.
pub(crate) fn publish_over_readonly(output_handle: &Guard, target: &Path) -> Result<()> {
    const IGNORE_READONLY_ATTRIBUTE: u32 = 0x40;
    publish_with_flags(
        output_handle,
        target,
        RENAME_REPLACE | IGNORE_READONLY_ATTRIBUTE,
    )
}

fn publish_with_flags(output_handle: &Guard, target: &Path, flags: u32) -> Result<()> {
    let name = extended_path(target)?;
    let byte_len = (name.len() - 1)
        .checked_mul(2)
        .context("Rename path too long")?;
    let offset = offset_of!(RenameInformation, file_name);
    let bytes = size_of::<RenameInformation>().max(offset + byte_len + 2);
    // u64 allocation gives the native structure its required alignment. Keep
    // the trailing NUL even though FileNameLength excludes it.
    let mut buffer = vec![0u64; bytes.div_ceil(size_of::<u64>())];
    let ptr = buffer.as_mut_ptr().cast::<RenameInformation>();
    // SAFETY: aligned buffer is large enough for header, UTF-16 name and NUL.
    unsafe {
        (*ptr).flags = flags;
        (*ptr).root_directory = null_mut();
        (*ptr).file_name_length = u32::try_from(byte_len)?;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            (ptr as *mut u8).add(offset).cast::<u16>(),
            name.len(),
        );
    }
    if unsafe {
        SetFileInformationByHandle(
            output_handle.handle,
            FileRenameInfoEx,
            ptr.cast(),
            u32::try_from(bytes)?,
        )
    } == 0
    {
        return Err(io::Error::last_os_error()).context("Protected atomic file replacement failed");
    }
    Ok(())
}

/// Publish only if the destination is still absent. MoveFileEx without
/// REPLACE_EXISTING or COPY_ALLOWED cannot overwrite a concurrent arrival and
/// cannot silently become a non-atomic cross-volume copy.
pub fn publish_new_file(output: &Path, target: &Path) -> Result<()> {
    prepare_persistent_output(output)?;
    let source = extended_path(output)?;
    let target = extended_path(target)?;
    if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error()).context("Publish new file without overwrite");
    }
    Ok(())
}

pub fn set_modified_ns(path: &Path, nanoseconds: i64) -> Result<()> {
    let handle = open_handle(
        path,
        FILE_WRITE_ATTRIBUTES,
        SHARE_ALL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
    )?;
    set_handle_modified_ns(handle.handle, nanoseconds)
}

fn set_handle_modified_ns(handle: HANDLE, nanoseconds: i64) -> Result<()> {
    ensure!(
        nanoseconds % 100 == 0,
        "Timestamp is not exactly representable by Windows"
    );
    let ticks = u64::try_from(nanoseconds as i128 / 100 + WINDOWS_EPOCH_100NS)?;
    let timestamp = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    if unsafe { SetFileTime(handle, null(), null(), &timestamp) } == 0 {
        return Err(io::Error::last_os_error()).context("Preserve modified date");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskSpace {
    pub total: u64,
    pub available: u64,
}

/// Query the selected folder, not a drive letter: mounted folders and network
/// paths may point at different volumes. Both results respect the user's quota.
pub fn disk_space(path: &Path) -> Result<DiskSpace> {
    let name = extended_path(path)?;
    let (mut available, mut total) = (0u64, 0u64);
    // SAFETY: the UTF-16 path is terminated and both output pointers remain live.
    if unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut available, &mut total, null_mut()) } == 0 {
        return Err(io::Error::last_os_error()).context("Read available disk space");
    }
    ensure!(total > 0 && available <= total, "Invalid disk capacity");
    Ok(DiskSpace { total, available })
}

pub fn available_space(path: &Path) -> Result<u64> {
    Ok(disk_space(path)?.available)
}

pub fn single_instance(directory: &Path) -> Result<Guard> {
    let digest = format!("{:x}", Sha256::digest(path_key(directory)?.as_bytes()));
    let name = wide(OsStr::new(&format!("Local\\VARrecomp-{digest}")))?;
    // SAFETY: null security attributes, valid NUL-terminated name. Last-error
    // is checked before any other Windows call can alter it.
    let (handle, code) = unsafe {
        SetLastError(0);
        let handle = CreateMutexW(null(), 0, name.as_ptr());
        (handle, GetLastError())
    };
    if handle.is_null() {
        return Err(io::Error::from_raw_os_error(code as i32)).context("Create instance mutex");
    }
    let guard = Guard { handle };
    if code == ERROR_ALREADY_EXISTS {
        bail!("VARrecomp is already running for this user profile");
    }
    Ok(guard)
}

pub fn show_message(message: &str, error: bool) {
    let message = message.replace('\0', " ");
    let Ok(text) = wide(OsStr::new(&message)) else {
        return;
    };
    let title: Vec<u16> = "VARrecomp\0".encode_utf16().collect();
    unsafe {
        MessageBoxW(
            null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK
                | if error {
                    MB_ICONERROR
                } else {
                    MB_ICONINFORMATION
                },
        );
    }
}

mod shortcut {
    use super::*;
    use windows::{
        Win32::{
            Foundation::RPC_E_CHANGED_MODE,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
            },
            UI::{
                Shell::{
                    FOLDERID_Desktop, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink,
                },
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        },
        core::{Interface, PCWSTR},
    };
    use windows_sys::Win32::{
        Storage::FileSystem::{FILE_DISPOSITION_INFO, FileDispositionInfo},
        UI::Shell::{
            SHCNE_CREATE, SHCNE_DELETE, SHCNE_UPDATEITEM, SHCNF_FLUSHNOWAIT, SHCNF_PATHW,
            SHChangeNotify,
        },
    };

    const LINK_DESCRIPTION: &str = "VARrecomp - VAR archive manager";

    struct Apartment(bool);
    impl Apartment {
        fn new() -> Result<Self> {
            let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if result == RPC_E_CHANGED_MODE {
                return Ok(Self(false));
            }
            result.ok().context("Initialize shell COM apartment")?;
            Ok(Self(true))
        }
    }
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    pub(crate) fn open_patch_notes() -> Result<()> {
        shell_open(OsStr::new(VAM_PATCH_NOTES), windows_sys::w!("open"))
            .context("Open VaM patch notes")
    }

    pub(crate) fn open_project_link(link: ProjectLink) -> Result<()> {
        shell_open(OsStr::new(link.url()), windows_sys::w!("open")).context("Open project link")
    }

    pub(crate) fn open_folder(path: &Path) -> Result<()> {
        ensure!(
            path.is_absolute() && path.is_dir() && !is_redirected(path)?,
            "Folder unavailable: {}",
            path.display()
        );
        // Use the Explorer folder verb, not a command string or a file association.
        shell_open(path.as_os_str(), windows_sys::w!("explore"))
            .with_context(|| format!("Explore {}", path.display()))
    }

    fn shell_open(value: &OsStr, verb: *const u16) -> Result<()> {
        use windows_sys::Win32::UI::Shell::{
            SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW,
        };

        let _apartment = Apartment::new()?;
        let target = wide(value)?;
        let mut request = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI,
            lpVerb: verb,
            lpFile: target.as_ptr(),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        // Both strings are NUL-terminated and live through the call. The verb is static.
        if unsafe { ShellExecuteExW(&mut request) } == 0 {
            return Err(io::Error::last_os_error()).context("Windows Shell");
        }
        Ok(())
    }

    pub fn desktop_directory() -> Result<PathBuf> {
        let _apartment = Apartment::new()?;
        let name = unsafe { SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None) }?;
        // The shell allocated this UTF-16 string; free it on every path.
        let result = if name.is_null() {
            Err(anyhow::anyhow!("Windows returned an empty Desktop path"))
        } else {
            Ok(PathBuf::from(OsString::from_wide(unsafe {
                name.as_wide()
            })))
        };
        unsafe {
            CoTaskMemFree(Some(name.0.cast()));
        }
        result
    }

    /// System folder picker. Cancellation is not an error and never changes app state.
    /// Let the Shell remember navigation rather than synchronously probing an offline drive.
    pub fn pick_package_folder(
        owner_hwnd: Option<isize>,
        _start: Option<&Path>,
    ) -> Result<Option<PathBuf>> {
        show_folder_picker(owner_hwnd, |_| Ok(()))
    }

    fn show_folder_picker(
        owner_hwnd: Option<isize>,
        configure: impl FnOnce(&windows::Win32::UI::Shell::IFileOpenDialog) -> Result<()>,
    ) -> Result<Option<PathBuf>> {
        use windows::Win32::{
            Foundation::{ERROR_CANCELLED, HWND},
            UI::Shell::{
                FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST,
                FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
            },
        };
        let _apartment = Apartment::new()?;
        // All interfaces stay on this calling thread; the owner lives until Show returns.
        unsafe {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(
                dialog.GetOptions()?
                    | FOS_PICKFOLDERS
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR
                    | FOS_DONTADDTORECENT,
            )?;
            configure(&dialog)?;
            if let Err(err) = dialog.Show(owner_hwnd.map(|h| HWND(h as *mut _))) {
                if err.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(err).context("Open Windows folder picker");
            }
            let result = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            ensure!(!result.is_null(), "Windows returned no folder path");
            let path = PathBuf::from(OsString::from_wide(result.as_wide()));
            CoTaskMemFree(Some(result.0.cast()));
            Ok(Some(path))
        }
    }

    fn shell_link() -> Result<(IShellLinkW, IPersistFile)> {
        let link: IShellLinkW =
            unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }?;
        let persist = link.cast::<IPersistFile>()?;
        Ok((link, persist))
    }

    fn save(path: &Path, executable: &Path) -> Result<()> {
        let _apartment = Apartment::new()?;
        let (link, persist) = shell_link()?;
        let target = wide(executable.as_os_str())?;
        let working = wide(
            executable
                .parent()
                .context("EXE has no parent")?
                .as_os_str(),
        )?;
        let file = wide(path.as_os_str())?;
        let description = wide(OsStr::new(LINK_DESCRIPTION))?;
        let empty = [0u16];
        unsafe {
            link.SetPath(PCWSTR(target.as_ptr()))?;
            link.SetWorkingDirectory(PCWSTR(working.as_ptr()))?;
            link.SetDescription(PCWSTR(description.as_ptr()))?;
            link.SetArguments(PCWSTR(empty.as_ptr()))?;
            link.SetShowCmd(SW_SHOWNORMAL)?;
            link.SetIconLocation(PCWSTR(target.as_ptr()), 0)?;
            persist.Save(PCWSTR(file.as_ptr()), true)?;
        }
        Ok(())
    }

    fn from_buffer(buffer: &[u16]) -> OsString {
        OsString::from_wide(&buffer[..buffer.iter().position(|x| *x == 0).unwrap_or(buffer.len())])
    }

    pub fn read_shortcut_details(path: &Path) -> Result<(PathBuf, PathBuf, String)> {
        let _apartment = Apartment::new()?;
        let (link, persist) = shell_link()?;
        let path = wide(path.as_os_str())?;
        let (mut target, mut working, mut args) = (vec![0; 32768], vec![0; 32768], vec![0; 32768]);
        unsafe {
            persist.Load(PCWSTR(path.as_ptr()), STGM_READ)?;
            link.GetPath(&mut target, null_mut(), 4)?; // SLGP_RAWPATH; never Resolve.
            link.GetWorkingDirectory(&mut working)?;
            link.GetArguments(&mut args)?;
        }
        Ok((
            PathBuf::from(from_buffer(&target)),
            PathBuf::from(from_buffer(&working)),
            from_buffer(&args)
                .into_string()
                .map_err(|_| anyhow::anyhow!("Shortcut contains invalid Unicode arguments"))?,
        ))
    }

    /// Read only the icon reference; never resolve or launch the shortcut.
    pub fn read_shortcut_icon(path: &Path) -> Result<(PathBuf, i32)> {
        let _apartment = Apartment::new()?;
        let (link, persist) = shell_link()?;
        let path = wide(path.as_os_str())?;
        let mut icon = vec![0; 32768];
        let mut index = 0;
        unsafe {
            persist.Load(PCWSTR(path.as_ptr()), STGM_READ)?;
            link.GetIconLocation(&mut icon, &mut index)?;
        }
        Ok((PathBuf::from(from_buffer(&icon)), index))
    }

    fn notify_shortcut(path: &Path, event: u32) -> Result<()> {
        let name = wide(path.as_os_str())?;
        // Refresh this one Shell item, not the user's entire icon cache.
        unsafe {
            SHChangeNotify(
                event as i32,
                SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
                name.as_ptr().cast(),
                null(),
            );
        }
        Ok(())
    }

    fn verify_target(shortcut: &Path, executable: &Path) -> Result<()> {
        let (target, working, arguments) = read_shortcut_details(shortcut)?;
        ensure!(
            !target.as_os_str().is_empty()
                && !working.as_os_str().is_empty()
                && path_key(&target)? == path_key(executable)?
                && path_key(&working)?
                    == path_key(executable.parent().context("EXE has no parent")?)?
                && arguments.is_empty(),
            "Existing shortcut has another target, working directory, or arguments; it was not changed"
        );
        Ok(())
    }

    fn verify_icon(shortcut: &Path, executable: &Path) -> Result<()> {
        let (icon, index) = read_shortcut_icon(shortcut)?;
        ensure!(
            !icon.as_os_str().is_empty() && path_key(&icon)? == path_key(executable)? && index == 0,
            "Shortcut icon is not the embedded application icon"
        );
        Ok(())
    }

    // A matching basename does not establish ownership. Before retiring a link,
    // require our original description and icon and reject customized options.
    fn verify_managed_link(shortcut: &Path, executable: &Path) -> Result<()> {
        use windows::Win32::UI::Shell::{IShellLinkDataList, SLDF_RUNAS_USER};
        verify_target(shortcut, executable)?;
        verify_icon(shortcut, executable)?;
        let _apartment = Apartment::new()?;
        let (link, persist) = shell_link()?;
        let file = wide(shortcut.as_os_str())?;
        let mut description = vec![0; 32768];
        // SAFETY: COM is initialized, the path is NUL terminated and both
        // buffers stay alive during these read-only calls. Never resolve a link.
        unsafe {
            persist.Load(PCWSTR(file.as_ptr()), STGM_READ)?;
            link.GetDescription(&mut description)?;
            let flags = link.cast::<IShellLinkDataList>()?.GetFlags()?;
            ensure!(
                from_buffer(&description) == LINK_DESCRIPTION
                    && link.GetShowCmd()? == SW_SHOWNORMAL
                    && link.GetHotkey()? == 0
                    && flags & SLDF_RUNAS_USER.0 as u32 == 0,
                "Shortcut properties are customized"
            );
        }
        Ok(())
    }

    fn verify_regular_shortcut(path: &Path) -> Result<()> {
        ensure!(
            !is_redirected(path)? && fs::metadata(path)?.is_file(),
            "Existing shortcut is redirected or is not a regular file; it was not changed"
        );
        Ok(())
    }

    // The caller owns destination's path guard for the whole create/migrate
    // transaction, including verification before removing the obsolete name.
    fn update_existing_shortcut(destination: &Path, executable: &Path) -> Result<()> {
        verify_regular_shortcut(destination)?;
        let _guard = read_guard(destination, true)?;
        let before = fingerprint(destination)?;
        verify_target(destination, executable)?;
        if verify_icon(destination, executable).is_ok() {
            // Reinstalling the same EXE often only requires a Shell refresh.
            // Keep the link bytes, identity and dates unchanged in that case.
            ensure!(
                fingerprint(destination)? == before,
                "Shortcut changed while it was checked"
            );
            return notify_shortcut(destination, SHCNE_UPDATEITEM);
        }
        let temporary = tempfile::Builder::new()
            .prefix(".varrecomp-shortcut-")
            .suffix(".lnk")
            .tempfile_in(destination.parent().context("Shortcut has no parent")?)?
            .into_temp_path();
        {
            let _apartment = Apartment::new()?;
            let (link, persist) = shell_link()?;
            let old_path = wide(destination.as_os_str())?;
            let new_path = wide(temporary.as_os_str())?;
            let target = wide(executable.as_os_str())?;
            unsafe {
                // Load the existing properties and change only the icon.
                persist.Load(PCWSTR(old_path.as_ptr()), STGM_READ)?;
                link.SetIconLocation(PCWSTR(target.as_ptr()), 0)?;
                persist.Save(PCWSTR(new_path.as_ptr()), true)?;
            }
        }
        verify_target(&temporary, executable)?;
        verify_icon(&temporary, executable)?;
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&temporary)?
            .sync_all()?;
        ensure!(
            fingerprint(destination)? == before,
            "Shortcut changed before update"
        );
        replace_file(&temporary, destination)?;
        notify_shortcut(destination, SHCNE_UPDATEITEM)
    }

    fn create_new_shortcut(destination: &Path, executable: &Path) -> Result<()> {
        let temporary = tempfile::Builder::new()
            .prefix(".varrecomp-shortcut-")
            .suffix(".lnk")
            .tempfile_in(destination.parent().context("Shortcut has no parent")?)?
            .into_temp_path();
        // COM opens this path independently after the tempfile handle closes;
        // the temporary path remains RAII-owned until atomic publication.
        save(&temporary, executable)?;
        verify_target(&temporary, executable)?;
        verify_icon(&temporary, executable)?;
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&temporary)?
            .sync_all()?;
        publish_new_file(&temporary, destination)?;
        notify_shortcut(destination, SHCNE_CREATE)
    }

    fn release_numbers(version: &str) -> Option<[u64; 3]> {
        fn number(value: &str) -> Option<u64> {
            let parsed = value.parse::<u64>().ok()?;
            (value == parsed.to_string()).then_some(parsed)
        }
        let (major, rest) = version.split_once('.')?;
        let (minor, patch) = rest.split_once('.')?;
        let parsed = [number(major)?, number(minor)?, number(patch)?];
        (parsed >= [1, 0, 0]).then_some(parsed)
    }

    #[test]
    fn shortcut_versions_accept_only_canonical_release_labels() {
        assert_eq!(release_numbers("1.0.0"), Some([1, 0, 0]));
        assert_eq!(release_numbers("1.10.0"), Some([1, 10, 0]));
        assert_eq!(release_numbers("1.1.1"), Some([1, 1, 1]));
        for other in [
            "0.9", "0.9.5", "1.0", "01.0.0", "1.00.0", "1.0.0.0", "1.0.0-rc",
        ] {
            assert_eq!(release_numbers(other), None, "{other}");
        }
    }

    /// Only earlier public releases in the same folder are eligible. Never
    /// construct a target from a shortcut's contents.
    fn prior_release_target(
        executable: &Path,
        shortcut: &Path,
        current: [u64; 3],
    ) -> Option<PathBuf> {
        let stem = shortcut.file_name()?.to_str()?.strip_suffix(".lnk")?;
        let version = release_numbers(stem.strip_prefix("VARrecomp ")?)?;
        (version < current).then(|| executable.with_file_name(format!("{stem}.exe")))
    }

    fn obsolete_shortcut_guard(
        obsolete: &Path,
        executable: &Path,
    ) -> Result<Option<(SourceGuard, Fingerprint)>> {
        match fs::symlink_metadata(obsolete) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("Obsolete shortcut is inaccessible"),
        }
        verify_regular_shortcut(obsolete)?;
        ensure!(
            !fs::metadata(obsolete)?.permissions().readonly(),
            "Obsolete shortcut is read-only; no shortcut was changed"
        );
        let guard = source_guard(obsolete)?;
        let (before, info) = handle_identity(&guard._read)?;
        ensure!(
            info.nNumberOfLinks == 1 && !is_redirected(executable)?,
            "Linked shortcuts and redirected targets are not eligible for migration"
        );
        verify_managed_link(obsolete, executable)
            .context("Obsolete shortcut is customized or belongs to another application; no shortcut was changed")?;
        ensure!(
            fingerprint(obsolete)? == before,
            "Obsolete shortcut changed while it was checked"
        );
        Ok(Some((guard, before)))
    }

    fn remove_verified_obsolete_shortcut(
        obsolete: &Path,
        executable: &Path,
        before: &Fingerprint,
    ) -> Result<()> {
        verify_regular_shortcut(obsolete)?;
        verify_managed_link(obsolete, executable)?;
        // Pin the exact file for deletion while denying third-party writes and
        // renames. Deleting through this validated handle avoids a path-based
        // check/delete race that could remove a concurrent unrelated arrival.
        let deletion = open_handle(
            obsolete,
            DELETE_ACCESS | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
        )?;
        verify_regular_shortcut(obsolete)?;
        let (pinned, info) = handle_identity(&deletion)?;
        ensure!(
            pinned == *before && info.nNumberOfLinks == 1,
            "The obsolete shortcut changed; it was not removed"
        );
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the live handle has DELETE access, and disposition is the
        // exact ABI structure/size required by FileDispositionInfo.
        if unsafe {
            SetFileInformationByHandle(
                deletion.handle,
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error()).context("Delete verified obsolete shortcut");
        }
        Ok(())
    }

    pub fn create_desktop_shortcut(
        executable: &Path,
        desktop_dir: Option<&Path>,
    ) -> Result<PathBuf> {
        let executable = normalized_path(executable)?;
        ensure!(
            executable.is_file()
                && executable
                    .extension()
                    .is_some_and(|v| v.to_string_lossy().eq_ignore_ascii_case("exe")),
            "Shortcut target must be an existing EXE"
        );
        let desktop = match desktop_dir {
            Some(path) => normalized_path(path)?,
            None => normalized_path(&desktop_directory()?)?,
        };
        ensure!(desktop.is_dir(), "Desktop directory does not exist");
        install_shortcut(&executable, &desktop, crate::DISPLAY_VERSION)
    }

    fn install_shortcut(executable: &Path, desktop: &Path, version: &str) -> Result<PathBuf> {
        let current = release_numbers(version).context("Invalid release version")?;
        let name = format!("VARrecomp {version}.lnk");
        let destination = desktop.join(&name);
        let _destination_guard = path_guard(&destination)?;
        // No prior public release exists for 1.0.0. A renamed portable build
        // also cannot claim another release's desktop links.
        let mut guarded_links = Vec::new();
        if current > [1, 0, 0]
            && executable.file_name() == destination.with_extension("exe").file_name()
        {
            for entry in fs::read_dir(desktop)? {
                let path = entry?.path();
                let Some(target) = prior_release_target(executable, &path, current) else {
                    continue;
                };
                if let Some((guard, before)) = obsolete_shortcut_guard(&path, &target)
                    .with_context(|| format!("Cannot migrate shortcut: {}", path.display()))?
                {
                    guarded_links.push((path, target, guard, before));
                }
            }
        }
        match fs::symlink_metadata(&destination) {
            Ok(_) => {
                update_existing_shortcut(&destination, executable).with_context(|| {
                    format!(
                        "The existing shortcut was not overwritten: {}. If you moved VARrecomp, inspect this shortcut first. Remove only the old {name} (not the EXE or package files), then choose Create desktop shortcut again. Keep unrelated or customized shortcuts.",
                        destination.display()
                    )
                })?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                create_new_shortcut(&destination, executable)?;
            }
            Err(error) => {
                return Err(error).context("Existing shortcut is inaccessible; it was not changed");
            }
        }
        // Verify the actual published name, not just the temporary output, and
        // prevent it being written/deleted while the obsolete name is removed.
        verify_regular_shortcut(&destination)?;
        let _published_guard = read_guard(&destination, false)?;
        verify_target(&destination, executable)?;
        verify_icon(&destination, executable)?;
        for (obsolete, target, guard, before) in guarded_links {
            remove_verified_obsolete_shortcut(&obsolete, &target, &before).context(
                "The new shortcut is ready, but the obsolete shortcut could not be removed",
            )?;
            // Complete Windows' delete-on-last-close before notifying Explorer.
            drop(guard);
            notify_shortcut(&obsolete, SHCNE_DELETE)?;
        }
        Ok(destination)
    }

    #[cfg(test)]
    mod release_shortcuts {
        use super::*;

        fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
            let folder = tempfile::tempdir().unwrap();
            let old = folder.path().join("VARrecomp 1.0.0.exe");
            let new = folder.path().join("VARrecomp 1.0.1.exe");
            fs::write(&old, b"first release").unwrap();
            fs::write(&new, b"next release").unwrap();
            let link = install_shortcut(&old, folder.path(), "1.0.0").unwrap();
            (folder, link, new)
        }

        #[test]
        fn shortcut_update_only_retires_a_verified_public_release_link() {
            for old_present in [true, false] {
                let (dir, old_link, exe) = fixture();
                let old = old_link.with_extension("exe");
                if !old_present {
                    fs::remove_file(&old).unwrap();
                }
                let untouched = [
                    "VARrecomp.lnk",
                    "VARrecomp Rust.lnk",
                    "VARrecomp 0.9.5.lnk",
                    "VARrecomp 1.0.lnk",
                    "VARrecomp 1.1.0.lnk",
                ];
                for name in untouched {
                    fs::write(dir.path().join(name), b"leave alone").unwrap();
                }
                let published = install_shortcut(&exe, dir.path(), "1.0.1").unwrap();
                verify_managed_link(&published, &exe).unwrap();
                assert!(!old_link.exists());
                assert_eq!(old.exists(), old_present);
                for name in untouched {
                    assert_eq!(fs::read(dir.path().join(name)).unwrap(), b"leave alone");
                }
            }
        }

        #[test]
        fn shortcut_update_rejects_customized_or_protected_public_release_links() {
            for conflict in ["target", "arguments", "hardlink", "read-only", "invalid"] {
                let (dir, old_link, exe) = fixture();
                let permissions = fs::metadata(&old_link).unwrap().permissions();
                match conflict {
                    "target" => save(&old_link, &exe).unwrap(),
                    "arguments" => {
                        let _apartment = Apartment::new().unwrap();
                        let (link, persist) = shell_link().unwrap();
                        let name = wide(old_link.as_os_str()).unwrap();
                        // SAFETY: COM and the UTF-16 name live until Save returns.
                        unsafe {
                            persist.Load(PCWSTR(name.as_ptr()), STGM_READ).unwrap();
                            link.SetArguments(windows::core::w!("--custom")).unwrap();
                            persist.Save(PCWSTR(name.as_ptr()), true).unwrap();
                        }
                    }
                    "hardlink" => fs::hard_link(&old_link, dir.path().join("private.lnk")).unwrap(),
                    "read-only" => {
                        let mut protected = permissions.clone();
                        protected.set_readonly(true);
                        fs::set_permissions(&old_link, protected).unwrap();
                    }
                    _ => fs::write(&old_link, b"unrelated file").unwrap(),
                }
                let before = fingerprint(&old_link).unwrap();
                assert!(
                    install_shortcut(&exe, dir.path(), "1.0.1").is_err(),
                    "{conflict}"
                );
                assert_eq!(fingerprint(&old_link).unwrap(), before);
                assert!(!exe.with_extension("lnk").exists());
                if conflict == "read-only" {
                    fs::set_permissions(old_link, permissions).unwrap();
                }
            }
        }

        #[test]
        fn shortcut_failed_update_keeps_the_public_release_link() {
            let (dir, link, exe) = fixture();
            let destination = exe.with_extension("lnk");
            fs::write(&destination, b"unrelated file").unwrap();
            let before = fingerprint(&link).unwrap();
            assert!(install_shortcut(&exe, dir.path(), "1.0.1").is_err());
            assert_eq!(fingerprint(&link).unwrap(), before);
            assert_eq!(fs::read(destination).unwrap(), b"unrelated file");
        }

        #[test]
        fn shortcut_update_keeps_both_links_if_cleanup_is_blocked() {
            let (dir, link, exe) = fixture();
            let before = fingerprint(&link).unwrap();
            let reader = read_guard(&link, false).unwrap();
            let error = install_shortcut(&exe, dir.path(), "1.0.1").unwrap_err();
            assert!(format!("{error:#}").contains("obsolete shortcut could not be removed"));
            verify_managed_link(&exe.with_extension("lnk"), &exe).unwrap();
            assert_eq!(fingerprint(&link).unwrap(), before);
            drop(reader);
            install_shortcut(&exe, dir.path(), "1.0.1").unwrap();
            assert!(!link.exists());
        }
    }

    #[cfg(test)]
    mod picker_smoke {
        include!("native_picker_tests.rs");
    }
}

pub use shortcut::{
    create_desktop_shortcut, desktop_directory, pick_package_folder, read_shortcut_details,
    read_shortcut_icon,
};
pub(crate) use shortcut::{open_folder, open_patch_notes, open_project_link};
