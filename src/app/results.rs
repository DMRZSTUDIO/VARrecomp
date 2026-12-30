//! Last job outcome is separate from transient hints and the rolling activity log.
use super::*;

impl App {
    pub(super) fn outcome(&mut self, ui: &mut egui::Ui, lane: egui::Rect) -> bool {
        let c = &self.controller;
        let Some(s) = &c.last_summary else {
            return false;
        };
        let offer_restore = s.kind == JobKind::Restore
            && !c.restored_names.is_empty()
            && self.previous_view.is_none();
        if self.busy()
            || self.blocked()
            || self.settings_open
            || self.page == Page::Help
            || (!offer_restore
                && (self.page == Page::Files)
                    != matches!(s.kind, JobKind::Repack | JobKind::Calculate))
        {
            return false;
        }
        let l = c.language;
        let palette = c.theme.palette();
        let title = if s.stopped {
            l.pick("stopped", "중단")
        } else {
            l.pick("complete", "완료")
        };
        let secs = s.elapsed.as_secs_f64();
        let time = if secs < 60. {
            format!("{secs:.2}{}", l.pick("s", "초"))
        } else {
            format!(
                "{}:{:02}",
                s.elapsed.as_secs() / 60,
                s.elapsed.as_secs() % 60
            )
        };
        let issue_count = c.issues.len();
        let show_files = offer_restore
            && ui
                .button(l.pick("Show restored files", "복구한 파일 보기"))
                .on_hover_text(l.pick(
                    "Show only files successfully restored in this batch, without checking them.",
                    "이번에 복구에 성공한 파일만 표시합니다. 자동으로 체크하지 않습니다.",
                ))
                .clicked();
        // The row is right-to-left alongside the stop button.
        if issue_count > 0
            && ui
                .button(RichText::new(l.pick("Issues", "문제 보기")).color(palette.warning))
                .on_hover_text(l.pick(
                    "See which files failed or need review and why.",
                    "실패했거나 확인이 필요한 파일과 그 이유를 확인합니다.",
                ))
                .clicked()
        {
            self.show_issues = true;
        }
        let action = match s.kind {
            JobKind::Calculate => l.pick("Calculation", "계산"),
            JobKind::Repack => l.pick("Repack", "재압축"),
            JobKind::Restore => l.pick("Restore", "복구"),
            JobKind::DeleteBackups => l.pick("Backup deletion", "백업 삭제"),
        };
        let heading = format!("{action} {title}");
        let timed = format!("{heading} · {time}");
        let success = format!("{} {}", l.pick("Succeeded", "성공"), s.success);
        let skipped = format!("{} {}", l.pick("Skipped", "건너뜀"), s.skipped);
        let failed = format!("{} {}", l.pick("Failed", "실패"), s.failed);
        let review = format!("{} {}", l.pick("Review", "확인 필요"), s.review);
        let details = format!(
            "{timed}\n{success} · {skipped} · {failed} · {review}\n{} {} · {} {}",
            l.pick("Read-only", "읽기 전용"),
            s.readonly_skipped,
            l.pick("Already uncompressed", "이미 무압축"),
            s.skipped.saturating_sub(s.readonly_skipped)
        );

        // Reserve both sets of action buttons first. Reduce the summary, not
        // the button widths, when several counters need to share a narrow row.
        let font = egui::TextStyle::Body.resolve(ui.style());
        let width = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.to_owned(), font.clone(), palette.text)
                .size()
                .x
                .ceil()
        };
        let gap = ui.spacing().item_spacing.x;
        let counts = [
            (s.review, &review, palette.warning),
            (
                s.failed,
                &failed,
                if s.failed > 0 {
                    palette.error
                } else {
                    palette.muted
                },
            ),
            (s.skipped, &skipped, palette.muted),
            (s.success, &success, palette.success),
        ];
        let available = ui.available_width();
        let mut room = available;
        let mut show = [s.review > 0, true, true, true];
        let sizes = counts.map(|(_, text, _)| width(text) + gap);
        for (visible, size) in show.iter().zip(sizes) {
            if *visible {
                room -= size;
            }
        }
        let timed_width = width(&timed);
        for index in [2, 1, 3] {
            if room < timed_width && counts[index].0 == 0 {
                show[index] = false;
                room += sizes[index];
            }
        }
        // The heading, failure and review counts outrank elapsed time and
        // success/skip counts. The full breakdown remains available on hover.
        let heading_width = width(&heading);
        for index in [2, 3, 0, 1] {
            if room < heading_width && show[index] {
                show[index] = false;
                room += sizes[index];
            }
        }
        for ((_, text, color), visible) in counts.into_iter().zip(show) {
            if visible {
                ui.colored_label(color, text).on_hover_text(&details);
            }
        }
        let caption = if room >= timed_width {
            &timed
        } else {
            &heading
        };
        let color = if s.stopped || c.warning_count > 0 {
            palette.warning
        } else {
            palette.text
        };
        let header = ui
            .add(egui::Label::new(RichText::new(caption).color(color)).truncate())
            .on_hover_text(format!("{}\n{}", details, c.display_status()));
        if s.kind == JobKind::Repack && !c.repack_cancelled {
            self.show_mascot(ui, lane, header.rect.left(), None);
        }
        if show_files {
            self.show_restored_files();
            ui.ctx().request_discard("show restored files");
        }
        true
    }
    pub(super) fn issues_panel(&mut self, ui: &mut egui::Ui) {
        let c = &self.controller;
        let l = c.language;
        let palette = c.theme.palette();
        ui.horizontal_wrapped(|ui|{
            if ui.button(l.pick("Back","돌아가기"))
                .on_hover_text(l.pick("Close the issue list and return to the previous view (Esc).","문제 목록을 닫고 이전 화면으로 돌아갑니다. (Esc)"))
                .clicked() || ui.input(|i|i.key_pressed(egui::Key::Escape)){self.show_issues=false;}
            ui.heading(format!("{}  ·  {}",l.pick("Last job issues","이번 작업의 문제"),c.issues.len()));
            if ui.button(l.pick("Copy details","상세 복사")).on_hover_text(l.pick("Includes file names and possibly paths. For sharing, use Copy diagnostics.","파일명이나 경로가 포함될 수 있습니다. 외부 공유에는 진단 정보 복사를 사용하세요.")).clicked(){
                ui.ctx().copy_text(c.issues.iter().map(|entry|format!("{}: {}",entry.name,entry.detail)).collect::<Vec<_>>().join("\r\n"));
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("job-issues")
            .show_rows(ui, 44., c.issues.len(), |ui, range| {
                for e in &c.issues[range] {
                    let (label, color) = if e.review {
                        (l.pick("Review", "확인 필요"), palette.warning)
                    } else {
                        (l.pick("Failed", "실패"), palette.error)
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{label}   {}", e.name)).color(color),
                        )
                        .selectable(true)
                        .truncate(),
                    )
                    .on_hover_text(&e.name);
                    let hint = c
                        .records
                        .get(&e.name)
                        .and_then(|r| r.issue_hint(l))
                        .unwrap_or_else(|| e.detail.clone());
                    ui.add(
                        egui::Label::new(hint.replace('\n', " · "))
                            .truncate()
                            .selectable(true),
                    )
                    .on_hover_text(&e.detail);
                }
            });
    }
    pub(super) fn folder_loading_panel(&self, ui: &mut egui::Ui) {
        let l = self.controller.language;
        ui.add_space(16.);
        ui.horizontal(|ui| {
            ui.spinner();
            ui.strong(self.empty_file_message());
        });
        if let Some((_, count)) = self.controller.folder_progress() {
            ui.colored_label(
                self.controller.theme.palette().accent,
                match l {
                    Language::Korean => format!("지금까지 확인한 VAR 파일: {count}개"),
                    Language::English => format!("VAR files checked so far: {count}"),
                },
            );
        }
    }
}
