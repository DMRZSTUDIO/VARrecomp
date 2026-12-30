//! Filtering is a view only. Hidden selections can never be acted on by accident.
use super::*;
use crate::model::Fingerprint;

/// A result view does not inherit hidden checks, including when a file search
/// was active before switching to Backups. Never reselect a replaced VAR.
pub(super) struct PreviousView {
    view: Filter,
    checked: BTreeMap<String, Fingerprint>,
    priority: BTreeMap<String, Fingerprint>,
    sort: (String, bool, Option<String>),
    anchor: Option<String>,
    cursor: Option<String>,
}

#[derive(Default)]
pub(super) struct Filter {
    pub query: String,
    key: String,
    revision: u64,
    indices: Vec<usize>,
    pub request_focus: bool,
    restored: Option<BTreeMap<String, Fingerprint>>,
    highlight_until: Option<Instant>,
}
impl Filter {
    pub fn active(&self) -> bool {
        self.restored.is_some() || self.searching()
    }
    pub fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }
    pub fn highlighting(&self) -> bool {
        self.highlight_until.is_some_and(|t| Instant::now() < t)
    }
    pub fn refresh(
        &mut self,
        revision: u64,
        n: usize,
        mut matches: impl FnMut(usize, &str, Option<&BTreeMap<String, Fingerprint>>) -> bool,
    ) {
        let key = self.query.trim().to_lowercase();
        if self.key == key && self.revision == revision {
            return;
        }
        self.revision = revision;
        self.key = key;
        self.indices.clear();
        if self.active() {
            self.indices
                .extend((0..n).filter(|&i| matches(i, &self.key, self.restored.as_ref())));
        }
    }
    pub fn count(&self, n: usize) -> usize {
        if self.active() { self.indices.len() } else { n }
    }
    pub fn index(&self, i: usize) -> usize {
        if self.active() { self.indices[i] } else { i }
    }
    pub fn position(&self, i: usize) -> Option<usize> {
        if self.active() {
            self.indices.binary_search(&i).ok()
        } else {
            Some(i)
        }
    }
    pub fn field(&mut self, ui: &mut egui::Ui, l: Language, id: &str) -> bool {
        let width = (ui.available_width() - 36.).clamp(80., 275.);
        let r = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id_salt(id)
                .hint_text(l.pick("Find  Ctrl+F", "검색  Ctrl+F"))
                .desired_width(width)
                .char_limit(256),
        ).on_hover_text(if id == "file-search" {
            l.pick("Search VAR names, including a pasted .var.bak filename. Ctrl+F to focus, Esc to clear.",
                "VAR 파일명을 검색합니다. .var.bak 파일명도 붙여넣을 수 있습니다. Ctrl+F로 검색, Esc로 지우기")
        } else {
            l.pick("Find a backup by filename. Ctrl+F to focus, Esc to clear.", "백업 파일명을 검색합니다. Ctrl+F로 검색, Esc로 지우기")
        }).on_disabled_hover_text(l.pick("Wait for the current operation to finish.", "진행 중인 작업이 끝나면 검색할 수 있습니다."));
        if std::mem::take(&mut self.request_focus) {
            r.request_focus();
        }
        let mut changed = r.changed();
        if self.searching()
            && ui
                .small_button("×")
                .on_hover_text(l.pick("Clear search  Esc", "검색 지우기  Esc"))
                .clicked()
        {
            self.query.clear();
            changed = true;
        }
        changed
    }
}

#[derive(Clone, Copy)]
pub(super) enum Choice {
    All,
    None,
    Invert,
    Targets,
    Unknown,
    Failed,
    ClearHidden,
}

impl App {
    fn refresh_current(&mut self, ctx: &egui::Context) {
        if self.busy() || self.blocked() {
            return;
        }
        if self.page == Page::Backups {
            self.refresh_backups(ctx);
        } else if self.page == Page::Files
            && let Some(path) = self.controller.folder.clone()
        {
            self.select_folder(&path);
            self.backups_stale = true;
        }
    }

