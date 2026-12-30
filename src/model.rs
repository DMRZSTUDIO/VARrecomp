use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub size: u64,
    pub modified_ns: i64,
    // Windows ChangeTime uses the 1601 epoch, not Unix time.
    pub changed_ns: u64,
    pub device: u64,
    pub inode: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Inspection {
    pub unpacked_size: u64,
    /// Byte size of the output VAR, including all ZIP structures. Already
    /// uncompressed archives are skipped and keep their existing size.
    pub output_size: u64,
    pub fully_stored: bool,
    pub fingerprint: Fingerprint,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepackResult {
    pub name: String,
    pub old_size: u64,
    pub new_size: u64,
    pub unpacked_size: u64,
    pub backup_created: bool,
    pub skipped: bool,
    pub verified: bool,
    pub fingerprint: Fingerprint,
    pub warning: String,
}

/// In-memory list snapshot. No sidecar file or saved association is required.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupRecord {
    pub name: String,
    pub backup_path: PathBuf,
    pub target_path: PathBuf,
    pub size: u64,
    /// Time to restore on the VAR, never the date the backup was made.
    pub modified_ns: i64,
    /// First successful move into Backups, from matching local history only.
    #[serde(default)]
    pub created_ns: Option<i64>,
    pub target_fingerprint: Option<Fingerprint>,
    /// False + no target fingerprint means confirmed absent, not an I/O error.
    #[serde(default)]
    pub current_unknown: bool,
    pub backup_fingerprint: Option<Fingerprint>,
}

impl BackupRecord {
    /// The VAR name can differ in case from the actual .bak filename.
    pub fn backup_filename(&self) -> &str {
        self.backup_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&self.name)
    }

    /// A missing or inaccessible VAR must not block deletion of a backup.
    pub fn selectable(&self) -> bool {
        self.backup_fingerprint.is_some()
    }

    pub fn restorable(&self) -> bool {
        // An empty .var.bak may be deleted but cannot replace a real VAR.
        self.selectable() && self.size != 0 && !self.current_unknown
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreResult {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    /// Moving a backup preserves the original file's attributes.
    pub read_only: bool,
    /// Final destination identity only; a restore never reinterprets archive data.
    pub verified: bool,
    pub fingerprint: Fingerprint,
    pub warning: String,
}

#[derive(Debug)]
pub struct Cancelled;
impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Operation cancelled")
    }
}
impl std::error::Error for Cancelled {}
pub fn check_cancel(stop: &AtomicBool) -> anyhow::Result<()> {
    if stop.load(Ordering::Relaxed) {
        Err(Cancelled.into())
    } else {
        Ok(())
    }
}
