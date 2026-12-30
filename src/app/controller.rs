//! UI-independent state and worker coordinator. All file mutations go through archive.rs.
use super::{Theme, i18n::Language};
use crate::{
    archive,
    model::{BackupRecord, Cancelled, Fingerprint, Inspection, RepackResult, RestoreResult},
    platform, progress, safety,
    state::StateStore,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::Cell,
    cmp::Ordering as CmpOrdering,
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const HISTORY_LIMIT: usize = 200;
mod advisory;
mod timing;
use advisory::{FileIssue, VamNotice};
use timing::{Forecast, Plan, RepackTiming, work};
const POLL_EVENTS: usize = 100;
const POLL_TIME: Duration = Duration::from_millis(10);
const MAX_FOLDER_READERS: usize = 4;
// Seed for the metadata-only Calculate command. The first complete run
// replaces this value; estimates do not open archives or depend on byte size.
// Rounded from the 512-entry release fixture (~7.45 ms per VAR).
const INITIAL_CALCULATION_US_PER_FILE: u64 = 7_500;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
struct CalculationTiming {
    samples: u32,
    micros_per_file: u64,
}

impl CalculationTiming {
    // Cap old sample weight so performance follows drive and workload changes.
    const MAX_WEIGHT: u32 = 256;
    const MAX_MICROS: u64 = 300_000_000;

    fn load(payload: &Value) -> Self {
        payload
            .get("calculation_timing")
            .and_then(|v| serde_json::from_value::<Self>(v.clone()).ok())
            .filter(|t| {
                (1..=Self::MAX_WEIGHT).contains(&t.samples)
                    && (1..=Self::MAX_MICROS).contains(&t.micros_per_file)
            })
            .unwrap_or_default()
    }

    fn update(&mut self, count: usize, elapsed: Duration) {
        if count == 0 || elapsed.is_zero() {
            return;
        }
        let old = u128::from(self.samples);
        let weight = old + count as u128;
        let total = old * u128::from(self.micros_per_file) + elapsed.as_micros();
        self.micros_per_file =
            ((total + weight / 2) / weight).clamp(1, u128::from(Self::MAX_MICROS)) as u64;
        self.samples = weight.min(u128::from(Self::MAX_WEIGHT)) as u32;
    }
}
pub const STATUS_NAMES: &[&str] = &[
    "Not calculated",
    "Calculated",
    "Repacked",
    "Stored",
    "Restored",
    "Failed",
    "Interrupted",
    "Changed",
    "Needs review",
];
pub const SORT_NAMES: &[&str] = &[
    "name", "size", "unpacked", "change", "modified", "repacked", "backup", "status",
];
pub(super) const STATUS_ORDER: &[&str] = &[
    "In use",
    "Read-only",
    "No access",
    "Unsupported",
    "Invalid VAR",
    "Check backup",
    "Check file",
    "Not calculated",
    "Calculated",
    "Stored",
    "Repacked",
    "Restored",
    "Changed",
    "Interrupted",
    "Needs review",
    "Failed",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    #[serde(skip)]
    pub name: String,
    #[serde(skip)]
    pub path: PathBuf,
    pub fingerprint: Fingerprint,
    /// Actual verification time of a completed replacement, never inferred from mtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_repack_ns: Option<i64>,
    #[serde(skip)]
    pub backed_up: bool,
    /// Current directory observation only; never infer from a prior launch.
    #[serde(skip)]
    pub read_only: bool,
    pub unpacked_size: Option<u64>,
    /// Size of the complete rebuilt archive, not just its payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_size: Option<u64>,
    pub change_percent: Option<f64>,
    pub fully_stored: Option<bool>,
    pub status: String,
    /// Never persist a sharing violation, permissions or other observations.
    #[serde(skip)]
    pub(super) issue: Option<FileIssue>,
}

impl Record {
    fn fresh(path: PathBuf, fingerprint: Fingerprint, backed_up: bool) -> Self {
        Self {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path,
            fingerprint,
            last_repack_ns: None,
            backed_up,
            read_only: false,
            unpacked_size: None,
            estimated_size: None,
            change_percent: None,
            fully_stored: None,
            status: "Not calculated".into(),
            issue: None,
        }
    }
    fn invalidate(&mut self, status: &str) {
        self.unpacked_size = None;
        self.estimated_size = None;
        self.change_percent = None;
        self.fully_stored = None;
        self.status = status.into();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub time: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_ko: Option<String>,
    pub tag: String,
    #[serde(skip)]
    pub historical: bool,
}

impl HistoryEntry {
    pub fn display_message(&self, language: Language) -> &str {
        language.pick(
            &self.message,
            self.message_ko.as_deref().unwrap_or(&self.message),
        )
    }
}

#[derive(Debug, Clone)]
pub struct FileTask {
    pub path: PathBuf,
    pub name: String,
    pub fingerprint: Fingerprint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Calculate,
    Repack,
    Restore,
    DeleteBackups,
}
impl JobKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Calculate => "Calculate",
            Self::Repack => "Repack",
            Self::Restore => "Restore",
            Self::DeleteBackups => "Delete backups",
        }
    }
}

/// One signal per repack batch. A fast worker can finish before the first
/// paint, so keep the terminal state and run identifier together.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum MascotStatus {
    Idle,
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone)]
pub struct JobSummary {
    pub kind: JobKind,
    pub success: usize,
    pub skipped: usize,
    pub readonly_skipped: usize,
    pub failed: usize,
    pub review: usize,
    pub stopped: bool,
    pub elapsed: Duration,
}

/// Retained independently of the rolling activity log, in memory only.
#[derive(Debug, Clone)]
pub struct JobIssue {
    pub name: String,
    pub detail: String,
    pub review: bool,
}

/// Most recent worker failure in this folder, for a user-initiated report.
/// Kept in memory only. Text and filenames are raw and must be redacted on export.
#[derive(Debug, Clone)]
pub struct FailureContext {
    pub time: String,
    pub operation: JobKind,
    pub stage: &'static str,
    pub detail: String,
    pub name: Option<String>,
    pub backup_exists: Option<bool>,
    pub target_changed: Option<bool>,
    pub os_code: Option<i32>,
}

impl FailureContext {
    fn new(operation: JobKind, stage: &'static str, name: Option<String>, detail: String) -> Self {
        Self {
            time: timestamp(),
            operation,
            stage: if stage.is_empty() {
                match operation {
                    JobKind::Calculate => "inspect",
                    _ => "prepare",
                }
            } else {
                stage
            },
            detail: truncate(&detail, 4096),
            name,
            backup_exists: None,
            target_changed: None,
            os_code: None,
        }
    }

    fn from_error(
        operation: JobKind,
        stage: &'static str,
        name: Option<String>,
        error: &anyhow::Error,
    ) -> Self {
        let mut failure = Self::new(operation, stage, name, format!("{error:#}"));
        failure.os_code = error.chain().find_map(|cause| {
            cause
                .downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::raw_os_error)
        });
        failure
    }
}

struct BlockedBatch {
    issues: Vec<String>,
    row_issues: Vec<(String, FileIssue)>,
    vam: bool,
    first: FailureContext,
}

enum Task {
    File(FileTask),
    Backup(Box<BackupRecord>),
    // Keep the confirmed package directory independent of the supplied paths.
    DeleteBackup(Arc<Path>, Box<BackupRecord>),
}
struct Job {
    kind: JobKind,
    tasks: Vec<Task>,
    preserve: bool,
    skip_backup: bool,
    clear_readonly: bool,
}