    pub(super) fn refresh_button(&mut self, ui: &mut egui::Ui, backup: bool) {
        let l = self.controller.language;
        let spinning = if backup {
            self.backup_load.is_some()
        } else {
            self.controller.loading_folder
        };
        let hint = if backup {
            l.pick("Refresh backup list (F5)", "백업 목록 새로 고침 (F5)")
        } else {
            l.pick("Refresh file list (F5)", "파일 목록 새로 고침 (F5)")
        };
        let disabled = if spinning {
            l.pick("Refreshing…", "새로 고치는 중입니다.")
        } else if self.controller.folder.is_none() {
            l.pick("Choose a VAR folder first.", "먼저 VAR 폴더를 선택하세요.")
        } else {
            l.pick(
                "Finish or cancel the current operation first.",
                "현재 작업을 마치거나 취소한 후 새로 고칠 수 있습니다.",
            )
        };
        let enabled = !self.busy() && self.controller.folder.is_some();
        let response = theme::refresh_button(ui, enabled, spinning, hint)
            .on_hover_text(hint)
            .on_disabled_hover_text(disabled);
        if response.clicked() {
            self.refresh_current(ui.ctx());
        }
    }

    pub(super) fn empty_search(&mut self, ui: &mut egui::Ui, backup: bool) {
        let l = self.controller.language;
        let enabled = !self.busy();
        let view = if backup {
            &mut self.backups_view
        } else {
            &mut self.files_view
        };
        ui.add_space(12.);
        ui.horizontal(|ui| {
            if !view.searching() {
                ui.label(l.pick(
                    "No restored files remain in this view.",
                    "현재 표시할 복구 파일이 없습니다.",
                ));
                return;
            }
            ui.label(if backup {
                l.pick(
                    "No backups match your search.",
                    "검색 조건에 맞는 백업이 없습니다.",
                )
            } else {
                l.pick(
                    "No files match your search.",
                    "검색 조건에 맞는 파일이 없습니다.",
                )
            });
            if ui
                .add_enabled(
                    enabled,
                    egui::Button::new(l.pick("Clear search", "검색 지우기")),
                )
                .on_hover_text(l.pick("Clear this search (Esc)", "이 목록의 검색어 지우기 (Esc)"))
                .clicked()
            {
                view.query.clear();
                if backup {
                    self.backup_scroll_top = true;
                } else {
                    self.scroll_to = Some(0);
                }
                ui.ctx().request_discard("clear empty search");
            }
        });
    }

    pub(super) fn show_restored_files(&mut self) {
        let c = &mut self.controller;
        if self.previous_view.is_some() || c.restored_names.is_empty() {
            return;
        }
        let snapshot = |names: &BTreeSet<String>| {
            names
                .iter()
                .filter_map(|n| c.records.get(n).map(|r| (n.clone(), r.fingerprint.clone())))
                .collect::<BTreeMap<_, _>>()
        };
        let restored = snapshot(&c.restored_names);
        self.previous_view = Some(PreviousView {
            view: std::mem::take(&mut self.files_view),
            checked: snapshot(&c.selected),
            priority: std::mem::take(&mut c.result_priority),
            sort: (
                c.sort_column.clone(),
                c.sort_reverse,
                c.sort_category_priority.clone(),
            ),
            anchor: self.anchor.take(),
            cursor: self.cursor.take(),
        });
        c.deselect_all();
        self.files_view.restored = Some(restored);
        self.files_view.revision = c.sort_revision.wrapping_sub(1);
        self.files_view.highlight_until = Some(Instant::now() + Duration::from_secs(3));
        self.page = Page::Files;
        self.scroll_to = Some(0);
        self.type_prefix.clear();
        self.refresh_filter();
    }

    pub(super) fn return_to_files(&mut self) {
        let Some(saved) = self.previous_view.take() else {
            return;
        };
        self.files_view = saved.view;
        self.anchor = saved.anchor;
        self.cursor = saved.cursor;
        self.scroll_to = Some(0);
        self.type_prefix.clear();
        let c = &mut self.controller;
        c.selected = saved
            .checked
            .into_iter()
            .filter_map(|(n, fingerprint)| {
                c.records
                    .get(&n)
                    .is_some_and(|r| {
                        r.can_calculate()
                            && r.fingerprint == fingerprint
                            && r.status != "Needs review"
                    })
                    .then_some(n)
            })
            .collect();
        // A job started in the filtered view supersedes the saved batch.
        // Otherwise keep the original priority, dropping replaced files.
        if !c.restored_names.is_empty() {
            c.result_priority = saved.priority;
            c.retain_result_priority();
        }
        (c.sort_column, c.sort_reverse, c.sort_category_priority) = saved.sort;
        c.sort_records();
        c.mark_dirty();
        self.refresh_filter();
    }

