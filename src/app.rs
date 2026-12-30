//! Single-window UI. Archive mutations remain in the worker/service layer.
mod activity;
pub mod controller;
mod diagnostics;
mod lists;
mod results;
mod settings;
mod sorting;
use lists::{Choice, Filter, date_cell, middle, right_cell};
use sorting::SortAction;
mod disk;
mod help;
pub mod i18n;
mod mascot;
mod theme;

use crate::{archive, model::BackupRecord, platform, state::StateStore};
use controller::{Controller, JobKind, format_size};
use eframe::egui::{self, RichText};
use egui_extras::{Column, TableBuilder};
use i18n::Language;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
pub use theme::Theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Page {
    #[default]
    Files,
    Backups,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackupState {
    Unread,
    Loaded,
    Cancelled,
    Failed,
}

enum Confirmation {
    Restore { tasks: Vec<BackupRecord> },
    DeleteLocalData,
    Close,
}

struct Notice {
    en: String,
    ko: String,
    details: String,
    error: bool,
}
struct BackupLoad {
    folder: PathBuf,
    receiver: Receiver<Result<(Vec<BackupRecord>, bool), String>>,
    stop: Arc<AtomicBool>,
}
impl Drop for BackupLoad {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub struct App {
    pub controller: Controller,
    #[cfg(feature = "synthetic-fixtures")]
    palette_preview: bool,
    owner_hwnd: Option<isize>,
    page: Page,
    settings_open: bool,
    backup_folder_exists: bool,
    observed_folder: Option<PathBuf>,
    backups: Vec<BackupRecord>,
    backup_selected: BTreeSet<String>,
    backup_load: Option<BackupLoad>,
    backup_read_workers: Vec<thread::JoinHandle<()>>,
    backup_state: BackupState,
    backup_scroll_top: bool,
    backups_stale: bool,
    backup_sort: &'static str,
    backup_reverse: bool,
    backup_priority: Option<String>,
    confirmation: Option<Confirmation>,
    copied_at: Option<Instant>,
    notice: Option<Notice>,
    anchor: Option<String>,
    cursor: Option<String>,
    scroll_to: Option<usize>,
    type_prefix: String,
    ime_preedit: String,
    type_deadline: Instant,
    close_when_idle: bool,
    exit_authorized: bool,
    reset_error: Option<crate::state::ResetError>,
    save_prompt: bool,
    help_view: help::View,
    was_working: bool,
    progress_row_visible: bool,
    mascot: mascot::Mascot,
    activity: activity::Activity,
    files_view: Filter,
    previous_view: Option<lists::PreviousView>,
    backups_view: Filter,
    backup_revision: u64,
    backup_anchor: Option<String>,
    show_issues: bool,
    welcome_icon: Option<egui::TextureHandle>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, store: StateStore) -> Self {
        Self::create(cc, store, true)
    }
    pub fn isolated(cc: &eframe::CreationContext<'_>, store: StateStore) -> Self {
        Self::create(cc, store, false)
    }
    /// Automated screenshots only: the caller supplies an isolated synthetic profile.
    /// Selecting a preview never starts repacking or restoration.
    pub fn configure_preview(&mut self, language: Language, page: &str) {
        self.controller.set_language(language);
        match page {
            #[cfg(feature = "synthetic-fixtures")]
            "palette" | "settings" => {
                self.settings_open = page == "settings";
                self.palette_preview = true;
                self.page = Page::Files;
                self.controller.preview_disk_space(platform::DiskSpace {
                    total: 512 << 30,
                    available: 208 << 30,
                });
            }
            #[cfg(feature = "synthetic-fixtures")]
            "reset-confirm" => {
                self.settings_open = true;
                self.confirmation = Some(Confirmation::DeleteLocalData);
            }
            #[cfg(feature = "synthetic-fixtures")]
            "resetlog" | "resetpartial" => {
                use crate::state::{ResetError, ResetIssue, ResetStage, ResetTarget};
                self.exit_authorized = true;
                self.controller.shutdown_without_saving();
                self.reset_error = Some(if page == "resetlog" {
                    ResetError {
                        stage: ResetStage::Check,
                        target: ResetTarget::Log("diagnostic-rust.log"),
                        issue: ResetIssue::Unsupported,
                    }
                } else {
                    ResetError {
                        stage: ResetStage::Delete { done: 2, total: 5 },
                        target: ResetTarget::Settings("app_state.json"),
                        issue: ResetIssue::Access(std::io::ErrorKind::PermissionDenied.into()),
                    }
                });
            }
            #[cfg(feature = "synthetic-fixtures")]
            "skip-on" => self.controller.set_skip_backup(true),
            #[cfg(feature = "synthetic-fixtures")]
            "dash" | "queue" | "flex" | "calculating" => {
                let c = &mut self.controller;
                c.total = c.sorted_names.len();
                c.completed = c.total.saturating_sub(1);
                c.current_file = c.sorted_names.first().cloned().unwrap_or_default();
                c.progress.reset();
                let _sink = c.progress.install();
                if page != "calculating" {
                    c.preview_repack(page == "queue");
                    self.mascot.preview(page);
                    crate::progress::begin("repack", 100);
                } else {
                    c.job_kind = Some(JobKind::Calculate);
                    crate::progress::begin("inspect", 100);
                }
                crate::progress::advance(42);
            }
            "files-category" => {
                self.page = Page::Files;
                self.controller.sort_by("status");
                self.controller.sort_by("status");
            }
            "files-date" => {
                self.page = Page::Files;
                self.controller.sort_by("modified");
            }
            #[cfg(feature = "synthetic-fixtures")]
            "blocked" => self.controller.preview_vam_block(),
            #[cfg(feature = "synthetic-fixtures")]
            "loading" => self.controller.preview_folder_load(),
            "search" => self.files_view.query = "Creator".into(),
            #[cfg(feature = "synthetic-fixtures")]
            "no-match" => {
                self.page = Page::Files;
                self.files_view.query = "Missing.Package.1".into();
            }
            #[cfg(feature = "synthetic-fixtures")]
            "restore-top" => {
                self.page = Page::Files;
                assert_eq!(self.controller.restored_names.len(), 2);
                assert!(self.previous_view.is_none() && !self.files_view.active());
            }
            #[cfg(feature = "synthetic-fixtures")]
            "restored" => {
                assert_eq!(self.controller.restored_names.len(), 2);
                self.show_restored_files();
                assert_eq!(self.files_view.count(self.controller.sorted_names.len()), 2);
            }
            "issues" => self.show_issues = true,
            "licenses" | "terms" => {
                self.page = Page::Help;
                self.help_view.tab = help::Tab::About;
                self.help_view.document = Some(if page == "terms" {
                    help::Document::License
                } else {
                    help::Document::Notices
                });
            }
            "help" | "overview" | "manual" | "about" | "changelog" => {
                self.page = Page::Help;
                self.help_view.tab = match page {
                    "manual" => help::Tab::Manual,
                    "overview" => help::Tab::Overview,
                    "changelog" => help::Tab::Changelog,
                    "about" => help::Tab::About,
                    _ => help::Tab::Start,
                };
            }
            "activity" => {
                self.page = Page::Files;
                self.controller.activity_open = true;
                self.controller.activity_height = 135.0;
            }
            "backups" | "backups-category" | "restore-confirm" | "restore-result"
            | "backup-no-match" => {
                self.page = Page::Backups;
                self.backups_stale = false;
                if let Some(folder) = &self.controller.folder {
                    self.backup_folder_exists = folder.join(archive::BACKUP_FOLDER_NAME).is_dir();
                    let result = archive::list_backups(folder).map_err(|e| e.to_string());
                    self.apply_backup_result(result);
                    if matches!(
                        page,
                        "backups-category" | "restore-confirm" | "restore-result"
                    ) {
                        self.backup_selected = self
                            .backups
                            .iter()
                            .filter(|b| b.restorable())
                            .map(|b| b.name.clone())
                            .collect();
                    }
                    self.sort_backups();
                }
                if page == "backups-category" {
                    self.sort_backup_by("current");
                }
                if page == "backup-no-match" {
                    self.backups_view.query = "Missing.Package.1".into();
                }
                if page == "restore-confirm" {
                    self.prepare_restore();
                }
            }
            "diagnostic" => {
                self.page = Page::Files;
                self.controller.activity_open = true;
                self.controller.log_localized(
                    "Could not open a file (os error 32).",
                    "다른 프로그램이 파일을 사용 중입니다 (os error 32).",
                    "error",
                );
            }
            #[cfg(feature = "synthetic-fixtures")]
            "space" => {
                self.page = Page::Files;
                self.controller.preview_disk_space(platform::DiskSpace {
                    total: 512 * 1024,
                    available: 32 * 1024,
                });
            }
            _ => self.page = Page::Files,
        }
    }
    fn create(cc: &eframe::CreationContext<'_>, store: StateStore, load_last: bool) -> Self {
        configure_visuals(&cc.egui_ctx);
        let mut app = Self::from_controller(Controller::new(store, load_last));
        theme::apply(&cc.egui_ctx, app.controller.theme);
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            app.owner_hwnd = cc
                .window_handle()
                .ok()
                .and_then(|handle| match handle.as_raw() {
                    RawWindowHandle::Win32(window) => Some(window.hwnd.get()),
                    _ => None,
                });
        }
        let context = cc.egui_ctx.clone();
        app.controller
            .set_wake(Arc::new(move || context.request_repaint()));
        app
    }
    fn from_controller(controller: Controller) -> Self {
        Self {
            observed_folder: controller.folder.clone(),
            controller,
            #[cfg(feature = "synthetic-fixtures")]
            palette_preview: false,
            owner_hwnd: None,
            page: Page::Files,
            settings_open: false,
            backup_folder_exists: false,
            backups: vec![],
            backup_selected: BTreeSet::new(),
            backup_load: None,
            backup_read_workers: Vec::new(),
            backup_state: BackupState::Unread,
            backup_scroll_top: false,
            backups_stale: true,
            backup_sort: "name",
            backup_reverse: false,
            backup_priority: None,
            confirmation: None,
            copied_at: None,
            notice: None,
            anchor: None,
            cursor: None,
            scroll_to: None,
            type_prefix: String::new(),
            ime_preedit: String::new(),
            type_deadline: Instant::now(),
            close_when_idle: false,
            exit_authorized: false,
            reset_error: None,
            save_prompt: false,
            help_view: help::View::default(),
            was_working: false,
            progress_row_visible: false,
            mascot: mascot::Mascot::default(),
            activity: activity::Activity::default(),
            files_view: Filter::default(),
            previous_view: None,
            backups_view: Filter::default(),
            backup_revision: 0,
            backup_anchor: None,
            show_issues: false,
            welcome_icon: None,
        }
    }
    fn blocked(&self) -> bool {
        self.confirmation.is_some()
            || self.show_issues
            || self.notice.is_some()
            || !self.controller.blocked_files.is_empty()
            || self.save_prompt
            || self.close_when_idle
    }
    fn busy(&self) -> bool {
        self.controller.working || self.controller.loading_folder || self.backup_load.is_some()
    }
    fn writable(&self) -> bool {
        self.controller.app_read_error.is_none() && !self.controller.backup_names_unknown
    }
    fn write_hint(&self) -> &'static str {
        let l = self.controller.language;
        if self.controller.move_blocked {
            l.pick(
                "Check the interrupted move and restart VARrecomp.",
                "중단된 파일 이동을 확인하고 앱을 다시 실행하세요.",
            )
        } else if self.controller.app_read_error.is_some() {
            l.pick(
                "Settings could not be read. Check access and restart VARrecomp.",
                "설정을 읽지 못했습니다. 접근 권한을 확인한 후 앱을 다시 시작하세요.",
            )
        } else {
            l.pick(
                "Check backup folder access, then refresh the list.",
                "백업 폴더 접근 권한을 확인하고 목록을 새로 고치세요.",
            )
        }
    }
    fn error(&mut self, en: &str, ko: &str, details: impl std::fmt::Display) {
        let details = details.to_string();
        self.controller.log_localized(
            format!("{en}\n{details}"),
            format!("{ko}\n{details}"),
            "error",
        );
        self.notice = Some(Notice {
            en: en.into(),
            ko: ko.into(),
            details,
            error: true,
        });
    }
    fn accept_folder_choice(&mut self, result: anyhow::Result<Option<PathBuf>>) {
        match result {
            Ok(Some(path)) => self.select_folder(&path),
            Ok(None) => {} // Native Cancel changes neither the view nor its pending scroll.
            Err(e) => self.error(
                "Could not open the folder picker.",
                "폴더 선택 창을 열지 못했습니다.",
                format!("{e:#}"),
            ),
        }
    }
    fn select_folder(&mut self, path: &Path) {
        // Changing folders persists the outgoing folder's selection.
        if self.previous_view.is_some() && self.controller.folder.as_deref() != Some(path) {
            self.return_to_files();
        }
        if let Err(error) = self.controller.begin_folder_load(path) {
            self.error(
                "Could not load the folder.",
                "폴더를 불러오지 못했습니다.",
                format!("{error:#}"),
            );
        }
    }
    fn refresh_backups(&mut self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        let Some(folder) = self.controller.folder.clone() else {
            return;
        };
        self.backup_read_workers
            .retain(|worker| !worker.is_finished());
        if self.backup_read_workers.len() >= 4 {
            self.backup_state = BackupState::Failed;
            self.backups_stale = false;
            self.error(
                "Earlier backup reads are still waiting for the drive. Try again after the drive responds.",
                "이전 백업 읽기가 아직 드라이브 응답을 기다리고 있습니다. 드라이브가 응답한 뒤 다시 시도하세요.",
                "",
            );
            return;
        }
        let worker_folder = folder.clone();
        let context = ctx.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        match thread::Builder::new()
            .name("varrecomp-backup-list".into())
            .spawn(move || {
                let result = archive::list_backups_cancellable(&worker_folder, &worker_stop)
                    .map(|rows| {
                        (
                            rows,
                            worker_folder.join(archive::BACKUP_FOLDER_NAME).is_dir(),
                        )
                    })
                    .map_err(|error| format!("{error:#}"));
                let _ = sender.send(result);
                context.request_repaint();
            }) {
            Ok(worker) => {
                self.backup_read_workers.push(worker);
                self.backup_load = Some(BackupLoad {
                    folder,
                    receiver,
                    stop,
                });
                self.backups_stale = false;
            }
            Err(error) => {
                self.backup_state = BackupState::Failed;
                self.backups_stale = false;
                self.error("Could not read backups.", "백업을 읽지 못했습니다.", error);
            }
        }
    }
    fn poll_backups(&mut self) {
        let Some(load) = &self.backup_load else {
            return;
        };
        let result = match load.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Backup listing stopped unexpectedly.".into()),
        };
        let folder = self.backup_load.take().expect("load exists").folder.clone();
        if self.controller.folder.as_ref() != Some(&folder) {
            self.backups_stale = true;
            return;
        }
        let result = result.map(|(rows, exists)| {
            self.backup_folder_exists = exists;
            rows
        });
        self.apply_backup_result(result);
    }
    fn apply_backup_result(&mut self, result: Result<Vec<BackupRecord>, String>) {
        match result {
            Ok(mut backups) => {
                self.controller.fill_backup_dates(&mut backups);
                // Selection tracks the backup, not the VAR. Restore always shows
                // the current target in its own confirmation step.
                if !self.backup_selected.is_empty() {
                    let previous: BTreeMap<_, _> = self
                        .backups
                        .iter()
                        .filter(|b| self.backup_selected.contains(&b.name))
                        .map(|b| (b.name.as_str(), b))
                        .collect();
                    self.backup_selected = backups
                        .iter()
                        .filter(|b| {
                            b.selectable()
                                && previous.get(b.name.as_str()).is_some_and(|old| {
                                    old.backup_path == b.backup_path
                                        && old.backup_fingerprint == b.backup_fingerprint
                                })
                        })
                        .map(|b| b.name.clone())
                        .collect();
                }
                self.controller.sync_backup_presence(&backups);
                self.backups = backups;
                self.sort_backups();
                self.backup_state = BackupState::Loaded;
            }
            Err(error) => {
                self.backup_state = BackupState::Failed;
                self.error(
                    "Could not read backups. The previous list was kept.",
                    "백업을 읽지 못했습니다. 기존 목록은 유지됩니다.",
                    error,
                );
            }
        }
    }
    fn stop_current_operation(&mut self) {
        if self.controller.working {
            self.controller.request_stop();
        } else {
            if self.controller.cancel_folder_load() && self.page == Page::Backups {
                // Do not restart a cancelled read in the same view.
                self.backups_stale = false;
                self.backup_state = BackupState::Cancelled;
            }
            if self.backup_load.take().is_some() {
                self.backups_stale = false;
                self.backup_state = BackupState::Cancelled;
                self.controller.log_localized(
                    "Backup reading cancelled. The previous list was kept.",
                    "백업 읽기를 취소했습니다. 기존 목록을 유지했습니다.",
                    "info",
                );
            }
        }
    }
    fn folder_hint(&self) -> &'static str {
        let l = self.controller.language;
        if self.page == Page::Backups {
            l.pick("Choose the VAR folder (usually AddonPackages), not VARrecomp Backups. Backups are read from its subfolder.",
                "VARrecomp Backups가 아닌 VAR 폴더(보통 AddonPackages)를 선택하세요. 그 안의 백업 폴더를 읽습니다.")
        } else {
            l.pick("Choose the folder containing .var files, usually VaM’s AddonPackages. Subfolders are not scanned.",
                ".var 파일이 있는 폴더를 선택하세요. 일반적으로 VaM 설치 폴더 안의 AddonPackages입니다. 하위 폴더는 검색하지 않습니다.")
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let l = self.controller.language;
        theme::panel(ui, false);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!self.blocked(), |ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                for (page, en, ko) in [
                    (Page::Files, "Files", "파일 목록"),
                    (Page::Backups, "Backup / Restore", "백업·복구"),
                    (Page::Help, "Help", "도움말"),
                ] {
                    let selected = !self.settings_open && self.page == page;
                    if theme::tab(ui, page, selected, l.pick(en, ko)).clicked() && !selected {
                        self.settings_open = false;
                        self.page = page;
                        self.type_prefix.clear();
                        if page == Page::Backups
                            && matches!(
                                self.backup_state,
                                BackupState::Failed | BackupState::Cancelled
                            )
                        {
                            self.backups_stale = true;
                        }
                    }
                }
            });
            let enabled = !self.busy() && !self.blocked();
            if !self.settings_open && self.page != Page::Help && !self.welcome() {
                ui.separator();
                if ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(l.pick("Choose VAR folder…", "VAR 폴더 선택…")),
                    )
                    .on_hover_text(self.folder_hint())
                    .on_disabled_hover_text(l.pick(
                        "Finish or cancel the current operation first.",
                        "현재 작업이 끝나거나 취소된 후 폴더를 변경할 수 있습니다.",
                    ))
                    .clicked()
                {
                    self.accept_folder_choice(platform::pick_package_folder(
                        self.owner_hwnd,
                        self.controller.folder.as_deref(),
                    ));
                }
                if self.page == Page::Files
                    && self.previous_view.is_some()
                    && ui
                        .add_enabled(
                            enabled,
                            egui::Button::new(
                                l.pick("Back to all files", "전체 목록으로 돌아가기"),
                            ),
                        )
                        .on_hover_text(l.pick(
                            "Restore the previous search, sort and checked files.",
                            "이전 검색어와 정렬, 체크한 파일을 복원합니다.",
                        ))
                        .on_disabled_hover_text(l.pick(
                            "Wait for the current operation to finish.",
                            "진행 중인 작업이 끝나면 돌아갈 수 있습니다.",
                        ))
                        .clicked()
                {
                    self.return_to_files();
                }
                let available = ui.available_width() - 128.;
                if available > 80. {
                    ui.allocate_ui_with_layout(
                        egui::vec2(available.min(302.), 25.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add_enabled_ui(enabled, |ui| {
                                if self.page == Page::Backups {
                                    if self.backups_view.field(ui, l, "backup-search") {
                                        self.backup_scroll_top = true;
                                    }
                                } else if self.files_view.field(ui, l, "file-search") {
                                    self.scroll_to = Some(0);
                                }
                            });
                        },
                    );
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(72.0, 28.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if let Some(next) = theme::language_switch(ui, l) {
                            self.controller.set_language(next);
                        }
                    },
                );
                if settings::gear(ui, l, self.settings_open, !self.blocked()).clicked() {
                    self.settings_open = !self.settings_open;
                    self.type_prefix.clear();
                    self.ime_preedit.clear();
                    ui.ctx().request_discard("settings toggled");
                }
            });
        });
        if !self.settings_open && self.page != Page::Help && !self.welcome() {
            self.folder_row(ui, false);
        }
    }
    fn folder_row(&mut self, ui: &mut egui::Ui, backup: bool) {
        let colors = theme::palette(ui);
        let l = self.controller.language;
        let pending = self
            .controller
            .folder_progress()
            .map(|(path, _)| path.to_owned());
        let folder = self
            .controller
            .folder
            .as_ref()
            .filter(|_| pending.is_none())
            .map(|p| {
                if backup {
                    p.join(archive::BACKUP_FOLDER_NAME)
                } else {
                    p.clone()
                }
            });
        let text = pending
            .as_deref()
            .or(folder.as_deref())
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| l.pick("No folder selected", "선택한 폴더 없음").to_owned());
        // Display only: never pass this illustrative path to the filesystem.
        #[cfg(feature = "synthetic-fixtures")]
        let text = if self.palette_preview {
            r"D:\VaM\AddonPackages".to_owned()
        } else {
            text
        };
        let can_open = folder.is_some() && (!backup || self.backup_folder_exists);
        ui.horizontal(|ui| {
            ui.strong(if backup {
                l.pick("Backup folder", "백업 폴더")
            } else {
                l.pick("VAR folder", "VAR 폴더")
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        folder.is_some(),
                        egui::Button::new(l.pick("Copy path", "경로 복사")).small(),
                    )
                    .on_hover_text(l.pick(
                        "Copy this folder path to the clipboard.",
                        "이 폴더의 경로를 클립보드에 복사합니다.",
                    ))
                    .on_disabled_hover_text(l.pick(
                        "Choose a VAR folder and wait for it to load.",
                        "VAR 폴더를 선택하고 읽기가 끝날 때까지 기다리세요.",
                    ))
                    .clicked()
                {
                    ui.ctx().copy_text(text.clone());
                }
                if ui
                    .add_enabled(
                        can_open,
                        egui::Button::new(l.pick("Open folder", "폴더 열기")).small(),
                    )
                    .on_hover_text(l.pick(
                        "Open this folder in File Explorer.",
                        "Windows 파일 탐색기에서 이 폴더를 엽니다.",
                    ))
                    .on_disabled_hover_text(
                        l.pick("Folder not available", "열 수 있는 폴더가 없습니다."),
                    )
                    .clicked()
                    && let Some(path) = folder
                    && let Err(error) = platform::open_folder(&path)
                {
                    self.error(
                        "Could not open the folder. Refresh the list.",
                        "폴더를 열지 못했습니다. 목록을 새로 고치세요.",
                        format!("{error:#}"),
                    );
                }
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 18.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        let short = middle(ui, &text, ui.available_width() - 4.);
                        ui.add(
                            egui::Label::new(RichText::new(short).color(if pending.is_some() {
                                colors.accent
                            } else {
                                colors.muted
                            }))
                            .truncate(),
                        )
                        .on_hover_text(&text);
                    },
                );
            });
        });
    }
    fn file_actions(&mut self, ui: &mut egui::Ui) {
        let l = self.controller.language;
        ui.horizontal(|ui| {
            ui.set_min_height(30.0);
            let unavailable = if self.busy() {
                Some(l.pick("Finish or cancel the current operation first.", "진행 중인 작업을 마치거나 취소하세요."))
            } else if self.controller.selected.is_empty() {
                Some(l.pick("Check the VAR files to process.", "작업할 VAR 파일을 체크하세요."))
            } else if self.filtered_counts(false).2 != 0 {
                Some(l.pick("Clear the search or the hidden selection first.", "검색을 지우거나 선택 메뉴에서 숨겨진 선택을 해제하세요."))
            } else { None };
            let ready = unavailable.is_none();
            let kind = self.controller.job_kind;
            let calculating =
                (kind == Some(JobKind::Calculate)).then_some(l.pick("Calculating", "계산 중"));
            let repacking = (kind == Some(JobKind::Repack)).then(|| {
                if self.controller.current_file.is_empty() && self.controller.completed == 0 {
                    l.pick("Checking", "확인 중")
                } else {
                    l.pick("Repacking", "재압축 중")
                }
            });
            if theme::job_button(
                ui,
                ready,
                false,
                l.pick("Calculate selected", "선택 항목 계산"),
                calculating,
            )
            .on_hover_text(l.pick("Estimate repacked size and change without modifying VAR files.", "파일을 변경하지 않고 재압축 후 예상 크기와 증감률을 계산합니다."))
            .on_disabled_hover_text(unavailable.unwrap_or_default())
            .clicked()
                && let Err(error) = self
                    .controller
                    .start_calculate(self.controller.selected_tasks())
            {
                self.error(
                    "Calculation could not start.",
                    "계산을 시작하지 못했습니다.",
                    format!("{error:#}"),
                );
            }
            let help = if self.controller.skip_backup {
                l.pick(
                    "Repack without compression. No new backups. Existing backups are kept.",
                    "무압축 방식으로 다시 저장합니다. 새 백업은 만들지 않으며 기존 백업은 유지합니다.",
                )
            } else {
                l.pick(
                    "Repack without compression. Keep the first backup and skip uncompressed packages.",
                    "무압축 방식으로 다시 저장합니다. 최초 백업은 유지하고 이미 무압축인 파일은 건너뜁니다.",
                )
            };
            if theme::job_button(
                ui,
                ready && !self.busy() && self.writable(),
                true,
                l.pick("Repack selected", "선택 항목 재압축"),
                repacking,
            )
            .on_hover_text(help)
            .on_disabled_hover_text(unavailable.unwrap_or_else(|| self.write_hint()))
            .clicked()
                && let Err(error) = self
                    .controller
                    .start_repack(self.controller.selected_tasks())
            {
                self.error(
                    "The operation could not start.",
                    "작업을 시작하지 못했습니다.",
                    format!("{error:#}"),
                );
            }
            ui.separator();
            self.repack_options(ui);
        });
        ui.horizontal(|ui| {
            ui.set_min_height(27.);
            self.refresh_button(ui, false);
            self.selection_menu(
                ui,
                false,
                !self.busy() && !self.controller.records.is_empty(),
            );
            let count = self.files_view.count(self.controller.sorted_names.len());
            disk::selection(
                ui,
                &self.controller,
                count,
                self.filtered_counts(false).2,
                self.files_view.active(),
            );
        });
        disk::show(ui, &self.controller);
    }

    fn repack_options(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui);
        let l = self.controller.language;
        let enabled = !self.busy();
        let locked = l.pick(
            "Wait for the current operation to finish before changing this option.",
            "작업이 끝나면 이 설정을 변경할 수 있습니다.",
        );
        let preserve = egui::Checkbox::new(
            &mut self.controller.preserve_modified_time,
            l.pick("Preserve modified date", "수정 날짜 유지"),
        );
        let hint = l.pick(
            "Keep Date modified as shown in File Explorer. Changing it may move the package in VaM’s New To Old order. Last repack is tracked separately.",
            "Windows 파일 탐색기의 ‘수정한 날짜’를 유지합니다. 이 날짜가 바뀌면 VaM의 New To Old 정렬에서 순서가 달라질 수 있습니다. 최근 재압축 날짜는 별도로 기록합니다.",
        );
        if ui
            .add_enabled(enabled, preserve)
            .on_hover_text(hint)
            .on_disabled_hover_text(locked)
            .changed()
        {
            self.controller.mark_dirty();
        }
        let mut clear = self.controller.clear_readonly;
        if ui
            .add_enabled(
                enabled,
                egui::Checkbox::new(&mut clear, l.pick("Auto-clear read-only", "읽기 전용 자동 해제")),
            )
            .on_hover_text(l.pick(
                "Repack read-only files. Leave off to skip them. Only the replacement becomes writable.",
                "읽기 전용 VAR도 재압축합니다. 끄면 해당 파일은 건너뜁니다. 교체에 성공한 파일만 쓰기 가능해집니다.",
            ))
            .on_disabled_hover_text(locked)
            .changed()
        {
            self.controller.set_clear_readonly(clear);
        }
        let mut backup = !self.controller.skip_backup;
        let label = RichText::new(l.pick("Create backup", "백업 생성")).color(if backup {
            colors.text
        } else {
            colors.error
        });
        let warning = l.pick(
            "No new backup. Existing backups are kept. Without an existing backup, this app cannot restore the original after repacking.",
            "새 백업을 만들지 않습니다. 기존 백업은 유지되며, 백업이 없는 파일은 재압축 후 이 앱에서 원본으로 복구할 수 없습니다.",
        );
        let hint = if backup {
            l.pick(
                "After verification, move the original to .var.bak. Existing backups are never overwritten.",
                "재압축 결과를 검증한 뒤 원본을 .var.bak으로 옮깁니다. 기존 백업은 덮어쓰지 않습니다.",
            )
        } else {
            warning
        };
        if ui
            .add_enabled(enabled, egui::Checkbox::new(&mut backup, label))
            .on_hover_text(hint)
            .on_disabled_hover_text(locked)
            .changed()
        {
            self.controller.set_skip_backup(!backup);
            ui.ctx().request_repaint();
        }
        // Keep the row width and all hit targets fixed when toggling the warning.
        let (r, icon) = ui.allocate_exact_size(egui::vec2(14., 14.), egui::Sense::hover());
        if backup {
            return;
        }
        icon.on_hover_text(warning);
        ui.painter().add(egui::Shape::convex_polygon(
            vec![r.center_top(), r.left_bottom(), r.right_bottom()],
            colors.error,
            egui::Stroke::NONE,
        ));
        ui.painter().text(
            r.center() + egui::vec2(0., 1.5),
            egui::Align2::CENTER_CENTER,
            "!",
            egui::FontId::proportional(11.),
            colors.input,
        );
    }
    fn file_table(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui);
        let l = self.controller.language;
        let mut clicked = None;
        let mut checked = None;
        let mut all = None;
        let mut sort = None;
        let idle = !self.busy() && !self.blocked();
        let (eligible, selected_visible, _) = self.filtered_counts(false);
        let view = &self.files_view;
        let names = &self.controller.sorted_names;
        let records = &self.controller.records;
        let selected = &self.controller.selected;
        let scroll_to = self.scroll_to.take();
        responsive_table(ui, "files-horizontal", |ui| {
            let reset = table_width_changed(ui, "files-width");
            let tight = ui.available_width() < 860.;
            let height = (ui.available_height() - 28.0).max(0.0);
            let mut table = TableBuilder::new(ui)
                .id_salt("package-table-checkboxes")
                .striped(true)
                .resizable(true)
                .sense(egui::Sense::click())
                .min_scrolled_height(height)
                .max_scroll_height(height)
                .column(Column::exact(26.0))
                .column(filename_column(105.0))
                .column(Column::initial(if tight { 76. } else { 83. }).at_least(62.0))
                .column(Column::initial(if tight { 76. } else { 83. }).at_least(62.0))
                .column(Column::initial(71.0).at_least(50.0))
                .column(Column::initial(if tight { 61. } else { 69. }).at_least(50.0))
                .column(Column::initial(if tight { 96. } else { 108. }).at_least(72.0))
                .column(Column::initial(if tight { 89. } else { 110. }).at_least(79.0))
                .column(Column::initial(if tight { 91. } else { 125. }).at_least(81.0));
            if reset {
                table.reset();
            }
            if let Some(row) = scroll_to {
                table = if row == 0 {
                    table.vertical_scroll_offset(0.0)
                } else {
                    table.scroll_to_row(row, None)
                };
            }
            table
                .header(26.0, |mut header| {
                    header.col(|ui| {
                        all = selection_checkbox(ui, selected_visible, eligible, idle, l);
                    });
                    for (key, en, ko) in [
                        ("name", "Filename", "파일명"),
                        ("size", "Size", "현재 크기"),
                        ("unpacked", "Est. size", "예상 크기"),
                        ("change", "Change", "증감률"),
                        ("backup", "Backup", "백업"),
                        ("status", "State", "상태"),
                        ("modified", if tight{"Modified"}else{"Date modified"}, "수정한 날짜"),
                        ("repacked", "Last repack", if tight{"재압축 날짜"}else{"최근 재압축 날짜"}),
                    ] {
                        header.col(|ui| {
                            let mark = if self.controller.sort_column != key {
                                ""
                            } else if matches!(key, "backup" | "status") {
                                "↻"
                            } else if self.controller.sort_reverse {
                                "↓"
                            } else {
                                "↑"
                            };
                            let response = sort_header(ui, l.pick(en, ko), mark);
                            let response = match key {
                                "name" => response.on_hover_text(l.pick("VAR filename. Hover over a shortened name to see it in full.", "VAR 파일명입니다. 줄인 파일명 위에 마우스를 올리면 전체 이름을 볼 수 있습니다.")),
                                "size" => response.on_hover_text(l.pick("Current size of the VAR on disk, excluding its backup.", "현재 VAR 파일의 크기입니다. 백업 크기는 포함하지 않습니다.")),
                                "status" => response.on_hover_text(l.pick("Latest result or access issue. Hover over the status for details.", "최근 작업 결과 또는 접근 문제입니다. 상태에 마우스를 올리면 세부 내용을 볼 수 있습니다.")),
                                "unpacked" => response.on_hover_text(l.pick("Estimated VAR size after repacking, including ZIP headers. Calculate selected to update.", "ZIP 헤더를 포함한 재압축 후 예상 VAR 크기입니다. 선택 항목 계산으로 갱신합니다.")),
                                "change" => response.on_hover_text(l.pick("Estimated file size change, not loading speed.", "로딩 속도가 아닌 예상 파일 크기 증감률입니다.")),
                                "backup" => response.on_hover_text(l.pick("Shows whether a backup exists. An existing backup is never replaced.", "백업 파일의 존재 여부입니다. 기존 백업은 덮어쓰지 않습니다.")),
                                "modified" => response.on_hover_text(l.pick("File Explorer’s Date modified in local time. Changing it can affect VaM’s New To Old order.", "Windows 파일 탐색기의 수정한 날짜(현지 시간)입니다. 바뀌면 VaM의 New To Old 정렬 순서가 달라질 수 있습니다.")),
                                "repacked" => response.on_hover_text(l.pick("Last successful repack recorded by this app, in local time. A dash means no matching record.", "이 앱에서 성공을 확인한 최근 재압축 날짜(현지 시간)입니다. 일치하는 기록이 없으면 —로 표시합니다.")),
                                _ => response,
                            };
                            let response = sort_tip(response,l,matches!(key,"status"|"backup"));
                            let response = if self.controller.sort_column == key {
                                if let Some(priority) = self.controller.category_priority() {
                                    let label = if key == "backup" {
                                        match priority {
                                            "yes" => l.pick("With backup", "백업 있음"),
                                            _ => l.pick("Without backup", "백업 없음"),
                                        }
                                    } else {
                                        l.status(priority)
                                    };
                                    response.on_hover_text(format!("{}: {label}", l.pick("First group", "우선 분류")))
                                } else { response }
                            } else { response };
                            if let Some(command) = self.sort_action(&response, key, idle) {
                                sort = Some(command);
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(22.0, view.count(names.len()), |mut row| {
                        let index = view.index(row.index());
                        let name = &names[index];
                        let record = &records[name];
                        row.set_selected(selected.contains(name));
                        row.col(|ui| {
                            let mut value = selected.contains(name);
                            if value && self.controller.theme != Theme::Original {
                                let at=ui.max_rect().right_center()-egui::vec2(4.,0.);
                                ui.painter().rect_filled(egui::Rect::from_center_size(at,egui::vec2(2.5,15.)),1,colors.tag);
                            }
                            if ui.add_enabled(idle && record.can_calculate(), egui::Checkbox::without_text(&mut value))
                                .on_hover_text(l.pick("Toggle this VAR without changing other checks.", "다른 체크는 유지하고 이 VAR 파일만 선택하거나 해제합니다."))
                                .on_disabled_hover_text(if !idle {l.pick("Wait for the current operation to finish.","작업이 끝나면 선택할 수 있습니다.")} else {l.pick("Check file access, then refresh.", "파일 접근 권한을 확인하고 새로 고치세요.")}).changed() {
                                checked = Some(index);
                            }
                        });
                        row.col(|ui| {
                            let short=middle(ui,name,ui.available_width()-2.);
                        let label = if view.highlighting() {
                            RichText::new(short).strong().color(colors.success)
                        } else if self.controller.result_prioritized(name) {
                            RichText::new(short).color(colors.accent)
                        } else { RichText::new(short) };
                        ui.add(egui::Label::new(label).truncate()).on_hover_text(name);
                        });
                        row.col(|ui| {
                            if record.has_identity(){ right_cell(ui, &format_size(record.fingerprint.size as u128)); }else{ text_cell(ui,"—"); }
                        });
                        row.col(|ui| {
                            right_cell(
                                ui,
                                &record
                                    .estimated_size
                                    .map(|n| format_size(n as u128))
                                    .unwrap_or_else(|| "—".into()),
                            );
                        });
                        row.col(|ui| {
                            if record.fully_stored == Some(true) {
                                text_cell(ui, l.pick("No change", "변경 없음"));
                            } else if let Some(percent) = record.change_percent {
                                right_cell(ui, &format!("{percent:+.1}%"));
                            } else {
                                text_cell(ui, "—");
                            }
                        });
                        row.col(|ui| {
                            text_cell(
                                ui,
                                if self.controller.backup_names_unknown {
                                    l.pick("Unknown", "확인 불가")
                                } else if record.backed_up {
                                    l.pick("Yes", "있음")
                                } else {
                                    l.pick("No", "없음")
                                },
                            );
                        });
                        row.col(|ui| {
                            let status = record.display_status();
                            ui.add(
                                egui::Label::new(
                                    RichText::new(l.status(status))
                                        .color(colors.status_color(status)),
                                )
                                .truncate(),
                            )
                            .on_hover_text(record.issue_hint(l).unwrap_or_else(||l.status(status).to_owned()));
                        });
                        row.col(|ui| if record.has_identity(){date_cell(ui, &platform::format_local_time(record.fingerprint.modified_ns))}else{text_cell(ui,"—")});
                        row.col(|ui| date_cell(ui, &record.last_repack_ns.map(platform::format_local_time).unwrap_or_else(|| "—".to_owned())));
                        if idle && record.can_calculate() && row.response().clicked() {
                            clicked = Some(index);
                        }
                    });
                });
        });
        if idle && let Some(command) = sort {
            match command {
                SortAction::Cycle(column) => self.controller.sort_by(column),
                SortAction::First(column, code) => {
                    self.controller.sort_priority_first(column, code)
                }
                SortAction::Reset => self.controller.reset_sort(),
            }
            self.refresh_filter();
            self.scroll_to = Some(0);
            ui.ctx().request_repaint();
        }
        if let Some(select) = all {
            self.choose(false, if select { Choice::All } else { Choice::None });
        } else if let Some(index) = checked {
            self.select_index(index, true, false);
        } else if let Some(index) = clicked {
            let modifiers = ui.input(|i| i.modifiers);
            self.select_index(index, modifiers.ctrl || modifiers.command, modifiers.shift);
        }
        if self.accepts_file_keys(ui.ctx()) && !self.controller.records.is_empty() {
            // The file list accepts type-to-select, including Korean IME input.
            // Request the OS composition UI only while no other widget owns input.
            let rect = ui.min_rect().intersect(ui.clip_rect());
            ui.ctx().output_mut(|output| {
                output.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Normal,
                    rect,
                    cursor_rect: egui::Rect::from_min_size(
                        rect.min + egui::vec2(8.0, 28.0),
                        egui::vec2(1.0, 18.0),
                    ),
                    should_interrupt_composition: false,
                });
            });
        }
    }
    fn select_index(&mut self, index: usize, toggle: bool, range: bool) {
        let Some(name) = self.controller.sorted_names.get(index).cloned() else {
            return;
        };
        self.cursor = Some(name.clone());
        if !self
            .controller
            .records
            .get(&name)
            .is_some_and(controller::Record::can_calculate)
        {
            return;
        }
        if range {
            let anchor = self
                .anchor
                .as_ref()
                .and_then(|a| self.controller.sorted_names.iter().position(|v| v == a))
                .filter(|&i| self.files_view.position(i).is_some())
                .unwrap_or(index);
            if !toggle {
                self.controller.selected.clear();
            }
            for i in anchor.min(index)..=anchor.max(index) {
                let n = &self.controller.sorted_names[i];
                if self.files_view.position(i).is_some()
                    && self
                        .controller
                        .records
                        .get(n)
                        .is_some_and(controller::Record::can_calculate)
                {
                    self.controller.selected.insert(n.clone());
                }
            }
        } else if toggle {
            if !self.controller.selected.remove(&name) {
                self.controller.selected.insert(name.clone());
            }
            self.anchor = Some(name);
        } else {
            self.controller.selected.clear();
            self.controller.selected.insert(name.clone());
            self.anchor = Some(name);
        }
        if self.controller.selected.is_empty() {
            self.controller.clear_result_priority();
            self.refresh_filter();
        }
        self.controller.mark_dirty();
    }
    fn accepts_file_keys(&self, ctx: &egui::Context) -> bool {
        self.page == Page::Files
            && !self.blocked()
            && !self.busy()
            && !egui::Popup::is_any_open(ctx)
            && !(self.controller.activity_open && self.activity.has_focus(ctx))
            && !ctx.egui_wants_keyboard_input()
    }
    fn keyboard(&mut self, ctx: &egui::Context) {
        if !self.accepts_file_keys(ctx) {
            self.ime_preedit.clear();
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        let has_ime = events
            .iter()
            .any(|event| matches!(event, egui::Event::Ime(_)));
        if has_ime {
            ctx.request_repaint();
        }
        let was_composing = !self.ime_preedit.is_empty();
        let mut committed = String::new();
        for event in &events {
            match event {
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => {
                    if Instant::now() > self.type_deadline && self.ime_preedit.is_empty() {
                        self.type_prefix.clear();
                    }
                    self.ime_preedit = text.clone();
                    self.type_deadline = Instant::now() + Duration::from_millis(900);
                }
                egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    self.ime_preedit.clear();
                    committed.push_str(text);
                }
                _ => {}
            }
        }
        let composing = !self.ime_preedit.is_empty();
        let (all, home, end, up, down, shift, text) = ctx.input(|i| {
            let ordinary_keys = !has_ime && !composing;
            (
                ordinary_keys
                    && (i.modifiers.ctrl || i.modifiers.command)
                    && i.key_pressed(egui::Key::A),
                ordinary_keys && i.key_pressed(egui::Key::Home),
                ordinary_keys && i.key_pressed(egui::Key::End),
                ordinary_keys && i.key_pressed(egui::Key::ArrowUp),
                ordinary_keys && i.key_pressed(egui::Key::ArrowDown),
                i.modifiers.shift,
                i.events
                    .iter()
                    .filter_map(|e| {
                        if ordinary_keys
                            && !i.modifiers.ctrl
                            && !i.modifiers.command
                            && !i.modifiers.alt
                            && let egui::Event::Text(t) = e
                        {
                            Some(t.as_str())
                        } else {
                            None
                        }
                    })
                    .collect::<String>(),
            )
        });
        if all {
            self.choose(false, Choice::All);
        }
        let len = self.files_view.count(self.controller.sorted_names.len());
        if len == 0 {
            return;
        }
        let current = self
            .cursor
            .as_ref()
            .and_then(|name| self.controller.sorted_names.iter().position(|n| n == name))
            .and_then(|i| self.files_view.position(i));
        let index = if home {
            Some(0)
        } else if end {
            Some(len - 1)
        } else if up {
            Some(current.map_or(0, |index| index.saturating_sub(1)))
        } else if down {
            Some(current.map_or(0, |index| (index + 1).min(len - 1)))
        } else {
            None
        };
        if let Some(index) = index {
            self.select_index(self.files_view.index(index), false, shift);
            self.scroll_to = Some(index);
        }
        let commit_continues_prefix = was_composing && !committed.is_empty();
        let text = if committed.is_empty() {
            text
        } else {
            committed
        };
        if !text.is_empty() && text.chars().all(|c| !c.is_control()) {
            if Instant::now() > self.type_deadline && !commit_continues_prefix {
                self.type_prefix.clear();
            }
            self.type_prefix
                .extend(text.to_lowercase().chars().take(128));
            self.type_deadline = Instant::now() + Duration::from_millis(900);
            if let Some(index) = (0..len).find(|&i| {
                self.controller.sorted_names[self.files_view.index(i)]
                    .to_lowercase()
                    .starts_with(&self.type_prefix)
            }) {
                self.select_index(self.files_view.index(index), false, false);
                self.scroll_to = Some(index);
            }
        }
    }
    // Reserve the same origin for the live status and the result summary.
    // A longer message can clip the tail but cannot move the launch point.
    fn show_mascot(
        &mut self,
        ui: &mut egui::Ui,
        lane: egui::Rect,
        text_left: f32,
        eta: Option<Duration>,
    ) {
        if ui.ctx().will_discard() {
            return;
        }
        let c = &self.controller;
        let mut clip = lane;
        clip.max.x = clip.right().min(text_left - 6.);
        if clip.right() < lane.center().x + 36. {
            self.mascot.hide(c.mascot_run);
            return;
        }
        let previous_clip = ui.clip_rect();
        ui.set_clip_rect(clip.intersect(previous_clip));
        self.mascot.show(
            ui,
            lane,
            mascot::Job {
                run: c.mascot_run,
                status: c.mascot_status,
                eta,
                remaining: c.mascot_remaining_fraction(),
            },
        );
        ui.set_clip_rect(previous_clip);
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui);
        theme::panel(ui, true);
        if self.progress_row_visible != self.controller.working {
            // The bottom panel uses its previous height on the first pass.
            // Reflow it before painting so the launch point never hops by a row.
            self.progress_row_visible = self.controller.working;
            ui.ctx().request_discard("progress row changed");
        }
        let l = self.controller.language;
        let window_height = ui.ctx().content_rect().height();
        let mut limit = (window_height * 0.42 - 52.0).max(60.0);
        // Temporarily leave room for warnings, acknowledgement and the action row.
        if self.confirmation.is_some() {
            limit = limit.min((window_height - 510.0).max(60.0));
        }
        let (rect, drag) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 7.0), egui::Sense::drag());
        let drag = drag
            .on_hover_cursor(egui::CursorIcon::ResizeVertical)
            .on_hover_text(l.pick(
                "Drag to resize Recent activity",
                "드래그하여 최근 활동 높이 조절",
            ));
        let color = if drag.hovered() || drag.dragged() {
            colors.accent
        } else {
            colors.border
        };
        ui.painter().rect_filled(
            egui::Rect::from_center_size(rect.center(), egui::vec2(72.0, 3.0)),
            2.0,
            color,
        );
        if drag.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            let previous = if self.controller.activity_open {
                self.controller.activity_height.min(limit)
            } else {
                0.0
            };
            let height = previous - drag.drag_delta().y;
            if height > 0.0 {
                self.controller.activity_open = true;
                self.controller.activity_height = height.clamp(60.0, limit);
            }
        }
        if drag.drag_stopped() {
            self.controller.mark_dirty();
        }
        if self.controller.working {
            let fraction = if self.controller.total == 0 {
                0.0
            } else {
                self.controller.completed as f32 / self.controller.total as f32
            };
            let (stage, done, total) = self.controller.current_progress();
            ui.horizontal(|ui| {
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width((ui.available_width() * 0.32).min(320.0))
                        .fill(colors.progress)
                        .text(format!(
                            "{} {:.0}%  ·  {} / {}",
                            l.pick("Overall", "전체"),
                            (fraction * 100.0).floor(),
                            self.controller.completed,
                            self.controller.total,
                        )),
                );
                let label = phase_label(l, stage);
                if !label.is_empty() {
                    let progress = if total == 0 {
                        label.to_owned()
                    } else {
                        format!(
                            "{label} {}%",
                            (u128::from(done.min(total)) * 100) / u128::from(total)
                        )
                    };
                    ui.strong(progress);
                }
                ui.add(egui::Label::new(&self.controller.current_file).truncate())
                    .on_hover_text(&self.controller.current_file);
            });
        }
        // The handle, activity toggle and diagnostics stay in the same places
        // for idle, running and completed jobs. Only progress needs an extra row.
        ui.horizontal(|ui| {
            let mut open = self.controller.activity_open;
            let label = l.pick("Recent activity", "최근 활동");
            if ui
                .button(format!("{}  {label}", if open { "▼" } else { "▶" }))
                .on_hover_text(if open {
                    l.pick(
                        "Collapse the log. To copy entries, select text and press Ctrl+C.",
                        "활동 기록을 접습니다. 기록을 복사하려면 내용을 선택한 뒤 Ctrl+C를 누르세요.",
                    )
                } else {
                    l.pick(
                        "View recent results and errors. Drag the top edge to resize the log.",
                        "최근 작업 결과와 오류를 확인합니다. 위쪽 경계를 끌어 기록 영역의 높이를 조절할 수 있습니다.",
                    )
                })
                .clicked()
            {
                open = !open;
                self.controller.activity_open = open;
                self.controller.mark_dirty();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.set_min_height(27.);
                let lane_width = (ui.available_width() * 0.32).min(320.);
                let lane = egui::Rect::from_min_size(
                    egui::pos2(ui.max_rect().left(), ui.max_rect().top() + 3.),
                    egui::vec2(lane_width, 22.),
                );
                // Feedback replaces the caption. Don't push the result, Stop
                // or the animation sideways while the confirmation is visible.
                let copy = l.pick("Copy diagnostics", "진단 정보 복사");
                let button_width = ui.painter().layout_no_wrap(
                    copy.into(), egui::TextStyle::Button.resolve(ui.style()), colors.text
                ).size().x.ceil() + ui.spacing().button_padding.x * 2.;
                let caption = if self.copied_at.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
                    RichText::new(l.pick("Copied", "복사 완료")).color(colors.success)
                } else {
                    RichText::new(copy)
                };
                if ui
                    .add(egui::Button::new(caption).min_size(egui::vec2(button_width,27.)))
                    .on_hover_text(l.pick(
                        "Copies an English report with Windows build, settings and activity times, without file names or paths. Review before sharing. Nothing is sent.",
                        "Windows 빌드·작업 옵션·활동 시각을 포함한 영문 보고서를 복사합니다. 파일명과 경로는 제외하며 자동 전송하지 않습니다. 공유 전에 확인하세요.",
                    ))
                    .clicked()
                {
                    let report = diagnostics::build(&self.controller, self.notice.as_ref());
                    ui.ctx().copy_text(report);
                    self.copied_at = Some(Instant::now());
                }
                let reading = self.controller.loading_folder || self.backup_load.is_some();
                if self.busy()
                    && ui
                        .add_enabled(
                            !self.controller.stopping(),
                            egui::Button::new(if reading {
                                l.pick("Cancel reading", "읽기 취소")
                            } else {
                                l.pick("Stop safely", "안전하게 중지")
                            }),
                        )
                        .on_hover_text(if reading {
                            l.pick(
                                "Cancel this read and keep the previous list.",
                                "이번 읽기를 취소하고 이전 목록을 유지합니다.",
                            )
                        } else {
                            l.pick(
                                "Stop at the next safe point. Completed changes are kept.",
                                "안전하게 멈출 수 있는 시점에 중지합니다. 이미 완료된 변경은 유지됩니다.",
                            )
                        })
                        .on_disabled_hover_text(l.pick(
                            "A stop has already been requested. Wait for the operation to end.",
                            "이미 중지를 요청했습니다. 작업이 끝날 때까지 기다려 주세요.",
                        ))
                        .clicked()
                {
                    self.stop_current_operation();
                }

                let jump = if self.page == Page::Files
                    && !self.busy()
                    && !self.blocked()
                    && (!self.ime_preedit.is_empty()
                        || (!self.type_prefix.is_empty() && Instant::now() <= self.type_deadline))
                {
                    Some(format!(
                        "{}: {}{}",
                        l.pick("Jump to filename", "파일명으로 이동"),
                        self.type_prefix,
                        self.ime_preedit
                    ))
                } else {
                    None
                };
                let estimate = self.controller.repack_remaining();
                let remaining = estimate.map(|d| {
                    format!(
                        "{}: {}",
                        l.pick("Estimated time remaining", "예상 남은 시간"),
                        disk::duration_text(l, d)
                    )
                });
                let vam = self
                    .controller
                    .vam_notice()
                    .filter(|_| !self.busy() && !self.blocked());
                if jump.is_none() && vam.is_none() && self.outcome(ui, lane) {
                    return;
                }
                let status = if self.controller.folder.is_none()
                    && !self.busy()
                    && self.controller.status == "Choose a folder containing VAR packages."
                    && vam.is_none()
                    && jump.is_none()
                    && self.controller.blocked_files.is_empty()
                {
                    l.pick("Ready", "준비됨")
                } else if let Some(eta) = remaining.as_deref() {
                    eta
                } else if let Some(jump) = jump.as_deref() {
                    jump
                } else if let Some(message) = vam {
                    message
                } else if self.backup_load.is_some() {
                    l.pick("Reading backups…", "백업을 읽는 중…")
                } else if self.backup_state == BackupState::Cancelled
                    && self.page == Page::Backups
                    && !self.controller.working
                {
                    l.pick(
                        "Backup reading cancelled. Previous list kept.",
                        "백업 읽기를 취소했습니다. 기존 목록을 유지했습니다.",
                    )
                } else if !self.busy()
                    && !self.blocked()
                    && self.controller.last_summary.is_some()
                    && self.controller.folder_load_error.is_none()
                {
                    l.pick("Ready", "준비됨")
                } else {
                    self.controller.display_status()
                };
                let status_text = status.to_owned();
                let status = RichText::new(status).color(
                    if vam.is_some()
                        || (!self.controller.working && self.controller.warning_count > 0)
                    {
                        colors.warning
                    } else {
                        ui.visuals().text_color()
                    },
                );
                let label = ui
                    .add(egui::Label::new(status).truncate())
                    .on_hover_text(status_text);
                let modal = self.blocked();
                let c = &self.controller;
                if !c.show_animation || c.repack_cancelled
                    || c.stopping()
                    || c.job_kind != Some(JobKind::Repack)
                    || modal
                    || c.current_progress().0 == "preflight"
                {
                    self.mascot.hide(c.mascot_run);
                } else {
                    self.show_mascot(ui, lane, label.rect.left(), estimate);
                }
            });
        });
        if let Some(error) = &self.controller.app_read_error {
            ui.colored_label(
                colors.error,
                if self.controller.move_blocked { l.pick(
                    "Interrupted move: check the VAR and backup, then restart. Hover for details.",
                    "파일 이동 중단: VAR과 백업을 확인한 뒤 다시 실행하세요. 마우스를 올리면 자세한 내용이 표시됩니다."
                ) } else { l.pick(
                    "Could not read settings. Saving, repack and restore paused. Check access and restart VARrecomp.",
                    "설정을 읽지 못해 저장·재압축·복구를 중지했습니다. 접근 권한을 확인한 뒤 VARrecomp를 다시 실행하세요.",
                ) },
            ).on_hover_text(error);
        } else if let Some(error) = &self.controller.last_save_error {
            ui.colored_label(
                colors.error,
                l.pick(
                    "Information could not be saved. See details in activity.",
                    "정보를 저장하지 못했습니다. 활동 기록을 확인하세요.",
                ),
            )
            .on_hover_text(error);
        }
        if self.controller.backup_names_unknown {
            ui.colored_label(colors.warning, l.pick(
                "Backup folder unavailable. To repack or restore, check access and refresh the folder.",
                "백업 폴더를 확인할 수 없습니다. 재압축·복구를 하려면 접근 권한을 확인하고 폴더를 새로 고치세요.",
            ));
        }
        if self.controller.activity_open {
            self.activity.show(
                ui,
                &self.controller,
                self.controller.activity_height.min(limit),
            );
        }
    }
    fn backup_category(b: &BackupRecord) -> &'static str {
        if b.current_unknown {
            "unknown"
        } else if b.target_fingerprint.is_some() {
            "exists"
        } else {
            "missing"
        }
    }
    fn backup_categories(&self) -> Vec<&'static str> {
        ["exists", "missing", "unknown"]
            .into_iter()
            .filter(|c| self.backups.iter().any(|b| Self::backup_category(b) == *c))
            .collect()
    }
    fn sort_backup_by(&mut self, column: &'static str) {
        if column == "current" {
            let categories = self.backup_categories();
            let next = if self.backup_sort == column {
                self.backup_priority
                    .as_ref()
                    .and_then(|p| categories.iter().position(|c| c == p))
                    .map(|i| (i + 1) % categories.len().max(1))
                    .unwrap_or(0)
            } else {
                0
            };
            self.backup_priority = categories.get(next).map(|s| (*s).into());
            self.backup_reverse = false;
        } else {
            self.backup_reverse = self.backup_sort == column && !self.backup_reverse;
            self.backup_priority = None;
        }
        self.backup_scroll_top = true;
        self.backup_sort = column;
        self.sort_backups();
    }
    fn sort_backups(&mut self) {
        self.backup_revision = self.backup_revision.wrapping_add(1);
        let column = self.backup_sort;
        let reverse = self.backup_reverse;
        let categories = self.backup_categories();
        let start = self
            .backup_priority
            .as_ref()
            .and_then(|p| categories.iter().position(|c| c == p))
            .unwrap_or(0);
        if column == "current" {
            self.backup_priority = categories.get(start).map(|s| (*s).into());
        }
        self.backups.sort_by(|a, b| {
            if matches!(column, "date" | "size") {
                // Absence sorts after known values in either direction. The Unix
                // epoch (or a zero-byte file) is a real value, never a sentinel.
                let unknown_last = if column == "date" {
                    a.created_ns.is_none().cmp(&b.created_ns.is_none())
                } else {
                    a.backup_fingerprint
                        .is_none()
                        .cmp(&b.backup_fingerprint.is_none())
                };
                if !unknown_last.is_eq() {
                    return unknown_last;
                }
            }
            let primary = match column {
                "size" => a.size.cmp(&b.size),
                "date" => a.created_ns.cmp(&b.created_ns),
                "current" => {
                    let rank = |b: &BackupRecord| {
                        let i = categories
                            .iter()
                            .position(|c| *c == Self::backup_category(b))
                            .unwrap_or(0);
                        (i + categories.len() - start) % categories.len().max(1)
                    };
                    rank(a).cmp(&rank(b))
                }
                _ => a
                    .backup_filename()
                    .to_lowercase()
                    .cmp(&b.backup_filename().to_lowercase()),
            };
            (if reverse { primary.reverse() } else { primary })
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
    }
    fn backup_page(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui);
        let l = self.controller.language;
        if self.previous_view.is_some() && !self.busy() {
            self.return_to_files();
        }
        if self.backups_stale && !self.busy() {
            self.refresh_backups(ui.ctx());
        }
        ui.label(
            RichText::new(l.pick(
                "Restore moves backups back to the VAR folder. Existing VARs are replaced and no .bak is left.",
                "복구하면 백업을 VAR 폴더로 옮겨 기존 파일을 덮어씁니다. 복구한 백업은 목록에서 사라집니다.",
            ))
            .color(colors.warning),
        );
        self.folder_row(ui, true);
        if !self.backups.is_empty()
            && matches!(
                self.backup_state,
                BackupState::Failed | BackupState::Cancelled
            )
        {
            ui.colored_label(
                colors.warning,
                l.pick(
                    "Showing the previous list. Refresh backups before restoring or deleting.",
                    "이전 목록입니다. 복구하거나 삭제하기 전에 백업을 새로 고치세요.",
                ),
            );
        }
        let idle = !self.busy();
        let (eligible, visible, hidden) = self.filtered_counts(true);
        let fresh = idle && self.backup_state == BackupState::Loaded && !self.backups_stale;
        ui.horizontal(|ui| {
            self.refresh_button(ui,true);
            self.selection_menu(ui,true,fresh && !self.busy());
            let can_act = hidden==0 && idle
                && self.writable()
                && self.backup_state == BackupState::Loaded
                && !self.backups_stale
                && !self.backup_selected.is_empty();
            let can_restore = self.backups.iter().filter(|b| self.backup_selected.contains(&b.name)).all(BackupRecord::restorable);
            let disabled = if self.busy() { l.pick("Wait for the operation to finish.","진행 중인 작업이 끝나면 사용할 수 있습니다.") }
                else if !fresh { l.pick("Refresh the backup list first.", "백업 목록을 먼저 새로 고치세요.") }
                else if !self.writable() { self.write_hint() }
                else if hidden>0 {l.pick("Clear the search or hidden selection.", "검색을 지우거나 숨겨진 선택을 해제하세요.")}
                else {l.pick("Check at least one backup.", "백업을 하나 이상 체크하세요.")};
            if theme::caution_button(ui, can_act && can_restore && !self.busy(), l.pick("Restore selected…", "선택 항목 복구…"))
                .on_hover_text(l.pick("Review before moving each .bak back to its VAR path. No extra copy is kept.", "확인 후 .bak을 원래 VAR 위치로 옮깁니다. 별도 사본은 남기지 않습니다."))
                .on_disabled_hover_text(if !can_act || self.busy() {disabled} else {l.pick("Check access to the VAR file and refresh.", "VAR 파일 접근 권한을 확인한 후 새로 고치세요.")}).clicked()
            {
                self.prepare_restore();
            }
            let n=self.backup_selected.len();
            let bytes:u128=self.backups.iter().filter(|b|self.backup_selected.contains(&b.name)).map(|b|u128::from(b.size)).sum();
            let mut label = match l {
                Language::Korean => format!("선택한 백업 {n}개 영구 삭제"),
                Language::English if n==1 => "Delete 1 backup permanently".to_owned(),
                    Language::English => format!("Delete {n} backups permanently"),
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui|{
                if n>0{label+=&format!("  ·  {}",format_size(bytes));}
                if theme::delete_button(ui, can_act && !self.busy(), &label)
                    .on_disabled_hover_text(disabled)
                    .on_hover_text(l.pick("Immediately delete checked .var.bak files, including read-only backups. No confirmation or Recycle Bin.", "체크한 .var.bak 파일은 읽기 전용이어도 즉시 삭제합니다. 다시 묻지 않으며 휴지통을 거치지 않습니다.")).clicked() {
                    self.delete_selected_backups();
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if self.backups_view.active() {
                        let shown = self.backups_view.count(self.backups.len());
                        ui.label(format!("{} {shown} / {} {}", l.pick("Shown","표시"), l.pick("Total","전체"), self.backups.len()));
                    }
                    if hidden > 0 {
                        let msg = match l {
                            Language::Korean => format!("숨겨진 선택 {hidden}개 · 검색 또는 선택 해제"),
                            Language::English => format!("{hidden} hidden · clear search or selection"),
                        };
                        ui.add(egui::Label::new(RichText::new(&msg).color(colors.warning)).truncate()).on_hover_text(msg);
                    }
                });
            });
        });
        if self.backups.is_empty() && !self.busy() {
            ui.label(if self.controller.folder.is_none() {
                l.pick(
                    "Choose a folder to view its backups.",
                    "백업을 확인할 폴더를 선택하세요.",
                )
            } else if self.backup_state == BackupState::Cancelled {
                l.pick(
                    "Reading was cancelled. Refresh backups to try again.",
                    "읽기를 취소했습니다. 다시 확인하려면 백업 새로 고침을 누르세요.",
                )
            } else if self.backup_state != BackupState::Loaded {
                l.pick(
                    "Backup list unavailable. Refresh backups to try again.",
                    "백업 목록을 확인하지 못했습니다. 백업 새로 고침을 누르세요.",
                )
            } else {
                l.pick(
                    "No backups found in the selected folder.",
                    "선택한 폴더에 백업이 없습니다.",
                )
            });
            return;
        }
        let mut sort = None;
        if self.backups_view.searching() && self.backups_view.count(self.backups.len()) == 0 {
            self.empty_search(ui, true);
            return;
        }
        let mut folder_to_open = None;
        let mut change = None;
        let mut toggle_all = None;
        let scroll_top = std::mem::take(&mut self.backup_scroll_top);
        responsive_table(ui, "backups-horizontal", |ui| {
            let reset = table_width_changed(ui, "backups-width");
            let modifiers = ui.input(|i| i.modifiers);
            let height = (ui.available_height() - 28.0).max(0.0);
            let mut table = TableBuilder::new(ui)
                .id_salt("backup-table-simple")
                .sense(egui::Sense::click())
                .striped(true)
                .resizable(true)
                .max_scroll_height(height)
                .min_scrolled_height(height)
                .column(Column::exact(26.0))
                .column(filename_column(180.0))
                .column(Column::initial(105.0).at_least(98.0))
                .column(Column::initial(157.0).at_least(140.0))
                .column(Column::initial(124.0).at_least(105.0));
            if reset {
                table.reset();
            }
            if scroll_top {
                table = table.vertical_scroll_offset(0.0);
            }
            table.header(26.0, |mut h| {
                h.col(|ui| {
                    toggle_all=selection_checkbox(ui,visible,eligible,fresh,l);
                });
                for (key, en, ko) in [
                    ("name", "Backup filename", "백업 파일명"),
                    ("size", "Backup size", "백업 크기"),
                    ("date", "Backup date", "백업 날짜"),
                    ("current", "VAR present", "VAR 파일 유무"),
                ] {
                    h.col(|ui| {
                        let mark = if self.backup_sort != key {
                            ""
                        } else if key == "current" {
                            "↻"
                        } else if self.backup_reverse {
                            "↓"
                        } else {
                            "↑"
                        };
                        let mut response = sort_tip(sort_header(ui, l.pick(en, ko), mark),l,key=="current");
                        response = match key {
                            "name" => response.on_hover_text(l.pick("Original backup (.var.bak). Right-click the name for folder and path options.", "원본 백업(.var.bak)입니다. 파일명을 우클릭하면 폴더 열기와 경로 복사를 할 수 있습니다.")),
                            "size" => response.on_hover_text(l.pick("Size of the backup, not the current VAR.", "현재 VAR이 아닌 백업 파일의 크기입니다.")),
                            "current" => response.on_hover_text(l.pick("Whether the corresponding VAR exists. Restore recreates a missing VAR.", "해당 VAR 파일이 있는지 표시합니다. 없으면 복구할 때 다시 만듭니다.")),
                            _ => response,
                        };
                        if key == "date" {
                            response = response.on_hover_text(l.pick(
                                "When this file was moved into Backups. A dash means this PC has no matching record.",
                                "이 파일을 백업 폴더로 옮긴 시각입니다. 이 PC에 일치하는 기록이 없으면 —로 표시됩니다.",
                            ));
                        }
                        if self.backup_sort == key && let Some(priority) = &self.backup_priority {
                            response = response.on_hover_text(format!("{}: {}", l.pick("First group", "우선 분류"),
                                backup_label(l, priority)));
                        }
                        if let Some(command) = self.sort_action(&response, key, !self.busy() && !self.blocked()) {
                            sort = Some(command);
                        }
                    });
                }
            }).body(|body| {
                body.rows(22.0, self.backups_view.count(self.backups.len()), |mut row| {
                    let index=self.backups_view.index(row.index());let b=&self.backups[index];
                    let mut selected = self.backup_selected.contains(&b.name);
                    row.set_selected(selected);
                    row.col(|ui| {
                        if ui.add_enabled(fresh && (b.selectable() || selected), egui::Checkbox::without_text(&mut selected))
                            .on_hover_text(l.pick("Select this backup for restore or deletion.", "복구하거나 삭제할 백업을 선택합니다."))
                            .on_disabled_hover_text(l.pick("Check backup access and refresh after any running job.", "작업을 마치고 백업 접근 권한을 확인한 뒤 새로 고치세요.")).changed() {
                            change=Some((index,true,false));
                        }
                    });
                    row.col(|ui| {
                        let path = b.backup_path.display().to_string();
                        let clicked=ui.add(egui::Label::new(middle(ui,b.backup_filename(),ui.available_width()-2.)).truncate().sense(egui::Sense::click()))
                            .on_hover_text(format!("{}\n{}: {}", path, l.pick("Original VAR modified", "원본 VAR 수정 날짜"), backup_modified_label(b)));
                    if fresh && clicked.clicked()&&b.selectable(){let m=ui.input(|i|i.modifiers);change=Some((index,m.ctrl||m.command,m.shift));}
                    clicked.context_menu(|ui| {
                                if let Some(folder) = b.backup_path.parent()
                                    && ui.button(l.pick("Open backup folder", "백업 폴더 열기")).clicked()
                                {
                                    folder_to_open = Some(folder.to_owned());
                                    ui.close();
                                }
                                if ui.button(l.pick("Copy backup file path", "백업 파일 경로 복사")).clicked() {
                                    ui.ctx().copy_text(path);
                                    ui.close();
                                }
                            });
                    });
                    row.col(|ui| {
                        if b.backup_fingerprint.is_some() { right_cell(ui, &format_size(b.size.into())); }
                        else { text_cell(ui, "—"); }
                    });
                    row.col(|ui| {
                        ui.add(egui::Label::new(backup_date_label(b)).truncate())
                            .on_hover_text(format!("{}: {}", l.pick("Original VAR modified", "원본 VAR 수정 날짜"), backup_modified_label(b)));
                    });
                    row.col(|ui| text_cell(ui, backup_label(l, Self::backup_category(b))));
                if fresh && change.is_none() && b.selectable() && row.response().clicked(){
                    let m=modifiers;change=Some((index,m.ctrl||m.command,m.shift));
                }
                });
            });
        });
        if let Some(all) = toggle_all {
            self.choose(true, if all { Choice::All } else { Choice::None });
        } else if let Some((index, toggle, range)) = change {
            self.select_backup_row(index, toggle, range);
        }
        if let Some(folder) = folder_to_open
            && let Err(error) = platform::open_folder(&folder)
        {
            self.error(
                "Could not open the backup folder.",
                "백업 폴더를 열지 못했습니다.",
                format!("{error:#}"),
            );
        }
        if let Some(command) = sort {
            match command {
                SortAction::Cycle(column) => self.sort_backup_by(column),
                SortAction::First(column, code) => {
                    self.backup_sort = column;
                    self.backup_priority = Some(code.into());
                    self.backup_reverse = false;
                    self.backup_scroll_top = true;
                    self.sort_backups();
                }
                SortAction::Reset => {
                    self.backup_sort = "name";
                    self.backup_reverse = false;
                    self.backup_priority = None;
                    self.backup_scroll_top = true;
                    self.sort_backups();
                }
            }
            self.refresh_filter();
            ui.ctx().request_repaint();
        }
    }
    fn selected_backups(&self) -> Vec<BackupRecord> {
        self.backups
            .iter()
            .filter(|b| self.backup_selected.contains(&b.name))
            .cloned()
            .collect()
    }
    fn delete_selected_backups(&mut self) {
        let tasks = self.selected_backups();
        if self.filtered_counts(true).2 > 0
            || tasks.is_empty()
            || tasks.len() != self.backup_selected.len()
            || tasks.iter().any(|b| !b.selectable())
        {
            self.error(
                "Refresh backups and check the selection.",
                "백업을 새로 고치고 선택 항목을 확인하세요.",
                "",
            );
            return;
        }
        if let Err(error) = self.controller.start_delete_backups(tasks) {
            self.error(
                "Deletion could not start.",
                "백업 삭제를 시작하지 못했습니다.",
                format!("{error:#}"),
            );
        } else {
            self.backup_selected.clear();
        }
    }
    fn prepare_restore(&mut self) {
        let tasks = self.selected_backups();
        if self.filtered_counts(true).2 > 0
            || tasks.iter().any(|b| !b.restorable())
            || tasks.len() != self.backup_selected.len()
        {
            self.error(
                "Refresh backups and check the selection.",
                "백업을 새로 고치고 선택 항목을 확인하세요.",
                "",
            );
        } else if !tasks.is_empty() {
            self.confirmation = Some(Confirmation::Restore { tasks });
        }
    }
    fn confirmation_panel(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui);
        let Some(confirmation) = self.confirmation.take() else {
            return;
        };
        let l = self.controller.language;
        let mut confirm = false;
        let mut cancel = false;
        let detail_height = (ui.available_height() - 250.0).clamp(70.0, 190.0);
        egui::ScrollArea::vertical().id_salt("confirmation-page").show(ui,|ui|{
            ui.heading(match confirmation {
                Confirmation::Restore{..}=>l.pick("Confirm overwrite and restore","덮어쓰기 및 복구 확인"),
                Confirmation::Close=>l.pick("Stop and close?","중지 후 종료할까요?"),
                Confirmation::DeleteLocalData=>l.pick("Delete all local VARrecomp data?","VARrecomp 로컬 데이터를 삭제하시겠습니까?"),
            });
            match &confirmation {
                Confirmation::DeleteLocalData => {
                    ui.colored_label(colors.warning,l.pick(
                        "This permanently deletes settings, folder history, selections, calculations, activity, backup dates, last repack dates and diagnostic logs.",
                        "모든 폴더의 설정, 마지막 폴더 경로, 선택·계산 결과, 활동 기록, 백업 날짜, 최근 재압축 날짜와 진단 로그를 영구 삭제합니다."));
                    ui.label(l.pick(
                        "VAR files, their modified dates, backups, the program and its desktop shortcut stay unchanged.",
                        "VAR 파일과 수정 날짜, 백업, 프로그램, 바탕화면 바로가기는 그대로 유지됩니다."));
                    ui.label(l.pick(
                        "VARrecomp will close. The next launch starts in English with no folder selected.",
                        "삭제 후 프로그램이 종료됩니다. 다음 실행 시 선택한 폴더 없이 영어로 시작합니다."));
                }
                Confirmation::Restore { tasks } => {
                    ui.colored_label(colors.warning,l.pick("VAR files in the selected folder will be overwritten WITHOUT an extra copy.","VAR 폴더의 파일을 추가 사본 없이 덮어씁니다."));
                    ui.label(l.pick("Each backup moves back to its VAR path with its original modified date. Restored .bak files will no longer be in the backup list.","원본 수정 날짜를 유지한 채 백업을 원래 위치로 옮깁니다. 복구된 파일은 백업 목록에서 사라집니다."));
                    let reclaimed = controller::restore_reclaimed(tasks);
                    ui.colored_label(colors.accent, format!("{}: {}",l.pick("Estimated space freed","예상 확보 공간"),format_size(reclaimed)));
                show_restore_details(ui, l, tasks, detail_height);
                }
                Confirmation::Close=>{ui.label(l.pick("Stop safely and close after cleanup? Already completed files remain completed.","안전하게 중지하고 정리가 끝난 뒤 종료할까요? 이미 완료한 파일은 그대로 유지됩니다."));}
            }
            ui.separator();ui.horizontal(|ui|{
                cancel=ui.button(l.pick("Cancel","취소")).clicked();
                let writable = self.writable() && !self.busy();
                confirm=match confirmation{
                    Confirmation::Close=>theme::caution_button(ui,true,l.pick("Stop safely and close","안전하게 중지 후 종료")),
                    Confirmation::DeleteLocalData=>theme::delete_button(ui,!self.busy(),l.pick("Delete and exit","삭제 후 종료")),
                    Confirmation::Restore{..}=>theme::caution_button(ui,writable,l.pick("Overwrite and restore","덮어쓰기 및 복구")),
                }.clicked();
            });
        });
        cancel |= ui.input(|i| i.key_pressed(egui::Key::Escape));
        if confirm && !cancel {
            let result = match confirmation {
                Confirmation::DeleteLocalData => {
                    self.delete_local_data(ui.ctx());
                    return;
                }
                Confirmation::Restore { tasks } => self.controller.start_restore(tasks),
                Confirmation::Close => {
                    self.close_when_idle = true;
                    self.controller.request_stop();
                    Ok(())
                }
            };
            if let Err(error) = result {
                self.error(
                    "The operation could not start.",
                    "작업을 시작하지 못했습니다.",
                    format!("{error:#}"),
                );
            }
        } else if !cancel {
            self.confirmation = Some(confirmation);
        }
    }
    fn notice_panel(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui);
        let Some(notice) = &self.notice else {
            return;
        };
        let l = self.controller.language;
        let mut close = false;
        egui::ScrollArea::vertical()
            .id_salt("notice-page")
            .show(ui, |ui| {
                ui.heading(l.pick("Notice", "안내"));
                ui.colored_label(
                    if notice.error { colors.error } else { colors.accent },
                    l.pick(&notice.en, &notice.ko),
                );
                if !notice.details.is_empty() {
                    egui::CollapsingHeader::new(l.pick("Details", "상세 정보"))
                        .id_salt("notice-details")
                        .default_open(!notice.error)
                        .show(ui, |ui| {
                            ui.label(&notice.details);
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(l.pick("Copy details", "내용 복사")).clicked() {
                                    ui.ctx().copy_text(notice.details.clone());
                                }
                                ui.colored_label(colors.warning, l.pick(
                                    "May include file names and paths. For sharing, use Copy diagnostics.",
                                    "파일명과 경로가 포함될 수 있습니다. 공유할 때는 ‘진단 정보 복사’를 사용하세요.",
                                ));
                            });
                        });
                }
                close = ui.button(l.pick("OK", "확인")).clicked();
            });
        if close {
            self.notice = None;
        }
    }
    fn blocked_panel(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui);
        let l = self.controller.language;
        let vam = self.controller.vam_blocked;
        let deleting = self.controller.blocked_deletion();
        let repacking = self.controller.blocked_repack();
        let issues = &self.controller.blocked_files;
        ui.heading(l.pick("Operation blocked", "작업을 시작할 수 없습니다"));
        let message = if vam
            && issues
                .iter()
                .any(|reason| reason.starts_with("VaM.exe is running."))
        {
            if deleting {
                l.pick(
                    "VaM is running. Close it before deleting backups.",
                    "VaM이 실행 중입니다. 백업을 삭제하려면 VaM을 종료하세요.",
                )
            } else {
                l.pick(
                    "VaM is running. Close VaM and check again before repacking or restoring.",
                    "VaM이 실행 중입니다. 재압축하거나 복구하려면 VaM을 종료한 뒤 다시 확인하세요.",
                )
            }
        } else if vam {
            l.pick(
                "Could not check whether VaM is running. See Recent activity for details.",
                "VaM 실행 여부를 확인하지 못했습니다. ‘최근 활동’에서 상세 정보를 확인하세요.",
            )
        } else if issues
            .iter()
            .any(|e| e.starts_with("Insufficient disk space:"))
        {
            l.pick(
                "Free up disk space and check again, or cancel and select fewer packages.",
                "디스크 공간을 확보한 뒤 다시 확인하거나, 취소하고 선택한 파일 수를 줄이세요.",
            )
        } else if issues
            .iter()
            .any(|e| e.starts_with("Cannot read disk space:"))
        {
            l.pick(
                "Check that the drive is connected and accessible, then try again.",
                "드라이브 연결과 접근 권한을 확인한 뒤 다시 시도하세요.",
            )
        } else if repacking {
            l.pick(
                "Resolve the issues below, or cancel and deselect the affected packages. Refresh if a file changed.",
                "아래 원인을 해결하거나 취소 후 해당 파일을 선택에서 제외하세요. 파일이 바뀌었다면 새로 고치세요.",
            )
        } else {
            l.pick(
                "Close VaM and programs using the listed files. Check permissions. If any file changed, cancel and refresh.",
                "VaM과 아래 파일을 사용하는 프로그램을 종료하고 접근 권한을 확인하세요. 파일이 바뀌었다면 취소 후 새로 고침하세요.",
            )
        };
        ui.colored_label(colors.warning, message);
        ui.label(if deleting {
            l.pick(
                "No backups were deleted. Retrying will permanently delete the selected backups if the checks pass.",
                "삭제된 백업은 없습니다. 재검사에 통과하면 선택한 백업이 영구 삭제됩니다.",
            )
        } else { l.pick(
            "No selected file has been replaced. A successful recheck starts the operation.",
            "아직 교체된 파일은 없습니다. ‘다시 확인’을 눌러 검사에 통과하면 작업이 시작됩니다.",
        ) });
        ui.separator();
        if !vam {
            ui.strong(format!(
                "{}: {}",
                l.pick("Issues", "확인할 항목"),
                issues.len()
            ));
            egui::ScrollArea::vertical()
                .id_salt("preflight-blocks")
                .max_height((ui.available_height() - 52.0).clamp(28.0, 260.0))
                .show_rows(ui, 22.0, issues.len(), |ui, range| {
                    for issue in &issues[range] {
                        let detail = issue.split_once(": ").and_then(|(name, _)| {
                            if !repacking {
                                return None;
                            }
                            let problem = self.controller.records.get(name)?.issue?;
                            Some(format!("{name}: {}", problem.hint(l)))
                        });
                        let text = detail.unwrap_or_else(|| issue_label(l, issue));
                        let full = if text == *issue {
                            text.clone()
                        } else {
                            format!("{text}\n{issue}")
                        };
                        ui.add(egui::Label::new(text).truncate())
                            .on_hover_text(full);
                    }
                });
            ui.separator();
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(l.pick("Cancel", "취소")).clicked() {
                self.controller.dismiss_blocked();
            }
            let retry = if deleting {
                theme::delete_button(
                    ui,
                    true,
                    l.pick("Recheck and delete permanently", "재검사 후 영구 삭제"),
                )
            } else {
                theme::primary_button(
                    ui,
                    true,
                    if repacking {
                        l.pick("Recheck and repack", "다시 확인 후 재압축")
                    } else {
                        l.pick("Recheck and restore", "다시 확인 후 복구")
                    },
                )
            };
            if retry.clicked()
                && let Err(error) = self.controller.retry_blocked()
            {
                self.error(
                    "The operation could not restart.",
                    "작업을 다시 시작하지 못했습니다.",
                    format!("{error:#}"),
                );
            }
        });
    }
    fn delete_local_data(&mut self, ctx: &egui::Context) {
        if self.busy() || self.exit_authorized {
            return;
        }
        // A reset is terminal, even when only part of the profile could be
        // removed. Never let an autosave or shutdown recreate deleted data.
        self.exit_authorized = true;
        self.controller.shutdown_without_saving();
        self.reset_error = self.controller.store.delete_local_data().err();
        if self.reset_error.is_none() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
    fn help_page(&mut self, ui: &mut egui::Ui) {
        let l = self.controller.language;
        let action = help::show(ui, l, &mut self.help_view);
        if let Some(link) = action.link
            && let Err(error) = platform::open_project_link(link)
        {
            self.error(
                "Could not open the link in your browser. See details for the URL.",
                "기본 브라우저에서 링크를 열지 못했습니다. 상세 내용에서 주소를 확인하세요.",
                format!("{}\n{error:#}", link.url()),
            );
        }
        if action.source
            && let Err(error) = platform::open_patch_notes()
        {
            self.error(
                "Could not open the official patch notes in the default browser. See details for the URL.",
                "기본 브라우저에서 공식 패치 노트를 열지 못했습니다. 상세 내용에서 주소를 확인하세요.",
                format!("{}\n{error:#}", platform::VAM_PATCH_NOTES),
            );
        }
    }
    fn create_shortcut(&mut self) {
        let result = std::env::current_exe()
            .map_err(anyhow::Error::from)
            .and_then(|exe| platform::create_desktop_shortcut(&exe, None));
        match result {
            Ok(path) => {
                let details = path.display().to_string();
                self.controller.log_localized(
                    format!("Desktop shortcut ready: {details}"),
                    format!("바탕화면 바로가기 준비 완료: {details}"),
                    "success",
                );
                self.notice = Some(Notice {
                    en: "Desktop shortcut ready.".into(),
                    ko: "바탕화면 바로가기를 준비했습니다.".into(),
                    details,
                    error: false,
                });
            }
            Err(error) => self.error(
                "Could not update the shortcut. Check the target and shortcut properties.",
                "바로가기를 갱신하지 못했습니다. 기존 바로가기의 대상과 속성을 확인하세요.",
                format!("{error:#}"),
            ),
        }
    }
    fn tick(&mut self, ctx: &egui::Context) {
        let was_working = self.was_working || self.controller.working;
        if self.exit_authorized {
            return;
        }
        self.controller.poll();
        if self.controller.take_result_scroll() {
            self.scroll_to = Some(0);
            self.type_prefix.clear();
            self.ime_preedit.clear();
            ctx.request_repaint();
        }
        // Hidden windows receive logic ticks without a UI pass. Consume even
        // runs that started and finished entirely between visible frames.
        if ctx.input(|i| i.viewport().visible() == Some(false)) {
            self.mascot.hide(self.controller.mascot_run);
        }
        self.poll_backups();
        if self.observed_folder != self.controller.folder {
            self.mascot.hide(self.controller.mascot_run);
            self.previous_view = None;
            self.observed_folder = self.controller.folder.clone();
            self.files_view = Filter::default();
            self.backups_view = Filter::default();
            self.backup_anchor = None;
            self.backup_revision = self.backup_revision.wrapping_add(1);
            self.show_issues = false;
            self.backups.clear();
            self.backup_folder_exists = false;
            self.backup_selected.clear();
            self.backup_state = BackupState::Unread;
            self.backup_scroll_top = false;
            self.scroll_to = None;
            self.backups_stale = true;
            self.anchor = None;
            self.cursor = None;
            self.type_prefix.clear();
            self.ime_preedit.clear();
        }
        if let Some(error) = self.controller.folder_load_error.take() {
            self.notice = Some(Notice {
                en: "Could not load the folder. The previous list was kept.".into(),
                ko: "폴더를 불러오지 못했습니다. 기존 목록을 유지했습니다.".into(),
                details: error,
                error: true,
            });
        }
        if was_working && !self.controller.working {
            self.backups_stale = true;
            if self.controller.review_count > 0 {
                self.notice = Some(Notice {
                    en: format!(
                        "{} file(s) need review. A file may already have been replaced, but its final destination could not be verified. These are NOT marked successful. Refresh and inspect the VAR files and original backups before retrying.",
                        self.controller.review_count
                    ),
                    ko: format!(
                        "{}개 파일을 확인해야 합니다. 파일이 이미 교체되었을 수 있지만 최종 대상 검증이 완료되지 않아 성공으로 표시하지 않았습니다. 다시 시도하기 전에 새로 고침하고 VAR과 원본 백업을 확인하세요.",
                        self.controller.review_count
                    ),
                    details: String::new(),
                    error: true,
                });
                self.confirmation = None;
                self.close_when_idle = false;
            }
        }
        self.was_working = self.controller.working;
        if !self.exit_authorized && ctx.input(|i| i.viewport().close_requested()) {
            if self.save_prompt
                || (was_working && !self.controller.working && self.controller.review_count > 0)
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            } else if self.controller.working {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if !self.close_when_idle {
                    self.notice = None;
                    self.confirmation = Some(Confirmation::Close);
                }
            } else if !self.try_save_for_close() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
        if self.close_when_idle && !self.controller.working {
            self.close_when_idle = false;
            if self.exit_authorized || self.try_save_for_close() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        ctx.request_repaint_after(if self.busy() {
            Duration::from_millis(40)
        } else {
            Duration::from_millis(750)
        });
    }
    fn try_save_for_close(&mut self) -> bool {
        self.return_to_files();
        self.exit_authorized = self.controller.save_for_close();
        self.save_prompt = !self.exit_authorized;
        self.close_when_idle = false;
        self.exit_authorized
    }
    fn save_prompt_panel(&mut self, ui: &mut egui::Ui) {
        let l = self.controller.language;
        ui.heading(l.pick("Settings could not be saved", "설정을 저장하지 못했습니다"));
        ui.label(l.pick("Your VAR files and backups are unaffected. Retry, keep the app open, or exit without saving the latest settings and activity.", "VAR 파일과 백업에는 영향이 없습니다. 다시 저장하거나 앱을 계속 사용하거나, 최신 설정과 활동 기록을 저장하지 않고 종료할 수 있습니다."));
        if let Some(error) = &self.controller.last_save_error {
            ui.label(error);
        }
        ui.horizontal_wrapped(|ui| {
            if theme::primary_button(ui, true, l.pick("Retry save and exit", "다시 저장 후 종료"))
                .clicked()
                && self.try_save_for_close()
            {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            if ui.button(l.pick("Keep open", "계속 사용")).clicked() {
                self.save_prompt = false;
            }
            if theme::caution_button(
                ui,
                true,
                l.pick("Exit without saving", "저장하지 않고 종료"),
            )
            .clicked()
            {
                self.save_prompt = false;
                self.exit_authorized = true;
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    }
    fn welcome(&self) -> bool {
        self.controller.folder.is_none()
            && self.controller.records.is_empty()
            && !self.controller.loading_folder
            && self.backups.is_empty()
            && !self.blocked()
    }
    fn welcome_panel(&mut self, ui: &mut egui::Ui) {
        let colors = theme::palette(ui);
        let l = self.controller.language;
        let icon = self
            .welcome_icon
            .get_or_insert_with(|| {
                let image = crate::branding::load_color_image().expect("validated embedded icon");
                ui.ctx()
                    .load_texture("welcome-icon", image, egui::TextureOptions::LINEAR)
            })
            .id();
        let height = ui.available_height();
        ui.add_space(((height - 205.) * 0.43).max(0.));
        ui.vertical_centered(|ui|{
            if height>175. {
                let side=if height>235.{94.}else{60.};
                ui.image((icon,egui::vec2(side,side)));
                ui.add_space(10.);
            }
            ui.heading(l.pick("Drop your AddonPackages folder here","AddonPackages 폴더를 여기에 끌어다 놓으세요"));
            ui.colored_label(colors.muted,if self.page==Page::Backups{
                l.pick("Choose the VAR folder, not the backup folder.","백업 폴더가 아닌 VAR 파일이 있는 폴더를 선택하세요.")
            }else{
                l.pick("You can use any folder containing VAR files. Subfolders are not scanned.","VAR 파일이 있는 다른 폴더도 사용할 수 있습니다. 하위 폴더는 검색하지 않습니다.")
            });
            ui.add_space(8.);
            if theme::primary_button(ui,true,l.pick("Choose VAR folder…", "VAR 폴더 선택…")).on_hover_text(self.folder_hint()).clicked(){
                self.accept_folder_choice(platform::pick_package_folder(self.owner_hwnd,None));
            }
        });
    }
    fn empty_file_message(&self) -> &str {
        let l = self.controller.language;
        if self.controller.loading_folder {
            l.pick(
                "Reading the folder… You can cancel below.",
                "폴더를 읽는 중입니다. 아래에서 읽기를 취소할 수 있습니다.",
            )
        } else if self.controller.folder.is_none() {
            l.pick(
                "Choose a folder containing VAR packages. Subfolders are not scanned.",
                "VAR 패키지가 들어 있는 폴더를 선택하세요. 하위 폴더는 검색하지 않습니다.",
            )
        } else {
            l.pick(
                "No VAR packages were found in this folder. Subfolders are not scanned.",
                "이 폴더에 VAR 패키지가 없습니다. 하위 폴더는 검색하지 않습니다.",
            )
        }
    }
    fn render(&mut self, ui: &mut egui::Ui) {
        theme::sync(ui.ctx(), self.controller.theme);
        let colors = self.controller.theme.palette();
        if let Some(error) = self.reset_error.as_ref() {
            settings::reset_error(ui, self.controller.language, error);
            return;
        }
        if !self.settings_open && !self.busy() && !self.blocked() {
            let dropped = ui.input(|i| i.raw.dropped_files.clone());
            if !dropped.is_empty() {
                if dropped.len() == 1 && dropped[0].path().is_dir() {
                    let path = dropped[0].path();
                    self.page = Page::Files;
                    self.select_folder(path);
                } else {
                    self.error(
                        "Drop one folder containing VAR files.",
                        "VAR 파일이 있는 폴더 하나만 끌어다 놓으세요.",
                        "",
                    );
                }
            }
        }
        if self.settings_open {
            if !self.blocked()
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                self.settings_open = false;
            }
        } else {
            self.list_shortcuts(ui.ctx());
        }
        let panel = egui::Frame::side_top_panel(ui.style()).fill(colors.panel);
        egui::Panel::top("header")
            .frame(panel)
            .show(ui, |ui| self.header(ui));
        self.refresh_filter();
        egui::Panel::bottom("footer")
            .frame(panel)
            .show(ui, |ui| self.footer(ui));
        if !self.settings_open {
            self.keyboard(ui.ctx());
        }
        egui::CentralPanel::default().show(ui, |ui| {
            if self.save_prompt {
                self.save_prompt_panel(ui);
            } else if self.notice.is_some() {
                self.notice_panel(ui);
            } else if !self.controller.blocked_files.is_empty() {
                self.blocked_panel(ui);
            } else if self.confirmation.is_some() {
                self.confirmation_panel(ui);
            } else if self.show_issues {
                self.issues_panel(ui);
            } else if self.settings_open {
                self.settings_page(ui);
            } else if self.controller.loading_folder && self.page != Page::Help {
                if self.page == Page::Files && self.controller.folder.is_some() {
                    self.file_actions(ui);
                }
                self.folder_loading_panel(ui);
            } else if self.page != Page::Help && self.welcome() {
                self.welcome_panel(ui);
            } else {
                self.welcome_icon = None;
                match self.page {
                    Page::Files => {
                        self.file_actions(ui);
                        if self.controller.records.is_empty() {
                            ui.label(self.empty_file_message());
                        } else if self.files_view.active()
                            && self.files_view.count(self.controller.sorted_names.len()) == 0
                        {
                            self.empty_search(ui, false);
                        } else {
                            self.file_table(ui);
                        }
                    }
                    Page::Backups => self.backup_page(ui),
                    Page::Help => self.help_page(ui),
                }
            }
        });
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let (inner, outer, normal) = ui.input(|i| {
            let v = i.viewport();
            (
                v.inner_rect,
                v.outer_rect,
                v.minimized != Some(true)
                    && v.maximized != Some(true)
                    && v.fullscreen != Some(true),
            )
        });
        if normal && let Some(rect) = inner {
            // egui points include the user's UI zoom; persisted native logical
            // geometry must not shrink when Ctrl+plus enlarged only the UI.
            let zoom = ui.ctx().zoom_factor();
            let size = native_window_size(rect, zoom);
            let position = outer.map(|r| [r.min.x * zoom, r.min.y * zoom]);
            let pixels = outer.map(|r| {
                [
                    r.min.x * ui.ctx().pixels_per_point(),
                    r.min.y * ui.ctx().pixels_per_point(),
                ]
            });
            if size != self.controller.window_size
                || position != self.controller.window_position
                || pixels != self.controller.window_position_pixels
            {
                self.controller.window_size = size;
                self.controller.window_position = position;
                self.controller.window_position_pixels = pixels;
                self.controller.mark_dirty();
            }
        }
        self.render(ui);
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.backup_load = None;
        if self.exit_authorized {
            self.controller.shutdown_without_saving();
        } else {
            self.return_to_files();
            self.controller.shutdown();
        }
    }
}

fn issue_label(l: Language, detail: &str) -> String {
    if l == Language::Korean
        && let Some((name, reason)) = detail.split_once(": ")
    {
        if name == "Insufficient disk space" {
            return format!("디스크 공간 부족(필요량 > 여유 공간): {reason}");
        }
        if name == "Cannot read disk space" {
            return format!("디스크 공간 확인 실패: {reason}");
        }
        if reason.starts_with("File is in use or cannot be replaced.") {
            return format!("{name}: 사용 중이거나 교체할 수 없는 파일입니다.");
        }
        if reason.contains("changed after selection") {
            return format!("{name}: 선택 후 파일 또는 연결 기록이 변경되었습니다.");
        }
    }
    detail.to_owned()
}
fn phase_label(l: Language, stage: &str) -> &'static str {
    match stage {
        "preflight" => l.pick("Checking access", "사용 여부 확인 중"),
        "inspect" => l.pick("Reading entries", "내부 파일 확인 중"),
        "verify_index" => l.pick("Checking output entries", "출력 파일 목록 검증 중"),
        "hash" => l.pick("Checking integrity", "무결성 검사 중"),
        "backup" => l.pick("Backing up", "원본 백업 중"),
        "repack" => l.pick("Repacking", "재압축 중"),
        "verify" => l.pick("Verifying", "검증 중"),
        "restore" => l.pick("Restoring", "복구 중"),
        "delete_backup" => l.pick("Deleting backup", "백업 영구 삭제 중"),
        _ => "",
    }
}
fn native_window_size(rect: egui::Rect, zoom: f32) -> [f32; 2] {
    [
        (rect.width() * zoom).max(900.0),
        (rect.height() * zoom).max(600.0),
    ]
}

fn selection_checkbox(
    ui: &mut egui::Ui,
    selected: usize,
    eligible: usize,
    enabled: bool,
    l: Language,
) -> Option<bool> {
    let mut all = eligible != 0 && selected == eligible;
    let hint = if all {
        l.pick("Clear selection", "선택 해제")
    } else {
        l.pick("Select all", "전체 선택")
    };
    let mixed = selected > 0 && !all;
    ui.add_enabled(
        enabled && eligible > 0,
        egui::Checkbox::without_text(&mut all).indeterminate(mixed),
    )
    .on_hover_text(hint)
    .on_disabled_hover_text(if !enabled {
        l.pick(
            "Wait for a current list before selecting.",
            "목록을 새로 고치거나 진행 중인 작업을 마치세요.",
        )
    } else {
        l.pick(
            "No selectable items in this list.",
            "현재 목록에 선택할 수 있는 항목이 없습니다.",
        )
    })
    .changed()
    .then_some(all)
}
fn compact_table(ui: &mut egui::Ui) {
    ui.spacing_mut().item_spacing = egui::vec2(5.0, 2.0);
    ui.spacing_mut().button_padding = egui::vec2(4.0, 2.0);
}
fn table_width_changed(ui: &egui::Ui, salt: &str) -> bool {
    let width = ui.available_width().round();
    let id = ui.scope_id().with(salt);
    ui.data_mut(|d| {
        let before = d.get_temp::<f32>(id);
        d.insert_temp(id, width);
        before.is_some_and(|old| old != width)
    })
}
fn filename_column(min_width: f32) -> Column {
    Column::remainder()
        .resizable(true)
        .clip(true)
        .at_least(min_width)
}
fn responsive_table(ui: &mut egui::Ui, id: &'static str, draw: impl FnOnce(&mut egui::Ui)) {
    // The normal layout fits at 900 points. Horizontal scrolling is only
    // needed below that or when users manually widen other columns.
    let width = ui.available_width().max(750.0);
    egui::ScrollArea::horizontal()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width(width);
            compact_table(ui);
            draw(ui);
        });
}
fn text_cell(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(text);
}
fn sort_tip(response: egui::Response, l: Language, category: bool) -> egui::Response {
    response.on_hover_text(if category {
        l.pick(
            "Left-click to cycle the first group. Right-click to choose it and see counts. No rows are hidden.",
            "좌클릭하면 우선 분류가 순환합니다. 우클릭하면 개수를 보고 직접 선택할 수 있습니다. 다른 항목도 그대로 표시됩니다.",
        )
    } else {
        l.pick(
            "Click to sort. Click again to reverse the order.",
            "클릭하면 정렬하고 다시 클릭하면 순서를 뒤집습니다.",
        )
    })
}
fn sort_header(ui: &mut egui::Ui, label: &str, mark: &str) -> egui::Response {
    let colors = theme::palette(ui);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().max(24.0), 24.0),
        egui::Sense::click(),
    );
    let visuals = ui.style().interact(&response);
    ui.painter().rect_filled(
        rect,
        colors.radius.saturating_sub(2),
        if response.hovered() || response.has_focus() {
            visuals.weak_bg_fill
        } else {
            colors.head
        },
    );
    let text_rect = egui::Rect::from_min_max(
        rect.min + egui::vec2(4.0, 0.0),
        rect.max - egui::vec2(16.0, 0.0),
    );
    let galley = ui.painter().layout_no_wrap(
        label.into(),
        egui::FontId::proportional(13.0),
        visuals.fg_stroke.color,
    );
    ui.painter()
        .with_clip_rect(text_rect.intersect(ui.clip_rect()))
        .galley(
            egui::pos2(text_rect.left(), rect.center().y - galley.size().y / 2.0),
            galley,
            visuals.fg_stroke.color,
        );
    // Draw sort indicators as geometry, independent of installed glyph coverage.
    let center = rect.right_center() - egui::vec2(8.0, 0.0);
    let stroke = egui::Stroke::new(1.4, colors.accent);
    if mark == "↻" {
        let end = 2.3_f32;
        let points: Vec<_> = (0..=24)
            .map(|step| {
                let angle = -2.6 + (end + 2.6) * step as f32 / 24.0;
                center + egui::vec2(angle.cos(), angle.sin()) * 5.0
            })
            .collect();
        let tip = *points.last().expect("non-empty arc");
        let tangent = egui::vec2(-end.sin(), end.cos());
        let normal = egui::vec2(end.cos(), end.sin());
        ui.painter().add(egui::Shape::line(points, stroke));
        ui.painter()
            .line_segment([tip, tip - tangent * 3.7 + normal * 2.1], stroke);
        ui.painter()
            .line_segment([tip, tip - tangent * 3.7 - normal * 2.1], stroke);
    } else if matches!(mark, "↑" | "↓") {
        let direction = egui::vec2(0.0, if mark == "↑" { -10.0 } else { 10.0 });
        ui.painter()
            .arrow(center - direction * 0.5, direction, stroke);
    }
    response.on_hover_text(label)
}
fn backup_label(l: Language, code: &str) -> &str {
    match code {
        "exists" => l.pick("Exists", "있음"),
        "missing" => l.pick("Missing", "없음"),
        _ => l.pick("Unknown", "확인 불가"),
    }
}

