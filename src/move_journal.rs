//! A two-rename replacement has one vulnerable interval. The desktop worker
//! publishes a tiny, durable intent before it can move the first original.
//! No paths from this record are accepted as absolute recovery destinations.
use crate::{archive::BACKUP_FOLDER_NAME, model::Fingerprint, platform, safety, state::StateStore};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const MARKER: &str = ".varrecomp-move.tmp";

#[cfg(test)]
mod bench;

thread_local! {
    // Keep isolated controller profiles independent. Never consult ambient
    // LOCALAPPDATA from an archive operation or a stand-alone library test.
    static PROFILE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

pub(crate) fn with_profile<T>(store: &StateStore, run: impl FnOnce() -> T) -> T {
    struct Reset(Option<PathBuf>);
    impl Drop for Reset {
        fn drop(&mut self) {
            PROFILE.set(self.0.take());
        }
    }
    let _reset = Reset(PROFILE.replace(Some(store.directory.clone())));
    run()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    folder_key: String,
    name: String,
    temporary: String,
    original: Fingerprint,
    output: Fingerprint,
    started_ns: i64,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct BackupTime {
    original: Fingerprint,
    timestamp: i64,
}

impl BackupTime {
    pub fn new(original: Fingerprint, timestamp: i64) -> Self {
        Self {
            original,
            timestamp,
        }
    }
    pub fn matching_time(&self, actual: &Fingerprint) -> Option<i64> {
        (same_file(&self.original, actual) && self.timestamp > 0).then_some(self.timestamp)
    }
}

/// Windows ChangeTime changes on rename. The file ID, data length and
/// LastWriteTime must survive; comparing filenames alone is not sufficient.
fn same_file(a: &Fingerprint, b: &Fingerprint) -> bool {
    a.inode != 0
        && a.inode == b.inode
        && a.device == b.device
        && a.size == b.size
        && a.modified_ns == b.modified_ns
}

pub(crate) struct Transaction(Option<(PathBuf, Fingerprint)>);

impl Transaction {
    pub(crate) fn finish(&mut self) {
        if let Some((path, identity)) = self.0.take() {
            // An unsuccessful cleanup leaves the marker for the next launch.
            // Neither another replacement nor a local reset can overwrite it.
            let _ = platform::discard_temporary(&path, &identity);
        }
    }
}

pub(crate) fn is_pending(store: &StateStore) -> std::io::Result<bool> {
    store.directory.join(MARKER).try_exists()
}

pub(crate) fn ensure_clear(store: &StateStore) -> Result<()> {
    ensure!(
        !is_pending(store)?,
        "A previous replacement needs review. Restart VARrecomp before making changes."
    );
    Ok(())
}

pub(crate) fn begin(
    source: &Path,
    backup: &Path,
    original: &Fingerprint,
    output: &Fingerprint,
    temporary: &Path,
) -> Result<Transaction> {
    let Some(directory) = PROFILE.with_borrow(Clone::clone) else {
        // Only stand-alone archive clients have no app profile to recover.
        return Ok(Transaction(None));
    };
    let create = || -> Result<Transaction> {
        let folder = source.parent().context("Missing folder")?;
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .context("Invalid package name")?;
        ensure!(
            backup == folder.join(BACKUP_FOLDER_NAME).join(format!("{name}.bak"))
                && temporary.parent() == Some(folder),
            "Invalid move paths"
        );
        let record = Pending {
            folder_key: crate::state::key_for_normalized_path(folder)?,
            name: name.into(),
            temporary: temporary
                .file_name()
                .and_then(|n| n.to_str())
                .context("Invalid temporary name")?
                .into(),
            original: original.clone(),
            output: output.clone(),
            started_ns: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
                .try_into()?,
        };
        let path = directory.join(MARKER);
        let mut tmp = tempfile::NamedTempFile::new_in(&directory)?;
        tmp.write_all(&serde_json::to_vec(&record)?)?;
        tmp.as_file().sync_all()?;
        drop(tmp.persist_noclobber(&path).map_err(|e| e.error)?);
        let id = platform::fingerprint(&path)?;
        Ok(Transaction(Some((path, id))))
    };
    create().context("Cannot record backup move; check local storage and restart VARrecomp")
}

pub(crate) struct Recovery {
    pub name: String,
    pub completed_backup: Option<BackupTime>,
    pub rolled_back: bool,
}

/// Only a startup with a marker can move data. Ordinary folder scans stay
/// read-only. A pre-existing destination is never overwritten during repair.
pub(crate) fn recover(store: &StateStore, last_folder: Option<&str>) -> Result<Option<Recovery>> {
    let path = store.directory.join(MARKER);
    if !path.try_exists()? {
        return Ok(None);
    }
    ensure!(
        !platform::is_redirected(&path)?,
        "Redirected recovery marker"
    );
    let held = platform::read_guard(&path, false)?;
    let id = platform::fingerprint(&path)?;
    ensure!(id.size <= 256 * 1024, "Invalid recovery record");
    let p: Pending = serde_json::from_slice(&fs::read(&path)?)?;
    let folder = platform::normalized_path(Path::new(
        last_folder
            .filter(|s| !s.is_empty())
            .context("No matching folder for recovery")?,
    ))?;
    let safe = |n: &str| !n.contains(['/', '\\', ':', '\0']) && !n.ends_with([' ', '.']);
    ensure!(
        crate::state::key_for_normalized_path(&folder)? == p.folder_key
            && safe(&p.name)
            && p.name.to_lowercase().ends_with(".var")
            && safe(&p.temporary)
            && p.temporary.starts_with(".varrecomp-output-")
            && p.temporary.ends_with(".tmp")
            && p.original.inode != 0
            && p.output.inode != 0
            && p.original.device == p.output.device
            && p.original.inode != p.output.inode,
        "Invalid or unrelated recovery record"
    );
    let source = folder.join(&p.name);
    let backup_dir = folder.join(BACKUP_FOLDER_NAME);
    let backup = backup_dir.join(format!("{}.bak", p.name));
    let temporary = folder.join(&p.temporary);
    let _guard = platform::path_guard(&source)?;
    for entry in [&source, &backup_dir, &backup, &temporary] {
        ensure!(!platform::is_redirected(entry)?, "Redirected recovery path");
    }
    let current = source
        .try_exists()?
        .then(|| platform::fingerprint(&source))
        .transpose()?;
    let mut result = Recovery {
        name: p.name.clone(),
        completed_backup: None,
        rolled_back: false,
    };
    if current.as_ref().is_some_and(|f| same_file(f, &p.original)) {
        // The first move never ran or the original was already rolled back.
    } else {
        let saved = platform::fingerprint(&backup)?;
        ensure!(
            same_file(&saved, &p.original),
            "The backup has changed: {}",
            p.name
        );
        if let Some(existing) = current {
            ensure!(
                same_file(&existing, &p.output),
                "Another file occupies {}. Nothing was overwritten. Check both files and move the new file aside before restarting.",
                p.name
            );
            result.completed_backup = Some(BackupTime::new(saved, p.started_ns));
        } else {
            // Require the pre-job snapshot in addition to the short-lived
            // intent. A stale profile or an unrelated backup is not authority.
            let snapshot = store.try_load_folder_by_key(&p.folder_key)?;
            let job = &snapshot["active_job"];
            ensure!(
                job["kind"] == "Repack"
                    && job["remaining"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|v| v.as_str() == Some(&p.name)))
                    && snapshot["records"][&p.name]["fingerprint"]
                        == serde_json::to_value(&p.original)?,
                "Cannot match interrupted move to original job: {}",
                p.name
            );
            safety::check_vam()?;
            let pinned = platform::pin_move(&backup, &saved, &folder)?;
            platform::publish_guarded(&pinned, &source, false)?;
            ensure!(
                same_file(&platform::fingerprint(&source)?, &p.original),
                "Check the recovered file: {}",
                p.name
            );
            result.rolled_back = true;
        }
    }
    if temporary.try_exists()? {
        platform::discard_temporary(&temporary, &p.output)?;
    }
    drop(held);
    platform::discard_temporary(&path, &id)?;
    Ok(Some(result))
}