    pub(super) fn refresh_filter(&mut self) {
        let c = &self.controller;
        self.files_view
            .refresh(c.sort_revision, c.sorted_names.len(), |i, q, restored| {
                let name = &c.sorted_names[i];
                let q = q.strip_suffix(".var.bak").map_or(q, |_| &q[..q.len() - 4]);
                restored.is_none_or(|items| items.get(name) == Some(&c.records[name].fingerprint))
                    && (q.is_empty() || name.to_lowercase().contains(q))
            });
        self.backups_view
            .refresh(self.backup_revision, self.backups.len(), |i, q, _| {
                self.backups[i].backup_filename().to_lowercase().contains(q)
            });
    }

    pub(super) fn filtered_counts(&self, backup: bool) -> (usize, usize, usize) {
        let (view, n, sel) = if backup {
            (
                &self.backups_view,
                self.backups.len(),
                &self.backup_selected,
            )
        } else {
            (
                &self.files_view,
                self.controller.sorted_names.len(),
                &self.controller.selected,
            )
        };
        if !view.active() {
            return (
                if backup {
                    self.backups.iter().filter(|b| b.selectable()).count()
                } else {
                    self.controller.selectable_count()
                },
                sel.len(),
                0,
            );
        }
        let mut checked = 0;
        let mut allowed = 0;
        for j in 0..view.count(n) {
            let i = view.index(j);
            let (name, ok) = if backup {
                let b = &self.backups[i];
                (&b.name, b.selectable())
            } else {
                let name = &self.controller.sorted_names[i];
                (name, self.controller.records[name].can_calculate())
            };
            checked += usize::from(sel.contains(name));
            allowed += usize::from(ok);
        }
        (allowed, checked, sel.len().saturating_sub(checked))
    }

    pub(super) fn choose(&mut self, backup: bool, what: Choice) {
        let c = &mut self.controller;
        let (view, n, selection) = if backup {
            (
                &self.backups_view,
                self.backups.len(),
                &mut self.backup_selected,
            )
        } else {
            (&self.files_view, c.sorted_names.len(), &mut c.selected)
        };
        for i in 0..n {
            let (name, eligible) = if backup {
                let b = &self.backups[i];
                (&b.name, b.selectable())
            } else {
                let name = &c.sorted_names[i];
                (name, c.records[name].can_calculate())
            };
            if view.position(i).is_none() {
                if matches!(what, Choice::ClearHidden) {
                    selection.remove(name);
                }
                continue;
            }
            let select = eligible
                && match what {
                    Choice::All => true,
                    Choice::None => false,
                    Choice::Invert => !selection.contains(name),
                    Choice::Targets => {
                        let row = &c.records[name];
                        row.fully_stored == Some(false)
                            && (!row.read_only || c.clear_readonly)
                            && row.status != "Needs review"
                    }
                    Choice::Unknown => {
                        c.records[name].estimated_size.is_none()
                            && !matches!(c.records[name].status.as_str(), "Needs review" | "Failed")
                    }
                    Choice::Failed => c.records[name].status == "Failed",
                    Choice::ClearHidden => continue,
                };
            if select {
                selection.insert(name.clone());
            } else {
                selection.remove(name);
            }
        }
        if backup {
            self.backup_anchor = None;
        } else {
            self.anchor = None;
            if c.selected.is_empty() {
                c.clear_result_priority();
            }
            c.mark_dirty();
            self.refresh_filter();
        }
    }