fn backup_modified_label(b: &BackupRecord) -> String {
    b.backup_fingerprint
        .as_ref()
        .map(|_| platform::format_local_time(b.modified_ns))
        .unwrap_or_else(|| "—".into())
}
fn backup_date_label(b: &BackupRecord) -> String {
    b.created_ns
        .map(platform::format_local_time)
        .unwrap_or_else(|| "—".into())
}
fn show_restore_details(
    ui: &mut egui::Ui,
    l: Language,
    tasks: &[BackupRecord],
    detail_height: f32,
) {
    let colors = theme::palette(ui);
    let total = tasks.len();
    let overwrite = tasks
        .iter()
        .filter(|b| b.target_fingerprint.is_some())
        .count();
    let recreate = tasks
        .iter()
        .filter(|b| !b.current_unknown && b.target_fingerprint.is_none())
        .count();
    ui.strong(match l {
        Language::English => {
            format!("Restore: {total}  ·  Overwrite: {overwrite}  ·  Recreate: {recreate}")
        }
        Language::Korean => {
            format!("복구 대상 {total}개  ·  덮어쓰기 {overwrite}개  ·  VAR 재생성 {recreate}개")
        }
    });
    // Only render visible rows; users can review every selected item before approving.
    ui.label(
        RichText::new(l.pick("Dates shown in local time", "날짜는 현지 시간 기준입니다"))
            .small()
            .color(colors.muted),
    );
    egui::ScrollArea::vertical()
        .id_salt("restore-details")
        .max_height(detail_height)
        .show_rows(ui, 88.0, tasks.len(), |ui, range| {
            for b in &tasks[range] {
                let path = b.backup_path.display().to_string();
                ui.add(egui::Label::new(RichText::new(b.backup_filename()).strong()).truncate())
                    .on_hover_text(&path);
                let current = b
                    .target_fingerprint
                    .as_ref()
                    .map(|f| platform::format_local_time(f.modified_ns))
                    .unwrap_or_else(|| backup_label(l, App::backup_category(b)).into());
                let date = backup_modified_label(b);
                let current_size = b
                    .target_fingerprint
                    .as_ref()
                    .map(|f| format_size(f.size.into()))
                    .unwrap_or_else(|| l.pick("Missing", "없음").into());
                ui.colored_label(
                    colors.accent,
                    format!(
                        "{} {current_size}  →  {} {}",
                        l.pick("Current VAR", "현재 VAR"),
                        l.pick("After restore", "복구 후"),
                        format_size(b.size.into())
                    ),
                );
                text_cell(
                    ui,
                    &format!(
                        "{}: {}     {}: {current}     {}: {date}",
                        l.pick("Backup date", "백업 날짜"),
                        backup_date_label(b),
                        l.pick("VAR modified", "VAR 수정 날짜"),
                        l.pick("Original VAR modified", "원본 VAR 수정 날짜")
                    ),
                );
                text_cell(ui, &path);
            }
        });
}
fn configure_visuals(ctx: &egui::Context) {
    theme::apply(ctx, Theme::Original);
    #[cfg(windows)]
    if let Some(windows) = std::env::var_os("WINDIR") {
        let directory = PathBuf::from(windows).join("Fonts");
        if let Some(bytes) = korean_font(&directory) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("korean".into(), Arc::new(egui::FontData::from_owned(bytes)));
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("korean".into());
            }
            ctx.set_fonts(fonts);
        }
    }
}

