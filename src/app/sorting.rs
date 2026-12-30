//! Header context menus use the same category codes and order as left-click
//! sorting. A menu counts the current view, not just the rows in the viewport.
use super::*;

pub(super) enum SortAction {
    Cycle(&'static str),
    First(&'static str, &'static str),
    Reset,
}

type Counts = Vec<(&'static str, usize)>;
const CURRENT: &[&str] = &["exists", "missing", "unknown"];
const BACKUPS: &[&str] = &["yes", "no"];

fn group_label<'a>(lang: Language, key: &str, code: &'a str) -> &'a str {
    match (key, code) {
        ("status", _) => lang.status(code),
        ("backup", "yes") => lang.pick("With backup", "백업 있음"),
        ("backup", "no") => lang.pick("Without backup", "백업 없음"),
        _ => backup_label(lang, code),
    }
}

fn grouped_count(n: usize) -> String {
    let mut text = n.to_string();
    for pos in (1..text.len()).rev().skip(2).step_by(3) {
        text.insert(pos, ',');
    }
    text
}

fn priority_menu(
    ui: &mut egui::Ui,
    l: Language,
    key: &'static str,
    counts: &Counts,
    first: Option<&str>,
    unavailable: bool,
) -> Option<SortAction> {
    const WIDTH: f32 = 202.;
    let accent = theme::palette(ui).accent;
    let mut pick = None;
    ui.set_width(WIDTH);
    ui.spacing_mut().item_spacing.y = 1.;
    ui.spacing_mut().button_padding = egui::vec2(9., 2.);
    ui.label(
        RichText::new(l.pick("Show first", "우선 정렬 기준"))
            .strong()
            .color(accent),
    );
    ui.separator();
    let height = (ui.ctx().content_rect().height() - 104.).clamp(72., 390.);
    egui::ScrollArea::vertical()
        .id_salt(("priority-options", key))
        .max_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().button_padding.x = 20.;
            let mut had_choices = false;
            for &(code, n) in counts {
                if n == 0 && had_choices {
                    ui.separator();
                }
                had_choices = n > 0;
                let selected = first == Some(code) && !unavailable;
                let enabled = n != 0 && !unavailable;
                let response = ui.add_enabled(
                    enabled,
                    egui::Button::selectable(selected, group_label(l, key, code))
                        .shortcut_text(grouped_count(n))
                        .min_size(egui::vec2(ui.available_width(), 21.)),
                );
                if selected {
                    let p = response.rect.left_center();
                    ui.painter().add(egui::Shape::line(
                        vec![
                            p + egui::vec2(5., 0.),
                            p + egui::vec2(9., 3.5),
                            p + egui::vec2(15., -4.),
                        ],
                        egui::Stroke::new(1.7, accent),
                    ));
                }
                if response.clicked() {
                    pick = Some(SortAction::First(key, code));
                    ui.close();
                }
            }
        });
    ui.separator();
    if ui
        .add(
            egui::Button::new(l.pick("Reset to filename (A–Z)", "기본 정렬로 복원"))
                .min_size(egui::vec2(WIDTH, 24.)),
        )
        .on_hover_text(l.pick(
            "Sort by filename, ascending.",
            "파일명 오름차순으로 정렬합니다.",
        ))
        .clicked()
    {
        pick = Some(SortAction::Reset);
        ui.close();
    }
    pick
}

impl App {
    fn group_counts(&self, key: &str) -> Counts {
        let c = &self.controller;
        let (codes, view, size) = match key {
            "current" => (CURRENT, &self.backups_view, self.backups.len()),
            "backup" if c.backup_names_unknown => {
                (&["unknown"][..], &self.files_view, c.sorted_names.len())
            }
            "backup" => (BACKUPS, &self.files_view, c.sorted_names.len()),
            "status" => (
                controller::STATUS_ORDER,
                &self.files_view,
                c.sorted_names.len(),
            ),
            _ => return vec![],
        };
        let mut counts: Counts = codes.iter().map(|&code| (code, 0)).collect();
        for row in 0..view.count(size) {
            let i = view.index(row);
            let code = if key == "current" {
                Self::backup_category(&self.backups[i])
            } else {
                let record = &c.records[&c.sorted_names[i]];
                match key {
                    "status" => record.display_status(),
                    _ if c.backup_names_unknown => "unknown",
                    _ if record.backed_up => "yes",
                    _ => "no",
                }
            };
            if let Some((_, count)) = counts.iter_mut().find(|(k, _)| *k == code) {
                *count += 1;
            }
        }
        // Keep actionable entries at the top, preserving the cycle within
        // each group. Zero-count categories remain visible but disabled.
        counts.sort_by_key(|(_, n)| *n == 0);
        counts
    }

    fn first_group(&self, key: &str) -> Option<&str> {
        if key == "current" && self.backup_sort == key {
            self.backup_priority.as_deref()
        } else if self.controller.sort_column == key {
            self.controller.category_priority()
        } else {
            None
        }
    }

    pub(super) fn sort_action(
        &self,
        response: &egui::Response,
        key: &'static str,
        enabled: bool,
    ) -> Option<SortAction> {
        if !enabled {
            return None;
        }
        let unavailable = key == "backup" && self.controller.backup_names_unknown;
        if !matches!(key, "backup" | "status" | "current") {
            return response.clicked().then_some(SortAction::Cycle(key));
        }
        if response.clicked() && !unavailable {
            let filtered = if key == "current" {
                self.backups_view.active()
            } else {
                self.files_view.active()
            };
            if !filtered {
                return Some(SortAction::Cycle(key));
            }
            // A filtered view must not cycle into a disabled (zero-count)
            // entry just because that category exists elsewhere in the folder.
            let groups = self.group_counts(key);
            let visible = groups.partition_point(|(_, n)| *n != 0);
            if visible == 0 {
                return None;
            }
            let next = groups[..visible]
                .iter()
                .position(|(code, _)| Some(*code) == self.first_group(key))
                .map_or(0, |i| (i + 1) % visible);
            return Some(SortAction::First(key, groups[next].0));
        }
        let l = self.controller.language;
        let mut command = None;
        let id = response.id.with(("visible-counts", key));
        if response.secondary_clicked() {
            response.ctx.data_mut(|d| d.remove::<Counts>(id));
        }
        response.context_menu(|ui| {
            let counts = ui
                .data_mut(|d| d.get_temp::<Counts>(id))
                .unwrap_or_else(|| {
                    let counts = self.group_counts(key);
                    ui.data_mut(|d| d.insert_temp(id, counts.clone()));
                    counts
                });
            command = priority_menu(ui, l, key, &counts, self.first_group(key), unavailable);
        });
        #[cfg(feature = "synthetic-fixtures")]
        {
            let opened = response.context_menu_opened();
            response.ctx.data_mut(|d| {
                d.insert_temp(
                    egui::Id::unique(("sort-header", key)),
                    (response.rect.center(), opened),
                )
            });
        }
        command
    }
}