    pub(super) fn selection_menu(&mut self, ui: &mut egui::Ui, backup: bool, enabled: bool) {
        let l = self.controller.language;
        let mut pick = None;
        ui.add_enabled_ui(enabled, |ui| {
            ui.menu_button(l.pick("Selection  ▼", "선택  ▼"), |ui| {
                let mut option = |cmd, title: &str| {
                    if ui.button(title).clicked() {
                        pick = Some(cmd);
                        ui.close();
                    }
                };
                option(Choice::All, l.pick("Select all", "전체 선택"));
                option(Choice::None, l.pick("Clear selection", "선택 해제"));
                option(Choice::Invert, l.pick("Invert selection", "선택 반전"));
                if !backup {
                    option(
                        Choice::Targets,
                        l.pick("Calculated · needs repack", "계산된 재압축 대상만 선택"),
                    );
                    option(
                        Choice::Unknown,
                        l.pick("Not yet calculated", "미계산 항목만 선택"),
                    );
                    option(Choice::Failed, l.pick("Failed only", "실패 항목만 선택"));
                }
                if self.filtered_counts(backup).2 > 0 {
                    option(
                        Choice::ClearHidden,
                        l.pick("Clear hidden selection", "숨겨진 선택 해제"),
                    );
                }
            }).response
                .on_hover_text(l.pick("Change checks for visible items. Hidden checks are kept unless you clear them.", "표시된 항목의 체크 상태를 바꿉니다. 숨겨진 선택은 직접 해제하기 전까지 유지됩니다."))
                .on_disabled_hover_text(l.pick("Wait for the list to load. If it is empty, check the folder and refresh.", "목록을 읽는 동안에는 사용할 수 없습니다. 목록이 비었으면 폴더를 확인하고 새로 고치세요."));
        });
        if let Some(pick) = pick {
            self.choose(backup, pick);
        }
    }

    pub(super) fn select_backup_row(&mut self, index: usize, toggle: bool, range: bool) {
        let Some(b) = self.backups.get(index) else {
            return;
        };
        if !b.selectable() {
            return;
        }
        let name = b.name.clone();
        if range {
            let start = self
                .backup_anchor
                .as_ref()
                .and_then(|n| self.backups.iter().position(|b| &b.name == n))
                .filter(|&i| self.backups_view.position(i).is_some())
                .unwrap_or(index);
            if !toggle {
                self.backup_selected.clear();
            }
            for i in start.min(index)..=start.max(index) {
                let row = &self.backups[i];
                if row.selectable() && self.backups_view.position(i).is_some() {
                    self.backup_selected.insert(row.name.clone());
                }
            }
        } else {
            if !toggle {
                self.backup_selected.clear();
            }
            if !self.backup_selected.remove(&name) {
                self.backup_selected.insert(name.clone());
            }
            self.backup_anchor = Some(name);
        }
    }

    pub(super) fn list_shortcuts(&mut self, ctx: &egui::Context) {
        if self.page == Page::Help
            || self.busy()
            || self.blocked()
            || self.activity.has_focus(ctx)
            || egui::Popup::is_any_open(ctx)
        {
            return;
        }
        let backup = self.page == Page::Backups;
        let search = if backup {
            &mut self.backups_view
        } else {
            &mut self.files_view
        };
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
            search.request_focus = true;
        }
        if search.searching()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            search.query.clear();
            if backup {
                self.backup_scroll_top = true;
            } else {
                self.scroll_to = Some(0);
            }
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5)) {
            self.refresh_current(ctx);
        }
        if backup
            && self.backup_state == BackupState::Loaded
            && !self.backups_stale
            && !ctx.egui_wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
        {
            self.choose(true, Choice::All);
        }
    }
}

/// Preserve creator and extension/version when a line is short on space.
pub(super) fn middle(ui: &egui::Ui, text: &str, width: f32) -> String {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let color = ui.visuals().text_color();
    let fits = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), color)
            .size()
            .x
            <= width
    };
    if fits(text) {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let candidate = |n: usize| {
        let tail = n.min((n * 2 / 5).max(7));
        chars[..n - tail]
            .iter()
            .chain(['…'].iter())
            .chain(chars[chars.len() - tail..].iter())
            .collect::<String>()
    };
    let mut lo = 0;
    let mut hi = chars.len();
    while hi > lo + 1 {
        let mid = (hi + lo) / 2;
        if fits(&candidate(mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    candidate(lo)
}
pub(super) fn right_cell(ui: &mut egui::Ui, text: &str) {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        text_cell(ui, text)
    });
}
pub(super) fn date_cell(ui: &mut egui::Ui, text: &str) {
    let short = if ui.available_width() < 108. {
        text.get(..10).unwrap_or(text)
    } else if ui.available_width() < 137. {
        text.get(..16).unwrap_or(text)
    } else {
        text
    };
    ui.add(egui::Label::new(short).truncate())
        .on_hover_text(text);
}