#[cfg(windows)]
fn korean_font(directory: &Path) -> Option<Vec<u8>> {
    // Use installed Windows fonts only. Keep the EXE independent of the
    // working directory, network access and redistributable font files.
    [
        "malgun.ttf",
        "malgunsl.ttf",
        "NotoSansKR-Regular.ttf",
        "NotoSansKR-VF.ttf",
        "gulim.ttc",
        "batang.ttc",
        "malgunbd.ttf",
    ]
    .iter()
    .find_map(|name| {
        std::fs::read(directory.join(name))
            .ok()
            .filter(|bytes| !bytes.is_empty())
    })
}

#[cfg(test)]
mod usability_tests;

#[cfg(test)]
mod tests {
    mod preferences;
    use super::*;
    use crate::{app::controller::Record, model::Fingerprint};
    pub(super) fn render_test(
        ctx: &egui::Context,
        input: egui::RawInput,
        draw: impl FnMut(&mut egui::Ui),
    ) -> egui::FullOutput {
        let mut output = ctx.run_ui(input, draw);
        output.textures_delta.clear();
        output
    }
    pub(super) fn fake_app(count: usize) -> (tempfile::TempDir, App) {
        let temp = tempfile::tempdir().unwrap();
        let mut controller = Controller::new(StateStore::new(temp.path().join("profile")), false);
        for index in 0..count {
            let name = format!("Creator.Package.{index:05}.var");
            controller.records.insert(
                name.clone(),
                Record {
                    name: name.clone(),
                    path: temp.path().join(&name),
                    fingerprint: Fingerprint {
                        size: index as u64 + 100,
                        modified_ns: 1,
                        changed_ns: 1,
                        device: 1,
                        inode: index as u128,
                    },
                    backed_up: false,
                    issue: None,
                    read_only: false,
                    last_repack_ns: None,
                    unpacked_size: Some(2000),
                    estimated_size: Some(2160),
                    change_percent: Some(10.0),
                    fully_stored: Some(false),
                    status: "Calculated".into(),
                },
            );
        }
        controller.sort_records();
        (temp, App::from_controller(controller))
    }
    pub(super) fn backup(name: &str, provenance: &str, exists: bool) -> BackupRecord {
        BackupRecord {
            name: name.into(),
            backup_path: PathBuf::from("synthetic").join(format!("{name}.bak")),
            target_path: PathBuf::from(name),
            size: 100,
            modified_ns: 0,
            created_ns: (provenance == "recorded").then_some(0),
            current_unknown: !exists && provenance == "invalid",
            target_fingerprint: if exists {
                Some(Fingerprint {
                    size: 1,
                    modified_ns: 1,
                    changed_ns: 1,
                    device: 1,
                    inode: 1,
                })
            } else {
                None
            },
            backup_fingerprint: (provenance != "invalid").then_some(Fingerprint {
                size: 100,
                modified_ns: 0,
                changed_ns: 0,
                device: 1,
                inode: 2,
            }),
        }
    }
    #[test]
    fn file_checkboxes_and_calculation_forecast_keep_table_fixed() {
        for l in [Language::English, Language::Korean] {
            for scale in [1.0, 1.25, 2.0] {
                let (_dir, mut app) = fake_app(75);
                app.controller.set_language(l);
                let ctx = egui::Context::default();
                configure_visuals(&ctx);
                let draw = |app: &mut App| {
                    render_test(&ctx, scaled_screen_input(vec![], scale), |ui| {
                        app.render(ui)
                    })
                };
                draw(&mut app);
                let frame = draw(&mut app);
                let names = app.controller.sorted_names.clone();
                let top = text_rect(&frame, l.pick("Filename", "파일명")).left_center()
                    - egui::vec2(26.0, 0.0);
                let check = |i: usize| egui::pos2(top.x, text_rect(&frame, &names[i]).center().y);
                click_position(&ctx, &mut app, check(0), scale);
                click_position(&ctx, &mut app, check(2), scale);
                assert_eq!(app.controller.selected.len(), 2);
                click_position(&ctx, &mut app, top, scale);
                assert_eq!(app.controller.selected.len(), 75);
                click_position(&ctx, &mut app, top, scale);
                assert!(app.controller.selected.is_empty());
                click_position(&ctx, &mut app, check(2), scale);
                let selected = app.controller.selected.clone();
                app.scroll_to = Some(45);
                for _ in 0..35 {
                    draw(&mut app);
                }
                let scrolled = draw(&mut app);
                let before = text_rect(&scrolled, &names[45]);
                app.controller
                    .records
                    .get_mut(&names[2])
                    .unwrap()
                    .estimated_size = None;
                app.controller.mark_dirty();
                let changed = draw(&mut app);
                assert_eq!(before, text_rect(&changed, &names[45]));
                assert!(
                    text_rect(&changed, l.pick("Repack selected", "선택 항목 재압축")).right()
                        < 900.
                );
                assert!(app.confirmation.is_none());
                assert_eq!(app.controller.selected, selected);
            }
        }
    }
    #[test]
    fn about_links_request_only_the_expected_destination_on_click() {
        assert_eq!(
            platform::HUB_PROFILE,
            "https://hub.virtamate.com/members/dmrz.157566/"
        );
        for l in [Language::English, Language::Korean] {
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            let mut view = help::View::default();
            use platform::ProjectLink;
            let tab = help::Tab::About;
            for target in [
                ProjectLink::Creator,
                ProjectLink::Repository,
                ProjectLink::Releases,
                ProjectLink::Issues,
            ] {
                view.tab = tab;
                let mut draw = |events, expected| {
                    let mut requested = false;
                    let frame = render_test(&ctx, screen_input(events), |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let action = help::show(ui, l, &mut view);
                            if let Some(link) = action.link {
                                assert_eq!(link, target);
                                requested = true;
                            }
                            assert!(!action.source);
                        });
                    });
                    assert_eq!(
                        requested, expected,
                        "{l:?} {tab:?} {:?}",
                        frame.platform_output.cursor_icon
                    );
                    frame
                };
                draw(vec![], false);
                let frame = draw(vec![], false);
                assert!(find_text_rect(&frame, "Patreon ↗").is_none());
                let pos = text_rect(
                    &frame,
                    target
                        .url()
                        .trim_start_matches("https://")
                        .trim_end_matches('/'),
                )
                .center();
                let hover = draw(vec![egui::Event::PointerMoved(pos)], false);
                assert_eq!(
                    hover.platform_output.cursor_icon,
                    egui::CursorIcon::PointingHand,
                    "{l:?} {tab:?} {pos:?}"
                );
                for pressed in [true, false] {
                    draw(
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        !pressed,
                    );
                }
                assert_eq!(view.tab, tab);
            }
        }
    }

    #[test]
    fn local_reset_requires_confirmation_and_prevents_resaving_on_exit() {
        for l in [Language::English, Language::Korean] {
            let (_dir, mut app) = fake_app(0);
            app.controller.set_language(l);
            app.controller.persist().unwrap();
            let profile = app.controller.store.app_path();
            let before = std::fs::read(&profile).unwrap();
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            app.page = Page::Help;
            let reset = l.pick("Delete local data", "로컬 데이터 삭제");
            let submit = l.pick("Delete and exit", "삭제 후 종료");
            let start = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            assert!(find_text_rect(&start, crate::DISPLAY_VERSION).is_none());
            let info = click_label(&ctx, &mut app, l.pick("About", "프로그램 정보"), 1.);
            assert!(find_text_rect(&info, crate::DISPLAY_VERSION).is_some());
            app.settings_open = true;
            app.controller.loading_folder = true;
            click_label(&ctx, &mut app, reset, 1.);
            assert!(app.confirmation.is_none());
            app.controller.loading_folder = false;
            click_label(&ctx, &mut app, reset, 1.);
            assert!(matches!(
                app.confirmation,
                Some(Confirmation::DeleteLocalData)
            ));
            click_label(&ctx, &mut app, l.pick("Cancel", "취소"), 1.);
            assert!(!app.exit_authorized && app.confirmation.is_none());
            assert_eq!(std::fs::read(&profile).unwrap(), before);
            click_label(&ctx, &mut app, reset, 1.);
            click_label(&ctx, &mut app, submit, 1.);
            assert!(
                app.exit_authorized && app.reset_error.is_none(),
                "{:?}",
                app.reset_error
            );
            app.controller.mark_dirty();
            app.tick(&ctx);
            eframe::App::on_exit(&mut app, None);
            assert!(!profile.exists());
            let fresh =
                Controller::new(StateStore::new(profile.parent().unwrap().to_owned()), true);
            assert!(fresh.folder.is_none() && !fresh.loading_folder);
            assert_eq!(fresh.language, Language::English);
        }
    }

    #[test]
    fn local_reset_release_log_exits_without_recreating_data() {
        let (_dir, mut app) = fake_app(0);
        app.controller.persist().unwrap();
        let profile = app.controller.store.app_path();
        let log = profile.with_file_name("diagnostic-rust.log");
        std::fs::write(
            &log,
            "1761234567 Starting VARrecomp 1.0.0\n1761234999 Starting VARrecomp 1.0.0\n",
        )
        .unwrap();
        let ctx = egui::Context::default();
        app.delete_local_data(&ctx);
        assert!(app.reset_error.is_none() && app.exit_authorized);
        app.controller.mark_dirty();
        app.tick(&ctx);
        eframe::App::on_exit(&mut app, None);
        assert!(!profile.exists() && !log.exists());
    }

    #[test]
    fn local_reset_error_is_localized_wrapped_and_does_not_leak_log_content() {
        for l in [Language::English, Language::Korean] {
            let (_dir, mut app) = fake_app(0);
            app.controller.set_language(l);
            app.controller.persist().unwrap();
            let profile = app.controller.store.app_path();
            let before = std::fs::read(&profile).unwrap();
            let log = profile.with_file_name("diagnostic-rust.log.1");
            let raw = "private-synthetic-content\n1761234567 Starting VARrecomp 1.0.0\n";
            std::fs::write(&log, raw).unwrap();
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            app.delete_local_data(&ctx);
            assert!(app.exit_authorized && app.reset_error.is_some());
            let mut input = screen_input(vec![]);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(540., 382.));
            input.screen_rect = Some(screen);
            let frame = render_test(&ctx, input, |ui| app.render(ui));
            for label in [
                l.pick(
                    "The check stopped before deletion. No files were deleted.",
                    "삭제 전 검사에서 중단했습니다. 삭제된 파일은 없습니다.",
                ),
                l.pick(
                    "Diagnostic log: diagnostic-rust.log.1",
                    "진단 로그: diagnostic-rust.log.1",
                ),
                l.pick(
                    "The first line does not match a known VARrecomp log format.",
                    "첫 줄이 VARrecomp에서 사용하는 진단 로그 형식과 일치하지 않습니다.",
                ),
                l.pick("Close", "종료"),
            ] {
                assert!(screen.contains_rect(text_rect(&frame, label)), "{label}");
            }
            let shapes = format!("{:?}", frame.shapes);
            assert!(!shapes.contains("private-synthetic-content"));
            assert!(!shapes.contains("Unrecognized, damaged"));
            app.controller.mark_dirty();
            app.tick(&ctx);
            eframe::App::on_exit(&mut app, None);
            assert_eq!(std::fs::read(profile).unwrap(), before);
            assert_eq!(std::fs::read_to_string(log).unwrap(), raw);
        }
    }

    #[test]
    fn local_reset_error_does_not_overwrite_an_unrecognized_file() {
        let (_dir, mut app) = fake_app(0);
        let ctx = egui::Context::default();
        let profile = app.controller.store.app_path();
        std::fs::create_dir_all(profile.parent().unwrap()).unwrap();
        std::fs::write(&profile, b"not app data").unwrap();
        app.delete_local_data(&ctx);
        assert!(app.exit_authorized && app.reset_error.is_some());
        app.tick(&ctx);
        let frame = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        assert!(find_text_rect(&frame, "Local data deletion incomplete").is_some());
        eframe::App::on_exit(&mut app, None);
        assert_eq!(std::fs::read(profile).unwrap(), b"not app data");
    }

    #[test]
    fn help_navigation_returns_to_the_same_subtab_after_reading_licenses() {
        for l in [Language::English, Language::Korean] {
            let (_dir, mut app) = fake_app(0);
            app.controller.set_language(l);
            app.page = Page::Help;
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            assert_eq!(app.help_view.tab, help::Tab::Start);
            click_label(&ctx, &mut app, l.pick("Overview", "개요"), 1.0);
            assert_eq!(app.help_view.tab, help::Tab::Overview);
            click_label(&ctx, &mut app, l.pick("Manual", "설명서"), 1.0);
            assert_eq!(app.help_view.tab, help::Tab::Manual);
            let frame = click_label(&ctx, &mut app, l.pick("Changelog", "업데이트 내역"), 1.0);
            assert_eq!(app.help_view.tab, help::Tab::Changelog);
            assert!(find_text_rect(&frame, "DMRZ STUDIO").is_none());
            click_label(&ctx, &mut app, l.pick("About", "프로그램 정보"), 1.0);
            assert_eq!(app.help_view.tab, help::Tab::About);
            for (doc, label) in [
                (
                    help::Document::License,
                    l.pick("VARrecomp license", "VARrecomp 이용 조건"),
                ),
                (
                    help::Document::Notices,
                    l.pick("Third-party licenses", "외부 라이선스"),
                ),
            ] {
                click_label(&ctx, &mut app, label, 1.0);
                assert_eq!(app.help_view.document, Some(doc));
                click_label(&ctx, &mut app, l.pick("‹ About", "‹ 프로그램 정보"), 1.0);
                assert!(app.help_view.document.is_none());
                assert_eq!(app.help_view.tab, help::Tab::About);
            }
            click_label(&ctx, &mut app, l.pick("Quick Start", "사용 방법"), 1.0);
            assert_eq!(app.help_view.tab, help::Tab::Start);
        }
    }
    #[test]
    fn restore_summary_shares_one_row_with_activity_and_diagnostics_even_after_copy() {
        for l in [Language::English, Language::Korean] {
            let (_tmp, mut app) = fake_app(8);
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            let c = &mut app.controller;
            c.set_language(l);
            c.restored_names.insert(c.sorted_names[0].clone());
            c.issues.push(controller::JobIssue {
                name: c.sorted_names[1].clone(),
                detail: "sample".into(),
                review: true,
            });
            c.last_summary = Some(controller::JobSummary {
                kind: JobKind::Restore,
                success: 5368,
                skipped: 0,
                readonly_skipped: 0,
                failed: 24,
                review: 2,
                stopped: false,
                elapsed: Duration::from_secs(143),
            });
            for (width, height) in [(776., 382.), (900., 600.)] {
                for open in [false, true] {
                    app.controller.activity_open = open;
                    let mut previous = None;
                    for copied in [false, true] {
                        app.copied_at = copied.then(Instant::now);
                        let input = || egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, height),
                            )),
                            ..screen_input(vec![])
                        };
                        render_test(&ctx, input(), |ui| app.render(ui));
                        let frame = render_test(&ctx, input(), |ui| app.render(ui));
                        let left = text_rect(
                            &frame,
                            &format!(
                                "{}  {}",
                                if open { "▼" } else { "▶" },
                                l.pick("Recent activity", "최근 활동")
                            ),
                        );
                        let title = l.pick("Restore complete", "복구 완료");
                        let timed = format!("{title} · 2:23");
                        let heading = find_text_rect(&frame, &timed)
                            .unwrap_or_else(|| text_rect(&frame, title));
                        let issues = text_rect(&frame, l.pick("Issues", "문제 보기"));
                        let restore =
                            text_rect(&frame, l.pick("Show restored files", "복구한 파일 보기"));
                        let copy = text_rect(
                            &frame,
                            if copied {
                                l.pick("Copied", "복사 완료")
                            } else {
                                l.pick("Copy diagnostics", "진단 정보 복사")
                            },
                        );
                        let mut edge = left.right();
                        for item in [
                            heading,
                            text_rect(&frame, l.pick("Failed 24", "실패 24")),
                            text_rect(&frame, l.pick("Review 2", "확인 필요 2")),
                            issues,
                            restore,
                            copy,
                        ] {
                            assert!(
                                item.left() > edge
                                    && item.right() < width
                                    && (item.center().y - left.center().y).abs() < 2.,
                                "{l:?} {width} {left:?} {edge} {item:?}"
                            );
                            edge = item.right();
                        }
                        if !open {
                            assert!(left.center().y > height - 30.);
                        }
                        if let Some(before) = previous {
                            assert_eq!(restore, before);
                        }
                        previous = Some(restore);
                    }
                }
            }
        }
    }
    #[test]
    fn recent_activity_drag_expands_collapsed_pane_and_remembers_height() {
        let (_dir, mut app) = fake_app(100);
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let draw =
            |app: &mut App, events| render_test(&ctx, screen_input(events), |ui| app.render(ui));
        draw(&mut app, vec![]);
        let closed = draw(&mut app, vec![]);
        let stop_y = text_rect(&closed, "Ready").top();
        let grip = (1..36)
            .map(|dy| egui::pos2(450., stop_y - dy as f32))
            .find(|p| hover_cursor(&ctx, &mut app, *p) == egui::CursorIcon::ResizeVertical)
            .expect("resize handle");
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        draw(&mut app, vec![button(grip, true)]);
        let end = grip - egui::vec2(0., 106.);
        draw(&mut app, vec![egui::Event::PointerMoved(end)]);
        draw(&mut app, vec![button(end, false)]);
        let open = draw(&mut app, vec![]);
        let height = app.controller.activity_height;
        assert!(app.controller.activity_open && (height - 106.).abs() < 1.);
        let open_y = text_rect(&open, "Ready").top();
        assert!(open_y < stop_y - 95., "closed {stop_y}, open {open_y}");
        assert!(
            text_rect(&open, &app.controller.sorted_names[1]).bottom()
                < text_rect(&open, "Ready").top()
        );
        click_label(&ctx, &mut app, "▼  Recent activity", 1.);
        let closed = draw(&mut app, vec![]);
        assert!(!app.controller.activity_open);
        assert_eq!(text_rect(&closed, "Ready").top(), stop_y);
        click_label(&ctx, &mut app, "▶  Recent activity", 1.);
        assert!(app.controller.activity_open);
        assert_eq!(app.controller.activity_height, height);
    }
    #[cfg(windows)]
    #[test]
    fn folder_open_rejects_missing_paths_and_non_folders_without_creating_them() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("not-a-folder.txt");
        assert!(platform::open_folder(&path).is_err());
        assert!(!path.exists());
        std::fs::write(&path, b"fixture").unwrap();
        assert!(platform::open_folder(&path).is_err());
        assert!(platform::open_folder(std::path::Path::new(".")).is_err());
    }
    #[test]
    fn single_toggle_and_range_selection() {
        let (_t, mut app) = fake_app(8);
        app.select_index(2, false, false);
        assert_eq!(app.controller.selected.len(), 1);
        app.select_index(4, true, false);
        assert_eq!(app.controller.selected.len(), 2);
        app.select_index(4, true, false);
        assert_eq!(app.controller.selected.len(), 1);
        app.select_index(6, false, true);
        assert_eq!(app.controller.selected.len(), 3);
        assert_eq!(app.cursor.as_ref(), app.controller.sorted_names.get(6));
        assert_eq!(app.anchor.as_ref(), app.controller.sorted_names.get(4));
    }
    #[test]
    fn range_extension_keeps_anchor_but_moves_cursor() {
        let (_t, mut app) = fake_app(8);
        app.select_index(1, false, false);
        app.select_index(2, false, true);
        app.select_index(3, false, true);
        assert_eq!(app.controller.selected.len(), 3);
        assert_eq!(app.cursor.as_ref(), app.controller.sorted_names.get(3));
        assert_eq!(app.anchor.as_ref(), app.controller.sorted_names.get(1));
    }
    #[test]
    fn out_of_range_selection_is_ignored() {
        let (_t, mut app) = fake_app(2);
        app.select_index(0, false, false);
        app.select_index(99, false, false);
        assert_eq!(app.controller.selected.len(), 1);
        assert_eq!(app.cursor.as_ref(), app.controller.sorted_names.first());
    }
    #[test]
    fn headless_main_ui_renders_large_table_with_bounded_shapes() {
        let (_t, mut app) = fake_app(1500);
        app.controller.select_all();
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        for _ in 0..3 {
            let output = render_test(
                &ctx,
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1180.0, 780.0),
                    )),
                    ..Default::default()
                },
                |ui| app.render(ui),
            );
            assert!(!output.shapes.is_empty());
            assert!(
                output.shapes.len() < 1500,
                "Virtual table must only draw visible rows"
            );
        }
    }
    #[test]
    fn compact_navigation_and_language_switch_share_a_row() {
        let (_t, mut app) = fake_app(0);
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let _ = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        let frame = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        assert!(
            (text_rect(&frame, "Files").center().y - text_rect(&frame, "가").center().y).abs()
                < 7.0
        );
        assert!(
            text_rect(&frame, "A").center().x > 800.0,
            "Language switch belongs at the right end: {:?}",
            text_rect(&frame, "A")
        );
        let _ = click_label(&ctx, &mut app, "가", 1.0);
        assert_eq!(app.controller.language, Language::Korean);
        let _ = click_label(&ctx, &mut app, "가", 1.0);
        assert_eq!(app.controller.language, Language::Korean);
        let _ = click_label(&ctx, &mut app, "A", 1.0);
        assert_eq!(app.controller.language, Language::English);
    }
    #[test]
    fn tab_icons_select_their_pages_in_both_languages_at_minimum_width() {
        for language in [Language::English, Language::Korean] {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                let (_temp, mut app) = fake_app(0);
                app.controller.set_language(language);
                app.backups_stale = false;
                let ctx = egui::Context::default();
                configure_visuals(&ctx);
                let _ = render_test(&ctx, scaled_screen_input(vec![], scale), |ui| {
                    app.render(ui)
                });
                let mut frame = render_test(&ctx, scaled_screen_input(vec![], scale), |ui| {
                    app.render(ui)
                });
                for (page, label) in [
                    (
                        Page::Backups,
                        language.pick("Backup / Restore", "백업·복구"),
                    ),
                    (Page::Help, language.pick("Help", "도움말")),
                    (Page::Files, language.pick("Files", "파일 목록")),
                ] {
                    let title = text_rect(&frame, label);
                    let switch = text_rect(&frame, "A");
                    assert!((title.center().y - switch.center().y).abs() < 7.0);
                    assert!(title.right() < switch.left() && switch.right() < 900.0);
                    // Click left of the text, inside each leading icon, not the label.
                    let icon = title.left_center() - egui::vec2(14.0, 0.0);
                    assert!(icon.x >= 0.0);
                    assert_ne!(app.page, page);
                    frame = click_position(&ctx, &mut app, icon, scale);
                    assert_eq!(app.page, page, "{label} icon at {scale}x");
                }
            }
        }
    }
    #[test]
    fn headless_restore_confirmation_does_not_start_worker() {
        let (_t, mut app) = fake_app(1);
        app.confirmation = Some(Confirmation::Restore {
            tasks: vec![backup("한글.var", "unverified", false)],
        });
        let ctx = egui::Context::default();
        for _ in 0..3 {
            let _ = render_test(&ctx, egui::RawInput::default(), |ui| {
                app.confirmation_panel(ui)
            });
        }
        assert!(!app.controller.working);
        assert!(matches!(
            app.confirmation,
            Some(Confirmation::Restore { .. })
        ));
    }
    #[test]
    fn restore_shows_both_dates_and_real_backup_path() {
        let (_temp, mut app) = fake_app(0);
        let ctx = egui::Context::default();
        let mut b = backup("file.var", "unverified", true);
        b.modified_ns = 1_700_000_000_000_000_000;
        b.target_fingerprint.as_mut().unwrap().modified_ns = 1_800_000_000_000_000_000;
        b.backup_path = PathBuf::from("actual-location").join("file.var.bak");
        app.confirmation = Some(Confirmation::Restore {
            tasks: vec![b.clone()],
        });
        let frame = render_test(&ctx, screen_input(vec![]), |ui| app.confirmation_panel(ui));
        text_rect(&frame, b.backup_filename());
        text_rect(
            &frame,
            &format!(
                "Backup date: —     VAR modified: {}     Original VAR modified: {}",
                platform::format_local_time(1_800_000_000_000_000_000),
                platform::format_local_time(b.modified_ns)
            ),
        );
        text_rect(&frame, &b.backup_path.display().to_string());
        let mut second = backup("other.var", "recorded", false);
        second.backup_path = PathBuf::from("another-location").join("other.var.bak");
        app.apply_backup_result(Ok(vec![b, second]));
        assert_eq!(
            app.backups
                .iter()
                .map(|b| b.backup_path.parent().unwrap().to_owned())
                .collect::<Vec<_>>(),
            vec![
                PathBuf::from("actual-location"),
                PathBuf::from("another-location")
            ]
        );
    }
    #[test]
    fn headless_backup_page_handles_deleted_original() {
        let (_t, mut app) = fake_app(0);
        app.page = Page::Backups;
        app.backups_stale = false;
        app.backups.push(backup("한글.var", "recorded", false));
        let ctx = egui::Context::default();
        for _ in 0..3 {
            let _ = render_test(&ctx, egui::RawInput::default(), |ui| app.backup_page(ui));
        }
        assert_eq!(app.page, Page::Backups);
        assert!(!app.controller.working);
    }
    #[test]
    fn hidden_file_page_does_not_receive_selection_keys() {
        let (_t, mut app) = fake_app(5);
        app.page = Page::Help;
        let ctx = egui::Context::default();
        let _ = render_test(
            &ctx,
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| app.keyboard(ui.ctx()),
        );
        assert!(app.controller.selected.is_empty());
    }
    #[test]
    fn completion_review_warning_survives_same_frame_close_request() {
        let (_t, mut app) = fake_app(1);
        app.was_working = true;
        app.controller.review_count = 1;
        app.close_when_idle = true;
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
        let output = render_test(&ctx, input.clone(), |ui| app.tick(ui.ctx()));
        assert!(app.notice.as_ref().is_some_and(|notice| notice.error));
        assert!(!app.close_when_idle);
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, egui::ViewportCommand::CancelClose))
        );
        assert!(
            !commands
                .iter()
                .any(|command| matches!(command, egui::ViewportCommand::Close))
        );
        let next = render_test(&ctx, input, |ui| app.tick(ui.ctx()));
        assert!(
            !app.save_prompt,
            "Synthetic profile close failed: {:?}",
            app.controller.last_save_error
        );
        assert!(
            !next.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .iter()
                .any(|command| matches!(command, egui::ViewportCommand::CancelClose))
        );
    }
    #[test]
    fn backup_category_sort_cycles_without_hiding_rows() {
        let (_t, mut app) = fake_app(0);
        app.backups = vec![
            backup("b.var", "invalid", false),
            backup("c.var", "recorded", true),
            backup("a.var", "unverified", false),
        ];
        for expected in ["exists", "missing", "unknown", "exists"] {
            app.sort_backup_by("current");
            assert_eq!(App::backup_category(&app.backups[0]), expected);
            assert_eq!(app.backups.len(), 3);
        }
    }
    pub(super) fn screen_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            events,
            ..Default::default()
        }
    }
    fn scaled_screen_input(events: Vec<egui::Event>, scale: f32) -> egui::RawInput {
        let mut input = screen_input(events);
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(scale);
        input
    }
    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }
    fn find_text_rect(output: &egui::FullOutput, label: &str) -> Option<egui::Rect> {
        fn find(shape: &egui::Shape, label: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    // The galley origin is the right edge for right-aligned
                    // links, and the center for centered button captions.
                    Some(text.galley.rect.translate(text.pos.to_vec2()))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, label)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|shape| find(&shape.shape, label))
    }
    pub(super) fn text_rect(output: &egui::FullOutput, label: &str) -> egui::Rect {
        find_text_rect(output, label).unwrap_or_else(|| panic!("Missing rendered text: {label}"))
    }
    fn click_label(
        ctx: &egui::Context,
        app: &mut App,
        label: &str,
        scale: f32,
    ) -> egui::FullOutput {
        let output = render_test(ctx, scaled_screen_input(vec![], scale), |ui| app.render(ui));
        let pos = text_rect(&output, label).center();
        assert!(
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0)).contains(pos),
            "Header must remain inside the visible viewport: {label} at {pos:?}"
        );
        click_position(ctx, app, pos, scale)
    }
    fn click_position(
        ctx: &egui::Context,
        app: &mut App,
        pos: egui::Pos2,
        scale: f32,
    ) -> egui::FullOutput {
        pointer_click(
            ctx,
            app,
            pos,
            scale,
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
        )
    }
    pub(super) fn pointer_click(
        ctx: &egui::Context,
        app: &mut App,
        pos: egui::Pos2,
        scale: f32,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        for pressed in [true, false] {
            let input = scaled_screen_input(
                vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers,
                    },
                ],
                scale,
            );
            let _ = render_test(ctx, input, |ui| app.render(ui));
        }
        render_test(ctx, scaled_screen_input(vec![], scale), |ui| app.render(ui))
    }
    fn hover_cursor(ctx: &egui::Context, app: &mut App, pos: egui::Pos2) -> egui::CursorIcon {
        render_test(
            ctx,
            screen_input(vec![egui::Event::PointerMoved(pos)]),
            |ui| app.render(ui),
        )
        .platform_output
        .cursor_icon
    }
    #[test]
    fn list_labels_use_arrow_and_column_divider_keeps_resize_cursor() {
        for page in [Page::Files, Page::Backups] {
            let (_temp, mut app) = fake_app(1);
            app.page = page;
            app.backups_stale = false;
            app.backups = vec![backup("original.var", "recorded", true)];
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            let _ = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            let frame = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            let (name, status, next_header) = if page == Page::Files {
                ("Creator.Package.00000.var", "Calculated", "Est. size")
            } else {
                ("original.var.bak", "Exists", "Backup date")
            };
            let filename = if page == Page::Files {
                "Filename"
            } else {
                "Backup filename"
            };
            for label in [filename, name, "100 B", status] {
                let pos = text_rect(&frame, label).center();
                assert_eq!(
                    hover_cursor(&ctx, &mut app, pos),
                    egui::CursorIcon::Default,
                    "Unexpected pointer on {page:?} {label}"
                );
            }
            // Locate the divider after Size without assuming exact text padding.
            let next = text_rect(&frame, next_header).left_center();
            assert!((1..=12).any(|dx| hover_cursor(
                &ctx,
                &mut app,
                next - egui::vec2(dx as f32, 0.0)
            ) == egui::CursorIcon::ResizeColumn));
        }
    }
    #[test]
    fn file_text_and_empty_cell_space_support_row_and_modifier_clicks() {
        let (_temp, mut app) = fake_app(4);
        let names = app.controller.sorted_names.clone();
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let _ = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        let frame = click_label(&ctx, &mut app, &names[0], 1.0);
        assert_eq!(app.controller.selected, BTreeSet::from([names[0].clone()]));
        let blank = text_rect(&frame, "101 B").left_center() - egui::vec2(12.0, 0.0);
        let frame = pointer_click(
            &ctx,
            &mut app,
            blank,
            1.0,
            egui::PointerButton::Primary,
            egui::Modifiers::CTRL,
        );
        assert_eq!(
            app.controller.selected,
            names[..2].iter().cloned().collect()
        );
        let end = text_rect(&frame, &names[3]).center();
        pointer_click(
            &ctx,
            &mut app,
            end,
            1.0,
            egui::PointerButton::Primary,
            egui::Modifiers::SHIFT,
        );
        assert_eq!(
            app.controller.selected,
            names[1..].iter().cloned().collect()
        );
    }
    #[test]
    fn backup_headers_toggle_only_eligible_rows_and_never_modify_file_selection() {
        for l in [Language::English, Language::Korean] {
            let (_temp, mut app) = fake_app(3);
            app.controller.set_language(l);
            app.controller.select_all();
            let files = app.controller.selected.clone();
            app.backups_stale = false;
            app.page = Page::Backups;
            app.apply_backup_result(Ok(vec![
                backup("A.var", "recorded", true),
                backup("B.var", "unverified", false),
                backup("C.var", "invalid", true),
            ]));
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            let draw = |app: &mut App| render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            draw(&mut app);
            let frame = draw(&mut app);
            assert!(find_text_rect(&frame, l.pick("Select all", "전체 선택")).is_none());
            let header = l.pick("Backup filename", "백업 파일명");
            let top = text_rect(&frame, header).left_center() - egui::vec2(26.0, 0.0);
            let at = |name| egui::pos2(top.x, text_rect(&frame, name).center().y);
            click_position(&ctx, &mut app, at("C.var.bak"), 1.0);
            assert!(app.backup_selected.is_empty());
            click_position(&ctx, &mut app, at("A.var.bak"), 1.0);
            assert_eq!(app.backup_selected, BTreeSet::from(["A.var".into()]));
            click_position(&ctx, &mut app, top, 1.0);
            assert_eq!(
                app.backup_selected,
                BTreeSet::from(["A.var".into(), "B.var".into()])
            );
            click_position(&ctx, &mut app, top, 1.0);
            assert!(app.backup_selected.is_empty());
            assert_eq!(files, app.controller.selected);
            app.backup_state = BackupState::Failed;
            draw(&mut app);
            let stale = text_rect(&draw(&mut app), header).left_center() - egui::vec2(26.0, 0.0);
            click_position(&ctx, &mut app, stale, 1.0);
            assert!(app.backup_selected.is_empty());
        }
    }
    #[test]
    fn backup_toggle_updates_warning_and_estimates_inline_without_running() {
        for l in [Language::English, Language::Korean] {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                let (_temp, mut app) = fake_app(4);
                app.controller.set_language(l);
                app.controller.select_all();
                let ctx = egui::Context::default();
                configure_visuals(&ctx);
                let option = l.pick("Create backup", "백업 생성");
                let draw = |app: &mut App| {
                    render_test(&ctx, scaled_screen_input(vec![], scale), |ui| {
                        app.render(ui)
                    })
                };
                draw(&mut app);
                let before = draw(&mut app);
                let top = text_rect(&before, l.pick("Filename", "파일명"));
                let option_rect = text_rect(&before, option);
                assert!(!app.controller.skip_backup);
                let space = app.controller.space_estimate().unwrap();
                let estimate = app.controller.estimate_repack().unwrap();
                let checked = app.controller.selected.clone();
                let off = click_label(&ctx, &mut app, option, scale);
                assert!(app.controller.skip_backup && !app.busy() && !app.blocked());
                assert_eq!(option_rect, text_rect(&off, option));
                assert_eq!(top, text_rect(&off, l.pick("Filename", "파일명")));
                assert_eq!(checked, app.controller.selected);
                assert!(app.controller.space_estimate().unwrap().peak < space.peak);
                assert_eq!(app.controller.estimate_repack().unwrap(), estimate);
                let icon = text_rect(&off, "!");
                assert!(icon.left() > option_rect.right());
                assert!(off.shapes.iter().any(|s| {
                    matches!(&s.shape, egui::Shape::Path(path)
                        if path.fill == Theme::Original.palette().error && path.points.len() == 3)
                }));
                assert!(
                    diagnostics::build(&app.controller, None)
                        .contains("Create backup (current): no")
                );
                let on = click_label(&ctx, &mut app, option, scale);
                assert!(!app.controller.skip_backup && app.confirmation.is_none());
                assert!(find_text_rect(&on, "!").is_none());
                assert_eq!(option_rect, text_rect(&on, option));
                assert_eq!(top, text_rect(&on, l.pick("Filename", "파일명")));
                assert_eq!(app.controller.space_estimate().unwrap(), space);
                assert_eq!(app.controller.estimate_repack().unwrap(), estimate);
                for kind in [JobKind::Calculate, JobKind::Repack] {
                    app.controller.job_kind = Some(kind);
                    app.controller.working = true;
                    let frame = draw(&mut app);
                    assert_eq!(option_rect, text_rect(&frame, option));
                    assert_eq!(top, text_rect(&frame, l.pick("Filename", "파일명")));
                    click_position(&ctx, &mut app, option_rect.center(), scale);
                    assert!(!app.controller.skip_backup);
                    app.controller.working = false;
                    app.controller.job_kind = None;
                }
            }
        }
    }
    #[test]
    fn repack_click_starts_without_an_extra_confirmation() {
        let (dir, mut app) = fake_app(0);
        let folder = dir.path().join("Synthetic");
        std::fs::create_dir(&folder).unwrap();
        let input = folder.join("sample.var");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&input).unwrap());
        zip.start_file(
            "data.txt",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        std::io::Write::write_all(&mut zip, &[1; 4096]).unwrap();
        zip.finish().unwrap();
        let original = std::fs::read(&input).unwrap();
        app.controller.set_folder(&folder).unwrap();
        app.controller.select_all();
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        click_label(&ctx, &mut app, "Repack selected", 1.);
        assert!(app.confirmation.is_none() && app.controller.working);
        let until = Instant::now() + Duration::from_secs(10);
        while app.busy() {
            assert!(Instant::now() < until);
            app.tick(&ctx);
            thread::yield_now();
        }
        let dir = folder.join(archive::BACKUP_FOLDER_NAME);
        assert_eq!(std::fs::read(dir.join("sample.var.bak")).unwrap(), original);
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
        assert_ne!(std::fs::read(input).unwrap(), original);
    }
    #[test]
    fn backup_name_secondary_click_keeps_path_menu_without_selecting_restore() {
        let (_temp, mut app) = fake_app(0);
        app.page = Page::Backups;
        app.backups_stale = false;
        app.backups = vec![backup("original.var", "recorded", true)];
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let _ = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        let frame = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        let pos = text_rect(&frame, "original.var.bak").center();
        let frame = pointer_click(
            &ctx,
            &mut app,
            pos,
            1.0,
            egui::PointerButton::Secondary,
            egui::Modifiers::NONE,
        );
        assert!(find_text_rect(&frame, "Copy backup file path").is_some());
        assert!(find_text_rect(&frame, "Open backup folder").is_some());
        assert!(app.backup_selected.is_empty());
    }
    #[test]
    fn permanent_deletion_is_immediate_even_if_var_is_missing_and_refreshes_both_lists() {
        for l in [Language::English, Language::Korean] {
            let (temp, mut app) = fake_app(0);
            let folder = temp.path().join("AddonPackages");
            let dir = folder.join(archive::BACKUP_FOLDER_NAME);
            std::fs::create_dir_all(&dir).unwrap();
            let target = folder.join("kept.var");
            std::fs::write(&target, b"untouched").unwrap();
            for name in ["kept.var.bak", "missing.var.bak"] {
                std::fs::write(dir.join(name), [0; 100]).unwrap();
            }
            let original = platform::fingerprint(&target).unwrap();
            app.controller.set_folder(&folder).unwrap();
            app.observed_folder = app.controller.folder.clone();
            app.configure_preview(l, "backups");
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            assert!(app.backup_selected.is_empty());
            let draw = |app: &mut App| render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            draw(&mut app);
            let frame = draw(&mut app);
            assert!(find_text_rect(&frame, l.pick("Backup status", "백업 상태")).is_none());
            let top = text_rect(&frame, l.pick("Backup filename", "백업 파일명")).left_center()
                - egui::vec2(26., 0.);
            click_position(&ctx, &mut app, top, 1.);
            assert_eq!(app.backup_selected.len(), 2);
            let delete = l.pick(
                "Delete 2 backups permanently  ·  200 B",
                "선택한 백업 2개 영구 삭제  ·  200 B",
            );
            click_label(&ctx, &mut app, delete, 1.);
            assert!(app.confirmation.is_none());
            assert!(app.controller.working);
            let deadline = Instant::now() + Duration::from_secs(10);
            while app.busy() || app.backups_stale {
                assert!(Instant::now() < deadline);
                app.tick(&ctx);
                render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
                thread::yield_now();
            }
            assert!(app.backups.is_empty() && app.backup_selected.is_empty());
            assert!(!app.controller.records["kept.var"].backed_up);
            assert_eq!(platform::fingerprint(&target).unwrap(), original);
            assert!(!folder.join("missing.var").exists());
        }
    }
    #[test]
    fn manual_source_link_is_independent_of_the_section_and_body_selection() {
        for l in [Language::English, Language::Korean] {
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            ctx.global_style_mut(|style| style.animation_time = 0.0);
            // Stop at the UI's request boundary; tests never launch a browser.
            let draw = |events, expected_request| {
                let mut requested = false;
                let output = render_test(&ctx, screen_input(events), |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        requested |= help::contents(ui, l, help::Tab::Overview);
                    });
                });
                assert_eq!(requested, expected_request);
                output
            };
            let click = |pos, is_link| {
                for pressed in [true, false] {
                    draw(
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        is_link && !pressed,
                    );
                }
                draw(vec![], false)
            };
            let title = l.pick("VaM compression background", "VaM의 압축 방식 변경");
            let link = l.pick("Official Patch Notes ↗", "공식 패치 노트 ↗");
            let next = l.pick("Loading speed and disk usage", "로딩 속도와 디스크 사용량");
            draw(vec![], false);
            let frame = draw(vec![], false);
            let header = text_rect(&frame, title);
            let source = text_rect(&frame, link);
            assert!(source.left() > header.right() && source.y_range().contains(header.center().y));
            assert!(find_text_rect(&frame, platform::VAM_PATCH_NOTES).is_none());
            let hover = |pos| {
                draw(vec![egui::Event::PointerMoved(pos)], false)
                    .platform_output
                    .cursor_icon
            };
            assert_eq!(hover(header.center()), egui::CursorIcon::Default);
            assert_eq!(hover(source.center()), egui::CursorIcon::PointingHand);
            let folded = text_rect(&frame, next);
            assert_eq!(text_rect(&click(source.center(), true), next), folded);
            let expanded = click(header.center(), false);
            let below = text_rect(&expanded, next);
            assert!(below.top() > folded.top());
            assert_eq!(
                hover(folded.left_center() + egui::vec2(12.0, 0.0)),
                egui::CursorIcon::Text
            );
            assert_eq!(text_rect(&click(source.center(), true), next), below);
            assert_eq!(text_rect(&click(header.center(), false), next), folded);
        }
    }
    #[test]
    fn name_column_follows_window_width_without_hiding_rightmost_columns() {
        for l in [Language::English, Language::Korean] {
            for (page, labels) in [
                (
                    Page::Files,
                    [
                        l.pick("Date modified", "수정한 날짜"),
                        l.pick("Last repack", "최근 재압축 날짜"),
                    ],
                ),
                (
                    Page::Backups,
                    [
                        l.pick("Backup date", "백업 날짜"),
                        l.pick("VAR present", "VAR 파일 유무"),
                    ],
                ),
            ] {
                let (_temp, mut app) = fake_app(40);
                app.controller.set_language(l);
                app.page = page;
                app.backups_stale = false;
                app.backups = vec![backup("synthetic.var", "recorded", true)];
                let ctx = egui::Context::default();
                configure_visuals(&ctx);
                let mut previous: Option<(f32, f32)> = None;
                for width in [1180.0, 900.0, 1500.0, 900.0] {
                    let mut input = screen_input(vec![]);
                    input.screen_rect.as_mut().unwrap().max.x = width;
                    for _ in 0..2 {
                        let _ = render_test(&ctx, input.clone(), |ui| app.render(ui));
                    }
                    let frame = render_test(&ctx, input, |ui| app.render(ui));
                    for label in labels {
                        let bounds = text_rect(&frame, label);
                        assert!(
                            bounds.right() < width,
                            "{page:?}/{l:?} {label} at {bounds:?} outside width {width}"
                        );
                    }
                    let x = text_rect(&frame, labels[1]).left();
                    if let Some((old_width, old_x)) = previous {
                        assert!(
                            (x - old_x - (width - old_width)).abs() < 2.0,
                            "{page:?} last column stuck: {old_x}/{old_width} → {x}/{width}"
                        );
                    }
                    previous = Some((width, x));
                }
            }
        }
    }
    #[test]
    fn selection_tracks_backup_identity_independently_of_var() {
        let (_temp, mut app) = fake_app(0);
        let names = [
            "same.var",
            "target.var",
            "backup.var",
            "record.var",
            "gone.var",
        ];
        let mut changed: Vec<_> = names
            .iter()
            .map(|name| backup(name, "recorded", true))
            .collect();
        app.apply_backup_result(Ok(changed.clone()));
        app.backup_selected = names.into_iter().map(str::to_owned).collect();
        changed[1].target_fingerprint.as_mut().unwrap().inode += 1;
        changed[2].backup_fingerprint.as_mut().unwrap().changed_ns += 1;
        changed[3].backup_path = PathBuf::from("other-location");
        changed[4].target_fingerprint = None;
        app.apply_backup_result(Ok(changed));
        assert_eq!(
            app.backup_selected,
            BTreeSet::from(["same.var".into(), "target.var".into(), "gone.var".into()])
        );
    }
    #[test]
    fn long_backup_review_keeps_warnings_and_actions_above_expanded_activity() {
        for l in [Language::Korean, Language::English] {
            let (_dir, mut app) = fake_app(0);
            app.controller.set_language(l);
            app.page = Page::Backups;
            app.backups_stale = false;
            app.controller.activity_open = true;
            app.controller.activity_height = 400.;
            let tasks = (0..100)
                .map(|i| backup(&format!("package.{i}.var"), "unverified", false))
                .collect();
            app.confirmation = Some(Confirmation::Restore { tasks });
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            let draw = |app: &mut App| render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            draw(&mut app);
            draw(&mut app);
            let frame = draw(&mut app);
            let target = l.pick("Overwrite and restore", "덮어쓰기 및 복구");
            let bottom = text_rect(&frame, target).bottom();
            let footer = text_rect(&frame, l.pick("Copy diagnostics", "진단 정보 복사")).top();
            assert!(
                bottom + 20. < footer,
                "{target}: bottom {bottom}, footer {footer}"
            );
            click_label(&ctx, &mut app, l.pick("Cancel", "취소"), 1.);
            assert!(app.confirmation.is_none() && !app.busy());
            assert_eq!(app.controller.activity_height, 400.);
            assert!(app.controller.activity_open);
        }
    }
    #[test]
    fn mixed_restore_has_unambiguous_totals_and_both_dates() {
        let ctx = egui::Context::default();
        let tasks = [
            backup("one.var", "recorded", true),
            backup("two.var", "unverified", false),
        ];
        let frame = render_test(&ctx, screen_input(vec![]), |ui| {
            show_restore_details(ui, Language::English, &tasks, 190.0)
        });
        text_rect(&frame, "Restore: 2  ·  Overwrite: 1  ·  Recreate: 1");
        text_rect(&frame, "one.var.bak");
        text_rect(&frame, "two.var.bak");
        let unknown = backup("unknown.var", "invalid", false);
        assert_eq!(App::backup_category(&unknown), "unknown");
        assert_eq!(App::backup_category(&tasks[1]), "missing");
    }
    #[test]
    fn blocked_page_is_inline_and_cancel_does_not_start_work() {
        for l in [Language::English, Language::Korean] {
            let (_temp, mut app) = fake_app(1);
            app.controller.set_language(l);
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            app.controller.blocked_files = vec!["Synthetic.var".to_string()];
            assert!(app.blocked());
            for _ in 0..2 {
                let frame = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
                text_rect(&frame, "Synthetic.var");
                text_rect(&frame, l.pick("Recheck and restore", "다시 확인 후 복구"));
                assert!(
                    find_text_rect(&frame, l.pick("Repack selected", "선택 항목 재압축")).is_none()
                );
            }
            let _ = click_label(&ctx, &mut app, l.pick("Cancel", "취소"), 1.0);
            assert!(!app.blocked());
            assert!(!app.controller.working);
        }
    }
    #[test]
    fn korean_vam_block_shows_the_reason_without_raw_english() {
        let (_temp, mut app) = fake_app(1);
        app.controller.set_language(Language::Korean);
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let reason = "VaM.exe is running. Close VaM and check again.";
        app.controller.vam_blocked = true;
        app.controller.blocked_files = vec![reason.to_string()];
        let frame = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        text_rect(
            &frame,
            "VaM이 실행 중입니다. 재압축하거나 복구하려면 VaM을 종료한 뒤 다시 확인하세요.",
        );
        assert!(find_text_rect(&frame, reason).is_none());
    }
    #[test]
    fn write_buttons_require_valid_settings_and_accessible_backups() {
        let (_temp, mut app) = fake_app(1);
        assert!(app.writable());
        app.controller.app_read_error = Some("simulated".to_owned());
        assert!(!app.writable());
        app.controller.app_read_error = None;
        app.controller.backup_names_unknown = true;
        assert!(!app.writable());
    }
    #[test]
    fn hidden_logic_ticks_consume_finished_runs_before_the_first_paint() {
        for (minimized, occluded) in [(true, false), (false, true), (false, false)] {
            let (_temp, mut app) = fake_app(1);
            let ctx = egui::Context::default();
            let mut input = screen_input(vec![]);
            let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            viewport.minimized = Some(minimized);
            viewport.occluded = Some(occluded);
            app.controller.mascot_run = 1;
            app.controller.mascot_status = controller::MascotStatus::Succeeded;
            let _ = ctx.run_logic(&input, |ctx| app.tick(ctx));
            let frame = render_test(&ctx, screen_input(vec![]), |ui| {
                let lane = ui.max_rect();
                app.show_mascot(ui, lane, lane.right(), None);
            });
            let painted = frame
                .shapes
                .iter()
                .any(|s| matches!(s.shape, egui::Shape::Mesh(_)));
            assert_eq!(painted, !minimized && !occluded);
        }
    }
    #[test]
    fn last_repack_pop_stays_in_the_live_lane_in_both_languages() {
        fn origin(frame: &egui::FullOutput) -> egui::Pos2 {
            frame
                .shapes
                .iter()
                .find_map(|s| {
                    let egui::Shape::Mesh(mesh) = &s.shape else {
                        return None;
                    };
                    mesh.vertices
                        .iter()
                        .any(|v| {
                            v.color == egui::Color32::from_rgb(255, 202, 43)
                                || v.color == egui::Color32::from_rgb(255, 241, 188)
                        })
                        .then_some(s.clip_rect.min)
                })
                .expect("visible box in footer")
        }
        for lang in [Language::English, Language::Korean] {
            let (_temp, mut app) = fake_app(1);
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            let draw = |app: &mut App| render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            let c = &mut app.controller;
            c.set_language(lang);
            c.select_all();
            c.job_kind = Some(JobKind::Repack);
            c.working = true;
            c.total = 1;
            c.mascot_run += 1;
            c.mascot_status = controller::MascotStatus::Running;
            c.current_file = c.sorted_names[0].clone();
            for _ in 0..3 {
                draw(&mut app);
            }
            let live = draw(&mut app);
            let label = lang.pick("Estimated time remaining: <1 s", "예상 남은 시간: 1초 미만");
            assert!(find_text_rect(&live, label).is_some());
            let pos = origin(&live);
            let c = &mut app.controller;
            c.working = false;
            c.job_kind = None;
            c.completed = 1;
            c.mascot_status = controller::MascotStatus::Succeeded;
            c.last_summary = Some(controller::JobSummary {
                kind: JobKind::Repack,
                success: 1,
                skipped: 0,
                readonly_skipped: 0,
                failed: 0,
                review: 0,
                stopped: false,
                elapsed: Duration::from_secs(11),
            });
            for _ in 0..3 {
                let result = draw(&mut app);
                assert!(find_text_rect(&result, label).is_none());
                assert_eq!(pos, origin(&result), "{lang:?}");
            }
        }
    }
    #[test]
    fn every_worker_phase_has_a_bilingual_progress_label() {
        for stage in [
            "preflight",
            "inspect",
            "verify_index",
            "hash",
            "backup",
            "repack",
            "verify",
            "restore",
            "delete_backup",
        ] {
            let en = phase_label(Language::English, stage);
            let ko = phase_label(Language::Korean, stage);
            assert!(!en.is_empty() && !ko.is_empty() && en != ko);
        }
    }
    #[cfg(windows)]
    #[test]
    fn alternative_windows_font_can_replace_missing_malgun() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(korean_font(temp.path()), None);
        std::fs::write(temp.path().join("gulim.ttc"), b"test").unwrap();
        assert_eq!(korean_font(temp.path()).as_deref(), Some(&b"test"[..]));
    }
    #[test]
    fn real_sort_clicks_never_move_either_table_at_minimum_size() {
        for language in [Language::English, Language::Korean] {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                for page in [Page::Files, Page::Backups] {
                    let (_temp, mut app) = fake_app(20);
                    app.controller.language = language;
                    app.page = page;
                    app.backups_stale = false;
                    app.backups = vec![
                        backup("a.var", "recorded", true),
                        backup("b.var", "unverified", false),
                        backup("c.var", "invalid", false),
                    ];
                    let ctx = egui::Context::default();
                    configure_visuals(&ctx);
                    let _ = render_test(&ctx, scaled_screen_input(vec![], scale), |ui| {
                        app.render(ui)
                    });
                    let initial = render_test(&ctx, scaled_screen_input(vec![], scale), |ui| {
                        app.render(ui)
                    });
                    assert_eq!(ctx.pixels_per_point(), scale);
                    let filename = if page == Page::Files {
                        language.pick("Filename", "파일명")
                    } else {
                        language.pick("Backup filename", "백업 파일명")
                    };
                    let original = text_rect(&initial, filename);
                    let columns = if page == Page::Files {
                        vec![
                            (language.pick("Size", "현재 크기"), "size"),
                            (language.pick("Est. size", "예상 크기"), "unpacked"),
                            (language.pick("Change", "증감률"), "change"),
                            (language.pick("State", "상태"), "status"),
                            (language.pick("Backup", "백업"), "backup"),
                            (language.pick("Date modified", "수정한 날짜"), "modified"),
                            (language.pick("Last repack", "최근 재압축 날짜"), "repacked"),
                            (filename, "name"),
                        ]
                    } else {
                        vec![
                            (language.pick("Backup size", "백업 크기"), "size"),
                            (language.pick("VAR present", "VAR 파일 유무"), "current"),
                            (language.pick("Backup date", "백업 날짜"), "date"),
                            (filename, "name"),
                        ]
                    };
                    let assert_unclipped = |output: &egui::FullOutput| {
                        for (label, _) in &columns {
                            let (text, clip) = output
                                .shapes
                                .iter()
                                .find_map(|c| match &c.shape {
                                    egui::Shape::Text(t) if t.galley.job.text == *label => {
                                        Some((t, c.clip_rect))
                                    }
                                    _ => None,
                                })
                                .unwrap_or_else(|| panic!("Header not drawn: {label}"));
                            let bounds = egui::Rect::from_min_size(text.pos, text.galley.size());
                            assert!(
                                clip.expand(0.51 / scale).contains_rect(bounds),
                                "Header clipped: {label} ({language:?}/{scale}/{page:?}), text {bounds:?}, clip {clip:?}"
                            );
                        }
                    };
                    assert_unclipped(&initial);
                    for &(column, expected) in &columns {
                        for _ in 0..3 {
                            let output = click_label(&ctx, &mut app, column, scale);
                            assert_eq!(
                                if page == Page::Files {
                                    app.controller.sort_column.as_str()
                                } else {
                                    app.backup_sort
                                },
                                expected,
                                "The pointer click must actually activate the intended header"
                            );
                            assert_unclipped(&output);
                            let actual = text_rect(&output, filename);
                            assert!(
                                (original.top() - actual.top()).abs() < 0.1,
                                "Table moved after {column}: {original:?} -> {actual:?}; {language:?}/{scale}/{page:?}"
                            );
                            assert_eq!(original.height(), actual.height());
                        }
                    }
                    assert_eq!(
                        if page == Page::Files {
                            app.controller.sort_column.as_str()
                        } else {
                            app.backup_sort
                        },
                        "name"
                    );
                }
            }
        }
    }
    #[test]
    fn backup_missing_metadata_stays_last_and_never_masquerades_as_epoch_or_zero() {
        let (_temp, mut app) = fake_app(0);
        let missing = backup("a-unknown.var", "invalid", false);
        let mut epoch = backup("b-epoch.var", "recorded", true);
        epoch.size = 0;
        let mut later = backup("c-later.var", "recorded", true);
        later.created_ns = Some(1_700_000_000_000_000_000);
        later.modified_ns = -1;
        assert_eq!(backup_modified_label(&missing), "—");
        assert_eq!(
            backup_modified_label(&epoch),
            platform::format_local_time(0)
        );
        app.backups = vec![missing.clone(), later, epoch];
        for column in ["date", "size"] {
            for expected_first in ["b-epoch.var", "c-later.var"] {
                app.sort_backup_by(column);
                assert_eq!(app.backups.first().unwrap().name, expected_first);
                assert_eq!(app.backups.last().unwrap().name, missing.name);
            }
        }
        let ctx = egui::Context::default();
        let frame = render_test(&ctx, screen_input(vec![]), |ui| {
            show_restore_details(
                ui,
                Language::English,
                &[missing.clone(), app.backups[0].clone()],
                190.0,
            )
        });
        text_rect(
            &frame,
            "Backup date: —     VAR modified: Unknown     Original VAR modified: —",
        );
    }
    #[test]
    fn explicit_sort_resets_scrolled_file_and_backup_lists_without_changing_selection() {
        for page in [Page::Files, Page::Backups] {
            let (_temp, mut app) = fake_app(150);
            app.controller.select_all();
            let selected = app.controller.selected.clone();
            app.backups_stale = false;
            app.apply_backup_result(Ok(app
                .controller
                .sorted_names
                .iter()
                .map(|n| backup(n, "recorded", true))
                .collect()));
            let backup_selected = app.backup_selected.clone();
            app.page = page;
            let first = if page == Page::Files {
                app.controller.sorted_names[0].clone()
            } else {
                app.backups[0].backup_filename().to_owned()
            };
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            for _ in 0..2 {
                let _ = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            }
            let initial = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            let pos = text_rect(&initial, &first).center();
            let wheel = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -2200.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = render_test(
                &ctx,
                screen_input(vec![egui::Event::PointerMoved(pos), wheel]),
                |ui| app.render(ui),
            );
            for _ in 0..40 {
                let _ = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            }
            let scrolled = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            assert!(
                find_text_rect(&scrolled, &first).is_none(),
                "Setup must scroll past the first row: {page:?}"
            );
            if page == Page::Files {
                app.controller.sort_records();
            } else {
                app.sort_backups();
            }
            let refreshed = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
            assert!(
                find_text_rect(&refreshed, &first).is_none(),
                "Background sorting must keep the viewport"
            );
            let out = click_label(
                &ctx,
                &mut app,
                if page == Page::Files {
                    "Date modified"
                } else {
                    "Backup date"
                },
                1.0,
            );
            assert!(
                find_text_rect(&out, &first).is_some(),
                "Explicit sort should show row zero: {page:?}"
            );
            assert_eq!(app.controller.selected, selected);
            assert_eq!(app.backup_selected, backup_selected);
        }
    }
    #[test]
    fn folder_picker_cancel_preserves_selection_and_view() {
        let (_temp, mut app) = fake_app(40);
        app.select_index(20, false, false);
        app.scroll_to = Some(20);
        app.type_prefix = "creator".to_string();
        app.accept_folder_choice(Ok(None));
        assert_eq!(app.scroll_to, Some(20));
        assert_eq!(app.cursor.as_ref(), app.controller.sorted_names.get(20));
        assert_eq!(app.type_prefix, "creator");
        assert!(!app.busy());
        assert!(app.notice.is_none());
    }
    #[test]
    fn cancelling_a_file_refresh_does_not_consume_first_backup_read() {
        let (_temp, mut app) = fake_app(1);
        app.controller.loading_folder = true;
        app.stop_current_operation();
        assert!(app.backups_stale);
        assert_eq!(app.backup_state, BackupState::Unread);
    }
    #[test]
    fn unavailable_backup_list_is_not_reported_as_empty() {
        let (temp, mut app) = fake_app(0);
        app.controller.folder = Some(temp.path().to_owned());
        app.page = Page::Backups;
        app.backups_stale = false;
        app.apply_backup_result(Err("simulated I/O failure".into()));
        app.notice = None;
        let ctx = egui::Context::default();
        let frame = render_test(&ctx, screen_input(vec![]), |ui| app.backup_page(ui));
        text_rect(
            &frame,
            "Backup list unavailable. Refresh backups to try again.",
        );
        app.apply_backup_result(Ok(vec![]));
        let frame = render_test(&ctx, screen_input(vec![]), |ui| app.backup_page(ui));
        text_rect(&frame, "No backups found in the selected folder.");
    }
    #[test]
    fn close_save_failure_requires_a_deliberate_choice() {
        for action in ["Keep open", "Retry save and exit", "Exit without saving"] {
            let (temp, mut app) = fake_app(0);
            // A file cannot be used as a directory. No real profile is involved.
            let blocker = temp.path().join("blocked");
            std::fs::write(&blocker, b"synthetic fixture").unwrap();
            app.controller = Controller::new(StateStore::new(blocker.join("profile")), false);
            app.controller.mark_dirty();
            let ctx = egui::Context::default();
            configure_visuals(&ctx);
            let mut input = screen_input(vec![]);
            input
                .viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
            let output = render_test(&ctx, input, |ui| app.tick(ui.ctx()));
            assert!(
                output.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .iter()
                    .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose))
            );
            assert!(app.save_prompt && !app.exit_authorized);
            if action == "Retry save and exit" {
                std::fs::remove_file(&blocker).unwrap();
            }
            let _ = click_label(&ctx, &mut app, action, 1.0);
            assert!(
                !app.save_prompt,
                "Unexpected prompt after {action}: {:?}",
                app.controller.last_save_error
            );
            assert_eq!(app.exit_authorized, action != "Keep open");
            if action == "Exit without saving" {
                assert!(blocker.is_file());
            }
        }
    }
    #[test]
    fn invalid_backups_are_removed_from_initial_and_refreshed_selection() {
        let (temp, mut app) = fake_app(1);
        let valid = "valid.var".to_owned();
        let invalid = "invalid.var".to_owned();
        app.controller.folder = Some(temp.path().to_owned());
        app.controller.selected = [valid.clone(), invalid.clone()].into_iter().collect();
        for refresh in [false, true] {
            let (sender, receiver) = mpsc::sync_channel(1);
            app.backup_load = Some(BackupLoad {
                folder: temp.path().to_owned(),
                receiver,
                stop: Arc::new(AtomicBool::new(false)),
            });
            sender
                .send(Ok((
                    vec![
                        backup(&valid, "recorded", true),
                        backup(&invalid, "invalid", true),
                    ],
                    true,
                )))
                .unwrap();
            app.poll_backups();
            if refresh {
                assert_eq!(app.backup_selected, [valid.clone()].into_iter().collect());
            } else {
                assert!(app.backup_selected.is_empty(), "Restore starts unchecked");
                app.backup_selected.extend([valid.clone(), invalid.clone()]);
            }
        }
    }
    #[test]
    fn cancelling_backup_read_discards_late_response_and_keeps_previous_list() {
        let (temp, mut app) = fake_app(0);
        app.controller.folder = Some(temp.path().to_owned());
        app.backups = vec![backup("previous.var", "recorded", true)];
        let (sender, receiver) = mpsc::sync_channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        app.backup_load = Some(BackupLoad {
            folder: temp.path().to_owned(),
            receiver,
            stop: stop.clone(),
        });
        app.stop_current_operation();
        assert!(!app.busy());
        assert!(stop.load(Ordering::Relaxed));
        assert_eq!(app.backup_state, BackupState::Cancelled);
        assert!(
            !app.backups_stale,
            "Cancelled reads must not automatically restart"
        );
        assert!(
            sender
                .send(Ok((vec![backup("late.var", "recorded", true)], true)))
                .is_err()
        );
        app.poll_backups();
        assert_eq!(app.backups[0].name, "previous.var");
    }
    #[test]
    fn cancelling_folder_refresh_does_not_auto_start_backup_read() {
        let (temp, mut app) = fake_app(0);
        app.controller.folder = Some(temp.path().to_owned());
        app.controller.loading_folder = true;
        app.page = Page::Backups;
        app.backups_stale = true;
        app.backups = vec![backup("previous.var", "recorded", true)];
        app.stop_current_operation();
        let ctx = egui::Context::default();
        let _ = render_test(&ctx, screen_input(vec![]), |ui| app.backup_page(ui));
        assert!(!app.busy());
        assert!(!app.backups_stale);
        assert!(app.backup_read_workers.is_empty());
        assert_eq!(app.backups[0].name, "previous.var");
    }
    #[test]
    fn first_down_selects_first_row_then_moves_normally() {
        let (_temp, mut app) = fake_app(4);
        let ctx = egui::Context::default();
        let _ = render_test(
            &ctx,
            screen_input(vec![key_event(egui::Key::ArrowDown)]),
            |ui| app.keyboard(ui.ctx()),
        );
        assert_eq!(app.cursor.as_ref(), app.controller.sorted_names.first());
        let _ = render_test(
            &ctx,
            screen_input(vec![key_event(egui::Key::ArrowDown)]),
            |ui| app.keyboard(ui.ctx()),
        );
        assert_eq!(app.cursor.as_ref(), app.controller.sorted_names.get(1));
    }
    #[test]
    fn ime_commit_selects_korean_filename_without_consuming_composition_navigation() {
        let (_temp, mut app) = fake_app(2);
        app.controller.sorted_names = vec!["가나다.var".into(), "한글.var".into()];
        let ctx = egui::Context::default();
        let _ = render_test(
            &ctx,
            screen_input(vec![
                egui::Event::Ime(egui::ImeEvent::Preedit {
                    text: "ㅎ".into(),
                    active_range_chars: Some(0..1),
                }),
                key_event(egui::Key::ArrowDown),
            ]),
            |ui| app.keyboard(ui.ctx()),
        );
        assert!(app.cursor.is_none());
        assert!(app.type_prefix.is_empty());
        let _ = render_test(
            &ctx,
            screen_input(vec![key_event(egui::Key::ArrowDown)]),
            |ui| app.keyboard(ui.ctx()),
        );
        assert!(
            app.cursor.is_none(),
            "Candidate navigation must not select file rows"
        );
        let _ = render_test(
            &ctx,
            screen_input(vec![egui::Event::Ime(egui::ImeEvent::Commit("한".into()))]),
            |ui| app.keyboard(ui.ctx()),
        );
        assert_eq!(app.type_prefix, "한");
        assert_eq!(app.cursor.as_deref(), Some("한글.var"));
        assert!(app.ime_preedit.is_empty());
        app.page = Page::Help;
        let _ = render_test(
            &ctx,
            screen_input(vec![egui::Event::Ime(egui::ImeEvent::Commit("가".into()))]),
            |ui| app.keyboard(ui.ctx()),
        );
        assert_eq!(app.type_prefix, "한");
    }
    #[test]
    fn slow_ime_composition_keeps_preceding_filename_prefix() {
        let (_temp, mut app) = fake_app(2);
        app.controller.sorted_names = vec!["글.var".into(), "한글.var".into()];
        app.type_prefix = "한".into();
        app.ime_preedit = "ㄱ".into();
        app.type_deadline = Instant::now() - Duration::from_secs(5);
        let ctx = egui::Context::default();
        let _ = render_test(
            &ctx,
            screen_input(vec![egui::Event::Ime(egui::ImeEvent::Commit("글".into()))]),
            |ui| app.keyboard(ui.ctx()),
        );
        assert_eq!(app.type_prefix, "한글");
        assert_eq!(app.cursor.as_deref(), Some("한글.var"));
    }
    #[test]
    fn persisted_window_size_is_independent_of_ui_zoom_at_each_display_scale() {
        for native_scale in [1.0, 1.25, 1.5, 2.0] {
            for zoom in [0.75, 1.0, 1.25, 1.5, 2.0] {
                let rect = egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(3840.0, 2160.0) / (native_scale * zoom),
                );
                let actual = native_window_size(rect, zoom);
                assert!((actual[0] - 3840.0 / native_scale).abs() < 0.01);
                assert!((actual[1] - 2160.0 / native_scale).abs() < 0.01);
            }
        }
    }
    #[test]
    fn ime_is_requested_only_for_idle_file_list_without_other_input_focus() {
        let (_temp, mut app) = fake_app(3);
        let ctx = egui::Context::default();
        let out = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        assert!(out.platform_output.ime.is_some());
        app.page = Page::Help;
        let out = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        assert!(out.platform_output.ime.is_none());
        app.page = Page::Files;
        app.controller.loading_folder = true;
        let out = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        assert!(out.platform_output.ime.is_none());
        app.controller.loading_folder = false;
        let out = render_test(&ctx, screen_input(vec![]), |ui| {
            ui.text_edit_singleline(&mut String::new()).request_focus();
            app.render(ui);
        });
        assert!(app.ime_preedit.is_empty());
        // A focused TextEdit may request its own IME; the list must not own input.
        assert!(!app.accepts_file_keys(&ctx));
        assert!(!out.shapes.is_empty());
    }
    #[test]
    fn empty_file_states_have_distinct_bilingual_guidance() {
        let (temp, mut app) = fake_app(0);
        for language in [Language::English, Language::Korean] {
            app.controller.language = language;
            app.controller.folder = None;
            let no_folder = app.empty_file_message().to_owned();
            app.controller.loading_folder = true;
            let loading = app.empty_file_message().to_owned();
            app.controller.loading_folder = false;
            app.controller.folder = Some(temp.path().to_owned());
            let empty = app.empty_file_message().to_owned();
            assert_ne!(no_folder, loading);
            assert_ne!(empty, loading);
            assert_ne!(no_folder, empty);
        }
    }
    #[test]
    fn bilingual_minimum_layout_and_sort_header_height_are_stable() {
        for l in [Language::English, Language::Korean] {
            for scale in [1.0, 1.25, 1.5, 2.0] {
                let (_t, mut app) = fake_app(80);
                app.controller.set_language(l);
                let ctx = egui::Context::default();
                configure_visuals(&ctx);
                ctx.set_pixels_per_point(scale);
                for page in [Page::Files, Page::Backups, Page::Help] {
                    app.page = page;
                    app.backups_stale = false;
                    let out = render_test(
                        &ctx,
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(900.0, 600.0),
                            )),
                            ..Default::default()
                        },
                        |ui| app.render(ui),
                    );
                    assert!(!out.shapes.is_empty());
                }
                let _ = render_test(&ctx, egui::RawInput::default(), |ui| {
                    ui.set_width(70.0);
                    for mark in ["", "↑", "↓", "↻"] {
                        assert_eq!(
                            sort_header(ui, l.pick("Current size", "현재 크기"), mark)
                                .rect
                                .height(),
                            24.0
                        );
                    }
                });
            }
        }
    }
}
