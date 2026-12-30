//! Local reset is not a directory wipe. Authorize only known app records, and
//! delete by the same exclusive handles used to inspect them, never by path.
use super::{StateStore, read_json_file, valid_app, valid_folder};

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, Prefix},
};
use windows_sys::Win32::{
    Foundation::GENERIC_READ,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileDispositionInfo, GetFileInformationByHandle,
        SetFileInformationByHandle,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetTarget {
    Journal,
    Profile,

    History,
    Log(&'static str),
    Settings(&'static str),
}

#[derive(Debug)]
pub enum ResetIssue {
    Pending,
    Unsupported,
    UnsafePath,
    ReadOnly,
    Access(io::Error),
}

impl From<io::Error> for ResetIssue {
    fn from(error: io::Error) -> Self {
        Self::Access(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetStage {
    Check,
    Delete { done: usize, total: usize },
}

#[derive(Debug)]
pub struct ResetError {
    pub target: ResetTarget,
    pub issue: ResetIssue,
    pub stage: ResetStage,
}

impl ResetTarget {
    fn checking(self, issue: ResetIssue) -> ResetError {
        ResetError {
            target: self,
            issue,
            stage: ResetStage::Check,
        }
    }
}

impl std::fmt::Display for ResetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.stage {
            ResetStage::Check => write!(f, "Local data check failed. No files were deleted. ")?,
            ResetStage::Delete { done, total } => write!(
                f,
                "Local data deletion stopped after {done} of {total} files. "
            )?,
        }
        write!(f, "{:?}: {:?}", self.target, self.issue)
    }
}

impl std::error::Error for ResetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.issue {
            ResetIssue::Access(error) => Some(error),
            _ => None,
        }
    }
}

type Check<T> = Result<T, ResetIssue>;

impl StateStore {
    /// Call after stopping workers and disabling automatic/exit saves.
    pub fn delete_local_data(&self) -> Result<(), ResetError> {
        if crate::move_journal::is_pending(self)
            .map_err(|err| ResetTarget::Journal.checking(err.into()))?
        {
            return Err(ResetTarget::Journal.checking(ResetIssue::Pending));
        }
        self.reset_plan()?.commit()
    }

    fn reset_plan(&self) -> Result<ResetPlan, ResetError> {
        // Never follow folder paths stored in JSON, even to check for existence.
        // Clear the previous settings snapshot before removing current settings.
        let mut plan = ResetPlan::default();
        if plan
            .pin_root(&self.directory)
            .map_err(|e| ResetTarget::Profile.checking(e))?
        {
            let folders = self.directory.join("folders");
            if plan
                .pin_dir(&folders)
                .map_err(|e| ResetTarget::History.checking(e))?
            {
                plan.folder_records(self, &folders)
                    .map_err(|e| ResetTarget::History.checking(e))?;
            }
            plan.logs(&self.directory)?;
            plan.settings(&self.directory)?;
        }
        Ok(plan)
    }
}

#[derive(Default)]
struct ResetPlan {
    directories: Vec<File>,
    files: Vec<(ResetTarget, File)>,
}

fn local_root(root: &Path) -> bool {
    root.is_absolute()
        && root.file_name().is_some()
        && matches!(root.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && root
            .components()
            .skip(2)
            .all(|c| matches!(c, Component::Normal(_)))
}

// Launching VARrecomp appends to this file. A later startup line is therefore
// not evidence that the existing content is ours. Only inspect the first line.
fn rust_log_header(text: &str) -> bool {
    let Some((timestamp, message)) = text.lines().next().and_then(|line| line.split_once(' '))
    else {
        return false;
    };
    timestamp.len() <= 20
        && timestamp.bytes().all(|b| b.is_ascii_digit())
        && timestamp.parse::<u64>().is_ok()
        && (message
            .strip_prefix("Starting VARrecomp ")
            .is_some_and(|version| {
                crate::release::history()
                    .iter()
                    .any(|entry| entry.version == version)
            })
            || message.starts_with("ERROR: ")
            || message.starts_with("PANIC: "))
}

impl ResetPlan {
    fn pin_root(&mut self, root: &Path) -> Check<bool> {
        if !local_root(root) {
            return Err(ResetIssue::UnsafePath);
        }
        let mut parents: Vec<_> = root
            .ancestors()
            .filter(|p| p.file_name().is_some())
            .collect();
        while let Some(dir) = parents.pop() {
            if !self.pin_dir(dir)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // Open each component without following junctions. Hold all directory
    // handles without delete sharing until the final file has been removed.
    fn pin_dir(&mut self, dir: &Path) -> Check<bool> {
        let file = match OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(dir)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        if info(&file)?.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            != FILE_ATTRIBUTE_DIRECTORY
        {
            return Err(ResetIssue::UnsafePath);
        }
        self.directories.push(file);
        Ok(true)
    }

    fn pin(
        &mut self,
        target: ResetTarget,
        path: &Path,
        valid: impl FnOnce(&File) -> Check<bool>,
    ) -> Check<()> {
        let file = match OpenOptions::new()
            .access_mode(GENERIC_READ | DELETE)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let metadata = info(&file)?;
        if metadata.nNumberOfLinks != 1
            || metadata.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
        {
            return Err(ResetIssue::UnsafePath);
        }
        if metadata.dwFileAttributes & FILE_ATTRIBUTE_READONLY != 0 {
            return Err(ResetIssue::ReadOnly);
        }
        if !valid(&file)? {
            return Err(ResetIssue::Unsupported);
        }
        self.files.push((target, file));
        Ok(())
    }

    fn settings(&mut self, dir: &Path) -> Result<(), ResetError> {
        for name in ["app_state.json.previous", "app_state.json"] {
            let target = ResetTarget::Settings(name);
            self.pin(target, &dir.join(name), |file| {
                Ok(reset_json(file)?.as_ref().is_some_and(valid_app))
            })
            .map_err(|issue| target.checking(issue))?;
        }
        Ok(())
    }

    fn folder_records(&mut self, store: &StateStore, dir: &Path) -> Check<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let name = name.to_ascii_lowercase();
            let primary = name.strip_suffix(".previous").unwrap_or(&name);
            let Some(hash) = primary.strip_suffix(".json") else {
                continue;
            };
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            self.pin(ResetTarget::History, &entry.path(), |file| {
                Ok(reset_json(file)?.is_some_and(|v| {
                    v["folder_key"].as_str().is_some_and(|key| {
                        valid_folder(&v, key) && store.path_for_key(key) == dir.join(primary)
                    })
                }))
            })?;
        }
        Ok(())
    }

    fn logs(&mut self, dir: &Path) -> Result<(), ResetError> {
        for name in ["diagnostic-rust.log.1", "diagnostic-rust.log"] {
            let target = ResetTarget::Log(name);
            self.pin(target, &dir.join(name), |file| {
                let mut prefix = Vec::new();
                file.take(96).read_to_end(&mut prefix)?;
                Ok(rust_log_header(&String::from_utf8_lossy(&prefix)))
            })
            .map_err(|issue| target.checking(issue))?;
        }
        Ok(())
    }

    fn commit(self) -> Result<(), ResetError> {
        self.commit_with(delete_pinned)
    }

    fn commit_with(
        self,
        mut delete: impl FnMut(&File) -> io::Result<()>,
    ) -> Result<(), ResetError> {
        let total = self.files.len();
        for (done, (target, file)) in self.files.into_iter().enumerate() {
            delete(&file).map_err(|error| ResetError {
                target,
                issue: error.into(),
                stage: ResetStage::Delete { done, total },
            })?;
            drop(file);
        }
        Ok(())
    }
}

fn delete_pinned(file: &File) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the exclusively held file has DELETE access and the
    // correctly sized disposition stays valid until this call returns.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn reset_json(file: &File) -> Check<Option<serde_json::Value>> {
    read_json_file(file).map_err(|error| match error.downcast::<io::Error>() {
        Ok(io) => ResetIssue::Access(io),
        Err(_) => ResetIssue::Unsupported,
    })
}

fn info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file is open and info points to writable storage of the Win32 type.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::previous;
    use serde_json::json;
    use std::os::windows::fs::{symlink_dir, symlink_file};

    fn fixture() -> (tempfile::TempDir, StateStore) {
        let tmp = tempfile::tempdir().unwrap();
        let store = StateStore::new(tmp.path().join("테스트 profile"));
        for language in ["en", "ko"] {
            store.save_app(&json!({"language":language})).unwrap();
            for key in ["folder one", "folder two"] {
                store
                    .save_folder_by_key(
                        key,
                        &json!({
                            "history":[language], "selected":["Synthetic.var"], "records":{},
                        }),
                    )
                    .unwrap();
            }
        }
        (tmp, store)
    }

    #[test]
    fn only_app_files_are_removed_and_no_previous_state_returns() {
        let (_tmp, store) = fixture();
        let root = &store.directory;
        let keep = [
            root.join("Synthetic.var"),
            root.join("VARrecomp Backups").join("Synthetic.var.bak"),
            root.join("folders").join("notes.json"),
            root.join("settings.json"),
            root.join("app_state.json.previous.txt"),
            root.join("varrecomp.exe"),
            root.join("diagnostic-rust.log.2"),
            root.join("nested").join("app_state.json"),
        ];
        for path in &keep {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"keep").unwrap();
        }
        let logs = [
            ("diagnostic-rust.log", "1761234567 Starting VARrecomp 1.0.0"),
            ("diagnostic-rust.log.1", "1761234567 PANIC: fixture"),
        ];
        for (name, header) in logs {
            fs::write(root.join(name), header).unwrap();
        }
        store.delete_local_data().unwrap();
        assert!(!store.app_path().exists());
        assert!(!previous(&store.app_path()).exists());
        assert_eq!(store.try_load_app().unwrap(), json!({}));
        for key in ["folder one", "folder two"] {
            let path = store.path_for_key(key);
            assert!(!path.exists());
            assert!(!previous(&path).exists());
            assert_eq!(store.try_load_folder_by_key(key).unwrap(), json!({}));
        }
        for (name, _) in logs {
            assert!(!root.join(name).exists());
        }
        for path in &keep {
            assert_eq!(fs::read(path).unwrap(), b"keep");
        }
        store.delete_local_data().unwrap();
    }

    #[test]
    fn reset_reports_first_and_later_delete_failures_using_actual_removed_count() {
        for stop in [0, 2] {
            let (_tmp, store) = fixture();
            let plan = store.reset_plan().unwrap();
            let total = plan.files.len();
            let target = plan.files[stop].0;
            let files = ["folder one", "folder two"].map(|key| store.path_for_key(key));
            let paths: Vec<_> = files
                .into_iter()
                .chain([store.app_path()])
                .flat_map(|path| [previous(&path), path])
                .collect();
            assert_eq!(total, paths.len());
            let mut calls = 0;
            let err = plan
                .commit_with(|file| {
                    if calls == stop {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    calls += 1;
                    delete_pinned(file)
                })
                .unwrap_err();
            assert_eq!(err.stage, ResetStage::Delete { done: stop, total });
            assert_eq!(err.target, target);
            assert!(
                matches!(err.issue, ResetIssue::Access(e) if e.kind() == io::ErrorKind::PermissionDenied)
            );
            assert_eq!(paths.iter().filter(|p| !p.exists()).count(), stop);
            assert!(store.app_path().exists());
            store.delete_local_data().unwrap();
            assert!(paths.iter().all(|p| !p.exists()));
        }
    }

    #[test]
    fn reset_reports_a_read_only_log_without_changing_its_attributes() {
        let (_tmp, store) = fixture();
        let log = store.directory.join("diagnostic-rust.log");
        fs::write(&log, "1761234567 Starting VARrecomp 1.0.0").unwrap();
        let original = fs::metadata(&log).unwrap().permissions();
        let mut locked = original.clone();
        locked.set_readonly(true);
        fs::set_permissions(&log, locked).unwrap();
        let error = store.delete_local_data().unwrap_err();
        assert_eq!(error.target, ResetTarget::Log("diagnostic-rust.log"));
        assert!(matches!(error.issue, ResetIssue::ReadOnly));
        assert!(fs::metadata(&log).unwrap().permissions().readonly() && store.app_path().exists());
        fs::set_permissions(&log, original).unwrap();
    }

    #[test]
    fn reset_preserves_pending_move_record_and_reports_it_before_any_delete() {
        let (_tmp, store) = fixture();
        let marker = store.directory.join(".varrecomp-move.tmp");
        fs::write(&marker, "fixture").unwrap();
        let err = store.delete_local_data().unwrap_err();
        assert_eq!(err.stage, ResetStage::Check);
        assert_eq!(err.target, ResetTarget::Journal);
        assert!(matches!(err.issue, ResetIssue::Pending));
        assert_eq!(fs::read(&marker).unwrap(), b"fixture");
        assert!(store.app_path().exists() && store.path_for_key("folder one").exists());
    }

    #[test]
    fn reset_ignores_unmanaged_logs_including_the_previous_startup_format() {
        let (_tmp, store) = fixture();
        let unmanaged = ["diagnostic.log", "diagnostic.log.1", "diagnostic.log.2"];
        let original = b"2025-10-23 12:34:56,789 INFO Starting VARrecomp 1.2.0\r\n";
        for name in unmanaged {
            fs::write(store.directory.join(name), original).unwrap();
        }
        let current = store.directory.join("diagnostic-rust.log");
        fs::write(
            &current,
            format!(
                "1761234567 Starting VARrecomp {}\r\n",
                crate::DISPLAY_VERSION
            ),
        )
        .unwrap();
        let held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(store.directory.join("diagnostic.log"))
            .unwrap();
        store.delete_local_data().unwrap();
        drop(held);
        assert!(!current.exists() && !store.app_path().exists());
        for name in unmanaged {
            assert_eq!(fs::read(store.directory.join(name)).unwrap(), original);
        }
    }

    #[test]
    fn reset_only_recognizes_release_startup_lines_and_never_later_appends() {
        let (_tmp, store) = fixture();
        let log = store.directory.join("diagnostic-rust.log");
        let old = store.directory.join("diagnostic-rust.log.1");
        fs::write(&old, "1761234567 Starting VARrecomp 1.0.0").unwrap();
        for head in [
            "private text",
            "1761234567 Starting Rust 2.0.1",
            "1761234567 Starting VARrecomp 0.9.5",
            "1761234567 Starting VARrecomp 1.0",
            "1761234567 Starting VARrecomp 1.0.0 other",
            "1761234567 Starting VARrecomp 1.0.0\rhidden",
            "1761234567 Starting VARrecomp 1.0.0\0",
            "+1761234567 Starting VARrecomp 1.0.0",
            "timestamp Starting VARrecomp 1.0.0",
        ] {
            let data = format!("{head}\n1761234999 Starting VARrecomp 1.0.0\n");
            fs::write(&log, &data).unwrap();
            let error = store.delete_local_data().unwrap_err();
            assert!(matches!(error.issue, ResetIssue::Unsupported));
            assert_eq!(fs::read_to_string(&log).unwrap(), data);
            assert!(
                old.exists()
                    && store.app_path().exists()
                    && store.path_for_key("folder one").exists()
            );
        }
    }

    #[test]
    fn preflight_rejects_unknown_files_reserved_names_and_newer_versions() {
        for (name, value) in [
            ("diagnostic-rust.log", "private document"),
            ("diagnostic-rust.log.1", "not a VARrecomp log"),
            ("app_state.json", r#"{"unrelated":true}"#),
            (
                "app_state.json.previous",
                r#"{"schema_version":2,"last_folder":"x"}"#,
            ),
        ] {
            let (_tmp, store) = fixture();
            let path = store.directory.join(name);
            fs::write(&path, value).unwrap();
            let error = store.delete_local_data().unwrap_err();
            assert!(error.to_string().contains("No files were deleted"));
            assert_eq!(fs::read_to_string(path).unwrap(), value);
            assert!(store.path_for_key("folder one").exists());
            assert!(store.app_path().exists());
        }
    }

    #[test]
    fn rejects_mismatched_folder_digest_or_locked_file_before_any_deletion() {
        let (_tmp, store) = fixture();
        let path = store.path_for_key("folder one");
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let err = store.delete_local_data().unwrap_err();
        assert_eq!(err.stage, ResetStage::Check);
        assert_eq!(err.target, ResetTarget::History);
        assert!(matches!(err.issue, ResetIssue::Access(e) if e.raw_os_error() == Some(32)));
        drop(lock);
        fs::copy(&path, store.path_for_key("another folder")).unwrap();
        assert!(store.delete_local_data().is_err());
        assert!(store.app_path().exists() && path.exists());
    }

    #[test]
    fn linked_app_files_are_rejected_both_names_untouched() {
        let (tmp, store) = fixture();
        let sibling = tmp.path().join("Synthetic.var.bak");
        fs::hard_link(store.app_path(), &sibling).unwrap();
        assert!(store.delete_local_data().is_err());
        assert!(store.app_path().exists() && sibling.exists());
        assert!(store.path_for_key("folder one").exists());
    }

    #[test]
    fn redirected_store_and_individual_links_never_reach_a_target() {
        let (tmp, store) = fixture();
        let link = tmp.path().join("redirect");
        match symlink_dir(&store.directory, &link) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(1314) => return, // no symlink privilege
            Err(e) => panic!("{e}"),
        }
        assert!(StateStore::new(link).delete_local_data().is_err());
        assert!(store.app_path().exists());
        let custom = StateStore::new(tmp.path().join("test"));
        fs::create_dir(&custom.directory).unwrap();
        symlink_file(store.app_path(), custom.app_path()).unwrap();
        assert!(custom.delete_local_data().is_err());
        assert!(store.app_path().exists());
    }

    #[test]
    fn nonlocal_or_ambiguous_roots_are_refused_and_missing_profile_stays_absent() {
        for path in [
            r"C:\",
            r"relative",
            r"\\?\C:\a\..\profile",
            r"\\server\share\profile",
        ] {
            assert!(!local_root(Path::new(path)));
        }
        let tmp = tempfile::tempdir().unwrap();
        let store = StateStore::new(tmp.path().join("absent"));
        store.delete_local_data().unwrap();
        assert!(!store.directory.exists());
    }
}