// These four totals are additive; the peak below is order-dependent.
type SelectionTotals = (usize, u128, u128, usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpaceEstimate {
    /// Net change in VAR and backup bytes after all replacements.
    pub change: i128,
    /// Largest additional allocation during this sequential batch.
    pub peak: u128,
}

impl SpaceEstimate {
    fn include(&mut self, current: u64, output: u64, stored: bool, replace_current: bool) {
        if stored {
            return;
        }
        // The output is the only extra payload. A first backup moves the
        // existing VAR, so its space isn't freed when the output is published.
        self.change += i128::from(output);
        self.peak = self.peak.max(self.change.max(0) as u128);
        if replace_current {
            self.change -= i128::from(current);
        }
    }
}

/// The backup is already on disk. Moving it back frees only an existing target.
pub fn restore_reclaimed(tasks: &[BackupRecord]) -> u128 {
    tasks
        .iter()
        .filter_map(|record| record.target_fingerprint.as_ref())
        .map(|target| u128::from(target.size))
        .sum()
}

fn contribution(row: &Record) -> SelectionTotals {
    let current = row.fingerprint.size;
    if let Some(estimate) = row.estimated_size {
        (1, current.into(), estimate.into(), 0)
    } else {
        (1, current.into(), 0, 1)
    }
}

fn add_row(total: &mut SelectionTotals, part: SelectionTotals) {
    total.0 += part.0;
    total.1 += part.1;
    total.2 += part.2;
    total.3 += part.3;
}
impl Task {
    fn name(&self) -> &str {
        match self {
            Self::File(t) => &t.name,
            Self::Backup(t) | Self::DeleteBackup(_, t) => &t.name,
        }
    }
}
enum TaskResult {
    Calculated(Inspection),
    Repacked(RepackResult, Option<i64>, Duration),
    SkippedReadOnly,
    Restored(RestoreResult, Option<Fingerprint>),
    BackupDeleted,
}
enum Event {
    Blocked(Job, BlockedBatch),
    RepackPlan(Plan, Instant),
    Halted(FailureContext),
    Current(String),
    BackupState(String, bool),
    BackupProbeWarning(String),
    Result(String, TaskResult),
    Failed(FailureContext, Option<Fingerprint>),
    Done {
        success: usize,
        skipped: usize,
        failed: usize,
        stopped: bool,
        panic: Option<String>,
        calculation_elapsed: Option<Duration>,
    },
}

type Wake = Arc<dyn Fn() + Send + Sync>;

struct PreparedFolder {
    folder: PathBuf,
    key: String,
    same: bool,
    saved: Value,
    previous: BTreeMap<String, Record>,
    records: BTreeMap<String, Record>,
    warnings: Vec<String>,
    backup_names_unknown: bool,
    vam_notice: Option<VamNotice>,
}

pub struct Controller {
    pub store: StateStore,
    pub folder: Option<PathBuf>,
    // Resolved only on successful folder reads, never re-open a package drive
    // merely to save selection, geometry, progress or shutdown state.
    folder_key: Option<String>,
    pub records: BTreeMap<String, Record>,
    // Keep a last known identity separate from any non-selectable placeholder.
    unread_records: BTreeMap<String, Record>,
    unavailable_count: usize,
    vam_notice: Option<VamNotice>,
    pub selected: BTreeSet<String>,
    // Session-only result of the last job. Neither the rolling activity log
    // nor a cached "Restored" status identifies the current restore batch.
    pub(super) restored_names: BTreeSet<String>,
    // Keep the visible batch fixed while the worker accumulates the next
    // one. These are presentation state, not saved selections or sort keys.
    pub(super) result_priority: BTreeMap<String, Fingerprint>,
    results_this_job: BTreeMap<String, Fingerprint>,
    result_scroll: bool,
    backup_times: BTreeMap<String, crate::move_journal::BackupTime>,
    startup_recovery: Option<crate::move_journal::Recovery>,
    pub(super) move_blocked: bool,
    pub sorted_names: Vec<String>,
    pub sort_revision: u64,
    pub sort_column: String,
    pub sort_reverse: bool,
    pub(super) sort_category_priority: Option<String>,
    pub language: Language,
    pub theme: Theme,
    pub show_animation: bool,
    pub reopen_last_folder: bool,
    calculation_timing: CalculationTiming,
    repack_timing: RepackTiming,
    forecast: Forecast,
    cached_effort: Cell<Option<u128>>,
    plan: Plan,
    // Session only; a retry keeps the exact policy of the confirmed batch.
    pub(super) skip_backup: bool,
    pub(super) last_skip_backup: Option<bool>,
    pub clear_readonly: bool,
    pub(super) last_clear_readonly: Option<bool>,
    pub(super) mascot_run: u64,
    pub(super) mascot_status: MascotStatus,
    pub last_summary: Option<JobSummary>,
    pub issues: Vec<JobIssue>,
    job_started: Option<Instant>,
    readonly_skipped: usize,
    pub(super) repack_started: u64,
    pub(super) repack_succeeded: u64,
    pub(super) repack_cancelled: bool,
    pub preserve_modified_time: bool,
    pub history: VecDeque<HistoryEntry>,
    pub last_failure: Option<FailureContext>,
    pub status: String,
    status_ko: Option<String>,
    pub working: bool,
    pub loading_folder: bool,
    pub folder_load_error: Option<String>,
    pub current_file: String,
    pub completed: usize,
    pub total: usize,
    pub review_count: usize,
    pub warning_count: usize,
    pub window_size: [f32; 2],
    pub activity_height: f32,
    pub activity_open: bool,
    pub window_position: Option<[f32; 2]>,
    pub window_position_pixels: Option<[f32; 2]>,
    pub last_save_error: Option<String>,
    pub app_read_error: Option<String>,
    pub job_kind: Option<JobKind>,
    pub progress: progress::Progress,
    pub blocked_files: Vec<String>,
    pub vam_blocked: bool,
    pub backup_names_unknown: bool,
    retry_job: Option<Job>,
    active_remaining: VecDeque<String>,
    cached_totals: Cell<Option<SelectionTotals>>,
    // Outer None = invalidated; inner None = unknown (uncalculated selection).
    cached_space: Cell<Option<Option<SpaceEstimate>>>,
    pub disk_space: Option<platform::DiskSpace>,
    pub disk_error: Option<String>,
    disk_receiver: Option<Receiver<Result<platform::DiskSpace>>>,
    disk_workers: Vec<JoinHandle<()>>,
    sort_pending: bool,
    checkpoint: Option<JoinHandle<Result<()>>>,
    pending_rows: Vec<String>,
    checkpoint_failed: bool,
    stop: Arc<AtomicBool>,
    receiver: Option<Receiver<Event>>,
    worker: Option<JoinHandle<()>>,
    folder_receiver: Option<Receiver<Result<PreparedFolder>>>,
    pending_folder: Option<(PathBuf, Arc<AtomicUsize>)>,
    folder_cancel: Option<Arc<AtomicBool>>,
    folder_workers: Vec<JoinHandle<()>>,
    wake: Wake,
    dirty_since: Option<Instant>,
    app_payload: Value,
}

impl Controller {
    /// `load_last_folder=false` is required for automated preview/smoke entry points.
    pub fn new(store: StateStore, load_last_folder: bool) -> Self {
        let (payload, app_read_error) = match store.try_load_app() {
            Ok(settings) => (settings, None),
            Err(error) => (json!({}), Some(format!("{error:#}"))),
        };
        let mut this = Self {
            folder: None,
            folder_key: None,
            records: BTreeMap::new(),
            unread_records: BTreeMap::new(),
            unavailable_count: 0,
            vam_notice: None,
            selected: BTreeSet::new(),
            restored_names: BTreeSet::new(),
            result_priority: BTreeMap::new(),
            results_this_job: BTreeMap::new(),
            result_scroll: false,
            backup_times: BTreeMap::new(),
            startup_recovery: None,
            move_blocked: false,
            sorted_names: vec![],
            sort_revision: 0,
            preserve_modified_time: payload
                .get("preserve_modified_time")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            sort_column: valid_sort(&payload).unwrap_or("name").into(),
            sort_reverse: !matches!(valid_sort(&payload), Some("status" | "backup"))
                && payload
                    .get("sort_reverse")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            sort_category_priority: valid_category_priority(&payload).map(str::to_owned),
            calculation_timing: CalculationTiming::load(&payload),
            repack_timing: RepackTiming::load(&payload),
            forecast: Forecast::default(),
            cached_effort: Cell::new(None),
            plan: Plan::default(),
            skip_backup: false,
            last_skip_backup: None,
            clear_readonly: false,
            last_clear_readonly: None,
            mascot_run: 0,
            mascot_status: MascotStatus::Idle,
            last_summary: None,
            issues: Vec::new(),
            job_started: None,
            readonly_skipped: 0,
            repack_started: 0,
            repack_succeeded: 0,
            repack_cancelled: false,
            language: Language::from_code(
                payload
                    .get("language")
                    .and_then(Value::as_str)
                    .unwrap_or("en"),
            ),
            theme: Theme::from_code(payload["theme"].as_str().unwrap_or_default()),
            show_animation: payload["show_animation"].as_bool().unwrap_or(true),
            reopen_last_folder: payload["reopen_last_folder"].as_bool().unwrap_or(true),
            window_size: window_size(&payload),
            activity_height: payload
                .get("activity_height")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(135.0)
                .clamp(60.0, 1500.0) as f32,
            activity_open: payload
                .get("activity_open")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            window_position: window_position(&payload),
            window_position_pixels: read_position(&payload, "window_position_pixels"),
            app_payload: if payload.is_object() {
                payload.clone()
            } else {
                json!({})
            },
            history: VecDeque::new(),
            last_failure: None,
            status: "Choose a folder containing VAR packages.".into(),
            status_ko: Some("VAR 패키지가 있는 폴더를 선택하세요.".into()),
            working: false,
            loading_folder: false,
            folder_load_error: None,
            current_file: String::new(),
            completed: 0,
            total: 0,
            review_count: 0,
            warning_count: 0,
            job_kind: None,
            progress: progress::Progress::default(),
            blocked_files: Vec::new(),
            vam_blocked: false,
            backup_names_unknown: false,
            retry_job: None,
            active_remaining: VecDeque::new(),
            cached_totals: Cell::new(None),
            cached_space: Cell::new(None),
            disk_space: None,
            disk_error: None,
            disk_receiver: None,
            disk_workers: Vec::new(),
            sort_pending: false,
            checkpoint: None,
            pending_rows: Vec::new(),
            checkpoint_failed: false,
            stop: Arc::new(AtomicBool::new(false)),
            receiver: None,
            worker: None,
            folder_receiver: None,
            pending_folder: None,
            folder_cancel: None,
            folder_workers: vec![],
            wake: Arc::new(|| {}),
            dirty_since: None,
            last_save_error: None,
            app_read_error,
            store,
        };
        if let Some(reason) = &this.app_read_error {
            this.last_save_error = Some(format!(
                "Cannot read settings. Restart when accessible; existing data is protected. {reason}"
            ));
            this.set_status(
                "Cannot read settings. Restart when accessible; settings are protected.",
                "설정을 읽을 수 없습니다. 기존 정보는 보존됩니다. 읽기 문제가 해결된 뒤 다시 실행하세요.",
            );
        }
        // A real startup always checks the journal. The user's preference
        // controls only the optional directory scan, not interrupted moves.
        if load_last_folder && this.app_read_error.is_none() {
            match crate::move_journal::recover(&this.store, payload["last_folder"].as_str()) {
                Ok(recovery) => this.startup_recovery = recovery,
                Err(error) => this.protect_interrupted_move(&error),
            }
            if !this.reopen_last_folder
                && let Some(recovered) = &this.startup_recovery
                && let Some(stamp) = &recovered.completed_backup
                && let Err(error) = this.save_recovered_backup_date(&recovered.name, stamp)
            {
                this.log_localized(
                    format!("Could not save the recovered backup date: {error:#}"),
                    format!("복구한 백업 날짜를 저장하지 못했습니다. {error:#}"),
                    "warning",
                );
            }
        }
        if load_last_folder
            && this.reopen_last_folder
            && let Some(folder) = payload
                .get("last_folder")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            && let Err(error) = this.begin_folder_load(Path::new(folder))
        {
            this.log_localized(
                format!("Could not reopen last folder: {error:#}"),
                format!("마지막 폴더를 다시 열지 못했습니다.\n원문: {error:#}"),
                "warning",
            );
        }
        this
    }
    // A folder scan normally incorporates this timestamp. If the user starts
    // without a folder and exits, the journal has already been consumed.
    // Record only the date; leave the interrupted job for the next real scan.
    fn save_recovered_backup_date(
        &self,
        name: &str,
        stamp: &crate::move_journal::BackupTime,
    ) -> Result<()> {
        let folder = self.app_payload["last_folder"]
            .as_str()
            .context("No recovery folder")?;
        let key = crate::state::key_for_normalized_path(Path::new(folder))?;
        self.store.checkpoint_folder(&key, |snapshot| {
            let job = &snapshot["active_job"];
            ensure!(
                job["kind"] == "Repack"
                    && job["remaining"]
                        .as_array()
                        .is_some_and(|rows| rows.iter().any(|row| row == name)),
                "The interrupted job has changed"
            );
            ensure!(
                snapshot["backup_times"].is_null() || snapshot["backup_times"].is_object(),
                "Invalid backup dates"
            );
            snapshot["backup_times"][name.to_lowercase()] = serde_json::to_value(stamp)?;
            Ok(())
        })
    }
    fn protect_interrupted_move(&mut self, error: &anyhow::Error) {
        self.move_blocked = true;
        let reason = format!("{} {error:#}", self.language.pick(
            "Interrupted replacement. Check the VAR and backup, close VaM, then restart VARrecomp.",
            "교체가 중단됐습니다. VAR과 백업을 확인하고 VaM 종료 후 VARrecomp를 다시 시작하세요."
        ));
        self.app_read_error = Some(reason.clone());
        self.last_save_error = Some(reason);
        self.set_status(
            "Interrupted replacement: read-only mode.",
            "교체 중단: 읽기 전용 모드입니다.",
        );
    }

    pub(super) fn fill_backup_dates(&self, backups: &mut [BackupRecord]) {
        for backup in backups {
            if let Some(stamp) = self.backup_times.get(&backup.name.to_lowercase()) {
                backup.created_ns = backup
                    .backup_fingerprint
                    .as_ref()
                    .and_then(|f| stamp.matching_time(f));
            }
        }
    }

    pub fn set_wake(&mut self, wake: Wake) {
        self.wake = wake;
    }

    /// Do not block rendering on a sleeping disk or a disconnected network
    /// share. Switching folders drops the old channel, so late responses can
    /// never be mistaken for measurements of the current folder.
    pub fn refresh_disk_space(&mut self) {
        self.disk_receiver = None;
        self.disk_space = None;
        self.disk_error = None;
        let Some(folder) = self.folder.clone() else {
            return;
        };
        self.disk_workers.retain(|worker| !worker.is_finished());
        if self.disk_workers.len() >= MAX_FOLDER_READERS {
            self.disk_error = Some("Previous disk queries are still pending.".into());
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake = self.wake.clone();
        match thread::Builder::new()
            .name("varrecomp-disk-space".into())
            .spawn(move || {
                if tx.send(platform::disk_space(&folder)).is_ok() {
                    wake();
                }
            }) {
            Ok(worker) => {
                self.disk_receiver = Some(rx);
                self.disk_workers.push(worker);
            }
            Err(error) => self.disk_error = Some(error.to_string()),
        }
    }

    fn poll_disk_space(&mut self) {
        match self.disk_receiver.as_ref().map(Receiver::try_recv) {
            Some(Ok(Ok(space))) => self.disk_space = Some(space),
            Some(Ok(Err(error))) => self.disk_error = Some(format!("{error:#}")),
            Some(Err(TryRecvError::Disconnected)) => {
                self.disk_error = Some("Disk query stopped unexpectedly.".into());
            }
            _ => return,
        }
        self.disk_receiver = None;
    }

    /// A successful backup-only refresh must update both tables and estimates,
    /// without invalidating the VAR calculations or the user's selection.
    pub fn sync_backup_presence(&mut self, backups: &[BackupRecord]) {
        if self.folder.is_none() || self.working || self.loading_folder {
            return;
        }
        let names: std::collections::HashSet<_> =
            backups.iter().map(|b| b.name.to_lowercase()).collect();
        self.backup_names_unknown = false;
        let mut changed = false;
        for row in self.records.values_mut() {
            let present = names.contains(&row.name.to_lowercase());
            changed |= row.backed_up != present;
            row.backed_up = present;
        }
        if changed {
            self.cached_effort.set(None);
            self.cached_space.set(None);
            if self.sort_column == "backup" {
                self.sort_records();
            }
        }
        self.refresh_disk_space();
    }

    pub fn set_language(&mut self, language: Language) {
        if self.language != language {
            self.language = language;
            self.mark_dirty();
        }
    }
    pub fn set_theme(&mut self, theme: Theme) {
        if self.theme != theme {
            self.theme = theme;
            self.schedule_save();
        }
    }
    pub fn set_show_animation(&mut self, enabled: bool) {
        if self.show_animation != enabled {
            self.show_animation = enabled;
            self.schedule_save();
        }
    }
    pub fn set_reopen_last_folder(&mut self, enabled: bool) {
        if self.reopen_last_folder != enabled {
            self.reopen_last_folder = enabled;
            self.schedule_save();
        }
    }
    pub fn reset_preferences(&mut self) {
        self.set_language(Language::default());
        self.set_theme(Theme::default());
        self.set_show_animation(true);
        self.set_reopen_last_folder(true);
    }
    pub fn display_status(&self) -> &str {
        self.language.pick(
            &self.status,
            self.status_ko.as_deref().unwrap_or(&self.status),
        )
    }
    fn set_status(&mut self, en: impl Into<String>, ko: impl Into<String>) {
        self.status = en.into();
        self.status_ko = Some(ko.into());
    }
    pub fn set_skip_backup(&mut self, skip: bool) {
        if !self.working && !self.loading_folder {
            self.skip_backup = skip;
            self.cached_space.set(None);
            self.cached_effort.set(None);
        }
    }
    pub fn set_clear_readonly(&mut self, enabled: bool) {
        if !self.working && !self.loading_folder {
            self.clear_readonly = enabled;
            self.cached_space.set(None);
            self.cached_effort.set(None);
        }
    }
    pub fn folder_progress(&self) -> Option<(&Path, usize)> {
        self.pending_folder
            .as_ref()
            .map(|(path, count)| (path.as_path(), count.load(Ordering::Relaxed)))
    }
    #[cfg(feature = "synthetic-fixtures")]
    pub fn preview_disk_space(&mut self, value: platform::DiskSpace) {
        self.disk_receiver = None;
        self.disk_error = None;
        self.disk_space = Some(value);
    }

    #[cfg(feature = "synthetic-fixtures")]
    pub(in crate::app) fn preview_repack(&mut self, queue: bool) {
        self.job_kind = Some(JobKind::Repack);
        self.plan = Plan::default();
        // The preview profile contains both compressed and stored fixtures.
        // Give each attempt a realistic size without allocating big archives.
        let attempts: Vec<_> = self
            .sorted_names
            .iter()
            .filter(|name| self.records[*name].fully_stored != Some(true))
            .cloned()
            .collect();
        let finished = usize::from(!queue && attempts.len() > 1);
        let Some(name) = attempts.get(finished) else {
            return;
        };
        self.current_file = name.clone();
        self.completed = self.sorted_names.iter().position(|n| n == name).unwrap();
        for _ in 0..attempts.len() {
            self.plan.push_file(120 << 20, 160 << 20);
        }
        if finished != 0 {
            self.plan.advance();
        }
        self.forecast.start(Instant::now(), RepackTiming::default());
        self.begin_mascot_run();
    }

    #[cfg(feature = "synthetic-fixtures")]
    pub fn preview_folder_load(&mut self) {
        // The pending path is display-only. No directory is opened, saved or scanned.
        self.pending_folder = Some((
            PathBuf::from(r"C:\Preview\AddonPackages"),
            Arc::new(AtomicUsize::new(1234)),
        ));
        self.loading_folder = true;
        self.folder_load_error = None;
        self.set_status(
            "Loading package folder…",
            "패키지 폴더를 불러오는 중입니다…",
        );
    }

    #[cfg(feature = "synthetic-fixtures")]
    pub fn preview_vam_block(&mut self) {
        let reason = "VaM.exe is running. Close VaM and check again.";
        self.vam_notice = Some(VamNotice::Running);
        self.vam_blocked = true;
        self.blocked_files = vec![reason.to_owned()];
        self.last_failure = Some(FailureContext::new(
            JobKind::Repack,
            "preflight",
            None,
            reason.to_owned(),
        ));
        // Match the stopped preflight state without queuing any file actions,
        // even if the test window's Check again button is clicked.
        self.retry_job = Some(Job {
            kind: JobKind::Repack,
            tasks: Vec::new(),
            preserve: self.preserve_modified_time,
            skip_backup: self.skip_backup,
            clear_readonly: self.clear_readonly,
        });
        self.job_kind = None;
        self.last_summary = None;
        self.issues.clear();
        self.warning_count = 1;
        self.completed = 0;
        self.total = self.selected.len();
        self.set_status(
            "Repack stopped: close VaM and check again.",
            "재압축 중단: VaM을 종료한 뒤 다시 확인하세요.",
        );
    }
    pub fn current_progress(&self) -> (&'static str, u64, u64) {
        let snapshot = self.progress.for_task(self.completed + 1);
        if self.current_file.is_empty() && snapshot.0 != "preflight" {
            ("", 0, 0)
        } else {
            snapshot
        }
    }
    pub fn mark_dirty(&mut self) {
        self.cached_totals.set(None);
        self.cached_effort.set(None);
        self.cached_space.set(None);
        self.schedule_save();
    }
    fn schedule_save(&mut self) {
        if self.app_read_error.is_none() && self.dirty_since.is_none() {
            self.dirty_since = Some(Instant::now());
        }
    }
    pub fn stopping(&self) -> bool {
        self.working && self.stop.load(Ordering::Relaxed)
    }
    pub fn request_stop(&mut self) {
        if self.working && !self.stop.swap(true, Ordering::Relaxed) {
            self.set_status(
                "Stopping safely; waiting for the current file to clean up…",
                "안전하게 중지하는 중입니다. 현재 파일의 정리가 끝날 때까지 기다려 주세요…",
            );
            self.log_localized(
                "Stop requested. Completed files will remain completed.",
                "중지를 요청했습니다. 이미 완료된 파일은 완료 상태로 유지됩니다.",
                "warning",
            );
        }
    }
    pub fn log(&mut self, message: impl Into<String>, tag: &str) {
        self.push_log(message.into(), None, tag);
    }
    pub fn log_localized(&mut self, en: impl Into<String>, ko: impl Into<String>, tag: &str) {
        self.push_log(en.into(), Some(ko.into()), tag);
    }
    fn push_log(&mut self, message: String, message_ko: Option<String>, tag: &str) {
        self.history.push_back(HistoryEntry {
            time: timestamp(),
            message: truncate(&message, 4096),
            message_ko: message_ko.map(|text| truncate(&text, 4096)),
            tag: truncate(tag, 64),
            historical: false,
        });
        while self.history.len() > HISTORY_LIMIT {
            self.history.pop_front();
        }
        self.schedule_save();
    }

    pub fn set_folder(&mut self, folder: &Path) -> Result<()> {
        ensure!(
            !self.working && !self.loading_folder,
            "Cannot change folders while an operation or folder load is running."
        );
        let prepared = prepare_folder(
            &self.store,
            folder,
            self.folder.as_deref(),
            self.previous_records(),
            &AtomicBool::new(false),
        )?;
        self.commit_folder(prepared)
    }

    fn previous_records(&self) -> BTreeMap<String, Record> {
        let mut rows = self.records.clone();
        rows.retain(|_, row| row.has_identity());
        rows.extend(self.unread_records.clone());
        rows
    }

    /// Prepare file enumeration on a read-only background thread. Publication and
    /// persistence remain on the UI thread; a failed scan never changes its folder.
    pub fn begin_folder_load(&mut self, folder: &Path) -> Result<()> {
        ensure!(
            !self.working && !self.loading_folder,
            "Cannot change folders while an operation or folder load is running."
        );
        self.folder_workers.retain(|worker| !worker.is_finished());
        ensure!(
            self.folder_workers.len() < MAX_FOLDER_READERS,
            "Earlier folder reads are still waiting for the drive. Reconnect the drive or wait for those reads to finish before trying again."
        );
        let pending_path = folder.to_owned();
        let folder = pending_path.clone();
        let counter = Arc::new(AtomicUsize::new(0));
        let worker_count = counter.clone();
        let previous_folder = self.folder.clone();
        // Only a refresh needs the old rows. A folder switch reads its own
        // cache on the worker, never clone an unrelated list on the UI thread.
        let previous = if previous_folder.as_deref() == Some(&folder) {
            Some(self.previous_records())
        } else {
            None
        };
        let store = self.store.clone();
        let wake = self.wake.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("varrecomp-folder-scan".into())
            .spawn(move || {
                let result = prepare_with_progress(
                    &store,
                    &folder,
                    previous_folder.as_deref(),
                    previous,
                    &worker_cancel,
                    &worker_count,
                );
                if !worker_cancel.load(Ordering::Relaxed) && sender.send(result).is_ok() {
                    wake();
                }
            })?;
        // This reader owns no file mutations and may finish after the window closes.
        // Dropping the receiver makes that eventual result harmless.
        self.folder_receiver = Some(receiver);
        self.pending_folder = Some((pending_path, counter));
        self.folder_cancel = Some(cancel);
        self.folder_workers.push(worker);
        self.loading_folder = true;
        self.folder_load_error = None;
        self.set_status(
            "Loading package folder…",
            "패키지 폴더를 불러오는 중입니다…",
        );
        Ok(())
    }

    /// OS filesystem calls may finish later, but cancelled results are never
    /// published and the user can immediately choose a different folder.
    pub fn cancel_folder_load(&mut self) -> bool {
        if !self.loading_folder {
            return false;
        }
        if let Some(cancel) = self.folder_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.folder_receiver = None;
        self.pending_folder = None;
        self.loading_folder = false;
        self.folder_load_error = None;
        self.set_status(
            "Folder reading cancelled. The previous list was kept.",
            "폴더 읽기를 취소했습니다. 기존 목록을 유지했습니다.",
        );
        true
    }

    fn poll_folder_load(&mut self) -> bool {
        let result = match self.folder_receiver.as_ref().map(Receiver::try_recv) {
            Some(Ok(result)) => result,
            Some(Err(TryRecvError::Disconnected)) => {
                Err(anyhow::anyhow!("Folder loading stopped unexpectedly."))
            }
            _ => return false,
        };
        self.folder_receiver = None;
        self.pending_folder = None;
        self.folder_cancel = None;
        self.loading_folder = false;
        if let Err(error) = result.and_then(|prepared| self.commit_folder(prepared)) {
            let message = format!("Could not load the folder: {error:#}");
            self.log_localized(
                &message,
                format!("폴더를 불러오지 못했습니다. 기존 목록은 유지됩니다.\n원문: {error:#}"),
                "error",
            );
            self.set_status(
                "Folder could not be loaded. The previous list was kept.",
                "폴더를 불러오지 못했습니다. 기존 목록을 유지했습니다.",
            );
            self.folder_load_error = Some(message);
        }
        true
    }

    fn commit_folder(&mut self, prepared: PreparedFolder) -> Result<()> {
        let PreparedFolder {
            folder,
            key,
            same,
            saved,
            previous: mut old,
            records,
            warnings,
            backup_names_unknown,
            vam_notice,
        } = prepared;
        // All preparation succeeded. Keep the old folder intact if saving it fails.
        if self.folder.is_some()
            && self.app_read_error.is_none()
            && (!same || self.dirty_since.is_some() || self.last_save_error.is_some())
        {
            self.persist()?;
        }
        let selection = if same {
            self.selected.clone()
        } else {
            saved
                .get("selected")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default()
        };
        let selected = retain_unchanged_names(selection, &old, &records);
        if same {
            self.restored_names =
                retain_unchanged_names(std::mem::take(&mut self.restored_names), &old, &records);
        } else {
            self.restored_names.clear();
            self.result_priority.clear();
            self.result_scroll = false;
        }
        self.folder = Some(folder);
        self.refresh_disk_space();
        self.folder_key = Some(key);
        if warnings.is_empty() {
            old.clear();
        } else {
            old.retain(|name, _| !records.get(name).is_some_and(Record::has_identity));
        }
        self.unread_records = old;
        self.unavailable_count = records.values().filter(|r| !r.has_identity()).count();
        self.vam_notice = vam_notice;
        self.records = records;
        self.retain_result_priority();
        self.backup_names_unknown = backup_names_unknown;
        self.selected = selected;
        self.cached_totals.set(None);
        self.cached_effort.set(None);
        self.dismiss_blocked();
        self.active_remaining.clear();
        self.folder_load_error = None;
        if !same {
            self.set_skip_backup(false);
            self.set_clear_readonly(false);
            self.last_skip_backup = None;
            self.last_clear_readonly = None;
            self.issues.clear();
            self.last_summary = None;
            self.mascot_status = MascotStatus::Idle;
            self.sort_column = valid_sort(&saved).unwrap_or(&self.sort_column).to_owned();
            self.sort_reverse = saved
                .get("sort_reverse")
                .and_then(Value::as_bool)
                .unwrap_or(self.sort_reverse);
            self.sort_category_priority = valid_category_priority(&saved).map(str::to_owned);
            self.history = load_history(&saved);
            self.backup_times =
                serde_json::from_value(saved["backup_times"].clone()).unwrap_or_default();
            self.last_failure = None;
            if let Some(job) = saved.get("active_job").filter(|x| x.is_object()) {
                // An interrupted backup-only operation cannot invalidate a VAR's
                // calculations or selection. Presence was re-read during the scan.
                if job["kind"] != JobKind::DeleteBackups.label()
                    && let Some(pending) = job.get("remaining").and_then(Value::as_array)
                {
                    for name in pending.iter().filter_map(Value::as_str) {
                        if let Some(record) = self.records.get_mut(name) {
                            record.invalidate("Interrupted");
                        }
                        self.selected.remove(name);
                    }
                }
                self.log_localized("Previous operation did not finish. Nothing resumes automatically; check the affected files.", "이전 작업이 완료되지 않았습니다. 자동으로 재개하지 않습니다. 해당 파일을 확인하세요.", "warning");
            }
        }
        self.sort_records();
        if let Some(recovered) = self.startup_recovery.take()
            && self.app_payload["last_folder"].as_str().map(Path::new) == self.folder.as_deref()
        {
            let name = recovered.name;
            if let Some(stamp) = recovered.completed_backup {
                self.backup_times.insert(name.to_lowercase(), stamp);
                self.log_localized(
                    format!("Confirmed completed replacement of {name}."),
                    format!("{name}: 중단 전에 교체가 완료된 것을 확인했습니다."),
                    "info",
                );
            } else if recovered.rolled_back {
                self.log_localized(
                    format!("Recovered the original {name} after an interruption."),
                    format!("{name}: 중단된 교체에서 원본을 복구했습니다."),
                    "warning",
                );
            }
        }
        // The status below describes this successful read, not the last file
        // operation. Failed/cancelled reads do not reach this publication point.
        self.warning_count = warnings.len();
        self.review_count = 0;
        self.set_status(
            format!("{} VAR files loaded.", self.records.len()),
            format!("VAR 파일 {}개를 불러왔습니다.", self.records.len()),
        );
        self.log_localized(
            if same {
                "Folder refreshed."
            } else {
                "Folder loaded. Saved calculations are reused only for unchanged files."
            },
            if same {
                "폴더 목록을 새로 고쳤습니다."
            } else {
                "폴더를 불러왔습니다. 변경되지 않은 파일만 저장된 계산 결과를 재사용합니다."
            },
            "info",
        );
        if !warnings.is_empty() {
            let count = warnings.len();
            for warning in warnings.into_iter().take(HISTORY_LIMIT - 2) {
                self.log_localized(
                    format!("Folder scan warning: {warning}"),
                    format!("목록을 읽는 중 주의 사항이 있습니다.\n원문: {warning}"),
                    "warning",
                );
            }
            self.set_status(
                format!(
                    "Loaded {} files, {count} scan warning(s). See Activity.",
                    self.records.len()
                ),
                format!(
                    "파일 {}개를 불러왔습니다. 읽기 문제 {count}건은 활동 내역을 확인하세요.",
                    self.records.len()
                ),
            );
        }
        // A state write failure is visible, but the successfully committed list stays consistent.
        if self.app_read_error.is_none() {
            self.flush_report();
        }
        Ok(())
    }

    /// Estimate the same set as "Calculate selected", including cached rows.
    pub fn estimate_calculation(&self) -> Option<Duration> {
        let count = self.selected.len();
        let micros = if self.calculation_timing.samples == 0 {
            INITIAL_CALCULATION_US_PER_FILE
        } else {
            self.calculation_timing.micros_per_file
        };
        (count > 0).then(|| Duration::from_micros(micros.saturating_mul(count as u64)))
    }

    pub fn selected_tasks(&self) -> Vec<FileTask> {
        self.sorted_names
            .iter()
            .filter(|n| self.selected.contains(*n))
            .filter_map(|n| self.records.get(n))
            .map(|r| FileTask {
                name: r.name.clone(),
                path: r.path.clone(),
                fingerprint: r.fingerprint.clone(),
            })
            .collect()
    }
    pub fn selectable_count(&self) -> usize {
        self.records.len().saturating_sub(self.unavailable_count)
    }
    pub fn select_all(&mut self) {
        self.selected = self
            .records
            .iter()
            .filter(|(_, row)| row.can_calculate())
            .map(|(name, _)| name.clone())
            .collect();
        self.mark_dirty();
    }
    pub fn deselect_all(&mut self) {
        self.selected.clear();
        self.clear_result_priority();
        self.mark_dirty();
    }

    pub(super) fn take_result_scroll(&mut self) -> bool {
        std::mem::take(&mut self.result_scroll)
    }

    pub(super) fn result_prioritized(&self, name: &str) -> bool {
        self.result_priority.contains_key(name)
    }

    pub(super) fn clear_result_priority(&mut self) {
        self.result_scroll = false;
        if !self.result_priority.is_empty() {
            self.result_priority.clear();
            self.sort_records();
        }
    }

    pub(super) fn retain_result_priority(&mut self) {
        let old_count = self.result_priority.len();
        self.result_priority.retain(|name, fingerprint| {
            self.records
                .get(name)
                .is_some_and(|r| r.has_identity() && r.fingerprint == *fingerprint)
        });
        self.sort_pending |= old_count != self.result_priority.len();
        self.result_scroll &= !self.result_priority.is_empty();
    }

    fn apply_manual_sort(&mut self) {
        self.result_priority.clear();
        self.result_scroll = false;
        self.sort_records();
        self.mark_dirty();
    }

    pub(super) fn reset_sort(&mut self) {
        self.sort_column = "name".into();
        self.sort_reverse = false;
        self.sort_category_priority = None;
        self.apply_manual_sort();
    }

    pub(super) fn sort_priority_first(&mut self, column: &str, code: &str) {
        if !self.present_categories(column).contains(&code) {
            return;
        }
        self.sort_column = column.into();
        self.sort_reverse = false;
        self.sort_category_priority = Some(code.into());
        self.apply_manual_sort();
    }

    pub fn sort_by(&mut self, column: &str) {
        if !SORT_NAMES.contains(&column) {
            return;
        }
        if matches!(column, "status" | "backup") {
            let categories = self.present_categories(column);
            let next = if self.sort_column == column {
                self.sort_category_priority
                    .as_deref()
                    .and_then(|priority| categories.iter().position(|value| *value == priority))
                    .map_or(0, |index| (index + 1) % categories.len().max(1))
            } else {
                0
            };
            self.sort_category_priority = categories.get(next).map(|value| (*value).to_owned());
            self.sort_column = column.into();
            self.sort_reverse = false;
        } else if self.sort_column == column {
            self.sort_reverse = !self.sort_reverse;
        } else {
            self.sort_column = column.into();
            self.sort_reverse = false;
            self.sort_category_priority = None;
            if matches!(column, "modified" | "repacked") {
                self.sort_reverse = true; // Dates open newest first.
            }
        }
        self.apply_manual_sort();
    }
    pub fn category_priority(&self) -> Option<&str> {
        if matches!(self.sort_column.as_str(), "status" | "backup") {
            self.sort_category_priority.as_deref()
        } else {
            None
        }
    }
    fn present_categories(&self, column: &str) -> Vec<&'static str> {
        match column {
            "status" => STATUS_ORDER
                .iter()
                .copied()
                .filter(|status| {
                    self.records
                        .values()
                        .any(|record| record.display_status() == *status)
                })
                .collect(),
            "backup" => ["yes", "no"]
                .into_iter()
                .filter(|code| {
                    self.records
                        .values()
                        .any(|record| record.backed_up == (*code == "yes"))
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    pub fn sort_records(&mut self) {
        self.sort_revision = self.sort_revision.wrapping_add(1);
        self.cached_space.set(None);
        self.sort_pending = false;
        let categories = self.present_categories(&self.sort_column);
        if matches!(self.sort_column.as_str(), "status" | "backup") {
            self.sort_reverse = false;
            if !self
                .sort_category_priority
                .as_deref()
                .is_some_and(|value| categories.contains(&value))
            {
                self.sort_category_priority = categories.first().map(|value| (*value).to_owned());
            }
        }
        let category_start = self
            .category_priority()
            .and_then(|priority| categories.iter().position(|category| *category == priority))
            .unwrap_or(0);
        let mut rows: Vec<_> = self
            .records
            .values()
            .map(|r| (self.result_prioritized(&r.name), r.name.to_lowercase(), r))
            .collect();
        rows.sort_by(|(first_a, an, a), (first_b, bn, b)| {
            // Partition by the completed batch before applying the user's sort
            // (including reverse and unknown-last) within each group.
            if first_a != first_b {
                return first_b.cmp(first_a);
            }
            // Blanks always follow known values, in either direction.
            let unknown = |r: &Record| match self.sort_column.as_str() {
                "size" | "modified" => !r.has_identity(),
                "repacked" => r.last_repack_ns.is_none(),
                "unpacked" => r.estimated_size.is_none(),
                "change" => r.change_percent.is_none(),
                _ => false,
            };
            let known_first = unknown(a).cmp(&unknown(b));
            if known_first != CmpOrdering::Equal {
                return known_first;
            }
            let result = match self.sort_column.as_str() {
                "size" => a.fingerprint.size.cmp(&b.fingerprint.size),
                "modified" => a.fingerprint.modified_ns.cmp(&b.fingerprint.modified_ns),
                "repacked" => a.last_repack_ns.cmp(&b.last_repack_ns),
                "unpacked" => a.estimated_size.cmp(&b.estimated_size),
                "change" => a
                    .change_percent
                    .partial_cmp(&b.change_percent)
                    .unwrap_or(CmpOrdering::Equal),
                "backup" => {
                    let priority = self.category_priority().unwrap_or("yes") == "yes";
                    (a.backed_up != priority).cmp(&(b.backed_up != priority))
                }
                "status" => {
                    let rank = |record: &Record| {
                        // Rotate the whole sequence of present categories,
                        // rather than moving only one group ahead of the rest.
                        categories
                            .iter()
                            .position(|status| *status == record.display_status())
                            .map(|position| {
                                (position + categories.len() - category_start) % categories.len()
                            })
                            .unwrap_or(categories.len())
                    };
                    rank(a).cmp(&rank(b))
                }
                _ => an.cmp(bn),
            };
            let result = if self.sort_reverse {
                result.reverse()
            } else {
                result
            };
            result
                .then_with(|| an.cmp(bn))
                .then_with(|| a.name.cmp(&b.name))
        });
        self.sorted_names = rows.into_iter().map(|(_, _, r)| r.name.clone()).collect();
    }
    pub fn selection_totals(&self) -> SelectionTotals {
        if let Some(total) = self.cached_totals.get() {
            return total;
        }
        let mut total = SelectionTotals::default();
        for r in self.selected.iter().filter_map(|n| self.records.get(n)) {
            add_row(&mut total, contribution(r));
        }
        self.cached_totals.set(Some(total));
        total
    }
    pub fn selected_totals(&self) -> (usize, u128, u128, usize, u128) {
        let (count, current, output, unknown) = self.selection_totals();
        (
            count,
            current,
            output,
            unknown,
            self.space_estimate().map_or(0, |estimate| estimate.peak),
        )
    }

    pub fn space_estimate(&self) -> Option<SpaceEstimate> {
        if self.backup_names_unknown {
            return None;
        }
        if let Some(estimate) = self.cached_space.get() {
            return estimate;
        }
        let estimate = self.compute_space_estimate();
        self.cached_space.set(Some(estimate));
        estimate
    }
    fn compute_space_estimate(&self) -> Option<SpaceEstimate> {
        // Use the exact same order as selected_tasks(), not BTreeSet order.
        let mut estimate = SpaceEstimate::default();
        for name in &self.sorted_names {
            if self.selected.contains(name) {
                let row = self.records.get(name)?;
                if row.read_only && !self.clear_readonly {
                    continue;
                }
                estimate.include(
                    row.fingerprint.size,
                    row.estimated_size?,
                    row.fully_stored?,
                    row.backed_up || self.skip_backup,
                );
            }
        }
        Some(estimate)
    }
    // Worker updates affect at most one selected row per event. A manual
    // selection change invalidates the whole cache through mark_dirty().
    fn update_row(&mut self, name: &str, update: impl FnOnce(&mut Self)) {
        self.cached_effort.set(None);
        self.cached_space.set(None);
        let mut previous = self
            .cached_totals
            .take()
            .filter(|t| t.0 == self.selected.len());
        if let Some(total) = &mut previous
            && self.selected.contains(name)
            && let Some(row) = self.records.get(name)
        {
            let part = contribution(row);
            total.0 -= part.0;
            total.1 -= part.1;
            total.2 -= part.2;
            total.3 -= part.3;
        }
        update(self);
        if let Some(total) = &mut previous
            && self.selected.contains(name)
            && let Some(row) = self.records.get(name)
        {
            add_row(total, contribution(row));
        }
        self.cached_totals.set(previous);
    }

    pub fn start_calculate(&mut self, tasks: Vec<FileTask>) -> Result<()> {
        self.start(
            JobKind::Calculate,
            tasks.into_iter().map(Task::File).collect(),
        )
    }
    pub fn start_repack(&mut self, tasks: Vec<FileTask>) -> Result<()> {
        self.start(JobKind::Repack, tasks.into_iter().map(Task::File).collect())
    }
    pub fn start_restore(&mut self, tasks: Vec<BackupRecord>) -> Result<()> {
        let mut names = BTreeSet::new();
        ensure!(
            tasks.iter().all(|t| t.restorable()
                && safe_filename(&t.name)
                && names.insert(t.name.to_lowercase())),
            "Invalid or duplicate restore selection. Refresh the backup list."
        );
        self.start(
            JobKind::Restore,
            tasks.into_iter().map(Box::new).map(Task::Backup).collect(),
        )
    }
    pub fn start_delete_backups(&mut self, tasks: Vec<BackupRecord>) -> Result<()> {
        let folder: Arc<Path> = self
            .folder
            .as_deref()
            .context("Choose a folder first.")?
            .into();
        let mut names = BTreeSet::new();
        for task in &tasks {
            ensure!(
                task.selectable()
                    && task
                        .backup_fingerprint
                        .as_ref()
                        .is_some_and(|fp| fp.size == task.size)
                    && safe_filename(&task.name)
                    && names.insert(task.name.to_lowercase()),
                "Invalid or duplicate backup selection. Refresh the backup list."
            );
        }
        self.start(
            JobKind::DeleteBackups,
            tasks
                .into_iter()
                .map(|task| Task::DeleteBackup(folder.clone(), Box::new(task)))
                .collect(),
        )
    }
    pub(super) fn blocked_deletion(&self) -> bool {
        self.retry_job
            .as_ref()
            .is_some_and(|job| job.kind == JobKind::DeleteBackups)
    }
    pub(super) fn blocked_repack(&self) -> bool {
        self.retry_job
            .as_ref()
            .is_some_and(|job| job.kind == JobKind::Repack)
    }
    pub fn dismiss_blocked(&mut self) {
        self.retry_job = None;
        self.blocked_files.clear();
        self.vam_blocked = false;
    }
    pub fn retry_blocked(&mut self) -> Result<()> {
        let job = self
            .retry_job
            .take()
            .context("No blocked operation to retry.")?;
        self.dismiss_blocked();
        // Reuse exactly the confirmed snapshots, never freshly enumerated or
        // newly-selected rows, and always run the entire preflight again.
        self.preserve_modified_time = job.preserve;
        if job.kind == JobKind::Repack {
            self.set_skip_backup(job.skip_backup);
            self.set_clear_readonly(job.clear_readonly);
        }
        self.start(job.kind, job.tasks)
    }
    fn start(&mut self, kind: JobKind, tasks: Vec<Task>) -> Result<()> {
        ensure!(!self.working, "An operation is already running.");
        ensure!(
            !self.loading_folder,
            "Wait for the folder to finish loading."
        );
        ensure!(!tasks.is_empty(), "Select at least one file.");
        if kind != JobKind::Calculate {
            ensure!(
                self.app_read_error.is_none(),
                "Cannot read settings. Restart when accessible."
            );
            ensure!(
                !self.backup_names_unknown,
                "Backup locations unavailable. Refresh before writing."
            );
        }
        let folder = self.folder.as_ref().context("Choose a folder first.")?;
        for task in &tasks {
            if let Task::File(task) = task {
                ensure!(
                    self.records
                        .get(&task.name)
                        .is_none_or(Record::has_identity),
                    "File identity is unavailable. Refresh before selecting this package."
                );
                ensure!(
                    task.path.parent() == Some(folder.as_path())
                        && task.path.file_name().and_then(|n| n.to_str()) == Some(&task.name),
                    "The selection belongs to another folder."
                );
            } else if let Task::Backup(task) = task {
                ensure!(
                    task.target_path == folder.join(&task.name),
                    "The backup selection belongs to another folder."
                );
            } else if let Task::DeleteBackup(root, task) = task {
                ensure!(
                    root.as_ref() == folder.as_path()
                        && task.target_path == folder.join(&task.name),
                    "The backup selection belongs to another folder."
                );
            }
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.dismiss_blocked();
        self.progress.reset();
        self.current_file.clear();
        self.pending_rows.clear();
        self.checkpoint_failed = false;
        self.active_remaining = tasks.iter().map(|t| t.name().to_owned()).collect();
        self.job_kind = Some(kind);
        self.plan = Plan::default();
        self.forecast = Forecast::default();
        self.repack_cancelled = false;
        self.completed = 0;
        self.total = tasks.len();
        self.review_count = 0;
        self.warning_count = 0;
        self.working = true;
        // Never start destructive work unless the interrupted-job marker is durable.
        if self.app_read_error.is_none()
            && let Err(error) = self.persist()
        {
            self.working = false;
            self.active_remaining.clear();
            self.job_kind = None;
            return Err(error.context("Cannot record the job before starting"));
        }
        self.stop = Arc::new(AtomicBool::new(false));
        let stop = self.stop.clone();
        let preserve = self.preserve_modified_time;
        let progress = self.progress.clone();
        let job = Job {
            kind,
            tasks,
            preserve,
            skip_backup: kind == JobKind::Repack && self.skip_backup,
            clear_readonly: kind == JobKind::Repack && self.clear_readonly,
        };
        let (sender, receiver) = mpsc::sync_channel(256);
        let store = self.store.clone();
        let wake = self.wake.clone();
        match thread::Builder::new()
            .name("varrecomp-worker".into())
            .spawn(move || {
                crate::move_journal::with_profile(&store, || {
                    run_worker(job, progress, stop, sender, wake)
                })
            }) {
            Ok(worker) => {
                self.worker = Some(worker);
                self.receiver = Some(receiver);
            }
            Err(error) => {
                self.working = false;
                self.active_remaining.clear();
                self.job_kind = None;
                self.flush_report();
                return Err(error.into());
            }
        }
        self.issues.clear();
        self.last_summary = None;
        self.restored_names.clear();
        self.results_this_job.clear();
        self.result_scroll = false;
        self.readonly_skipped = 0;
        self.job_started = Some(Instant::now());
        self.mascot_status = MascotStatus::Idle;
        self.set_status(
            format!("{}: preparing {} file(s)…", kind.label(), self.total),
            format!(
                "{}: 파일 {}개를 준비하는 중입니다…",
                Language::Korean.job(kind.label()),
                self.total
            ),
        );
        if kind == JobKind::Repack {
            self.last_skip_backup = Some(self.skip_backup);
            self.last_clear_readonly = Some(self.clear_readonly);
            if self.skip_backup {
                self.log_localized(
                    "New backups disabled for this repack. Existing backups kept.",
                    "이번 재압축에서는 백업을 새로 만들지 않습니다. 기존 백업은 유지합니다.",
                    "info",
                );
            }
        }
        self.log_localized(
            format!(
                "{} started for {} selected file(s).",
                kind.label(),
                self.total
            ),
            format!(
                "선택한 파일 {}개의 {} 작업을 시작했습니다.",
                self.total,
                Language::Korean.job(kind.label())
            ),
            "info",
        );
        Ok(())
    }

    /// Bounded work per UI frame, independent of the total number of packages.
    pub fn poll(&mut self) -> usize {
        let start = Instant::now();
        let mut count = usize::from(self.poll_folder_load());
        self.poll_disk_space();
        while count < POLL_EVENTS && start.elapsed() < POLL_TIME {
            let event = match self.receiver.as_ref().map(Receiver::try_recv) {
                Some(Ok(e)) => e,
                Some(Err(TryRecvError::Disconnected)) if self.working => {
                    self.handle_done(
                        0,
                        0,
                        1,
                        true,
                        Some("Worker disconnected unexpectedly.".into()),
                    );
                    break;
                }
                _ => break,
            };
            count += 1;
            match event {
                Event::Halted(failure) => {
                    self.observe_failure(&failure);
                    let reason = if let Some(name) = &failure.name {
                        self.issues.push(JobIssue {
                            name: name.clone(),
                            detail: failure.detail.clone(),
                            review: false,
                        });
                        format!("{name}: {}", failure.detail)
                    } else {
                        failure.detail.clone()
                    };
                    self.last_failure = Some(failure);
                    self.warning_count += 1;
                    self.log_localized(
                        format!("Stopped for safety. Resolve the issue and refresh before retrying. {reason}"),
                        format!("안전을 위해 중지했습니다. 원인을 해결하고 새로 고친 뒤 다시 시도하세요.\n원문: {reason}"),
                        "warning",
                    );
                }
                Event::Blocked(job, blocked) => {
                    if !self.stopping() {
                        self.vam_notice = VamNotice::from_detail(&blocked.first.detail);
                        if !blocked.vam && job.kind == JobKind::Repack {
                            // No individual package has been processed yet:
                            // retain unrelated observations (especially read-only).
                            for (name, issue) in blocked.row_issues {
                                if let Some(row) = self.records.get_mut(&name)
                                    && row.has_identity()
                                {
                                    row.issue = Some(issue);
                                }
                            }
                            self.sort_pending |= self.sort_column == "status";
                        }
                        self.last_failure = Some(blocked.first);
                        self.warning_count += 1;
                        self.log_localized(
                            format!("Preflight blocked the entire batch: {}", blocked.issues[0]),
                            format!("작업 전 확인에서 문제가 발견되어 전체 작업을 차단했습니다.\n원문: {}", blocked.issues[0]),
                            "warning",
                        );
                        self.blocked_files = blocked.issues;
                        self.vam_blocked = blocked.vam;
                        self.retry_job = Some(job);
                    }
                    self.handle_done(0, 0, 0, true, None);
                    break;
                }
                Event::RepackPlan(plan, started) => {
                    self.plan = plan;
                    self.forecast.start(started, self.repack_timing);
                }
                Event::Current(name) => {
                    if self.job_kind != Some(JobKind::Calculate) {
                        self.vam_notice = None;
                    }
                    if self.job_kind == Some(JobKind::Repack)
                        && let Some(row) = self.records.get_mut(&name)
                        && row.has_identity()
                        && row.issue.take().is_some()
                    {
                        self.sort_pending |= self.sort_column == "status";
                    }
                    if self.job_kind == Some(JobKind::Repack) && self.plan.needs_repack() {
                        self.repack_started += 1;
                        if self.mascot_status == MascotStatus::Idle {
                            self.begin_mascot_run();
                        }
                    }
                    self.current_file = name;
                }
                Event::BackupState(name, backed_up) => {
                    self.update_row(&name, |this| {
                        if let Some(record) = this.records.get_mut(&name)
                            && record.backed_up != backed_up
                        {
                            record.backed_up = backed_up;
                            this.sort_pending |= this.sort_column == "backup";
                        }
                    });
                }
                Event::BackupProbeWarning(message) => {
                    self.warning_count += 1;
                    self.log_localized(
                        &message,
                        format!("백업 상태를 확인하지 못했습니다.\n원문: {message}"),
                        "warning",
                    );
                }
                Event::Result(name, result) => {
                    self.sort_pending |= match &result {
                        TaskResult::Calculated(_) => {
                            matches!(self.sort_column.as_str(), "unpacked" | "change" | "status")
                        }
                        TaskResult::Repacked(..) => self.sort_column != "name",
                        TaskResult::SkippedReadOnly => self.sort_column == "status",
                        TaskResult::Restored(..) => {
                            self.sort_column != "name" || !self.records.contains_key(&name)
                        }
                        TaskResult::BackupDeleted => self.sort_column == "backup",
                    };
                    self.update_row(&name, |this| this.apply_result(&name, result));
                    self.finished_name(&name);
                }
                Event::Failed(failure, observed) => {
                    self.observe_failure(&failure);
                    let name = failure
                        .name
                        .clone()
                        .expect("A task failure always names the task");
                    let message = &failure.detail;
                    self.issues.push(JobIssue {
                        name: name.clone(),
                        detail: message.clone(),
                        review: false,
                    });
                    if self.job_kind != Some(JobKind::DeleteBackups) {
                        self.update_row(&name, |this| {
                            if let Some(r) = this.records.get_mut(&name) {
                                if observed.as_ref() == Some(&r.fingerprint)
                                    && matches!(
                                        r.issue,
                                        Some(
                                            FileIssue::Busy
                                                | FileIssue::Denied
                                                | FileIssue::Backup
                                                | FileIssue::ReadOnly
                                        )
                                    )
                                {
                                    // A sharing violation does not invalidate verified metadata.
                                    r.status = "Failed".into();
                                } else {
                                    r.invalidate("Failed");
                                }
                                if let Some(observed) = observed
                                    && r.fingerprint != observed
                                {
                                    r.last_repack_ns = None;
                                    r.fingerprint = observed;
                                    this.selected.remove(&name);
                                }
                            }
                        });
                        self.sort_pending |=
                            !matches!(self.sort_column.as_str(), "name" | "backup");
                    }
                    self.log_localized(
                        format!("{name}: {message}"),
                        format!("{name}: 처리하지 못했습니다.\n원문: {message}"),
                        "error",
                    );
                    self.last_failure = Some(failure);
                    self.finished_name(&name);
                }
                Event::Done {
                    success,
                    skipped,
                    failed,
                    stopped,
                    panic,
                    calculation_elapsed,
                } => {
                    if let Some(elapsed) = calculation_elapsed
                        && self.job_kind == Some(JobKind::Calculate)
                        && success == self.total
                        && failed == 0
                        && !stopped
                        && !self.stopping()
                        && panic.is_none()
                    {
                        self.calculation_timing.update(success, elapsed);
                    }
                    self.handle_done(success, skipped, failed, stopped, panic);
                    break;
                }
            }
        }
        // Stable rows throughout a job; only re-sort once after completion.
        if self.sort_pending && !self.working {
            self.sort_records();
        }
        if self.working {
            self.poll_checkpoint();
        } else if self
            .dirty_since
            .is_some_and(|instant| instant.elapsed() >= Duration::from_millis(750))
        {
            self.flush_report();
        }
        count
    }
    fn begin_mascot_run(&mut self) {
        self.mascot_run = self.mascot_run.wrapping_add(1);
        self.mascot_status = MascotStatus::Running;
    }
    fn finished_name(&mut self, name: &str) {
        self.plan.advance();
        self.completed += 1;
        // There is exactly one worker and it completes jobs in submission order.
        debug_assert_eq!(
            self.active_remaining.front().map(String::as_str),
            Some(name)
        );
        if let Some(done) = self.active_remaining.pop_front()
            && self.app_read_error.is_none()
        {
            self.pending_rows.push(done);
        }
        self.current_file.clear();
        self.schedule_save();
    }
    fn apply_result(&mut self, name: &str, result: TaskResult) {
        match result {
            TaskResult::SkippedReadOnly => {
                self.readonly_skipped += 1;
                if let Some(r) = self.records.get_mut(name) {
                    r.read_only = true;
                    r.issue = Some(FileIssue::ReadOnly);
                }
                self.log_localized(
                    format!("Skipped read-only package: {name}."),
                    format!("{name}: 읽기 전용이므로 건너뛰었습니다."),
                    "info",
                );
            }
            TaskResult::BackupDeleted => {
                self.backup_times.remove(&name.to_lowercase());
                if let Some(record) = self.records.get_mut(name) {
                    record.backed_up = false;
                }
                self.log_localized(
                    format!("Permanently deleted the backup of {name}."),
                    format!("{name}: 백업을 영구 삭제했습니다."),
                    "success",
                );
            }
            TaskResult::Calculated(result) => {
                if let Some(r) = self.records.get_mut(name) {
                    self.results_this_job
                        .insert(name.into(), result.fingerprint.clone());
                    r.clear_calculation_issue();
                    if r.fingerprint != result.fingerprint {
                        r.last_repack_ns = None;
                    }
                    r.fingerprint = result.fingerprint;
                    r.unpacked_size = Some(result.unpacked_size);
                    r.estimated_size = Some(result.output_size);
                    r.change_percent = Some(change_percent(result.output_size, r.fingerprint.size));
                    r.fully_stored = Some(result.fully_stored);
                    r.status = if result.fully_stored {
                        "Stored"
                    } else {
                        "Calculated"
                    }
                    .into();
                }
                self.log_localized(
                    format!("Calculated {name}."),
                    format!("{name}: 계산을 완료했습니다."),
                    "success",
                );
            }
            TaskResult::Repacked(result, verified_at, elapsed) => {
                if result.backup_created
                    && let Some(at) = verified_at
                    && let Some(row) = self.records.get(name)
                {
                    self.backup_times.insert(
                        name.to_lowercase(),
                        crate::move_journal::BackupTime::new(row.fingerprint.clone(), at),
                    );
                }
                if result.verified && !result.skipped {
                    self.forecast
                        .record_success(work(result.old_size, result.new_size), elapsed);
                    self.repack_succeeded += 1;
                }
                if let Some(r) = self.records.get_mut(name) {
                    if !result.skipped {
                        r.read_only = false;
                        r.issue = None;
                    } else if r.read_only {
                        r.issue = Some(FileIssue::ReadOnly);
                    }
                    if result.verified && !result.skipped {
                        r.last_repack_ns = verified_at;
                    } else if r.fingerprint != result.fingerprint {
                        r.last_repack_ns = None;
                    }
                    r.fingerprint = result.fingerprint;
                    r.unpacked_size = Some(result.unpacked_size);
                    r.estimated_size = Some(result.new_size);
                    r.change_percent = Some(0.0);
                    r.fully_stored = Some(true);
                    r.status = if result.skipped { "Stored" } else { "Repacked" }.into();
                    if !result.verified {
                        r.invalidate("Needs review");
                    }
                }
                if !result.warning.is_empty() {
                    if result.verified {
                        self.warning_count += 1;
                    }
                    self.log_localized(
                        &result.warning,
                        format!(
                            "재압축 결과에 주의 사항이 있습니다.\n원문: {}",
                            result.warning
                        ),
                        "warning",
                    );
                }
                if result.verified {
                    self.log_localized(
                        format!(
                            "{} {name}.",
                            if result.skipped {
                                "Already stored; skipped"
                            } else {
                                "Repacked"
                            }
                        ),
                        if result.skipped {
                            format!("{name}: 이미 무압축이므로 건너뛰었습니다.")
                        } else {
                            format!("{name}: 재압축을 완료했습니다.")
                        },
                        "success",
                    );
                } else {
                    self.flag_review(name, "Repack", &result.warning);
                }
            }
            TaskResult::Restored(result, prior_target) => {
                if result.verified {
                    self.backup_times.remove(&name.to_lowercase());
                }
                let mut record = Record::fresh(result.path, result.fingerprint, false);
                record.read_only = result.read_only;
                record.issue = result.read_only.then_some(FileIssue::ReadOnly);
                if self
                    .records
                    .get(name)
                    .is_some_and(|old| !old.has_identity())
                {
                    self.unavailable_count = self.unavailable_count.saturating_sub(1);
                }
                self.unread_records.remove(name);
                if result.verified {
                    self.restored_names.insert(name.into());
                    self.results_this_job
                        .insert(name.into(), record.fingerprint.clone());
                    record.last_repack_ns = self
                        .records
                        .get(name)
                        .filter(|old| Some(&old.fingerprint) == prior_target.as_ref())
                        .and_then(|old| old.last_repack_ns);
                }
                // A restore moves the backup. It neither inspects the package
                // nor inherits estimates from the VAR that it replaced.
                record.status = "Restored".into();
                if !result.verified {
                    record.invalidate("Needs review");
                }
                self.records.insert(name.into(), record);
                if !result.warning.is_empty() {
                    if result.verified {
                        self.warning_count += 1;
                    }
                    self.log_localized(
                        &result.warning,
                        format!(
                            "복구 결과에 주의 사항이 있습니다.\n원문: {}",
                            result.warning
                        ),
                        "warning",
                    );
                }
                if result.verified {
                    self.log_localized(
                        format!("Restored {name} by moving its backup back to the VAR folder."),
                        format!("{name}: 백업을 VAR 폴더로 옮겨 복구했습니다."),
                        "success",
                    );
                } else {
                    self.flag_review(name, "Restore", &result.warning);
                }
            }
        }
    }
    fn flag_review(&mut self, name: &str, operation: &str, warning: &str) {
        self.issues.push(JobIssue {
            name: name.to_owned(),
            detail: warning.to_owned(),
            review: true,
        });
        self.review_count += 1;
        self.selected.remove(name);
        self.log_localized(format!("{operation} needs review for {name}: the file may already have been replaced, but the final destination could not be verified. Selection and calculations were cleared. Refresh and check the VAR and any remaining backup before retrying."), format!("{name}: {} 후 확인이 필요합니다. 파일이 이미 교체되었을 수 있지만 최종 파일을 검증하지 못했습니다. 선택과 계산 정보를 초기화했습니다. 다시 시도하기 전에 목록을 새로 고치고 VAR 및 남아 있는 백업을 확인하세요.", Language::Korean.job(operation)), "warning");
    }
    fn handle_done(
        &mut self,
        success: usize,
        skipped: usize,
        failed: usize,
        stopped: bool,
        panic: Option<String>,
    ) {
        if (stopped || panic.is_some())
            && self.job_kind != Some(JobKind::DeleteBackups)
            && !self.current_file.is_empty()
            && let Some(record) = self.records.get_mut(&self.current_file)
        {
            // Never invalidate successful calculations for tasks that did not
            // start. In particular preflight cancellation has no active file.
            record.invalidate("Interrupted");
            self.cached_totals.set(None);
            self.cached_space.set(None);
            self.sort_pending |=
                matches!(self.sort_column.as_str(), "unpacked" | "change" | "status");
        }
        if matches!(self.job_kind, Some(JobKind::Calculate | JobKind::Restore)) {
            // Only successful calculations and verified restores enter this
            // group, including partial batches. Never infer it from checks or
            // persisted statuses, and never change selection to promote a row.
            self.sort_pending |=
                !self.result_priority.is_empty() || !self.results_this_job.is_empty();
            self.result_priority = std::mem::take(&mut self.results_this_job);
            self.result_scroll = !self.result_priority.is_empty();
        } else {
            // Replacements may reuse a name but no longer identify the
            // promoted file. Reconcile only once the worker is done.
            self.retain_result_priority();
        }
        if self.mascot_status == MascotStatus::Running {
            let aborted = stopped || panic.is_some();
            self.mascot_status = if aborted || failed > 0 || self.review_count > 0 {
                MascotStatus::Failed
            } else if success > 0 {
                MascotStatus::Succeeded
            } else {
                MascotStatus::Idle
            };
        }
        if let Some(message) = panic {
            if let Some(kind) = self.job_kind {
                self.last_failure = Some(FailureContext::new(
                    kind,
                    self.progress.snapshot().0,
                    (!self.current_file.is_empty()).then(|| self.current_file.clone()),
                    message.clone(),
                ));
            }
            self.log_localized(
                &message,
                format!("작업이 예기치 않게 중단되었습니다.\n원문: {message}"),
                "error",
            );
        }
        self.finish_checkpoint();
        self.forecast.finish(&mut self.repack_timing);
        self.plan = Plan::default();
        self.cached_effort.set(None);
        self.repack_cancelled = stopped;
        let elapsed = self
            .job_started
            .take()
            .map_or(Duration::ZERO, |start| start.elapsed());
        self.last_summary = self.job_kind.map(|kind| JobSummary {
            kind,
            success: success.saturating_sub(self.review_count),
            skipped,
            failed,
            review: self.review_count,
            stopped,
            elapsed,
            readonly_skipped: self.readonly_skipped,
        });
        let kind = self
            .job_kind
            .take()
            .map(JobKind::label)
            .unwrap_or("Operation");
        let verified_success = success.saturating_sub(self.review_count);
        let review = if self.review_count > 0 {
            format!(
                ", {} need review (file may already be replaced)",
                self.review_count
            )
        } else {
            String::new()
        };
        let status = format!(
            "{kind} {}{}: {verified_success} succeeded, {skipped} skipped, {failed} failed{review}{}.",
            if stopped { "stopped" } else { "completed" },
            if self.warning_count > 0 {
                format!(" with warnings ({})", self.warning_count)
            } else {
                String::new()
            },
            if self.warning_count > 0 {
                "; see Activity"
            } else {
                ""
            }
        );
        let review_ko = if self.review_count > 0 {
            format!(
                ", 확인 필요 {}개(이미 교체되었을 수 있음)",
                self.review_count
            )
        } else {
            String::new()
        };
        let status_ko = format!(
            "{} {}{}: 성공 {verified_success}개, 건너뜀 {skipped}개, 실패 {failed}개{review_ko}{}.",
            Language::Korean.job(kind),
            if stopped { "중단" } else { "완료" },
            if self.warning_count > 0 {
                format!(" — 주의 사항 {}개", self.warning_count)
            } else {
                String::new()
            },
            if self.warning_count > 0 {
                "; 활동 내역을 확인하세요"
            } else {
                ""
            }
        );
        self.set_status(&status, &status_ko);
        self.log_localized(
            status,
            status_ko,
            if failed > 0 || stopped || self.review_count > 0 || self.warning_count > 0 {
                "warning"
            } else {
                "success"
            },
        );
        self.working = false;
        self.current_file.clear();
        self.refresh_disk_space();
        self.active_remaining.clear();
        self.receiver = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if kind == "Repack"
            && let Err(error) = crate::move_journal::ensure_clear(&self.store)
        {
            self.protect_interrupted_move(&error);
        }
        self.flush_report();
    }

    fn finish_checkpoint(&mut self) {
        if let Some(worker) = self.checkpoint.take()
            && let Err(error) = worker
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Checkpoint worker stopped")))
        {
            // The initial job marker remains durable. On failure, wait for the
            // authoritative final save rather than skipping a missing delta.
            self.checkpoint_failed = true;
            self.warning_count += 1;
            self.log_localized(
                format!("Progress checkpoint unavailable; final save will retry. {error:#}"),
                format!("진행 기록을 저장하지 못했습니다. 작업 종료 시 다시 저장합니다.\n원문: {error:#}"),
                "warning",
            );
        }
    }
    fn poll_checkpoint(&mut self) {
        // A read-only calculation never persisted a new job marker. Do not
        // treat a marker left by an earlier session as this job's checkpoint.
        if self.app_read_error.is_some() {
            return;
        }
        if self.checkpoint.as_ref().is_some_and(|w| w.is_finished()) {
            self.finish_checkpoint();
        }
        if self.checkpoint.is_some()
            || self.checkpoint_failed
            || self.pending_rows.is_empty()
            || !self
                .dirty_since
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
        {
            return;
        }
        let (Some(key), Some(kind)) = (self.folder_key.clone(), self.job_kind) else {
            return;
        };
        let store = self.store.clone();
        // The UI copies only the changed rows. The background thread performs
        // the JSON merge and atomic save.
        let rows: Vec<_> = self
            .pending_rows
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    self.records
                        .get(name)
                        .filter(|row| row.has_identity())
                        .cloned(),
                    self.selected.contains(name),
                    self.backup_times.get(&name.to_lowercase()).cloned(),
                )
            })
            .collect();
        let remaining = self.active_remaining.len();
        let history = self.history.clone();
        match thread::Builder::new()
            .name("varrecomp-checkpoint".into())
            .spawn(move || {
                store.checkpoint_folder(&key, |state| {
                    ensure!(
                        state["active_job"]["kind"] == kind.label(),
                        "Job marker changed"
                    );
                    let queue = state["active_job"]["remaining"]
                        .as_array_mut()
                        .context("Missing job queue")?;
                    ensure!(
                        queue.len() == rows.len() + remaining
                            && rows
                                .iter()
                                .zip(queue.iter())
                                .all(|((name, ..), queued)| queued.as_str() == Some(name)),
                        "Job queue changed"
                    );
                    queue.drain(..rows.len());
                    for (name, _, _, stamp) in &rows {
                        let key = name.to_lowercase();
                        if let Some(stamp) = stamp {
                            state["backup_times"][key] = serde_json::to_value(stamp)?;
                        } else if let Some(times) = state["backup_times"].as_object_mut() {
                            times.remove(&key);
                        }
                    }
                    let records = state["records"]
                        .as_object_mut()
                        .context("Missing folder records")?;
                    let mut deselected = BTreeSet::new();
                    for (name, row, selected, _) in rows {
                        if !selected {
                            deselected.insert(name.clone());
                        }
                        if let Some(row) = row {
                            records.insert(name, serde_json::to_value(row)?);
                        }
                    }
                    if let Some(selected) = state["selected"].as_array_mut() {
                        selected
                            .retain(|name| name.as_str().is_some_and(|s| !deselected.contains(s)));
                    }
                    state["history"] = serde_json::to_value(history)?;
                    Ok(())
                })
            }) {
            Ok(worker) => {
                self.checkpoint = Some(worker);
                self.pending_rows.clear();
                self.dirty_since = None;
            }
            Err(error) => {
                self.checkpoint_failed = true;
                self.warning_count += 1;
                self.log_localized(
                    format!("Cannot start progress checkpoint: {error}"),
                    format!("진행 기록 저장을 시작할 수 없습니다. {error}"),
                    "warning",
                );
            }
        }
    }

    pub fn persist(&mut self) -> Result<()> {
        ensure!(
            self.app_read_error.is_none(),
            "Settings were not loaded. Restart before saving."
        );
        self.finish_checkpoint();
        let previous = self.app_payload.clone();
        let payload = self
            .app_payload
            .as_object_mut()
            .expect("object initialized in constructor");
        payload.insert("version".into(), json!(crate::DISPLAY_VERSION));
        payload.insert("language".into(), json!(self.language.code()));
        payload.insert("theme".into(), json!(self.theme.code()));
        payload.insert("show_animation".into(), json!(self.show_animation));
        payload.insert("reopen_last_folder".into(), json!(self.reopen_last_folder));
        if self.calculation_timing.samples > 0 {
            payload.insert("calculation_timing".into(), json!(self.calculation_timing));
        }
        if self.repack_timing.samples > 0 {
            payload.insert(timing::REPACK_TIMING_KEY.into(), json!(self.repack_timing));
        }
        // A pending/failed first background load must not erase the last folder.
        if let Some(folder) = &self.folder {
            payload.insert("last_folder".into(), json!(folder.to_string_lossy()));
        } else {
            payload.entry("last_folder").or_insert_with(|| json!(""));
        }
        payload.insert(
            "preserve_modified_time".into(),
            json!(self.preserve_modified_time),
        );
        payload.insert("sort_column".into(), json!(self.sort_column));
        payload.insert("sort_reverse".into(), json!(self.sort_reverse));
        payload.insert(
            "sort_category_priority".into(),
            json!(self.sort_category_priority),
        );
        payload.insert("window_size".into(), json!(self.window_size));
        payload.insert("activity_height".into(), json!(self.activity_height));
        payload.insert("activity_open".into(), json!(self.activity_open));
        payload.insert("window_position".into(), json!(self.window_position));
        payload.insert(
            "window_position_pixels".into(),
            json!(self.window_position_pixels),
        );
        if previous.as_object() != Some(payload) {
            payload.insert("updated_at".into(), json!(timestamp()));
        }
        // A job starts only once both saves succeed. If global preferences
        // cannot be written, never publish an active_job for work not started.
        self.store.save_app(&self.app_payload)?;
        if let Some(key) = &self.folder_key {
            let active = if self.working {
                json!({ "kind": self.job_kind.map(JobKind::label), "remaining": self.active_remaining })
            } else {
                Value::Null
            };
            let mut rows = serde_json::to_value(&self.records)?;
            if let Some(map) = rows.as_object_mut() {
                if self.unavailable_count > 0 {
                    map.retain(|name, _| self.records.get(name).is_some_and(Record::has_identity));
                }
                for (name, row) in &self.unread_records {
                    map.insert(name.clone(), serde_json::to_value(row)?);
                }
            }
            let mut snapshot = json!({ "selected": self.selected, "sort_column": self.sort_column,
                "sort_reverse": self.sort_reverse, "sort_category_priority": self.sort_category_priority, "history": self.history, "active_job": active });
            snapshot["records"] = rows;
            if !self.backup_times.is_empty() {
                snapshot["backup_times"] = serde_json::to_value(&self.backup_times)?;
            }
            self.store.save_folder_snapshot(key, snapshot)?;
        }
        self.pending_rows.clear();
        self.dirty_since = None;
        self.last_save_error = None;
        Ok(())
    }
    pub fn flush_report(&mut self) {
        self.save_for_close();
    }
    pub fn save_for_close(&mut self) -> bool {
        if self.app_read_error.is_some() {
            return true; // A read-only session must not write defaults on exit.
        }
        if let Err(error) = self.persist() {
            let message = format!("Information could not be saved: {error:#}");
            if self.last_save_error.as_ref() != Some(&message) {
                self.log_localized(
                    message.clone(),
                    format!("정보를 저장하지 못했습니다.\n원문: {error:#}"),
                    "error",
                );
            }
            self.last_save_error = Some(message);
            // Retry on the next debounce interval rather than every frame.
            self.dirty_since = Some(Instant::now());
            return false;
        }
        true
    }
    /// The window already saved or the user explicitly accepted an unsaved exit.
    /// Do not poll (which may save). A forced exit retains the last durable marker.
    pub fn shutdown_without_saving(&mut self) {
        self.stop_and_join();
    }
    pub fn shutdown(&mut self) {
        self.request_stop();
        while self.working {
            self.poll();
            thread::sleep(Duration::from_millis(5));
        }
        self.flush_report();
    }
    fn stop_and_join(&mut self) {
        // Also runs during GUI panic unwinding. Never detach an archive worker:
        // stop new work, unblock a sender waiting on the bounded UI queue, then
        // wait for archive guards and temporary files to finish cleaning up.
        // Do not persist here. The last durable active_job must remain present
        // after an abnormal exit so the next launch marks it Interrupted.
        self.stop.store(true, Ordering::Relaxed);
        if let Some(cancel) = &self.folder_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        drop(self.folder_receiver.take());
        drop(self.receiver.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        if let Some(checkpoint) = self.checkpoint.take() {
            let _ = checkpoint.join();
        }
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

/// Repack metadata errors and read-only skips are replayed in submission order.
/// They do not contribute to the space budget or block unrelated packages.
type Exceptions = BTreeMap<usize, Result<TaskResult>>;

#[cfg(test)]
fn preflight_with_space(
    job: &Job,
    stop: &AtomicBool,
    available_space: impl FnOnce(&Path) -> Result<u64>,
) -> Option<BlockedBatch> {
    check_batch(
        job,
        stop,
        available_space,
        &mut Plan::default(),
        &mut Exceptions::new(),
    )
}
fn check_batch(
    job: &Job,
    stop: &AtomicBool,
    available_space: impl FnOnce(&Path) -> Result<u64>,
    plan: &mut Plan,
    exceptions: &mut Exceptions,
) -> Option<BlockedBatch> {
    if job.kind == JobKind::Calculate || stop.load(Ordering::Relaxed) {
        return None;
    }
    progress::begin("preflight", job.tasks.len() as u64);
    if let Err(error) = safety::check_vam() {
        return Some(BlockedBatch {
            issues: vec![format!("{error:#}")],
            row_issues: vec![],
            vam: true,
            first: FailureContext::from_error(job.kind, "preflight", None, &error),
        });
    }
    let mut errors = Vec::new();
    let mut row_issues = Vec::new();
    let mut first = None;
    let mut budget = SpaceEstimate::default();
    let mut location = None;
    // A metadata inspection normally reports member progress. Keep the whole
    // batch's preflight progress instead while scanning untrusted on-disk data.
    let inspection_progress = progress::Progress::default();
    for (index, task) in job.tasks.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let probe = match task {
            Task::File(file) => (|| -> Result<()> {
                if !job.clear_readonly && archive::read_only(&file.path)? {
                    ensure!(
                        platform::fingerprint(&file.path)? == file.fingerprint,
                        "Source changed after selection"
                    );
                    exceptions.insert(index, Ok(TaskResult::SkippedReadOnly));
                    plan.push(0);
                    return Ok(());
                }
                // Read only ZIP metadata here. Even uncached selections must fit
                // as a batch before any output or backup file can be published.
                let _scope = inspection_progress.install();
                let sizes = archive::inspect(&file.path, stop)?;
                ensure!(
                    sizes.fingerprint == file.fingerprint,
                    "Source changed after selection"
                );
                if sizes.fully_stored {
                    plan.push(0);
                    return Ok(());
                }
                let existing = archive::planned_backup(&file.path, job.skip_backup)?;
                location = Some(file.path.parent().context("Missing VAR folder")?);
                plan.push_file(file.fingerprint.size, sizes.output_size);
                budget.include(
                    file.fingerprint.size,
                    sizes.output_size,
                    sizes.fully_stored,
                    existing || job.skip_backup,
                );
                Ok(())
            })(),
            // Restore is a same-volume rename, with no temporary payload.
            Task::Backup(backup) => archive::preflight_restore(backup),
            Task::DeleteBackup(folder, backup) => archive::preflight_delete_backup(folder, backup),
        };
        if let Err(error) = probe {
            if stop.load(Ordering::Relaxed) || error.is::<Cancelled>() {
                return None;
            }
            if job.kind == JobKind::Repack && !safety::stops_repacking(&error) {
                plan.push_failed();
                exceptions.insert(index, Err(error));
                progress::advance(1);
                continue;
            }
            let failure = FailureContext::from_error(
                job.kind,
                "preflight",
                Some(task.name().to_owned()),
                &error,
            );
            if job.kind == JobKind::Repack {
                row_issues.push((
                    task.name().to_owned(),
                    FileIssue::from_failure(&failure).unwrap_or(FileIssue::Check),
                ));
            }
            first.get_or_insert(failure);
            errors.push(format!("{}: {error:#}", task.name()));
        }
        progress::advance(1);
    }
    // Controller::start enforces a common package folder. This is admission,
    // not a reservation: archive::repack still checks again before each write.
    if errors.is_empty()
        && budget.peak > 0
        && !stop.load(Ordering::Relaxed)
        && let Some(folder) = location
    {
        let failure = match available_space(folder) {
            Ok(bytes) if u128::from(bytes) < budget.peak => FailureContext::new(
                job.kind,
                "preflight",
                None,
                format!(
                    "Insufficient disk space: {} > {}",
                    format_size(budget.peak),
                    format_size(bytes.into())
                ),
            ),
            Err(error) => FailureContext::from_error(
                job.kind,
                "preflight",
                None,
                &error.context("Cannot read disk space"),
            ),
            _ => return None,
        };
        errors.push(failure.detail.clone());
        first = Some(failure);
    }
    first.map(|first| BlockedBatch {
        issues: errors,
        row_issues,
        vam: false,
        first,
    })
}

fn run_worker(
    job: Job,
    progress: progress::Progress,
    stop: Arc<AtomicBool>,
    sender: SyncSender<Event>,
    wake: Wake,
) {
    let _scope = progress.install();
    let calculation_start = (job.kind == JobKind::Calculate).then(Instant::now);
    let mut success = 0;
    let mut skipped = 0;
    let mut failed = 0;
    let send = |event| {
        let ok = sender.send(event).is_ok();
        wake();
        ok
    };
    let mut blocked = false;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut plan = Plan::default();
        let mut exceptions = Exceptions::new();
        if let Some(batch) = check_batch(
            &job,
            &stop,
            platform::available_space,
            &mut plan,
            &mut exceptions,
        ) {
            blocked = true;
            send(Event::Blocked(job, batch));
            return;
        }
        let Job {
            kind,
            tasks,
            preserve,
            skip_backup,
            clear_readonly,
        } = job;
        if kind == JobKind::Repack && !send(Event::RepackPlan(plan, Instant::now())) {
            return;
        }
        for (index, task) in tasks.into_iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            progress.start_task(index + 1);
            if kind != JobKind::Calculate
                && let Err(error) = safety::check_vam()
            {
                stop.store(true, Ordering::Relaxed);
                send(Event::Halted(FailureContext::from_error(
                    kind,
                    "preflight",
                    None,
                    &error,
                )));
                break;
            }
            let name = task.name().to_owned();
            let target = match &task {
                Task::File(file) => Some((file.path.clone(), Some(file.fingerprint.clone()))),
                Task::Backup(backup) => Some((
                    backup.target_path.clone(),
                    backup.target_fingerprint.clone(),
                )),
                Task::DeleteBackup(..) => None,
            };
            let backup_folder = match &task {
                Task::File(file) if kind == JobKind::Repack => {
                    file.path.parent().map(Path::to_owned)
                }
                Task::Backup(backup) => backup.target_path.parent().map(Path::to_owned),
                _ => None,
            };
            if !send(Event::Current(name.clone())) {
                return;
            }
            let planned = exceptions.remove(&index);
            let from_preflight = planned.is_some();
            let result: Result<TaskResult> = if let Some(outcome) = planned {
                outcome
            } else {
                match task {
                    Task::DeleteBackup(folder, task) => {
                        archive::delete_backup(&folder, &task, &stop)
                            .map(|()| TaskResult::BackupDeleted)
                    }
                    Task::File(task) if kind == JobKind::Calculate => (|| {
                        ensure!(
                            platform::fingerprint(&task.path)? == task.fingerprint,
                            "File changed since selection. Refresh the folder."
                        );
                        let result = archive::inspect(&task.path, &stop)?;
                        ensure!(
                            result.fingerprint == task.fingerprint,
                            "File changed while calculating. Refresh the folder."
                        );
                        Ok(TaskResult::Calculated(result))
                    })(),
                    Task::File(task) => {
                        let started = Instant::now();
                        archive::repack_configured(
                            &task.path,
                            &task.fingerprint,
                            preserve,
                            skip_backup,
                            clear_readonly,
                            &stop,
                        )
                        .map(|r| {
                            let elapsed = started.elapsed();
                            let time = if r.verified && !r.skipped {
                                SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .ok()
                                    .and_then(|v| i64::try_from(v.as_nanos()).ok())
                            } else {
                                None
                            };
                            TaskResult::Repacked(r, time, elapsed)
                        })
                    }
                    Task::Backup(task) => archive::restore(&task, &stop)
                        .map(|r| TaskResult::Restored(r, task.target_fingerprint)),
                }
            };
            // A moved backup may already have changed paths, even if the
            // operation failed. Probe on this worker, never on the UI thread.
            let mut backup_exists = None;
            let mut after_restore = None;
            if !from_preflight && let Some(folder) = backup_folder {
                let event = match archive::backup_exists(&folder, &name) {
                    Ok(exists) => {
                        backup_exists = Some(exists);
                        Event::BackupState(name.clone(), exists)
                    }
                    Err(error) => Event::BackupProbeWarning(format!(
                        "{name}: Could not check backup: {error:#}"
                    )),
                };
                // A restore can create a row, so report actual backup presence
                // after that row exists. Failed operations have no result row.
                if matches!(&result, Ok(TaskResult::Restored(..))) {
                    after_restore = Some(event);
                } else if !send(event) {
                    return;
                }
            }
            match result {
                Ok(result) => {
                    if matches!(&result, TaskResult::SkippedReadOnly)
                        || matches!(&result, TaskResult::Repacked(r, ..) if r.skipped)
                    {
                        skipped += 1;
                    } else {
                        success += 1;
                    }
                    if !send(Event::Result(name, result)) {
                        return;
                    }
                    if let Some(event) = after_restore
                        && !send(event)
                    {
                        return;
                    }
                }
                Err(error) if error.downcast_ref::<Cancelled>().is_some() => {
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
                Err(error) => {
                    // Snapshot the failing phase on the worker: the next file
                    // may already be running when the UI processes the event.
                    let phase = if from_preflight {
                        "preflight"
                    } else {
                        progress.snapshot().0
                    };
                    let mut failure = FailureContext::from_error(kind, phase, Some(name), &error);
                    failure.backup_exists = backup_exists;
                    if (kind == JobKind::Repack && safety::stops_repacking(&error))
                        || (matches!(kind, JobKind::Restore | JobKind::DeleteBackups)
                            && safety::is_blocked(&error))
                    {
                        stop.store(true, Ordering::Relaxed);
                        send(Event::Halted(failure));
                        break;
                    }
                    failed += 1;
                    let observed = target.and_then(|(path, previous)| {
                        let current = platform::fingerprint(&path).ok()?;
                        failure.target_changed = Some(previous.as_ref() != Some(&current));
                        Some(current)
                    });
                    if !send(Event::Failed(failure, observed)) {
                        return;
                    }
                    if kind == JobKind::DeleteBackups {
                        // Do not continue deleting after a failed snapshot recheck.
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        }
    }));
    if blocked {
        return;
    }
    let panic = outcome.err().map(|value| {
        failed += 1;
        let message = value
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| value.downcast_ref::<&str>().copied())
            .unwrap_or("Unknown worker panic");
        format!("Worker failed unexpectedly: {message}")
    });
    let stopped = stop.load(Ordering::Relaxed) || panic.is_some();
    let _ = send(Event::Done {
        success,
        skipped,
        failed,
        stopped,
        panic,
        calculation_elapsed: calculation_start.map(|started| started.elapsed()),
    });
}

fn valid_sort(payload: &Value) -> Option<&str> {
    payload
        .get("sort_column")
        .and_then(Value::as_str)
        .filter(|s| SORT_NAMES.contains(s))
}
fn valid_category_priority(payload: &Value) -> Option<&str> {
    let column = valid_sort(payload)?;
    payload
        .get("sort_category_priority")
        .and_then(Value::as_str)
        .filter(|code| match column {
            "status" => STATUS_ORDER.contains(code),
            "backup" => matches!(*code, "yes" | "no"),
            _ => false,
        })
}

fn prepare_folder(
    store: &StateStore,
    folder: &Path,
    previous_folder: Option<&Path>,
    previous: BTreeMap<String, Record>,
    cancel: &AtomicBool,
) -> Result<PreparedFolder> {
    prepare_with_progress(
        store,
        folder,
        previous_folder,
        Some(previous),
        cancel,
        &AtomicUsize::new(0),
    )
}

fn prepare_with_progress(
    store: &StateStore,
    folder: &Path,
    previous_folder: Option<&Path>,
    previous: Option<BTreeMap<String, Record>>,
    cancel: &AtomicBool,
    counter: &AtomicUsize,
) -> Result<PreparedFolder> {
    check_folder_cancel(cancel)?;
    let folder = platform::normalized_path(folder)?;
    check_folder_cancel(cancel)?;
    ensure!(folder.is_dir(), "The selected path is not a directory.");
    let same = previous_folder == Some(folder.as_path());
    let key = crate::state::key_for_normalized_path(&folder)?;
    let mut saved = store
        .try_load_folder_by_key(&key)
        .context("Cannot read the saved selection and calculations; retry when accessible")?;
    check_folder_cancel(cancel)?;
    let previous = if same {
        previous.unwrap_or_else(|| cached_records(&folder, &saved))
    } else {
        cached_records(&folder, &saved)
    };
    // The large JSON tree is no longer needed. Drop it on the reader thread
    // before collecting fresh rows or sending a result to the UI thread.
    if let Some(data) = saved.as_object_mut() {
        data.remove("records");
    }
    let ScannedFolder {
        records,
        warnings,
        backup_names_unknown,
    } = scan_with_progress(&folder, &previous, cancel, counter)?;
    Ok(PreparedFolder {
        folder,
        key,
        same,
        saved,
        previous,
        records,
        warnings,
        backup_names_unknown,
        vam_notice: safety::check_vam()
            .err()
            .map(|e| VamNotice::from_detail(&e.to_string()).unwrap_or(VamNotice::Unknown)),
    })
}
fn safe_filename(name: &str) -> bool {
    name.to_lowercase().ends_with(".var")
        && !name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '\0'))
}
fn cached_records(folder: &Path, payload: &Value) -> BTreeMap<String, Record> {
    let mut records = BTreeMap::new();
    if let Some(rows) = payload.get("records").and_then(Value::as_object) {
        for (name, row) in rows {
            if !safe_filename(name) {
                continue;
            }
            let Ok(fingerprint) = serde_json::from_value::<Fingerprint>(
                row.get("fingerprint").cloned().unwrap_or(Value::Null),
            ) else {
                continue;
            };
            let mut record = Record::fresh(folder.join(name), fingerprint, false);
            record.last_repack_ns = row
                .get("last_repack_ns")
                .and_then(Value::as_i64)
                .filter(|t| *t > 0);
            if let (Some(size), Some(stored)) = (
                row.get("unpacked_size").and_then(Value::as_u64),
                row.get("fully_stored").and_then(Value::as_bool),
            ) {
                record.unpacked_size = Some(size);
                record.fully_stored = Some(stored);
                // Compare complete ZIP sizes, never the extracted payload alone.
                record.estimated_size = if stored {
                    Some(record.fingerprint.size)
                } else {
                    row.get("estimated_size")
                        .and_then(Value::as_u64)
                        .filter(|v| *v >= size)
                };
                record.change_percent = record
                    .estimated_size
                    .map(|v| change_percent(v, record.fingerprint.size));
            }
            if let Some(status) = row
                .get("status")
                .and_then(Value::as_str)
                .filter(|s| STATUS_NAMES.contains(s))
            {
                record.status = status.into();
            }
            records.insert(name.clone(), record);
        }
    }
    records
}
struct ScannedFolder {
    records: BTreeMap<String, Record>,
    warnings: Vec<String>,
    backup_names_unknown: bool,
}
#[cfg(test)]
fn scan_folder(
    folder: &Path,
    previous: &BTreeMap<String, Record>,
    cancel: &AtomicBool,
) -> Result<ScannedFolder> {
    scan_with_progress(folder, previous, cancel, &AtomicUsize::new(0))
}

fn scan_with_progress(
    folder: &Path,
    previous: &BTreeMap<String, Record>,
    cancel: &AtomicBool,
    counter: &AtomicUsize,
) -> Result<ScannedFolder> {
    check_folder_cancel(cancel)?;
    // Two directory enumerations, not multiple network existence checks for
    // every package. This cache is only a presence indicator, never restore authorization.
    let mut warnings = Vec::new();
    let backup_names = match archive::backup_names(folder, cancel) {
        Ok(names) => Some(names),
        Err(e) if e.is::<Cancelled>() => return Err(e),
        Err(e) => {
            warnings.push(format!(
                "Cannot read backup locations; writes are blocked until refresh: {e:#}"
            ));
            None
        }
    };
    let mut records = BTreeMap::new();
    for entry in std::fs::read_dir(folder).context("Could not read the package folder")? {
        check_folder_cancel(cancel)?;
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                warnings.push(format!("Could not read a directory entry: {e}"));
                continue;
            }
        };
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("var"))
        {
            continue;
        }
        let Some(name) = path
            .file_name()
            .and_then(|p| p.to_str())
            .filter(|name| safe_filename(name))
        else {
            warnings.push(format!("Unsupported package filename: {}", path.display()));
            continue;
        };
        let name = name.to_owned();
        let backed_up = backup_names
            .as_ref()
            .is_some_and(|names| names.contains(&name.to_lowercase()));
        let Some(mut record) = advisory::scan_entry(entry, path, backed_up, &mut warnings) else {
            continue;
        };
        counter.fetch_add(1, Ordering::Relaxed);
        if !record.has_identity() {
            records.insert(name, record);
            continue;
        }
        if let Some(old) = previous.get(&name) {
            if old.fingerprint == record.fingerprint {
                record.unpacked_size = old.unpacked_size;
                record.estimated_size = old.estimated_size;
                record.change_percent = old.change_percent;
                record.fully_stored = old.fully_stored;
                record.status = old.status.clone();
                record.last_repack_ns = old.last_repack_ns;
            } else {
                record.status = "Changed".into();
            }
        }
        records.insert(name, record);
    }
    check_folder_cancel(cancel)?;
    Ok(ScannedFolder {
        records,
        warnings,
        backup_names_unknown: backup_names.is_none(),
    })
}
fn check_folder_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Cancelled.into());
    }
    Ok(())
}
fn retain_unchanged_names(
    names: BTreeSet<String>,
    before: &BTreeMap<String, Record>,
    after: &BTreeMap<String, Record>,
) -> BTreeSet<String> {
    names
        .into_iter()
        .filter(|name| {
            before.get(name).zip(after.get(name)).is_some_and(|(a, b)| {
                a.has_identity() && b.has_identity() && a.fingerprint == b.fingerprint
            })
        })
        .collect()
}
fn load_history(payload: &Value) -> VecDeque<HistoryEntry> {
    payload
        .get("history")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .rev()
                .take(HISTORY_LIMIT)
                .rev()
                .filter_map(|item| {
                    Some(HistoryEntry {
                        time: truncate(item.get("time")?.as_str()?, 128),
                        message: truncate(item.get("message")?.as_str()?, 4096),
                        message_ko: item
                            .get("message_ko")
                            .and_then(Value::as_str)
                            .map(|message| truncate(message, 4096)),
                        tag: truncate(item.get("tag")?.as_str()?, 64),
                        historical: true,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}
fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}
pub fn change_percent(unpacked: u64, packed: u64) -> f64 {
    if packed == 0 {
        0.0
    } else {
        (unpacked as f64 / packed as f64 - 1.0) * 100.0
    }
}
pub fn format_size(size: u128) -> String {
    // Match File Explorer's labels while retaining its 1024-byte scaling.
    let units = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    let mut number = size as f64;
    let mut unit = 0;
    while number >= 1024.0 && unit + 1 < units.len() {
        number /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{size} B")
    } else {
        format!("{number:.2} {}", units[unit])
    }
}
pub fn window_size(payload: &Value) -> [f32; 2] {
    if let Some(size) = payload
        .get("window_size")
        .and_then(Value::as_array)
        .filter(|v| v.len() == 2)
        && let (Some(w), Some(h)) = (size[0].as_f64(), size[1].as_f64())
        && w.is_finite()
        && h.is_finite()
    {
        return [w.clamp(900.0, 3840.0) as f32, h.clamp(600.0, 2160.0) as f32];
    }
    [1180.0, 780.0]
}
pub fn window_position(payload: &Value) -> Option<[f32; 2]> {
    read_position(payload, "window_position")
}
fn read_position(payload: &Value, key: &str) -> Option<[f32; 2]> {
    let position = payload.get(key)?.as_array()?;
    if position.len() != 2 {
        return None;
    }
    let x = position[0].as_f64()?;
    let y = position[1].as_f64()?;
    if x.is_finite() && y.is_finite() && x.abs() < 100_000.0 && y.abs() < 100_000.0 {
        Some([x as f32, y as f32])
    } else {
        None
    }
}

/// Clamp an outer window origin using physical pixels throughout. Put the
/// primary/current monitor first so a disconnected display has a useful fallback.
/// Monitor rectangles are [left, top, right, bottom], preferably work areas.
pub fn clamp_window_position_pixels(
    saved: [f32; 2],
    outer_size: [f32; 2],
    monitors: &[[f32; 4]],
) -> Option<[f32; 2]> {
    if saved
        .iter()
        .chain(outer_size.iter())
        .any(|n| !n.is_finite())
        || outer_size.iter().any(|n| *n <= 0.0)
    {
        return None;
    }
    let mut chosen = None;
    let mut best_overlap = -1.0;
    for bounds in monitors {
        if bounds.iter().any(|n| !n.is_finite()) || bounds[2] <= bounds[0] || bounds[3] <= bounds[1]
        {
            continue;
        }
        let overlap = ((saved[0] + outer_size[0]).min(bounds[2]) - saved[0].max(bounds[0]))
            .max(0.0)
            * ((saved[1] + outer_size[1]).min(bounds[3]) - saved[1].max(bounds[1])).max(0.0);
        if overlap > best_overlap {
            chosen = Some(bounds);
            best_overlap = overlap;
        }
    }
    let bounds = chosen?;
    let left = bounds[0] + 8.0;
    let top = bounds[1] + 8.0;
    Some([
        saved[0].clamp(left, (bounds[2] - outer_size[0] - 8.0).max(left)),
        saved[1].clamp(top, (bounds[3] - outer_size[1] - 8.0).max(top)),
    ])
}
fn timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_datetime((seconds.min(i64::MAX as u64 / 1_000_000_000) as i64) * 1_000_000_000)
}
pub fn format_datetime(ns: i64) -> String {
    let seconds = ns.div_euclid(1_000_000_000);
    let days = seconds.div_euclid(86400);
    let day_seconds = seconds.rem_euclid(86400);
    // Gregorian civil date from Unix days (Howard Hinnant's civil_from_days).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    year += if month <= 2 { 1 } else { 0 };
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        day_seconds / 3600,
        day_seconds % 3600 / 60,
        day_seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    mod preferences;
    mod priority;
    mod readonly_deletion;

    fn fixture() -> (TempDir, Controller, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("packages");
        std::fs::create_dir(&folder).unwrap();
        let mut controller = Controller::new(StateStore::new(temp.path().join("profile")), false);
        controller.set_folder(&folder).unwrap();
        let folder = controller.folder.clone().unwrap();
        (temp, controller, folder)
    }
    fn archive(path: &Path, stored: bool) {
        let mut writer = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let method = if stored {
            zip::CompressionMethod::Stored
        } else {
            zip::CompressionMethod::Deflated
        };
        writer
            .start_file(
                "내용😀.bin",
                zip::write::SimpleFileOptions::default().compression_method(method),
            )
            .unwrap();
        writer.write_all(&vec![42; 8192]).unwrap();
        writer.finish().unwrap();
    }
    fn finish(controller: &mut Controller) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while (controller.working || controller.loading_folder) && Instant::now() < deadline {
            controller.poll();
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            !controller.working && !controller.loading_folder,
            "Worker did not finish: {}",
            controller.status
        );
    }
    fn add(controller: &mut Controller, folder: &Path, name: &str, stored: bool) {
        archive(&folder.join(name), stored);
        controller.set_folder(folder).unwrap();
        controller.selected.insert(name.into());
    }

    #[test]
    fn crash_during_rename_recovers_only_the_matching_original() {
        use std::{fs, process::Command};
        const TEST: &str =
            "app::controller::tests::crash_during_rename_recovers_only_the_matching_original";
        const PHASE: &str = "VARRECOMP_TEST_INTERRUPT_RENAME";
        if let Ok(phase) = std::env::var(PHASE) {
            let root = std::env::current_dir().unwrap();
            assert!(root.starts_with(std::env::temp_dir()));
            let path = root.join("packages").join("synthetic.var");
            let store = StateStore::new(root.join("profile"));
            let fp = platform::fingerprint(&path).unwrap();
            crate::move_journal::with_profile(&store, || {
                archive::with_test_hook(
                    move |point, _| {
                        if point == phase {
                            std::process::exit(93);
                        }
                        Ok(())
                    },
                    || archive::repack(&path, &fp, true, &AtomicBool::new(false)),
                )
                .unwrap()
            });
            panic!("child missed its interruption point");
        }
        for (phase, conflict, reopen) in [
            ("backup_moved", false, true),
            ("backup_moved", true, true),
            ("backup_output_published", false, true),
            ("backup_moved", false, false),
            ("backup_moved", true, false),
            ("backup_output_published", false, false),
        ] {
            let (tmp, mut c, folder) = fixture();
            add(&mut c, &folder, "synthetic.var", false);
            let source = folder.join("synthetic.var");
            let backup = folder
                .join(archive::BACKUP_FOLDER_NAME)
                .join("synthetic.var.bak");
            let original = platform::fingerprint(&source).unwrap();
            c.set_reopen_last_folder(reopen);
            c.working = true;
            c.job_kind = Some(JobKind::Repack);
            c.active_remaining.push_back("synthetic.var".into());
            c.persist().unwrap();
            let status = Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(TEST)
                .current_dir(tmp.path())
                .env(PHASE, phase)
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(93));
            assert_eq!(
                platform::fingerprint(&backup).unwrap().inode,
                original.inode
            );
            assert!(crate::move_journal::ensure_clear(&c.store).is_err());
            if conflict {
                fs::write(&source, b"newly arrived").unwrap();
                let mut blocked = Controller::new(c.store.clone(), true);
                finish(&mut blocked);
                assert!(blocked.app_read_error.is_some());
                assert_eq!(fs::read(&source).unwrap(), b"newly arrived");
                assert_eq!(
                    platform::fingerprint(&backup).unwrap().inode,
                    original.inode
                );
                fs::rename(&source, folder.join("aside.var")).unwrap();
            }
            let mut reopened = Controller::new(c.store.clone(), true);
            finish(&mut reopened);
            assert!(
                reopened.app_read_error.is_none(),
                "{:?}",
                reopened.app_read_error
            );
            crate::move_journal::ensure_clear(&c.store).unwrap();
            if !reopen {
                assert!(reopened.folder.is_none() && !reopened.loading_folder);
                assert!(reopened.records.is_empty());
                // Even leaving without selecting a folder must not discard
                // the date recovered from a completed second rename.
                reopened.shutdown();
                reopened = Controller::new(c.store.clone(), true);
                assert!(reopened.folder.is_none() && !reopened.loading_folder);
                reopened.set_folder(&folder).unwrap();
            }
            assert!(fs::read_dir(&folder).unwrap().all(|entry| {
                !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            }));
            if phase == "backup_moved" {
                assert!(!backup.exists());
                assert_eq!(
                    platform::fingerprint(&source).unwrap().inode,
                    original.inode
                );
            } else {
                assert!(backup.exists());
                assert!(
                    archive::inspect(&source, &AtomicBool::new(false))
                        .unwrap()
                        .fully_stored
                );
                assert!(reopened.backup_times.contains_key("synthetic.var"));
            }
        }
    }

    #[test]
    fn defaults_and_isolated_start_do_not_load_saved_folder() {
        let (temp, _, folder) = fixture();
        let store = StateStore::new(temp.path().join("another-profile"));
        store.save_app(&json!({"last_folder": folder, "preserve_modified_time": "false", "sort_column": "bogus"})).unwrap();
        let controller = Controller::new(store, false);
        assert!(controller.folder.is_none());
        assert!(controller.preserve_modified_time);
        assert_eq!(controller.sort_column, "name");
    }

    #[test]
    fn activity_panel_persists_open_state_and_bounds_imported_height() {
        let (temp, mut c, _) = fixture();
        assert!(!c.activity_open);
        assert_eq!(c.activity_height, 135.0);
        c.activity_open = true;
        c.activity_height = 242.5;
        c.persist().unwrap();
        let reopened = Controller::new(c.store.clone(), false);
        assert!(reopened.activity_open);
        assert_eq!(reopened.activity_height, 242.5);
        for (n, expected) in [(-2, 60.0), (30000, 1500.0)] {
            let store = StateStore::new(temp.path().join(format!("height-{n}")));
            store
                .save_app(&json!({"language":"en","activity_height":n}))
                .unwrap();
            assert_eq!(Controller::new(store, false).activity_height, expected);
        }
    }

    #[test]
    fn disk_estimate_separates_growth_peak_skips_and_large_sizes() {
        let mut estimate = SpaceEstimate::default();
        estimate.include(9000, 9000, true, false);
        assert_eq!(estimate, SpaceEstimate::default());
        estimate.include(100, 130, false, false);
        assert_eq!(
            estimate,
            SpaceEstimate {
                change: 130,
                peak: 130
            }
        );
        estimate.include(100, 130, false, true);
        assert_eq!(
            estimate,
            SpaceEstimate {
                change: 160,
                peak: 260
            }
        );
        estimate.include(500, 200, false, true);
        assert_eq!(
            estimate,
            SpaceEstimate {
                change: -140,
                peak: 360
            }
        );
        let mut huge = SpaceEstimate::default();
        huge.include(u64::MAX, u64::MAX, false, false);
        assert_eq!(huge.change, i128::from(u64::MAX));
        assert_eq!(huge.peak, u128::from(u64::MAX));
        huge.include(u64::MAX, u64::MAX, false, false);
        assert_eq!(huge.peak, 2 * u128::from(u64::MAX));
    }

    #[test]
    fn disk_estimate_counts_retained_originals_only_after_publication() {
        let mut moved = SpaceEstimate::default();
        let mut replaced = SpaceEstimate::default();
        for _ in 0..2 {
            moved.include(10, 12, false, false);
            replaced.include(10, 12, false, true);
        }
        assert_eq!(
            moved,
            SpaceEstimate {
                change: 24,
                peak: 24
            }
        );
        assert_eq!(
            replaced,
            SpaceEstimate {
                change: 4,
                peak: 14
            }
        );
    }

    #[test]
    fn disk_estimate_tracks_task_order_and_does_not_publish_partial_values() {
        let (_temp, mut c, folder) = fixture();
        for name in ["a.var", "b.var"] {
            add(&mut c, &folder, name, false);
        }
        assert_eq!(c.space_estimate(), None);
        let a = c.records.get_mut("a.var").unwrap();
        a.fingerprint.size = 500;
        a.estimated_size = Some(600);
        a.fully_stored = Some(false);
        a.backed_up = true;
        let b = c.records.get_mut("b.var").unwrap();
        b.fingerprint.size = 10;
        b.estimated_size = Some(100);
        b.fully_stored = Some(false);
        c.mark_dirty();
        assert_eq!(
            c.space_estimate(),
            Some(SpaceEstimate {
                change: 200,
                peak: 600
            })
        );
        c.sort_by("size");
        assert_eq!(c.selected_tasks()[0].name, "b.var");
        assert_eq!(
            c.space_estimate(),
            Some(SpaceEstimate {
                change: 200,
                peak: 700
            })
        );
        assert_eq!(c.selected_totals().4, 700);
        c.backup_names_unknown = true;
        assert!(c.space_estimate().is_none());
        c.backup_names_unknown = false;
        c.deselect_all();
        assert_eq!(c.space_estimate(), Some(SpaceEstimate::default()));
    }

    #[test]
    fn disk_preflight_budgets_uncalculated_batch_before_first_write() {
        let (_temp, mut c, folder) = fixture();
        for name in ["a.var", "b.var"] {
            add(&mut c, &folder, name, false);
        }
        let stop = AtomicBool::new(false);
        let first = folder.join("a.var");
        let original = std::fs::read(&first).unwrap();
        let size = archive::inspect(&first, &stop).unwrap();
        let one = size.output_size;
        let peak = one + size.output_size;
        let job = Job {
            kind: JobKind::Repack,
            tasks: c.selected_tasks().into_iter().map(Task::File).collect(),
            preserve: true,
            skip_backup: false,
            clear_readonly: false,
        };
        assert!(c.space_estimate().is_none());
        let blocked = preflight_with_space(&job, &stop, |where_| {
            assert_eq!(where_, folder);
            Ok(one)
        })
        .unwrap();
        assert!(!blocked.vam && blocked.issues[0].starts_with("Insufficient disk space:"));
        assert_eq!(blocked.first.operation, JobKind::Repack);
        assert_eq!(blocked.first.stage, "preflight");
        assert_eq!(blocked.first.detail, blocked.issues[0]);
        assert!(preflight_with_space(&job, &stop, |_| Ok(peak)).is_none());
        let blocked = preflight_with_space(&job, &stop, |_| anyhow::bail!("test failure")).unwrap();
        assert!(blocked.issues[0].starts_with("Cannot read disk space:"));
        assert_eq!(std::fs::read(first).unwrap(), original);
        assert!(!folder.join(archive::BACKUP_FOLDER_NAME).exists());
    }

    #[test]
    fn disk_preflight_skips_all_stored_files_even_when_full() {
        let (_temp, mut c, folder) = fixture();
        add(&mut c, &folder, "stored.var", true);
        let job = Job {
            kind: JobKind::Repack,
            tasks: c.selected_tasks().into_iter().map(Task::File).collect(),
            preserve: true,
            skip_backup: false,
            clear_readonly: false,
        };
        assert!(
            preflight_with_space(&job, &AtomicBool::new(false), |_| panic!("no write")).is_none()
        );
    }

    #[test]
    fn backup_only_refresh_updates_disk_forecast_and_sort_without_losing_calculations() {
        let (_temp, mut c, folder) = fixture();
        for name in ["a.var", "z.var"] {
            add(&mut c, &folder, name, false);
        }
        c.start_calculate(c.selected_tasks()).unwrap();
        finish(&mut c);
        c.sort_by("backup");
        // The only group before refresh is "no"; keep it first when a new
        // backup appears, then let the user rotate the grouping explicitly.
        assert_eq!(c.category_priority(), Some("no"));
        assert_eq!(c.sorted_names[0], "a.var");
        let before = c.space_estimate().unwrap();
        let dir = folder.join(archive::BACKUP_FOLDER_NAME);
        std::fs::create_dir(&dir).unwrap();
        std::fs::copy(folder.join("a.var"), dir.join("a.var.bak")).unwrap();
        c.sync_backup_presence(&archive::list_backups(&folder).unwrap());
        assert!(c.records["a.var"].backed_up);
        assert_eq!(c.category_priority(), Some("no"));
        assert_eq!(c.sorted_names[0], "z.var");
        let after = c.space_estimate().unwrap();
        assert_eq!(
            before.change - after.change,
            i128::from(c.records["a.var"].fingerprint.size)
        );
        assert_eq!(c.selected.len(), 2);
        assert_eq!(c.selected_totals().3, 0);
        c.sort_by("backup");
        assert_eq!(c.category_priority(), Some("yes"));
        assert_eq!(c.sorted_names[0], "a.var");
        c.sync_backup_presence(&[]);
        assert_eq!(c.category_priority(), Some("no"));
        assert_eq!(c.space_estimate().unwrap(), before);
    }

    #[test]
    fn disk_snapshot_is_quota_aware_and_failures_are_nonfatal() {
        let (_temp, mut c, folder) = fixture();
        let deadline = Instant::now() + Duration::from_secs(10);
        while c.disk_receiver.is_some() && Instant::now() < deadline {
            c.poll();
            thread::sleep(Duration::from_millis(2));
        }
        let drive = c.disk_space.unwrap();
        assert!(drive.total > 0 && drive.available <= drive.total);
        let (tx, rx) = mpsc::channel();
        c.disk_space = None;
        c.disk_receiver = Some(rx);
        tx.send(Err(anyhow::anyhow!("failed measurement"))).unwrap();
        c.poll();
        assert!(c.disk_space.is_none());
        assert!(
            c.disk_error
                .as_deref()
                .unwrap()
                .contains("failed measurement")
        );
        assert_eq!(c.folder.as_ref(), Some(&folder));
        assert!(!c.loading_folder && !c.working && c.folder_load_error.is_none());
    }
    #[test]
    fn failed_folder_switch_is_transactional() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        let before = controller.records.clone();
        assert!(controller.set_folder(&folder.join("missing")).is_err());
        assert_eq!(controller.folder.as_ref(), Some(&folder));
        assert_eq!(
            controller.records.keys().collect::<Vec<_>>(),
            before.keys().collect::<Vec<_>>()
        );
        assert!(controller.selected.contains("x.var"));
    }
    #[test]
    fn estimate_uses_only_selection_and_private_aggregate_even_when_package_unavailable() {
        let (_temp, mut c, folder) = fixture();
        assert!(c.estimate_calculation().is_none());
        add(&mut c, &folder, "a.var", false);
        assert_eq!(
            c.estimate_calculation(),
            Some(Duration::from_micros(INITIAL_CALCULATION_US_PER_FILE))
        );
        add(&mut c, &folder, "b.var", true);
        std::fs::rename(folder.join("a.var"), folder.join("moved.var")).unwrap();
        c.calculation_timing.update(10, Duration::from_secs(5));
        assert_eq!(c.estimate_calculation(), Some(Duration::from_secs(1)));
        c.calculation_timing.update(10, Duration::from_secs(15));
        assert_eq!(c.estimate_calculation(), Some(Duration::from_secs(2)));
        c.selected.remove("a.var");
        assert_eq!(c.estimate_calculation(), Some(Duration::from_secs(1)));
        c.deselect_all();
        assert!(c.estimate_calculation().is_none());
        c.persist().unwrap();
        assert_eq!(
            c.store.load_app()["calculation_timing"],
            json!({"samples":20,"micros_per_file":1_000_000})
        );
    }

    #[test]
    fn repack_timing_is_saved_after_measurement_without_modifying_other_settings() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().join("profile"));
        let calculation = json!({"samples": 4, "micros_per_file": 12_345});
        store
            .save_app(&json!({
                "language": "ko",
                "calculation_timing": calculation,
                "other_setting": 42,
            }))
            .unwrap();
        let mut c = Controller::new(store.clone(), false);
        assert_eq!(c.repack_timing, RepackTiming::default());
        assert_eq!(c.calculation_timing.samples, 4);
        c.persist().unwrap();
        let rewritten = store.load_app();
        assert!(rewritten.get(timing::REPACK_TIMING_KEY).is_none());
        assert_eq!(rewritten["other_setting"], 42);
        assert_eq!(rewritten["calculation_timing"], calculation);
        assert_eq!(rewritten["language"], "ko");
        c.repack_timing.observe(1 << 20, Duration::from_millis(10));
        c.persist().unwrap();
        assert_eq!(Controller::new(store, false).repack_timing, c.repack_timing);
    }

    #[test]
    fn timing_rejects_invalid_input_and_bounds_outliers() {
        for invalid in [
            json!(false),
            json!({"samples":10,"micros_per_file":0}),
            json!({"samples":0,"micros_per_file":200}),
            json!({"samples":10000,"micros_per_file":42}),
            json!({"samples":1,"micros_per_file":u64::MAX}),
        ] {
            assert_eq!(
                CalculationTiming::load(&json!({"calculation_timing":invalid})),
                CalculationTiming::default()
            );
        }
        let mut timing = CalculationTiming::default();
        timing.update(0, Duration::from_secs(3));
        timing.update(2, Duration::ZERO);
        assert_eq!(timing, CalculationTiming::default());
        timing.update(1000, Duration::MAX);
        assert_eq!(timing.samples, CalculationTiming::MAX_WEIGHT);
        assert_eq!(timing.micros_per_file, CalculationTiming::MAX_MICROS);
    }

    #[test]
    fn calculate_persist_restart_preserves_information() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "한글.sample.var", false);
        controller.preserve_modified_time = false;
        controller.sort_by("size");
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.calculation_timing.samples, 1);
        assert!(controller.calculation_timing.micros_per_file > 0);
        controller.persist().unwrap();
        let mut reopened = Controller::new(StateStore::new(temp.path().join("profile")), true);
        finish(&mut reopened);
        assert_eq!(reopened.calculation_timing, controller.calculation_timing);
        assert_eq!(
            reopened.estimate_calculation(),
            controller.estimate_calculation()
        );
        assert_eq!(
            reopened.records["한글.sample.var"].unpacked_size,
            Some(8192)
        );
        assert_eq!(
            reopened.records["한글.sample.var"].fully_stored,
            Some(false)
        );
        assert_eq!(reopened.records["한글.sample.var"].status, "Calculated");
        assert!(reopened.selected.contains("한글.sample.var"));
        assert_eq!(reopened.sort_column, "size");
        assert!(!reopened.preserve_modified_time);
        assert!(reopened.history.iter().any(|h| h.historical));
    }
    #[test]
    fn locked_startup_settings_remain_protected_after_unlock() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().join("profile"));
        let folder = temp.path().join("packages");
        std::fs::create_dir(&folder).unwrap();
        archive(&folder.join("x.var"), false);
        store
            .save_app(&json!({"language":"en", "preserve_modified_time": true}))
            .unwrap();
        store
            .save_app(&json!({"language":"ko", "preserve_modified_time": false}))
            .unwrap();
        let original = std::fs::read(store.app_path()).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(store.app_path())
            .unwrap();
        let mut controller = Controller::new(store.clone(), false);
        assert!(controller.app_read_error.is_some());
        controller.set_theme(Theme::Classic);
        controller.set_show_animation(false);
        controller.set_reopen_last_folder(false);
        controller.reset_preferences();
        drop(lock);
        controller.set_folder(&folder).unwrap();
        controller.select_all();
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.records["x.var"].unpacked_size, Some(8192));
        assert!(
            controller
                .start_repack(controller.selected_tasks())
                .is_err()
        );
        assert!(controller.persist().is_err());
        assert!(controller.save_for_close());
        controller.shutdown();
        assert_eq!(std::fs::read(store.app_path()).unwrap(), original);
        let reopened = Controller::new(store, false);
        assert_eq!(reopened.language, Language::Korean);
        assert!(!reopened.preserve_modified_time);
    }
    #[test]
    fn locked_cache_does_not_fall_back_or_publish_stale_data() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let path = controller.store.folder_path(&folder).unwrap();
        let original = std::fs::read(&path).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let mut reopened = Controller::new(controller.store.clone(), false);
        assert!(reopened.set_folder(&folder).is_err());
        assert!(reopened.folder.is_none());
        drop(lock);
        reopened.persist().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        reopened.set_folder(&folder).unwrap();
        assert_eq!(reopened.records["x.var"].unpacked_size, Some(8192));
    }
    #[test]
    fn unavailable_backup_directory_warns_but_keeps_read_only_calculations() {
        let (_temp, mut controller, folder) = fixture();
        archive(&folder.join("good.var"), false);
        std::fs::write(folder.join("VARrecomp Backups"), b"not a directory").unwrap();
        controller.set_folder(&folder).unwrap();
        assert!(controller.backup_names_unknown);
        assert!(controller.warning_count > 0);
        controller.select_all();
        assert!(
            controller
                .start_repack(controller.selected_tasks())
                .is_err()
        );
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.records["good.var"].unpacked_size, Some(8192));
    }
    #[test]
    fn cancelled_queue_preserves_every_not_started_calculation_across_restart() {
        let (_temp, mut controller, folder) = fixture();
        for index in 0..30 {
            archive(&folder.join(format!("item{index:02}.var")), false);
        }
        controller.set_folder(&folder).unwrap();
        controller.select_all();
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let before = controller.selected_totals();
        assert_eq!(before.3, 0);
        controller.active_remaining = controller.sorted_names.iter().cloned().collect();
        controller.job_kind = Some(JobKind::Repack);
        controller.working = true;
        controller.request_stop();
        controller.handle_done(0, 0, 0, true, None);
        assert_eq!(controller.selected_totals(), before);
        let mut reopened = Controller::new(controller.store.clone(), false);
        reopened.set_folder(&folder).unwrap();
        assert_eq!(reopened.selected_totals(), before);
        reopened.active_remaining = reopened.sorted_names.iter().cloned().collect();
        reopened.current_file = "item00.var".into();
        reopened.job_kind = Some(JobKind::Repack);
        reopened.working = true;
        reopened.handle_done(0, 0, 0, true, None);
        assert_eq!(reopened.selected_totals().3, 1);
        assert_eq!(reopened.records["item00.var"].status, "Interrupted");
        assert_eq!(reopened.records["item29.var"].status, "Calculated");
    }
    #[test]
    fn skip_mode_space_lock_and_restart() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_temp, mut c, folder) = fixture();
        add(&mut c, &folder, "alpha.var", false);
        add(&mut c, &folder, "stored.var", true);
        c.select_all();
        assert!(!c.skip_backup);
        assert!(c.estimate_repack().is_some());
        c.start_calculate(c.selected_tasks()).unwrap();
        finish(&mut c);
        let with_backup = c.space_estimate().unwrap();
        let estimated = c.estimate_repack().unwrap();
        let size = u128::from(c.records["alpha.var"].fingerprint.size);
        c.set_skip_backup(true);
        let without = c.space_estimate().unwrap();
        assert_eq!(without.change + size as i128, with_backup.change);
        assert_eq!(without.peak, with_backup.peak);
        assert_eq!(c.estimate_repack(), Some(estimated));
        let mut job = Job {
            kind: JobKind::Repack,
            tasks: c.selected_tasks().into_iter().map(Task::File).collect(),
            preserve: true,
            skip_backup: true,
            clear_readonly: false,
        };
        let stop = AtomicBool::new(false);
        assert!(preflight_with_space(&job, &stop, |_| Ok(without.peak as u64)).is_none());
        job.skip_backup = false;
        assert!(preflight_with_space(&job, &stop, |_| Ok(without.peak as u64)).is_none());
        assert!(preflight_with_space(&job, &stop, |_| Ok(without.peak as u64 - 1)).is_some());
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(folder.join("alpha.var"))
            .unwrap();
        c.start_repack(c.selected_tasks()).unwrap();
        finish(&mut c);
        assert_eq!(c.completed, 2);
        assert_eq!((c.repack_started, c.repack_succeeded), (1, 0));
        assert_eq!(c.mascot_status, MascotStatus::Failed);
        assert_eq!(c.issues.len(), 1);
        assert_eq!(c.issues[0].name, "alpha.var");
        assert!(c.blocked_files.is_empty());
        drop(lock);
        c.start_repack(c.selected_tasks()).unwrap();
        assert!(c.skip_backup);
        assert!(c.repack_remaining().is_some());
        finish(&mut c);
        assert_eq!((c.repack_started, c.repack_succeeded), (2, 1));
        assert_eq!(
            (c.mascot_run, c.mascot_status),
            (2, MascotStatus::Succeeded)
        );
        assert!(c.issues.is_empty());
        assert_eq!(c.completed, 2);
        assert_eq!(c.last_skip_backup, Some(true));
        assert!(!c.records["alpha.var"].backed_up);
        assert!(!folder.join(archive::BACKUP_FOLDER_NAME).exists());
        assert!(c.repack_timing.samples > 0);
        let mut fresh = Controller::new(c.store.clone(), false);
        assert!(!fresh.skip_backup);
        assert_eq!(fresh.repack_timing, c.repack_timing);
        assert!(fresh.repack_remaining().is_none());
    }
    #[test]
    fn one_mascot_run_tracks_weighted_work_not_files_or_skips() {
        let (_temp, mut c, _dir) = fixture();
        c.job_kind = Some(JobKind::Repack);
        c.working = true;
        c.total = 5;
        let (tx, rx) = mpsc::sync_channel(8);
        c.receiver = Some(rx);
        let mut plan = Plan::default();
        plan.push(0); // read only
        plan.push(100);
        plan.push(0); // stored
        plan.push_failed();
        plan.push(300);
        assert_eq!(c.mascot_remaining_fraction(), 0.);
        tx.send(Event::RepackPlan(plan, Instant::now())).unwrap();
        c.poll();
        assert_eq!(c.mascot_remaining_fraction(), 1.);
        for (i, left) in [1., 0.75, 0.75, 0.75, 0.].into_iter().enumerate() {
            let name = format!("synthetic-{i}.var");
            c.active_remaining.push_back(name.clone());
            tx.send(Event::Current(name.clone())).unwrap();
            c.poll();
            if i == 0 {
                assert_eq!(c.mascot_status, MascotStatus::Idle);
            } else {
                assert_eq!(c.mascot_status, MascotStatus::Running);
                assert_eq!(c.mascot_run, 1);
            }
            c.finished_name(&name);
            assert_eq!(c.mascot_remaining_fraction(), left);
        }
        c.handle_done(0, 2, 3, false, None);
        assert_eq!(c.mascot_status, MascotStatus::Failed);
        assert_eq!(c.mascot_remaining_fraction(), 0.);
    }

    #[test]
    fn skipped_only_batch_clears_success_without_a_new_mascot_run() {
        let (_tmp, mut c, folder) = fixture();
        add(&mut c, &folder, "first.var", false);
        add(&mut c, &folder, "second.var", false);
        c.select_all();
        c.start_repack(c.selected_tasks()).unwrap();
        finish(&mut c);
        assert_eq!(c.last_summary.as_ref().unwrap().success, 2);
        assert_eq!(
            (c.mascot_run, c.mascot_status),
            (1, MascotStatus::Succeeded)
        );
        c.select_all();
        c.start_repack(c.selected_tasks()).unwrap();
        assert_eq!(c.mascot_status, MascotStatus::Idle);
        finish(&mut c);
        assert_eq!(c.last_summary.as_ref().unwrap().skipped, 2);
        assert_eq!((c.mascot_run, c.mascot_status), (1, MascotStatus::Idle));
    }

    #[test]
    fn mixed_repack_outcomes_are_distinct_and_do_not_block_later_items() {
        let (_tmp, mut c, folder) = fixture();
        std::fs::write(folder.join("a.var"), b"not an archive").unwrap();
        let immutable = folder.join("b.var");
        archive(&immutable, false);
        let original = std::fs::read(&immutable).unwrap();
        let permissions = std::fs::metadata(&immutable).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&immutable, readonly).unwrap();
        archive(&folder.join("c.var"), true);
        archive(&folder.join("d.var"), false);
        c.set_folder(&folder).unwrap();
        c.select_all();
        c.start_calculate(c.selected_tasks()).unwrap();
        finish(&mut c);
        let size = c.records["b.var"].estimated_size;
        assert!(size.is_some());
        assert!(!c.clear_readonly);
        c.start_repack(c.selected_tasks()).unwrap();
        finish(&mut c);
        let summary = c.last_summary.as_ref().unwrap();
        assert_eq!(
            (
                summary.success,
                summary.skipped,
                summary.readonly_skipped,
                summary.failed
            ),
            (1, 2, 1, 1)
        );
        assert!(!summary.stopped);
        assert_eq!(c.issues.len(), 1);
        assert_eq!(c.issues[0].name, "a.var");
        assert_eq!((c.mascot_run, c.mascot_status), (1, MascotStatus::Failed));
        assert_eq!(c.records["b.var"].fully_stored, Some(false));
        assert_eq!(c.records["b.var"].estimated_size, size);
        assert!(c.records["b.var"].read_only);
        assert!(archive::read_only(&immutable).unwrap());
        assert_eq!(std::fs::read(&immutable).unwrap(), original);
        assert!(!archive::backup_exists(&folder, "b.var").unwrap());
        assert!(!archive::backup_exists(&folder, "c.var").unwrap());
        assert!(archive::backup_exists(&folder, "d.var").unwrap());
        assert_eq!(c.records["d.var"].status, "Repacked");
        c.deselect_all();
        c.selected.insert("b.var".to_owned());
        c.mark_dirty();
        assert_eq!(c.space_estimate(), Some(SpaceEstimate::default()));
        c.set_clear_readonly(true);
        assert!(c.space_estimate().unwrap().peak > 0);
        c.start_repack(c.selected_tasks()).unwrap();
        finish(&mut c);
        assert!(!archive::read_only(&immutable).unwrap());
        assert!(!c.records["b.var"].read_only);
        assert_eq!(c.records["b.var"].display_status(), "Repacked");
        assert_eq!(
            std::fs::read(folder.join(archive::BACKUP_FOLDER_NAME).join("b.var.bak")).unwrap(),
            original
        );
        assert_eq!(
            (c.mascot_run, c.mascot_status),
            (2, MascotStatus::Succeeded)
        );
        assert!(c.issues.is_empty());
        assert!(!Controller::new(c.store.clone(), false).clear_readonly);
    }

    #[test]
    fn pending_folder_and_options_do_not_leak_to_other_folders() {
        let (tmp, mut c, folder) = fixture();
        archive(&folder.join("one.var"), false);
        std::fs::write(folder.join("not-a-var.txt"), b"ignored").unwrap();
        c.set_skip_backup(true);
        c.set_clear_readonly(true);
        c.begin_folder_load(&folder).unwrap();
        assert_eq!(c.folder_progress().unwrap().0, folder);
        finish(&mut c);
        assert!(c.folder_progress().is_none());
        assert!(c.skip_backup && c.clear_readonly);
        let count = AtomicUsize::new(0);
        scan_with_progress(&folder, &BTreeMap::new(), &AtomicBool::new(false), &count).unwrap();
        assert_eq!(count.load(Ordering::Relaxed), 1);
        let new = tmp.path().join("other");
        std::fs::create_dir(&new).unwrap();
        c.begin_folder_load(&new).unwrap();
        assert_eq!(c.folder_progress().unwrap().0, new);
        assert!(c.cancel_folder_load());
        assert!(c.folder_progress().is_none());
        assert!(c.skip_backup && c.clear_readonly);
        c.begin_folder_load(&new).unwrap();
        finish(&mut c);
        assert!(!c.skip_backup && !c.clear_readonly);
        assert_eq!(c.folder.as_deref(), Some(new.as_path()));
    }

    #[test]
    fn restore_renames_need_no_payload_budget_and_only_reclaim_existing_targets() {
        let (_tmp, mut c, folder) = fixture();
        add(&mut c, &folder, "a.var", false);
        add(&mut c, &folder, "b.var", false);
        c.start_repack(c.selected_tasks()).unwrap();
        finish(&mut c);
        let both = archive::list_backups(&folder).unwrap();
        let first = u128::from(c.records["a.var"].fingerprint.size);
        let second = u128::from(c.records["b.var"].fingerprint.size);
        assert_eq!(restore_reclaimed(&both), first + second);
        std::fs::remove_file(folder.join("a.var")).unwrap();
        let one = archive::list_backups(&folder).unwrap();
        assert_eq!(restore_reclaimed(&one), second);
        std::fs::remove_file(folder.join("b.var")).unwrap();
        let rows = archive::list_backups(&folder).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(restore_reclaimed(&rows), 0);
        let job = Job {
            kind: JobKind::Restore,
            tasks: rows.into_iter().map(Box::new).map(Task::Backup).collect(),
            preserve: true,
            skip_backup: false,
            clear_readonly: false,
        };
        let stop = AtomicBool::new(false);
        assert!(preflight_with_space(&job, &stop, |_| panic!("no payload copy")).is_none());
        assert!(!folder.join("a.var").exists());
    }

    #[test]
    fn all_batch_failures_survive_the_activity_log_limit() {
        let (_temp, mut c, folder) = fixture();
        let count = HISTORY_LIMIT + 3;
        for i in 0..count {
            std::fs::write(folder.join(format!("bad{i:03}.var")), b"invalid").unwrap();
        }
        c.set_folder(&folder).unwrap();
        c.select_all();
        c.start_repack(c.selected_tasks()).unwrap();
        finish(&mut c);
        assert_eq!(c.history.len(), HISTORY_LIMIT);
        assert_eq!(c.issues.len(), count);
        assert_eq!(c.issues[0].name, "bad000.var");
        assert_eq!(c.last_summary.as_ref().unwrap().failed, count);
        assert_eq!((c.mascot_run, c.mascot_status), (1, MascotStatus::Failed));
        assert!(!folder.join(archive::BACKUP_FOLDER_NAME).exists());
        assert!(c.blocked_files.is_empty());
    }

    #[test]
    fn disabled_read_only_does_not_hide_known_space_estimates() {
        let (_tmp, mut c, folder) = fixture();
        add(&mut c, &folder, "a.var", false);
        c.start_calculate(c.selected_tasks()).unwrap();
        finish(&mut c);
        let expected = c.space_estimate().unwrap();
        add(&mut c, &folder, "b.var", false);
        c.records.get_mut("b.var").unwrap().read_only = true;
        c.select_all();
        assert_eq!(c.space_estimate(), Some(expected));
        c.set_clear_readonly(true);
        assert_eq!(c.space_estimate(), None);
        c.set_clear_readonly(false);
        assert_eq!(c.space_estimate(), Some(expected));
    }

    #[test]
    fn sharing_denied_is_local_and_changed_retry_never_overwrites_source() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "a.var", false);
        add(&mut controller, &folder, "z.var", false);
        let a = folder.join("a.var");
        let z = folder.join("z.var");
        let original = std::fs::read(&a).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&z)
            .unwrap();
        // Sharing permits read-only calculation, but not replacement.
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let before = controller.selected_totals();
        assert_eq!((before.0, before.3), (2, 0));
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.completed, 2);
        assert_eq!(controller.issues.len(), 1);
        assert_eq!(controller.issues[0].name, "z.var");
        assert_eq!(controller.records["z.var"].display_status(), "In use");
        assert!(controller.records["z.var"].estimated_size.is_some());
        assert_ne!(std::fs::read(&a).unwrap(), original);
        assert_eq!(
            std::fs::read(folder.join("VARrecomp Backups/a.var.bak")).unwrap(),
            original
        );
        assert!(!folder.join("VARrecomp Backups/z.var.bak").exists());
        drop(lock);
        std::fs::write(&z, b"external change").unwrap();
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.completed, 2);
        assert_eq!(controller.issues[0].name, "z.var");
        assert!(!controller.selected.contains("z.var"));
        assert_eq!(std::fs::read(&z).unwrap(), b"external change");
        assert!(!folder.join("VARrecomp Backups/z.var.bak").exists());
        assert!(controller.blocked_files.is_empty());
        assert!(controller.retry_blocked().is_err());
    }
    #[test]
    fn inaccessible_backup_blocks_all_restore_until_retry_and_estimates_match() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "a.var", false);
        add(&mut controller, &folder, "z.var", false);
        let a = folder.join("a.var");
        let original = std::fs::read(&a).unwrap();
        let _ = controller.selected_totals(); // exercise incremental cache updates
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let totals = controller.selected_totals();
        assert_eq!(totals.3, 0);
        // Both originals stay on disk as backups without a second allocation.
        assert_eq!(totals.4, totals.2);
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let after = controller.selected_totals();
        assert_eq!((after.1, after.2, after.4), (totals.2, totals.2, 0));
        assert_eq!(controller.records["a.var"].change_percent, Some(0.0));
        let repacked = std::fs::read(&a).unwrap();
        assert_ne!(repacked, original);
        let backups = archive::list_backups(&folder).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&backups[1].backup_path)
            .unwrap();
        controller.start_restore(backups).unwrap();
        finish(&mut controller);
        assert_eq!(controller.completed, 0);
        assert_eq!(controller.blocked_files.len(), 1);
        let failure = controller.last_failure.as_ref().unwrap();
        assert_eq!(failure.operation, JobKind::Restore);
        assert_eq!(failure.name.as_deref(), Some("z.var"));
        assert_eq!(failure.stage, "preflight");
        assert_eq!(failure.os_code, Some(32));
        assert_eq!(std::fs::read(&a).unwrap(), repacked);
        drop(lock);
        controller.retry_blocked().unwrap();
        finish(&mut controller);
        assert!(controller.blocked_files.is_empty());
        assert_eq!(controller.completed, 2);
        assert_eq!(std::fs::read(&a).unwrap(), original);
        let restored = controller.selected_totals();
        assert_eq!(restored.1, totals.1);
        assert_eq!(restored.3, 2);
        assert!(controller.space_estimate().is_none());
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let recalculated = controller.selected_totals();
        assert_eq!(recalculated.2, totals.2);
        assert_eq!(recalculated.4, totals.4);
        assert!(archive::list_backups(&folder).unwrap().is_empty());
        assert!(controller.records.values().all(|r| !r.backed_up));
    }
    #[test]
    fn restore_retry_does_not_accept_new_backup_dates_without_reselection() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "a.var", false);
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let selected = archive::list_backups(&folder).unwrap();
        let path = folder.join("a.var");
        let repacked = std::fs::read(&path).unwrap();
        platform::set_modified_ns(
            &selected[0].backup_path,
            selected[0].modified_ns - 86_400_000_000_000i64,
        )
        .unwrap();
        controller.start_restore(selected).unwrap();
        finish(&mut controller);
        assert_eq!(controller.blocked_files.len(), 1);
        controller.retry_blocked().unwrap();
        finish(&mut controller);
        assert_eq!(controller.blocked_files.len(), 1);
        assert_eq!(controller.completed, 0);
        assert_eq!(std::fs::read(&path).unwrap(), repacked);
    }
    #[test]
    fn disk_full_during_repack_preserves_pending_work_and_requires_restart() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "a.var", false);
        add(&mut controller, &folder, "b.var", false);
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let original = std::fs::read(folder.join("a.var")).unwrap();
        let tasks = controller
            .selected_tasks()
            .into_iter()
            .map(Task::File)
            .collect();
        let (sender, receiver) = mpsc::sync_channel(16);
        archive::with_test_hook(
            |stage, _| {
                if stage == "repack_flushed" {
                    return Err(std::io::Error::from_raw_os_error(112).into());
                }
                Ok(())
            },
            || {
                run_worker(
                    Job {
                        kind: JobKind::Repack,
                        tasks,
                        preserve: true,
                        skip_backup: false,
                        clear_readonly: false,
                    },
                    progress::Progress::default(),
                    Arc::new(AtomicBool::new(false)),
                    sender,
                    Arc::new(|| {}),
                )
            },
        );
        controller.working = true;
        controller.job_kind = Some(JobKind::Repack);
        controller.active_remaining = controller.sorted_names.iter().cloned().collect();
        controller.receiver = Some(receiver);
        finish(&mut controller);
        assert_eq!(controller.records["a.var"].status, "Interrupted");
        assert_eq!(controller.records["b.var"].status, "Calculated");
        assert_eq!(controller.records["b.var"].unpacked_size, Some(8192));
        assert!(controller.warning_count > 0);
        let failure = controller.last_failure.as_ref().unwrap();
        assert_eq!(failure.operation, JobKind::Repack);
        assert_eq!(failure.os_code, Some(112));
        assert_eq!(failure.backup_exists, Some(false));
        assert_eq!(failure.target_changed, None);
        assert!(controller.retry_blocked().is_err());
        assert_eq!(std::fs::read(folder.join("a.var")).unwrap(), original);
        assert!(!folder.join("VARrecomp Backups/b.var.bak").exists());
    }
    #[test]
    fn read_only_calculation_cannot_checkpoint_over_prior_job() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "a.var", false);
        controller.working = true;
        controller.job_kind = Some(JobKind::Calculate);
        controller.active_remaining = controller.sorted_names.iter().cloned().collect();
        controller.persist().unwrap();
        let before = controller.store.load_folder(&folder);
        controller.app_read_error = Some("Settings unavailable".into());
        controller.finished_name("a.var");
        assert!(controller.pending_rows.is_empty());
        // Even if a queued delta and a stale timer existed, no writer may start.
        controller.pending_rows.push("a.var".into());
        controller.dirty_since = Some(Instant::now() - Duration::from_secs(3));
        controller.poll_checkpoint();
        assert!(controller.checkpoint.is_none());
        assert_eq!(controller.store.load_folder(&folder), before);
    }
    #[test]
    fn checkpoint_publishes_only_finished_rows_and_keeps_job_recoverable() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "a.var", false);
        add(&mut controller, &folder, "b.var", false);
        controller.working = true;
        controller.job_kind = Some(JobKind::Calculate);
        controller.active_remaining = controller.sorted_names.iter().cloned().collect();
        controller.persist().unwrap();
        let inspection = archive::inspect(&folder.join("a.var"), &controller.stop).unwrap();
        controller.apply_result("a.var", TaskResult::Calculated(inspection));
        controller.finished_name("a.var");
        controller.dirty_since = Some(Instant::now() - Duration::from_secs(3));
        controller.poll_checkpoint();
        assert!(controller.checkpoint.is_some());
        controller.finish_checkpoint();
        assert!(!controller.checkpoint_failed);
        let snapshot = controller.store.load_folder(&folder);
        assert_eq!(snapshot["active_job"]["remaining"], json!(["b.var"]));
        assert_eq!(snapshot["records"]["a.var"]["unpacked_size"], 8192);
        assert_eq!(snapshot["records"]["b.var"]["unpacked_size"], Value::Null);
        let store = controller.store.clone();
        drop(controller);
        let mut reopened = Controller::new(store, false);
        reopened.set_folder(&folder).unwrap();
        assert_eq!(reopened.records["a.var"].status, "Calculated");
        assert_eq!(reopened.records["b.var"].status, "Interrupted");
        assert!(reopened.selected.contains("a.var"));
        assert!(!reopened.selected.contains("b.var"));
    }
    #[test]
    fn numeric_estimate_sort_leaves_uncalculated_rows_last_both_directions() {
        let (_temp, mut controller, folder) = fixture();
        for name in ["a.var", "b.var", "c.var"] {
            add(&mut controller, &folder, name, false);
        }
        controller.selected.remove("a.var");
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        for key in ["unpacked", "change"] {
            for _ in 0..2 {
                controller.sort_by(key);
                assert_eq!(controller.sorted_names.last().unwrap(), "a.var");
            }
        }
    }
    #[test]
    fn changed_file_invalidates_calculation_and_selection() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        std::fs::write(folder.join("x.var"), b"externally modified").unwrap();
        controller.set_folder(&folder).unwrap();
        assert_eq!(controller.records["x.var"].status, "Changed");
        assert_eq!(controller.records["x.var"].unpacked_size, None);
        assert!(!controller.selected.contains("x.var"));
    }
    #[test]
    fn interrupted_job_is_not_resumed() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        controller.persist().unwrap();
        let mut state = controller.store.load_folder(&folder);
        state["active_job"] = json!({"remaining": ["x.var"], "kind": "Repack"});
        controller.store.save_folder(&folder, &state).unwrap();
        let mut reopened = Controller::new(StateStore::new(temp.path().join("profile")), true);
        finish(&mut reopened);
        assert!(!reopened.working);
        assert_eq!(reopened.records["x.var"].status, "Interrupted");
        assert!(!reopened.selected.contains("x.var"));
        assert!(!folder.join("VARrecomp Backups/x.var.bak").exists());
    }
    #[test]
    fn cache_parser_rejects_unsafe_names_and_invalid_numbers() {
        let (_temp, controller, folder) = fixture();
        let fp = Fingerprint {
            size: 5,
            modified_ns: 1,
            changed_ns: 13_438_878_000_000_000_000,
            device: 1,
            inode: u64::MAX as u128 + 12,
        };
        let good = json!({"fingerprint": fp, "unpacked_size": 10, "fully_stored": false, "change_percent": 100.0, "status": "Calculated"});
        let cached = cached_records(
            &folder,
            &json!({"records": {"ok.var": good, "../escape.var": good, "C:escape.var": good, "wrong.var": {"fingerprint": {"size": -1}}, "number.var": {"fingerprint": fp, "unpacked_size": "999", "fully_stored": true, "status":"made-up"}}}),
        );
        assert_eq!(cached.len(), 2);
        assert_eq!(cached["ok.var"].fingerprint, fp);
        assert_eq!(cached["number.var"].unpacked_size, None);
        assert_eq!(cached["number.var"].status, "Not calculated");
        assert!(controller.records.is_empty());
    }
    #[test]
    fn cache_parser_oversized_integer_does_not_panic() {
        let (_temp, _, folder) = fixture();
        let text = format!(
            r#"{{"records":{{"x.var":{{"fingerprint":{{"size":1,"modified_ns":1,"changed_ns":1,"device":1,"inode":1}},"unpacked_size":{},"fully_stored":true}}}}}}"#,
            "9".repeat(300)
        );
        let payload: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            cached_records(&folder, &payload)["x.var"].unpacked_size,
            None
        );
    }
    #[test]
    fn history_is_bounded_and_loaded_as_historical() {
        let (_temp, mut controller, _) = fixture();
        for index in 0..300 {
            controller.log(format!("entry {index}"), "info");
        }
        assert_eq!(controller.history.len(), HISTORY_LIMIT);
        assert_eq!(controller.history.front().unwrap().message, "entry 100");
        let loaded = load_history(&json!({"history":controller.history}));
        assert_eq!(loaded.len(), HISTORY_LIMIT);
        assert!(loaded.iter().all(|entry| entry.historical));
    }
    #[test]
    fn malformed_history_is_ignored_and_strings_are_bounded() {
        let loaded = load_history(
            &json!({"history":[null, {"time":3,"message":"x","tag":"info"}, {"time":"time","message":"한".repeat(5000),"tag":"info"}]}),
        );
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].message.chars().count(), 4096);
    }
    #[test]
    fn language_defaults_to_english_and_persists_globally() {
        let (temp, mut controller, folder) = fixture();
        assert_eq!(controller.language, Language::English);
        controller.set_language(Language::Korean);
        controller.persist().unwrap();
        assert_eq!(controller.store.load_app()["language"], "ko");
        assert!(
            controller
                .store
                .load_folder(&folder)
                .get("language")
                .is_none()
        );
        let reopened = Controller::new(StateStore::new(temp.path().join("profile")), false);
        assert_eq!(reopened.language, Language::Korean);
        assert_eq!(
            reopened.display_status(),
            "VAR 패키지가 있는 폴더를 선택하세요."
        );
        assert_eq!(reopened.status, "Choose a folder containing VAR packages.");
    }
    #[test]
    fn malformed_language_and_category_preferences_use_safe_defaults() {
        let (temp, _, _) = fixture();
        let store = StateStore::new(temp.path().join("preference-test"));
        for language in [
            json!(null),
            json!(false),
            json!("ja"),
            json!("KO"),
            json!([]),
        ] {
            store.save_app(&json!({ "language": language, "sort_column": "status", "sort_reverse": true, "sort_category_priority": "invented" })).unwrap();
            let controller = Controller::new(store.clone(), false);
            assert_eq!(controller.language, Language::English);
            assert_eq!(controller.category_priority(), None);
            assert!(!controller.sort_reverse);
        }
        assert_eq!(
            valid_category_priority(
                &json!({"sort_column":"size","sort_category_priority":"Stored"})
            ),
            None
        );
        assert_eq!(
            valid_category_priority(
                &json!({"sort_column":"backup","sort_category_priority":"yes"})
            ),
            Some("yes")
        );
    }
    #[test]
    fn history_retains_plain_and_localized_messages() {
        let (_temp, mut controller, folder) = fixture();
        controller.log("Original text", "info");
        controller.log_localized(
            "Calculated sample.var.",
            "sample.var: 계산을 완료했습니다.",
            "success",
        );
        controller.persist().unwrap();
        let loaded = load_history(&controller.store.load_folder(&folder));
        let plain = loaded
            .iter()
            .find(|entry| entry.message == "Original text")
            .unwrap();
        assert_eq!(plain.message_ko, None);
        assert_eq!(plain.display_message(Language::Korean), "Original text");
        let new = loaded.back().unwrap();
        assert_eq!(
            new.display_message(Language::English),
            "Calculated sample.var."
        );
        assert_eq!(
            new.display_message(Language::Korean),
            "sample.var: 계산을 완료했습니다."
        );
        assert!(new.historical);
        let malformed = load_history(
            &json!({"history":[{"time":"now","message":"original","message_ko":42,"tag":"info"}, {"time":"now","message":"original","message_ko":"한".repeat(5000),"tag":"info"}]}),
        );
        assert_eq!(malformed[0].display_message(Language::Korean), "original");
        assert_eq!(
            malformed[1].message_ko.as_ref().unwrap().chars().count(),
            4096
        );
    }
    #[test]
    fn completed_job_can_switch_language_without_changing_record_codes() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "한글.var", false);
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let english = controller.status.clone();
        controller.set_language(Language::Korean);
        assert!(controller.display_status().contains("계산 완료"));
        assert_eq!(controller.records["한글.var"].status, "Calculated");
        assert_eq!(
            controller
                .history
                .back()
                .unwrap()
                .display_message(Language::English),
            english
        );
        assert!(
            controller
                .history
                .back()
                .unwrap()
                .display_message(Language::Korean)
                .contains("성공 1개")
        );
        controller.set_language(Language::English);
        assert_eq!(controller.display_status(), english);
    }
    #[test]
    fn scan_checks_read_only_but_not_replacement_without_losing_computed_sizes() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_tmp, mut controller, folder) = fixture();
        let busy = folder.join("busy.var");
        let immutable = folder.join("read.var");
        archive(&busy, false);
        archive(&immutable, false);
        let original = std::fs::metadata(&immutable).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&immutable, readonly).unwrap();
        let reader = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&busy)
            .unwrap();
        controller.set_folder(&folder).unwrap();
        let row = &controller.records["busy.var"];
        assert!(row.can_calculate());
        assert_eq!(row.display_status(), "Not calculated");
        assert!(row.issue_hint(Language::Korean).is_none());
        assert_eq!(controller.records["read.var"].display_status(), "Read-only");
        controller.sort_by("status");
        assert_eq!(controller.category_priority(), Some("Read-only"));
        controller.select_all();
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.records["read.var"].display_status(), "Read-only");
        let report = controller.store.load_folder(&folder);
        assert_eq!(report["records"]["busy.var"]["status"], "Calculated");
        assert_eq!(report["records"]["read.var"]["status"], "Calculated");
        assert!(report["records"]["busy.var"].get("issue").is_none());
        drop(reader);
        std::fs::set_permissions(&immutable, original).unwrap();
        controller.set_folder(&folder).unwrap();
        assert_eq!(
            controller.records["busy.var"].display_status(),
            "Calculated"
        );
        assert!(controller.selected.contains("busy.var"));
        assert!(controller.records["read.var"].issue.is_none());
    }

    #[test]
    fn unreadable_placeholder_does_not_become_a_task_or_overwrite_saved_identity() {
        let (_tmp, mut c, folder) = fixture();
        add(&mut c, &folder, "unreadable.var", false);
        let before = c.records["unreadable.var"].fingerprint.clone();
        c.records.get_mut("unreadable.var").unwrap().status = "Calculated".into();
        let mut prepared = prepare_folder(
            &c.store,
            &folder,
            Some(&folder),
            c.previous_records(),
            &AtomicBool::new(false),
        )
        .unwrap();
        prepared.warnings.push("Synthetic access failure".into());
        let mut row = prepared.records.remove("unreadable.var").unwrap();
        row.issue = Some(FileIssue::UnknownIdentity);
        row.fingerprint.inode = 0;
        prepared.records.insert("unreadable.var".into(), row);
        c.commit_folder(prepared).unwrap();
        assert!(!c.records["unreadable.var"].has_identity());
        assert_eq!(c.selectable_count(), 0);
        c.select_all();
        assert!(c.selected_tasks().is_empty());
        c.selected.insert("unreadable.var".into());
        assert!(c.start_calculate(c.selected_tasks()).is_err());
        c.deselect_all();
        c.persist().unwrap();
        let restored = cached_records(&folder, &c.store.load_folder(&folder));
        assert_eq!(restored["unreadable.var"].fingerprint, before);
        c.set_folder(&folder).unwrap();
        assert_eq!(c.records["unreadable.var"].display_status(), "Calculated");
        assert_eq!(c.selectable_count(), 1);
    }

    #[test]
    fn calculation_and_batch_checks_explain_bad_archives_on_every_row() {
        let (_tmp, mut c, folder) = fixture();
        for name in ["a.var", "b.var"] {
            std::fs::write(folder.join(name), b"bad zip").unwrap();
        }
        c.set_folder(&folder).unwrap();
        assert_eq!(c.records["a.var"].display_status(), "Not calculated");
        c.select_all();
        c.start_repack(c.selected_tasks()).unwrap();
        finish(&mut c);
        assert!(c.blocked_files.is_empty());
        assert_eq!(c.issues.len(), 2);
        for row in c.records.values() {
            assert_eq!(row.display_status(), "Invalid VAR");
            assert_eq!(row.status, "Failed");
            assert!(
                row.issue_hint(Language::Korean)
                    .unwrap()
                    .contains("다운로드")
            );
        }
        c.dismiss_blocked();
        c.start_calculate(c.selected_tasks()).unwrap();
        finish(&mut c);
        assert_eq!(c.records["b.var"].display_status(), "Invalid VAR");
        assert_eq!(c.records["b.var"].status, "Failed");
    }

    #[test]
    fn vam_notice_is_localized_and_clears_on_clean_refresh() {
        let (_tmp, mut c, folder) = fixture();
        let mut prepared = prepare_folder(
            &c.store,
            &folder,
            Some(&folder),
            c.previous_records(),
            &AtomicBool::new(false),
        )
        .unwrap();
        prepared.vam_notice =
            VamNotice::from_detail("VaM.exe is running. Close VaM and check again.");
        c.commit_folder(prepared).unwrap();
        assert!(c.vam_notice().unwrap().contains("Close VaM"));
        c.set_language(Language::Korean);
        assert!(c.vam_notice().unwrap().contains("VaM 실행 감지"));
        c.set_folder(&folder).unwrap();
        assert!(c.vam_notice().is_none());
    }

    #[test]
    fn status_priority_cycles_present_categories_in_pipeline_order() {
        let (_temp, mut controller, folder) = fixture();
        for name in ["a.var", "B.var", "c.var", "d.var"] {
            std::fs::write(folder.join(name), b"fixture").unwrap();
        }
        controller.set_folder(&folder).unwrap();
        controller.records.get_mut("a.var").unwrap().status = "Failed".into();
        controller.records.get_mut("B.var").unwrap().status = "Calculated".into();
        controller.records.get_mut("c.var").unwrap().status = "Stored".into();
        controller.records.get_mut("d.var").unwrap().status = "Calculated".into();
        controller.sort_by("status");
        assert_eq!(controller.category_priority(), Some("Calculated"));
        assert_eq!(
            controller.sorted_names,
            ["B.var", "d.var", "c.var", "a.var"]
        );
        controller.sort_by("status");
        assert_eq!(controller.category_priority(), Some("Stored"));
        assert_eq!(
            controller.sorted_names,
            ["c.var", "a.var", "B.var", "d.var"]
        );
        controller.sort_by("status");
        assert_eq!(controller.category_priority(), Some("Failed"));
        assert_eq!(
            controller.sorted_names,
            ["a.var", "B.var", "d.var", "c.var"]
        );
        controller.sort_by("status");
        assert_eq!(controller.category_priority(), Some("Calculated"));
        assert!(!controller.sort_reverse);
        controller.records.remove("B.var");
        controller.records.remove("d.var");
        controller.sort_records();
        assert_eq!(controller.category_priority(), Some("Stored"));
    }
    #[test]
    fn status_cycle_rotates_whole_sequence_and_keeps_filename_ties_ascending() {
        let (_temp, mut controller, folder) = fixture();
        for name in ["z.var", "a.var", "B.var", "b2.var", "c.var", "d.var"] {
            std::fs::write(folder.join(name), b"fixture").unwrap();
        }
        controller.set_folder(&folder).unwrap();
        for (name, status) in [
            ("z.var", "Calculated"),
            ("a.var", "Calculated"),
            ("B.var", "Repacked"),
            ("b2.var", "Repacked"),
            ("c.var", "Changed"),
            ("d.var", "Failed"),
        ] {
            controller.records.get_mut(name).unwrap().status = status.into();
        }
        for (priority, expected) in [
            (
                "Calculated",
                ["a.var", "z.var", "B.var", "b2.var", "c.var", "d.var"],
            ),
            (
                "Repacked",
                ["B.var", "b2.var", "c.var", "d.var", "a.var", "z.var"],
            ),
            (
                "Changed",
                ["c.var", "d.var", "a.var", "z.var", "B.var", "b2.var"],
            ),
            (
                "Failed",
                ["d.var", "a.var", "z.var", "B.var", "b2.var", "c.var"],
            ),
            (
                "Calculated",
                ["a.var", "z.var", "B.var", "b2.var", "c.var", "d.var"],
            ),
        ] {
            controller.sort_by("status");
            assert_eq!(controller.category_priority(), Some(priority));
            assert_eq!(controller.sorted_names, expected);
            assert!(!controller.sort_reverse);
        }
    }
    #[test]
    fn category_priority_survives_restart_without_changing_schema_or_codes() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "a.var", false);
        add(&mut controller, &folder, "b.var", false);
        controller.records.get_mut("a.var").unwrap().status = "Calculated".into();
        controller.records.get_mut("b.var").unwrap().status = "Stored".into();
        controller.sort_by("status");
        controller.sort_by("status");
        controller.set_language(Language::Korean);
        controller.persist().unwrap();
        let saved = controller.store.load_folder(&folder);
        assert_eq!(saved["schema_version"], 1);
        assert_eq!(saved["sort_category_priority"], "Stored");
        assert_eq!(saved["records"]["a.var"]["status"], "Calculated");
        let mut reopened = Controller::new(StateStore::new(temp.path().join("profile")), true);
        finish(&mut reopened);
        assert_eq!(reopened.category_priority(), Some("Stored"));
        assert_eq!(reopened.sorted_names, ["b.var", "a.var"]);
        assert_eq!(reopened.language, Language::Korean);
    }
    #[test]
    fn category_sort_is_safe_for_empty_single_and_backup_groups() {
        let (_temp, mut controller, folder) = fixture();
        controller.sort_by("status");
        controller.sort_by("status");
        assert_eq!(controller.category_priority(), None);
        for name in ["a.var", "B.var", "c.var"] {
            std::fs::write(folder.join(name), b"fixture").unwrap();
        }
        controller.set_folder(&folder).unwrap();
        controller.records.get_mut("c.var").unwrap().backed_up = true;
        controller.sort_by("backup");
        assert_eq!(controller.category_priority(), Some("yes"));
        assert_eq!(controller.sorted_names, ["c.var", "a.var", "B.var"]);
        controller.sort_by("backup");
        assert_eq!(controller.category_priority(), Some("no"));
        assert_eq!(controller.sorted_names, ["a.var", "B.var", "c.var"]);
        controller.sort_by("backup");
        assert_eq!(controller.category_priority(), Some("yes"));
        controller.sort_by("status");
        controller.sort_by("status");
        assert_eq!(controller.category_priority(), Some("Not calculated"));
        assert_eq!(controller.sorted_names, ["a.var", "B.var", "c.var"]);
        controller.sort_by("size");
        controller.sort_by("size");
        assert!(controller.sort_reverse);
        assert_eq!(controller.sorted_names, ["a.var", "B.var", "c.var"]);
        assert_eq!(controller.category_priority(), None);
    }
    #[test]
    fn async_folder_loading_is_nonmutating_until_poll_and_blocks_other_jobs() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "old.var", false);
        let next = temp.path().join("next");
        std::fs::create_dir(&next).unwrap();
        archive(&next.join("new.var"), false);
        controller.begin_folder_load(&next).unwrap();
        assert!(controller.loading_folder);
        assert_eq!(controller.folder.as_ref(), Some(&folder));
        assert!(controller.records.contains_key("old.var"));
        assert!(controller.begin_folder_load(&folder).is_err());
        assert!(controller.set_folder(&folder).is_err());
        assert!(
            controller
                .start_calculate(controller.selected_tasks())
                .is_err()
        );
        finish(&mut controller);
        assert!(controller.folder_load_error.is_none());
        assert!(controller.records.contains_key("new.var"));
        assert!(!controller.records.contains_key("old.var"));
        assert_eq!(
            controller.folder,
            Some(platform::normalized_path(&next).unwrap())
        );
    }
    #[test]
    fn async_failure_keeps_old_folder_calculation_and_selection() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        controller.warning_count = 2;
        controller.review_count = 1;
        let old_fingerprint = controller.records["x.var"].fingerprint.clone();
        controller
            .begin_folder_load(&folder.join("missing"))
            .unwrap();
        finish(&mut controller);
        assert!(controller.folder_load_error.is_some());
        assert_eq!(controller.folder.as_ref(), Some(&folder));
        assert_eq!(controller.records["x.var"].fingerprint, old_fingerprint);
        assert_eq!(controller.records["x.var"].unpacked_size, Some(8192));
        assert!(controller.selected.contains("x.var"));
        assert!(!controller.working);
        assert_eq!(controller.warning_count, 2);
        assert_eq!(controller.review_count, 1);
    }
    #[test]
    fn initial_async_failure_and_early_close_preserve_last_folder_preference() {
        let temp = tempfile::tempdir().unwrap();
        let store = StateStore::new(temp.path().join("profile"));
        let missing = temp.path().join("missing");
        store
            .save_app(&json!({"last_folder":missing,"language":"ko"}))
            .unwrap();
        let mut controller = Controller::new(store.clone(), true);
        assert!(controller.loading_folder);
        controller.persist().unwrap();
        assert_eq!(store.load_app()["last_folder"], json!(missing));
        finish(&mut controller);
        assert!(controller.folder_load_error.is_some());
        controller.persist().unwrap();
        assert_eq!(store.load_app()["last_folder"], json!(missing));
        assert_eq!(store.load_app()["language"], "ko");
    }
    #[test]
    fn async_success_does_not_commit_if_old_state_cannot_be_saved() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "old.var", false);
        let next = temp.path().join("next");
        std::fs::create_dir(&next).unwrap();
        archive(&next.join("new.var"), false);
        let invalid_profile = temp.path().join("not-a-directory");
        std::fs::write(&invalid_profile, b"file").unwrap();
        controller.store = StateStore::new(invalid_profile);
        controller.begin_folder_load(&next).unwrap();
        finish(&mut controller);
        assert!(controller.folder_load_error.is_some());
        assert_eq!(controller.folder.as_ref(), Some(&folder));
        assert!(controller.records.contains_key("old.var"));
        assert!(!controller.records.contains_key("new.var"));
    }
    #[test]
    fn cancelling_folder_read_discards_late_result_and_allows_another_folder() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "old.var", false);
        let next = temp.path().join("next");
        std::fs::create_dir(&next).unwrap();
        archive(&next.join("new.var"), false);
        let late = prepare_folder(
            &controller.store,
            &next,
            Some(&folder),
            controller.records.clone(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        controller.folder_receiver = Some(receiver);
        controller.folder_cancel = Some(cancel.clone());
        controller.loading_folder = true;
        controller.warning_count = 2;
        controller.review_count = 1;
        let durable = std::fs::read(controller.store.folder_path(&folder).unwrap()).unwrap();
        assert!(controller.cancel_folder_load());
        assert!(cancel.load(Ordering::Relaxed));
        assert!(!controller.loading_folder);
        assert!(sender.send(Ok(late)).is_err());
        assert!(!controller.poll_folder_load());
        assert_eq!(controller.folder.as_ref(), Some(&folder));
        assert!(controller.records.contains_key("old.var"));
        assert!(controller.selected.contains("old.var"));
        assert_eq!(controller.warning_count, 2);
        assert_eq!(controller.review_count, 1);
        assert_eq!(
            std::fs::read(controller.store.folder_path(&folder).unwrap()).unwrap(),
            durable,
            "Cancellation must not publish or persist the abandoned folder"
        );
        controller.begin_folder_load(&next).unwrap();
        finish(&mut controller);
        assert!(controller.records.contains_key("new.var"));
        assert!(!controller.records.contains_key("old.var"));
        assert_eq!(controller.warning_count, 0);
        assert_eq!(controller.review_count, 0);
        assert!(!controller.cancel_folder_load());
    }
    #[test]
    fn cancelling_already_queued_folder_result_does_not_publish_it() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "old.var", false);
        let next = temp.path().join("next");
        std::fs::create_dir(&next).unwrap();
        let prepared = prepare_folder(
            &controller.store,
            &next,
            Some(&folder),
            controller.records.clone(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let (sender, receiver) = mpsc::channel();
        assert!(sender.send(Ok(prepared)).is_ok());
        controller.folder_receiver = Some(receiver);
        controller.loading_folder = true;
        assert!(controller.cancel_folder_load());
        controller.poll();
        assert_eq!(controller.folder.as_ref(), Some(&folder));
        assert!(controller.records.contains_key("old.var"));
    }
    #[test]
    fn folder_read_cancellation_is_cooperative_and_reader_count_is_bounded() {
        let (_temp, mut controller, folder) = fixture();
        let cancelled = AtomicBool::new(true);
        let result = prepare_folder(
            &controller.store,
            &folder.join("does-not-exist"),
            None,
            BTreeMap::new(),
            &cancelled,
        );
        assert!(result.err().unwrap().downcast_ref::<Cancelled>().is_some());
        assert!(
            scan_folder(&folder, &BTreeMap::new(), &cancelled)
                .err()
                .unwrap()
                .downcast_ref::<Cancelled>()
                .is_some()
        );
        let mut releases = vec![];
        for _ in 0..MAX_FOLDER_READERS {
            let (sender, receiver) = mpsc::channel::<()>();
            releases.push(sender);
            controller.folder_workers.push(thread::spawn(move || {
                let _ = receiver.recv();
            }));
        }
        let error = controller.begin_folder_load(&folder).unwrap_err();
        assert!(error.to_string().contains("Earlier folder reads"));
        assert!(!controller.loading_folder);
        assert_eq!(controller.folder_workers.len(), MAX_FOLDER_READERS);
        drop(releases);
        for worker in controller.folder_workers.drain(..) {
            worker.join().unwrap();
        }
        controller.begin_folder_load(&folder).unwrap();
        finish(&mut controller);
        assert!(controller.folder_load_error.is_none());
    }
    #[test]
    fn sort_selection_and_totals_are_numeric() {
        let (_temp, mut controller, folder) = fixture();
        std::fs::write(folder.join("z.var"), [1; 100]).unwrap();
        std::fs::write(folder.join("a.var"), [1; 9]).unwrap();
        controller.set_folder(&folder).unwrap();
        controller.select_all();
        controller.sort_by("size");
        assert_eq!(controller.sorted_names, vec!["a.var", "z.var"]);
        controller.sort_by("size");
        assert_eq!(controller.sorted_names, vec!["z.var", "a.var"]);
        assert_eq!(controller.selected_totals(), (2, 109, 0, 2, 0));
        controller.deselect_all();
        assert_eq!(controller.selected_totals().0, 0);
    }
    #[test]
    fn file_deleted_during_refresh_removes_selection() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        std::fs::remove_file(folder.join("x.var")).unwrap();
        controller.set_folder(&folder).unwrap();
        assert!(controller.records.is_empty());
        assert!(controller.selected.is_empty());
    }
    #[test]
    fn no_selection_does_not_start_worker() {
        let (_temp, mut controller, _) = fixture();
        assert!(controller.start_calculate(vec![]).is_err());
        assert!(!controller.working);
    }
    #[test]
    fn stale_snapshot_calculation_fails_and_discards_cache() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        let tasks = controller.selected_tasks();
        std::fs::write(folder.join("x.var"), b"changed after selection").unwrap();
        controller.start_calculate(tasks).unwrap();
        finish(&mut controller);
        assert_eq!(controller.records["x.var"].status, "Failed");
        assert_eq!(controller.records["x.var"].unpacked_size, None);
        assert!(controller.status.contains("1 failed"));
    }
    #[test]
    fn repack_and_restore_through_worker_preserves_original() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        let original = std::fs::read(folder.join("x.var")).unwrap();
        let old = controller.records["x.var"].fingerprint.modified_ns;
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.records["x.var"].status, "Repacked");
        assert_eq!(controller.records["x.var"].fingerprint.modified_ns, old);
        let recent = controller.records["x.var"].last_repack_ns.unwrap();
        let mut backups = archive::list_backups(&folder).unwrap();
        assert_eq!(backups.len(), 1);
        assert!(backups[0].restorable());
        let mut resumed = Controller::new(controller.store.clone(), true);
        finish(&mut resumed);
        resumed.fill_backup_dates(&mut backups);
        assert_eq!(backups[0].created_ns, Some(recent));
        let mut unrelated = backups.clone();
        unrelated[0].backup_fingerprint.as_mut().unwrap().inode ^= 1;
        resumed.fill_backup_dates(&mut unrelated);
        assert!(unrelated[0].created_ns.is_none());
        controller.start_restore(backups).unwrap();
        finish(&mut controller);
        assert_eq!(std::fs::read(folder.join("x.var")).unwrap(), original);
        assert_eq!(controller.records["x.var"].status, "Restored");
        assert!(controller.restored_names.contains("x.var"));
        assert_eq!(controller.records["x.var"].last_repack_ns, Some(recent));
        assert_eq!(controller.records["x.var"].estimated_size, None);
        assert_eq!(controller.records["x.var"].fully_stored, None);
        assert_eq!(controller.records["x.var"].change_percent, None);
        assert!(!folder.join("VARrecomp Backups/x.var.bak").exists());
        assert!(!controller.records["x.var"].backed_up);
        let mut reopened = Controller::new(controller.store.clone(), true);
        finish(&mut reopened);
        assert!(reopened.restored_names.is_empty());
        assert!(reopened.result_priority.is_empty() && !reopened.take_result_scroll());
        assert!(reopened.backup_times.is_empty());
        assert_eq!(reopened.records["x.var"].last_repack_ns, Some(recent));
        assert_eq!(reopened.records["x.var"].estimated_size, None);
    }
    #[test]
    fn deleting_only_selected_backups_preserves_vars_calculations_and_repack_history() {
        let (temp, mut controller, folder) = fixture();
        for name in ["a.var", "z.var"] {
            add(&mut controller, &folder, name, false);
        }
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        controller.sort_by("backup");
        let before = serde_json::to_value(&controller.records).unwrap();
        let selected = controller.selected.clone();
        let bytes = std::fs::read(folder.join("a.var")).unwrap();
        let mut backups = archive::list_backups(&folder).unwrap();
        let keep = backups.pop().unwrap();
        assert_eq!(keep.name, "z.var");
        let keep_fp = keep.backup_fingerprint.unwrap();
        controller.start_delete_backups(backups).unwrap();
        finish(&mut controller);
        assert_eq!(controller.completed, 1);
        assert_eq!(controller.sorted_names, ["z.var", "a.var"]);
        assert_eq!(std::fs::read(folder.join("a.var")).unwrap(), bytes);
        for row in controller.records.values() {
            assert_eq!(platform::fingerprint(&row.path).unwrap(), row.fingerprint);
        }
        assert_eq!(platform::fingerprint(&keep.backup_path).unwrap(), keep_fp);
        assert_eq!(archive::list_backups(&folder).unwrap().len(), 1);
        let mut reopened = Controller::new(StateStore::new(temp.path().join("profile")), true);
        finish(&mut reopened);
        for current in [&controller, &reopened] {
            assert!(!current.records["a.var"].backed_up);
            assert!(current.records["z.var"].backed_up);
            assert_eq!(current.selected, selected);
            assert_eq!(serde_json::to_value(&current.records).unwrap(), before);
        }
    }
    #[test]
    fn backup_deletion_requires_only_safe_unique_backups_and_no_var() {
        let (_temp, mut controller, folder) = fixture();
        let dir = folder.join(archive::BACKUP_FOLDER_NAME);
        std::fs::create_dir(&dir).unwrap();
        let backup = dir.join("missing.var.bak");
        archive(&backup, false);
        let item = archive::list_backups(&folder).unwrap().remove(0);
        assert!(item.target_fingerprint.is_none());
        assert!(
            controller
                .start_delete_backups(vec![item.clone(), item.clone()])
                .is_err()
        );
        let mut foreign = item.clone();
        foreign.target_path = dir.join(&item.name);
        let mut invalid = item.clone();
        invalid.size += 1;
        let mut unread = item.clone();
        unread.backup_fingerprint = None;
        for rejected in [foreign, invalid, unread] {
            assert!(controller.start_delete_backups(vec![rejected]).is_err());
            assert!(!controller.working);
        }
        assert!(backup.is_file());
        controller.start_delete_backups(vec![item]).unwrap();
        finish(&mut controller);
        assert_eq!(controller.completed, 1);
        assert!(!backup.exists());
        assert!(!folder.join("missing.var").exists());
        assert!(controller.records.is_empty());
    }
    #[test]
    fn locked_backup_blocks_batch_but_a_changed_or_in_use_var_does_not() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_temp, mut controller, folder) = fixture();
        for name in ["a.var", "z.var"] {
            add(&mut controller, &folder, name, false);
        }
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let backups = archive::list_backups(&folder).unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&backups[1].backup_path)
            .unwrap();
        controller.start_delete_backups(backups.clone()).unwrap();
        finish(&mut controller);
        assert_eq!(controller.completed, 0);
        assert_eq!(controller.blocked_files.len(), 1);
        assert!(backups[0].backup_path.is_file());
        drop(lock);
        std::fs::rename(folder.join("z.var"), folder.join("moved.var")).unwrap();
        let _var_lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(folder.join("a.var"))
            .unwrap();
        controller.retry_blocked().unwrap();
        finish(&mut controller);
        assert!(controller.blocked_files.is_empty());
        assert_eq!(controller.completed, 2);
        assert!(backups.iter().all(|b| !b.backup_path.exists()));
        assert!(folder.join("moved.var").exists());
        assert!(!folder.join("z.var").exists());
    }
    #[test]
    fn failed_and_cancelled_deletions_leave_package_state_and_next_backup_alone() {
        for cancel in [false, true] {
            let (_temp, mut controller, folder) = fixture();
            for name in ["a.var", "z.var"] {
                add(&mut controller, &folder, name, false);
            }
            controller
                .start_repack(controller.selected_tasks())
                .unwrap();
            finish(&mut controller);
            let before = serde_json::to_value(&controller.records).unwrap();
            let chosen = controller.selected.clone();
            let backups = archive::list_backups(&folder).unwrap();
            let tasks = backups
                .iter()
                .cloned()
                .map(|b| Task::DeleteBackup(folder.as_path().into(), Box::new(b)))
                .collect();
            let (sender, receiver) = mpsc::sync_channel(16);
            archive::with_test_hook(
                move |stage, path| {
                    if stage == "before_delete_backup" && path.ends_with("a.var.bak") {
                        if cancel {
                            return Err(Cancelled.into());
                        }
                        anyhow::bail!("Synthetic backup deletion error");
                    }
                    Ok(())
                },
                || {
                    run_worker(
                        Job {
                            kind: JobKind::DeleteBackups,
                            tasks,
                            preserve: true,
                            skip_backup: false,
                            clear_readonly: false,
                        },
                        progress::Progress::default(),
                        Arc::new(AtomicBool::new(false)),
                        sender,
                        Arc::new(|| {}),
                    )
                },
            );
            controller.working = true;
            controller.job_kind = Some(JobKind::DeleteBackups);
            controller.completed = 0;
            controller.active_remaining = VecDeque::from(["a.var".into(), "z.var".into()]);
            controller.receiver = Some(receiver);
            finish(&mut controller);
            assert_eq!(controller.completed, usize::from(!cancel));
            assert!(controller.status.contains("stopped"));
            assert!(backups.iter().all(|b| b.backup_path.is_file()));
            assert_eq!(serde_json::to_value(&controller.records).unwrap(), before);
            assert_eq!(controller.selected, chosen);
        }
    }
    #[test]
    fn interrupted_deletion_marker_does_not_invalidate_selected_packages_or_resume() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        controller.job_kind = Some(JobKind::DeleteBackups);
        controller.working = true;
        controller.active_remaining.push_back("x.var".into());
        controller.persist().unwrap();
        let mut reopened = Controller::new(StateStore::new(temp.path().join("profile")), true);
        finish(&mut reopened);
        assert!(reopened.records["x.var"].backed_up);
        assert_eq!(reopened.records["x.var"].status, "Repacked");
        assert!(reopened.records["x.var"].last_repack_ns.is_some());
        assert!(reopened.selected.contains("x.var"));
        assert_eq!(archive::list_backups(&folder).unwrap().len(), 1);
    }
    #[test]
    fn restore_of_moved_readonly_original_updates_the_row_without_a_rescan() {
        let (_temp, mut c, folder) = fixture();
        let package = folder.join("readonly.var");
        archive(&package, false);
        let writable = std::fs::metadata(&package).unwrap().permissions();
        let mut readonly = writable.clone();
        readonly.set_readonly(true);
        std::fs::set_permissions(&package, readonly).unwrap();
        c.set_folder(&folder).unwrap();
        c.select_all();
        c.set_clear_readonly(true);
        c.start_repack(c.selected_tasks()).unwrap();
        finish(&mut c);
        assert_eq!(c.records["readonly.var"].status, "Repacked");
        c.set_clear_readonly(false);
        c.start_restore(archive::list_backups(&folder).unwrap())
            .unwrap();
        finish(&mut c);
        let row = &c.records["readonly.var"];
        assert_eq!(row.status, "Restored");
        assert!(row.read_only && !row.backed_up);
        assert_eq!(row.issue, Some(FileIssue::ReadOnly));
        assert_eq!(c.space_estimate(), Some(SpaceEstimate::default()));
        assert!(archive::read_only(&package).unwrap());
        std::fs::set_permissions(&package, writable).unwrap();
    }

    #[test]
    fn missing_original_restore_adds_record_to_table() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        std::fs::remove_file(folder.join("x.var")).unwrap();
        controller.set_folder(&folder).unwrap();
        assert!(controller.records.is_empty());
        controller
            .start_restore(archive::list_backups(&folder).unwrap())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.records["x.var"].status, "Restored");
        assert_eq!(controller.sorted_names, vec!["x.var"]);
        assert!(controller.restored_names.contains("x.var"));
        assert!(!controller.records["x.var"].backed_up);
        assert!(archive::list_backups(&folder).unwrap().is_empty());
    }
    #[test]
    fn recent_restore_is_batch_scoped_and_refresh_drops_replaced_files() {
        let (temp, mut c, folder) = fixture();
        let backups = folder.join(archive::BACKUP_FOLDER_NAME);
        std::fs::create_dir(&backups).unwrap();
        for name in ["a.var.bak", "b.var.bak", "c.var.bak"] {
            archive(&backups.join(name), false);
        }
        c.start_restore(archive::list_backups(&folder).unwrap())
            .unwrap();
        finish(&mut c);
        assert_eq!(c.restored_names.len(), 3);
        assert!(c.selected.is_empty());
        assert!(c.start_restore(vec![]).is_err());
        assert_eq!(c.restored_names.len(), 3);

        assert!(archive::list_backups(&folder).unwrap().is_empty());
        for name in ["b.var.bak", "c.var.bak"] {
            archive(&backups.join(name), false);
        }
        let subset = archive::list_backups(&folder).unwrap();
        c.start_restore(subset).unwrap();
        assert!(c.restored_names.is_empty());
        finish(&mut c);
        assert_eq!(c.records["a.var"].status, "Restored");
        assert_eq!(c.sorted_names, ["b.var", "c.var", "a.var"]);
        assert_eq!(
            c.restored_names,
            BTreeSet::from(["b.var".to_owned(), "c.var".to_owned()])
        );
        std::fs::write(folder.join("b.var"), b"another file").unwrap();
        c.set_folder(&folder).unwrap();
        assert_eq!(c.restored_names, BTreeSet::from(["c.var".to_owned()]));
        assert_eq!(c.sorted_names, ["c.var", "a.var", "b.var"]);
        assert!(!c.result_prioritized("b.var"));
        let other = temp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        archive(&other.join("c.var"), false);
        c.set_folder(&other).unwrap();
        assert!(c.restored_names.is_empty());
        assert!(c.result_priority.is_empty() && !c.take_result_scroll());
    }
    #[test]
    fn interrupted_restore_keeps_verified_results_beyond_the_activity_limit() {
        let (_temp, mut c, folder) = fixture();
        c.job_kind = Some(JobKind::Restore);
        let verified_count = HISTORY_LIMIT + 1;
        for index in 0..=verified_count {
            let name = format!("{index}.var");
            c.apply_result(
                &name,
                TaskResult::Restored(
                    RestoreResult {
                        name: name.clone(),
                        path: folder.join(&name),
                        read_only: false,
                        size: 100,
                        fingerprint: Fingerprint {
                            size: 100,
                            modified_ns: 1,
                            changed_ns: 1,
                            device: 1,
                            inode: index as u128 + 1,
                        },
                        verified: index < verified_count,
                        warning: String::new(),
                    },
                    None,
                ),
            );
        }
        c.handle_done(verified_count + 1, 0, 1, true, None);
        assert_eq!(c.history.len(), HISTORY_LIMIT);
        assert_eq!(c.last_summary.as_ref().unwrap().success, verified_count);
        assert_eq!(c.restored_names.len(), verified_count);
        assert_eq!(c.result_priority.len(), verified_count);
        assert!(c.take_result_scroll());
        assert!(c.restored_names.contains("0.var"));
        assert!(!c.restored_names.contains(&format!("{verified_count}.var")));
    }
    #[test]
    fn stored_files_are_skipped_and_not_backed_up() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", true);
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.records["x.var"].status, "Stored");
        assert!(controller.status.contains("1 skipped"));
        assert!(controller.records["x.var"].last_repack_ns.is_none());
        assert!(!folder.join("VARrecomp Backups/x.var.bak").exists());
    }
    #[test]
    fn verified_repack_time_survives_skip_calculate_and_restart_but_not_replacement() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let recent = controller.records["x.var"].last_repack_ns.unwrap();
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        assert_eq!(controller.records["x.var"].last_repack_ns, Some(recent));
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let mut reopened = Controller::new(controller.store.clone(), true);
        finish(&mut reopened);
        assert_eq!(reopened.records["x.var"].last_repack_ns, Some(recent));
        let target = folder.join("x.var");
        let replaced = folder.join("old-file");
        std::fs::rename(&target, &replaced).unwrap();
        std::fs::copy(&replaced, &target).unwrap();
        let modified = replaced.metadata().unwrap().modified().unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&target)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        reopened.set_folder(&folder).unwrap();
        assert_eq!(reopened.records["x.var"].last_repack_ns, None);
        assert_eq!(reopened.records["x.var"].status, "Changed");
        assert!(!reopened.selected.contains("x.var"));
    }
    #[test]
    fn date_sort_is_numeric_with_fixed_unknown_and_name_tiebreakers() {
        let (_temp, mut controller, folder) = fixture();
        for (name, date, recent) in [
            ("z.var", 501, None),
            ("b.var", 500, Some(101)),
            ("A.var", 500, Some(101)),
            ("early.var", -50, Some(100)),
        ] {
            archive(&folder.join(name), true);
            let path = folder.join(name);
            let mut row = Record::fresh(path.clone(), platform::fingerprint(&path).unwrap(), false);
            row.fingerprint.modified_ns = date;
            row.last_repack_ns = recent;
            controller.records.insert(name.into(), row);
        }
        controller.sort_by("repacked");
        assert_eq!(
            controller.sorted_names,
            ["A.var", "b.var", "early.var", "z.var"]
        );
        controller.sort_by("repacked");
        assert_eq!(
            controller.sorted_names,
            ["early.var", "A.var", "b.var", "z.var"]
        );
        controller.sort_by("modified");
        assert_eq!(
            controller.sorted_names,
            ["z.var", "A.var", "b.var", "early.var"]
        );
        controller.sort_by("modified");
        assert_eq!(
            controller.sorted_names,
            ["early.var", "A.var", "b.var", "z.var"]
        );
    }
    #[test]
    fn cached_folder_key_survives_disconnection_and_close_retry_or_discard() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        let key = controller.folder_key.clone().unwrap();
        std::fs::rename(&folder, temp.path().join("disconnected")).unwrap();
        controller.select_all();
        assert!(controller.save_for_close());
        assert_eq!(
            controller.store.load_folder_by_key(&key)["selected"],
            json!(["x.var"])
        );
        assert!(!folder.exists());
        let valid_store = controller.store.clone();
        let blocked = temp.path().join("unwritable-profile");
        std::fs::write(&blocked, b"not a directory").unwrap();
        controller.store = StateStore::new(blocked.clone());
        controller.set_language(Language::Korean);
        assert!(!controller.save_for_close());
        assert!(controller.last_save_error.is_some());
        controller.store = valid_store.clone();
        assert!(controller.save_for_close());
        assert!(controller.last_save_error.is_none());
        controller.store = StateStore::new(blocked);
        controller.set_language(Language::English);
        assert!(!controller.save_for_close());
        controller.store = valid_store.clone();
        controller.shutdown_without_saving();
        drop(controller);
        assert_eq!(valid_store.load_app()["language"], "ko");
    }
    #[test]
    fn restore_requires_available_target_and_readable_backup_but_delete_only_needs_backup() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let mut backups = archive::list_backups(&folder).unwrap();
        backups[0].current_unknown = true;
        assert!(controller.start_restore(backups.clone()).is_err());
        assert!(!controller.working);
        let mut unread = backups.clone();
        unread[0].current_unknown = false;
        unread[0].backup_fingerprint = None;
        assert!(controller.start_restore(unread).is_err());
        assert!(!controller.working);
        controller.start_delete_backups(backups).unwrap();
        finish(&mut controller);
        assert!(archive::list_backups(&folder).unwrap().is_empty());
        assert!(folder.join("x.var").exists());
    }
    #[test]
    fn wrong_folder_tasks_are_rejected() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        let mut tasks = controller.selected_tasks();
        tasks[0].path = temp.path().join("x.var");
        assert!(controller.start_repack(tasks).is_err());
        assert!(!controller.working);
    }
    #[test]
    fn failure_to_save_marker_prevents_worker_start() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        let blocked = temp.path().join("not-a-directory");
        std::fs::write(&blocked, b"file").unwrap();
        controller.store = StateStore::new(blocked);
        assert!(
            controller
                .start_repack(controller.selected_tasks())
                .is_err()
        );
        assert!(!controller.working);
        assert!(!folder.join("VARrecomp Backups/x.var.bak").exists());
    }
    #[test]
    fn future_app_schema_cannot_leave_a_false_interrupted_job() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        let future = br#"{"schema_version":100,"unknown":"untouched"}"#;
        std::fs::write(controller.store.app_path(), future).unwrap();
        assert!(
            controller
                .start_repack(controller.selected_tasks())
                .is_err()
        );
        assert!(!controller.working);
        assert!(controller.store.load_folder(&folder)["active_job"].is_null());
        assert_eq!(std::fs::read(controller.store.app_path()).unwrap(), future);
        assert!(!folder.join("VARrecomp Backups").exists());
    }
    #[test]
    fn new_job_and_folder_switch_blocked_during_work() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        assert!(
            controller
                .start_repack(controller.selected_tasks())
                .is_err()
        );
        assert!(controller.set_folder(&folder).is_err());
        finish(&mut controller);
    }
    #[test]
    fn poll_yields_after_event_budget() {
        let (_temp, mut controller, _) = fixture();
        let (sender, receiver) = mpsc::sync_channel(256);
        for index in 0..150 {
            sender.send(Event::Current(format!("{index}.var"))).unwrap();
        }
        controller.receiver = Some(receiver);
        assert!(controller.poll() <= 100);
        assert_ne!(controller.current_file, "149.var");
        controller.poll();
        assert_eq!(controller.current_file, "149.var");
    }
    #[test]
    fn unexpected_worker_disconnect_recovers_ui_state() {
        let (_temp, mut controller, _) = fixture();
        let (sender, receiver) = mpsc::sync_channel(1);
        drop(sender);
        controller.receiver = Some(receiver);
        controller.working = true;
        controller.job_kind = Some(JobKind::Calculate);
        controller.poll();
        assert!(!controller.working);
        assert!(controller.status.contains("1 failed"));
    }
    #[test]
    fn late_stop_does_not_erase_successful_result() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", true);
        let fp = controller.records["x.var"].fingerprint.clone();
        let (sender, receiver) = mpsc::sync_channel(4);
        sender
            .send(Event::Result(
                "x.var".into(),
                TaskResult::Calculated(Inspection {
                    unpacked_size: 8192,
                    output_size: fp.size,
                    fully_stored: true,
                    fingerprint: fp,
                }),
            ))
            .unwrap();
        sender
            .send(Event::Done {
                success: 1,
                skipped: 0,
                failed: 0,
                stopped: true,
                panic: None,
                calculation_elapsed: Some(Duration::from_secs(1)),
            })
            .unwrap();
        controller.receiver = Some(receiver);
        controller.working = true;
        controller.job_kind = Some(JobKind::Calculate);
        controller.total = 1;
        controller.active_remaining = VecDeque::from(["x.var".into()]);
        controller.poll();
        assert_eq!(controller.calculation_timing, CalculationTiming::default());
        assert_eq!(controller.records["x.var"].status, "Stored");
        assert!(controller.status.contains("1 succeeded"));
        assert!(controller.status.contains("stopped"));
    }
    #[test]
    fn failed_or_cancelled_repack_before_move_preserves_original_without_backup() {
        for cancelled in [false, true] {
            let (_temp, mut controller, folder) = fixture();
            add(&mut controller, &folder, "synthetic.var", false);
            let original = std::fs::read(folder.join("synthetic.var")).unwrap();
            assert!(!controller.records["synthetic.var"].backed_up);
            let tasks = controller
                .selected_tasks()
                .into_iter()
                .map(Task::File)
                .collect();
            let (sender, receiver) = mpsc::sync_channel(16);
            archive::with_test_hook(
                move |stage, _| {
                    if stage == "repack_flushed" {
                        if cancelled {
                            return Err(Cancelled.into());
                        }
                        anyhow::bail!("Synthetic failure before moving the original");
                    }
                    Ok(())
                },
                || {
                    run_worker(
                        Job {
                            kind: JobKind::Repack,
                            tasks,
                            preserve: true,
                            skip_backup: false,
                            clear_readonly: false,
                        },
                        progress::Progress::default(),
                        Arc::new(AtomicBool::new(false)),
                        sender,
                        Arc::new(|| {}),
                    );
                },
            );
            controller.receiver = Some(receiver);
            controller.working = true;
            controller.job_kind = Some(JobKind::Repack);
            controller.active_remaining = VecDeque::from(["synthetic.var".into()]);
            finish(&mut controller);
            assert!(!controller.records["synthetic.var"].backed_up);
            assert_eq!(controller.mascot_status, MascotStatus::Failed);
            if cancelled {
                assert!(controller.last_failure.is_none());
            } else {
                let info = controller.last_failure.as_ref().unwrap();
                assert_eq!(info.operation, JobKind::Repack);
                assert_eq!(info.name.as_deref(), Some("synthetic.var"));
                assert!(info.detail.contains("Synthetic failure"));
                assert_eq!(info.backup_exists, Some(false));
                assert_eq!(info.target_changed, Some(false));
                assert_eq!(info.os_code, None);
            }
            assert_eq!(
                controller.records["synthetic.var"].status,
                if cancelled { "Interrupted" } else { "Failed" }
            );
            assert_eq!(
                std::fs::read(folder.join("synthetic.var")).unwrap(),
                original
            );
            assert!(!folder.join("VARrecomp Backups/synthetic.var.bak").exists());
        }
    }
    #[test]
    fn history_and_state_survive_worker_failure() {
        let (temp, mut controller, folder) = fixture();
        std::fs::write(folder.join("bad.var"), b"not a zip").unwrap();
        archive(&folder.join("good.var"), false);
        controller.set_folder(&folder).unwrap();
        controller.select_all();
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        finish(&mut controller);
        let info = controller.last_failure.as_ref().unwrap();
        assert_eq!(info.operation, JobKind::Calculate);
        assert_eq!(info.stage, "inspect");
        assert_eq!(info.name.as_deref(), Some("bad.var"));
        assert!(!info.time.is_empty());
        assert_eq!(info.target_changed, Some(false));
        assert_eq!(info.backup_exists, None);
        assert_eq!(controller.records["good.var"].status, "Calculated");
        assert_eq!(controller.calculation_timing, CalculationTiming::default());
        let mut reopened = Controller::new(StateStore::new(temp.path().join("profile")), true);
        finish(&mut reopened);
        assert_eq!(reopened.records["bad.var"].status, "Failed");
        assert!(reopened.last_failure.is_none());
        assert!(reopened.history.iter().any(|h| h.tag == "error"));
    }
    #[test]
    fn window_size_and_date_formatting_handle_invalid_inputs() {
        assert_eq!(
            window_size(&json!({"window_size":[980,650]})),
            [980.0, 650.0]
        );
        assert_eq!(
            window_size(&json!({"window_size":[0,99999]})),
            [900.0, 2160.0]
        );
        assert_eq!(
            window_size(&json!({"window_size":["NaN","NaN"]})),
            [1180.0, 780.0]
        );
        assert_eq!(
            window_size(&json!({"window_size":[900, 580]})),
            [900.0, 600.0]
        );
        assert_eq!(window_position(&json!({"window_position":[4,"bad"]})), None);
        assert_eq!(format_datetime(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_datetime(-1_000_000_000), "1969-12-31 23:59:59 UTC");
        assert_eq!(format_size(1024), "1.00 KB");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_size(1 << 20), "1.00 MB");
        assert_eq!(format_size(1 << 30), "1.00 GB");
        assert_eq!(format_size(1 << 40), "1.00 TB");
        assert_eq!(change_percent(1, 0), 0.0);
    }
    #[test]
    fn unverified_repack_is_needs_review_not_success() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        let fingerprint = controller.records["x.var"].fingerprint.clone();
        controller.apply_result(
            "x.var",
            TaskResult::Repacked(
                RepackResult {
                    name: "x.var".into(),
                    old_size: 100,
                    new_size: 200,
                    unpacked_size: 8192,
                    backup_created: true,
                    skipped: false,
                    fingerprint,
                    verified: false,
                    warning: "Final identity could NOT be verified".into(),
                },
                None,
                Duration::from_secs(1),
            ),
        );
        assert_eq!(controller.records["x.var"].last_repack_ns, None);
        assert_eq!(controller.records["x.var"].status, "Needs review");
        assert_eq!(controller.records["x.var"].fully_stored, None);
        assert_eq!(controller.records["x.var"].unpacked_size, None);
        assert!(!controller.selected.contains("x.var"));
        assert_eq!(controller.review_count, 1);
        assert_eq!(controller.warning_count, 0);
        assert!(controller.history.iter().any(|h|h.message.contains("may already have been replaced")&&h.tag=="warning"));
        controller.job_kind = Some(JobKind::Repack);
        controller.begin_mascot_run();
        controller.handle_done(1, 0, 0, false, None);
        assert_eq!(controller.mascot_status, MascotStatus::Failed);
        assert!(controller.status.contains("0 succeeded"));
        assert!(controller.status.contains("1 need review"));
        assert_eq!(controller.history.back().unwrap().tag, "warning");
    }
    #[test]
    fn unverified_restore_adds_only_a_needs_review_record() {
        let (_temp, mut controller, folder) = fixture();
        let fingerprint = Fingerprint {
            size: 100,
            modified_ns: 1,
            changed_ns: 1,
            device: 1,
            inode: 1,
        };
        controller.selected.insert("missing.var".into());
        controller.apply_result(
            "missing.var",
            TaskResult::Restored(
                RestoreResult {
                    name: "missing.var".into(),
                    path: folder.join("missing.var"),
                    read_only: false,
                    size: 100,
                    fingerprint,
                    verified: false,
                    warning: "Identity read failed".into(),
                },
                None,
            ),
        );
        assert_eq!(controller.records["missing.var"].status, "Needs review");
        assert!(controller.restored_names.is_empty());
        assert_eq!(controller.records["missing.var"].change_percent, None);
        assert_eq!(controller.records["missing.var"].fully_stored, None);
        assert!(!controller.selected.contains("missing.var"));
        assert!(
            !controller
                .history
                .iter()
                .any(|h| h.tag == "success" && h.message.starts_with("Restored"))
        );
    }
    #[test]
    fn harmless_post_commit_warning_does_not_invalidate_verified_result() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "x.var", false);
        let fingerprint = controller.records["x.var"].fingerprint.clone();
        controller.apply_result(
            "x.var",
            TaskResult::Repacked(
                RepackResult {
                    name: "x.var".into(),
                    old_size: 100,
                    new_size: 200,
                    unpacked_size: 8192,
                    backup_created: true,
                    skipped: false,
                    fingerprint: fingerprint.clone(),
                    verified: true,
                    warning: "Synthetic cleanup warning".into(),
                },
                Some(42),
                Duration::from_secs(1),
            ),
        );
        assert_eq!(controller.records["x.var"].last_repack_ns, Some(42));
        assert_eq!(controller.records["x.var"].status, "Repacked");
        assert_eq!(controller.records["x.var"].unpacked_size, Some(8192));
        assert_eq!(controller.review_count, 0);
        assert_eq!(controller.warning_count, 1);
        assert!(controller.selected.contains("x.var"));
        controller.apply_result(
            "x.var",
            TaskResult::Restored(
                RestoreResult {
                    name: "x.var".into(),
                    path: folder.join("x.var"),
                    read_only: false,
                    size: 100,
                    fingerprint: fingerprint.clone(),
                    verified: true,
                    warning: "Synthetic cleanup warning".into(),
                },
                Some(fingerprint),
            ),
        );
        assert_eq!(controller.records["x.var"].last_repack_ns, Some(42));
        assert_eq!(controller.records["x.var"].status, "Restored");
        assert!(controller.restored_names.contains("x.var"));
        assert_eq!(controller.review_count, 0);
        assert_eq!(controller.warning_count, 2);
        assert_eq!(controller.records["x.var"].unpacked_size, None);
        controller.job_kind = Some(JobKind::Restore);
        controller.handle_done(2, 0, 0, false, None);
        assert!(controller.status.contains("2 succeeded"));
        assert!(
            controller
                .status
                .starts_with("Restore completed with warnings (2):")
        );
        assert_eq!(controller.history.back().unwrap().tag, "warning");
        controller.set_language(Language::Korean);
        assert!(
            controller
                .display_status()
                .starts_with("복구 완료 — 주의 사항 2개:")
        );
        controller
            .start_calculate(controller.selected_tasks())
            .unwrap();
        assert_eq!(controller.warning_count, 0);
        finish(&mut controller);
    }
    #[test]
    fn window_position_clamps_disconnected_monitor_to_primary() {
        let monitors = [[0.0, 0.0, 1920.0, 1080.0]];
        assert_eq!(
            clamp_window_position_pixels([4000.0, 2000.0], [1000.0, 700.0], &monitors),
            Some([912.0, 372.0])
        );
        assert_eq!(
            clamp_window_position_pixels([100.0, 150.0], [1000.0, 700.0], &monitors),
            Some([100.0, 150.0])
        );
        assert_eq!(
            clamp_window_position_pixels([-200.0, -200.0], [1000.0, 700.0], &monitors),
            Some([8.0, 8.0])
        );
    }
    #[test]
    fn window_position_preserves_negative_secondary_display() {
        let monitors = [[0.0, 0.0, 1920.0, 1080.0], [-1920.0, 0.0, 0.0, 1080.0]];
        assert_eq!(
            clamp_window_position_pixels([-1800.0, 100.0], [1000.0, 700.0], &monitors),
            Some([-1800.0, 100.0])
        );
    }
    #[test]
    fn window_position_invalid_inputs_do_not_reposition() {
        assert_eq!(
            clamp_window_position_pixels(
                [f32::NAN, 0.0],
                [100.0, 100.0],
                &[[0.0, 0.0, 1000.0, 1000.0]]
            ),
            None
        );
        assert_eq!(
            clamp_window_position_pixels([0.0, 0.0], [100.0, 100.0], &[]),
            None
        );
        assert_eq!(
            clamp_window_position_pixels([0.0, 0.0], [100.0, 100.0], &[[0.0, 0.0, 0.0, 0.0]]),
            None
        );
        assert_eq!(
            clamp_window_position_pixels(
                [0.0, 0.0],
                [5000.0, 5000.0],
                &[[0.0, 0.0, 1000.0, 1000.0]]
            ),
            Some([8.0, 8.0])
        );
    }

    #[test]
    fn idle_drop_does_not_create_or_save_state() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("unused-profile");
        let mut controller = Controller::new(StateStore::new(profile.clone()), false);
        controller.log("Unsaved in-memory message", "info");
        drop(controller);
        assert!(!profile.exists(), "Drop must not perform fresh persistence");
    }

    #[test]
    fn drop_releases_blocked_sender_and_joins_worker() {
        let temp = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(StateStore::new(temp.path().join("profile")), false);
        let (sender, receiver) = mpsc::sync_channel(0);
        let (started, started_rx) = mpsc::sync_channel(1);
        let finished = Arc::new(AtomicBool::new(false));
        let finished_worker = finished.clone();
        let stop = controller.stop.clone();
        controller.receiver = Some(receiver);
        controller.worker = Some(thread::spawn(move || {
            started.send(()).unwrap();
            assert!(sender.send(Event::Current("synthetic.var".into())).is_err());
            assert!(stop.load(Ordering::Relaxed));
            finished_worker.store(true, Ordering::Release);
        }));
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(controller);
        assert!(
            finished.load(Ordering::Acquire),
            "Drop must join, not detach, the worker"
        );
    }

    #[test]
    fn dropping_started_job_retains_interrupted_marker_and_no_worker() {
        let (temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "synthetic.var", false);
        let worker_lifetime = Arc::new(());
        let lifetime_in_wake = worker_lifetime.clone();
        controller.set_wake(Arc::new(move || {
            let _keep_alive = &lifetime_in_wake;
        }));
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        let state_path = controller.store.folder_path(&folder).unwrap();
        let durable = std::fs::read(&state_path).unwrap();
        drop(controller);
        assert_eq!(
            Arc::strong_count(&worker_lifetime),
            1,
            "Worker must release its wake callback before Drop returns"
        );
        assert_eq!(
            std::fs::read(&state_path).unwrap(),
            durable,
            "Drop must not clear the durable job marker"
        );
        let mut reopened = Controller::new(StateStore::new(temp.path().join("profile")), true);
        finish(&mut reopened);
        assert!(!reopened.working);
        assert_eq!(reopened.records["synthetic.var"].status, "Interrupted");
        assert!(std::fs::read_dir(&folder).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".varrecomp-")
        }));
    }

    #[test]
    fn gui_unwind_stops_started_job_without_fresh_persistence() {
        let (_temp, mut controller, folder) = fixture();
        add(&mut controller, &folder, "synthetic.var", false);
        let worker_lifetime = Arc::new(());
        let lifetime_in_wake = worker_lifetime.clone();
        controller.set_wake(Arc::new(move || {
            let _keep_alive = &lifetime_in_wake;
        }));
        controller
            .start_repack(controller.selected_tasks())
            .unwrap();
        let state_path = controller.store.folder_path(&folder).unwrap();
        let durable = std::fs::read(&state_path).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _controller = controller;
            panic!("synthetic GUI panic");
        }));
        assert!(result.is_err());
        assert_eq!(Arc::strong_count(&worker_lifetime), 1);
        assert_eq!(std::fs::read(&state_path).unwrap(), durable);
        assert!(crate::state::load_json(&state_path)["active_job"].is_object());
    }

    #[test]
    fn drop_does_not_repanic_when_worker_has_panicked() {
        let temp = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(StateStore::new(temp.path().join("profile")), false);
        controller.worker = Some(thread::spawn(|| panic!("synthetic worker panic")));
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(controller)));
        assert!(result.is_ok());
    }
}
