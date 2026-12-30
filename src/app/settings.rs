//! In-window preferences. The underlying page, filters and selection stay alive.
use super::{App, Confirmation, Language, Theme, theme};
use crate::state::{ResetError, ResetIssue, ResetStage, ResetTarget};
use eframe::egui::{self, Color32, Response, Stroke, Ui, vec2};

pub(super) fn gear(ui: &mut Ui, l: Language, open: bool, enabled: bool) -> Response {
    let colors = theme::palette(ui);
    let hint = l.pick("Settings", "환경설정");
    let response = ui.add_enabled(
        enabled,
        egui::Button::selectable(open, "").min_size(vec2(30., 27.)),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, hint));
    let p = ui.painter();
    let center = response.rect.center();
    let ink = if open || response.hovered() {
        colors.accent
    } else {
        colors.text
    };
    let points = (0..8)
        .flat_map(|tooth| {
            [(0., 7.), (0.17, 7.), (0.29, 9.), (0.71, 9.), (0.83, 7.)].map(|(turn, r)| {
                let angle = (tooth as f32 + turn) * std::f32::consts::FRAC_PI_4;
                center + egui::Vec2::angled(angle) * r
            })
        })
        .collect();
    p.add(egui::Shape::closed_line(points, Stroke::new(1.4, ink)));
    p.circle_stroke(center, 3., Stroke::new(1.45, ink));
    #[cfg(test)]
    ui.data_mut(|d| d.insert_temp(egui::Id::unique("gear-position"), center));
    response.on_hover_text(hint)
}

fn reset_status(l: Language, stage: ResetStage) -> String {
    match stage {
        ResetStage::Check => l
            .pick(
                "The check stopped before deletion. No files were deleted.",
                "삭제 전 검사에서 중단했습니다. 삭제된 파일은 없습니다.",
            )
            .into(),
        ResetStage::Delete { done: 0, .. } => l
            .pick(
                "The first file could not be deleted. No files were deleted.",
                "첫 파일을 지우지 못했습니다. 삭제된 파일은 없습니다.",
            )
            .into(),
        ResetStage::Delete { done, total } => match l {
            Language::English => format!(
                "Deleted {done} of {total} local data files. The remaining files were kept."
            ),
            Language::Korean => format!(
                "로컬 데이터 파일 {total}개 중 {done}개를 삭제했습니다. 나머지 파일은 그대로 남아 있습니다."
            ),
        },
    }
}

fn reset_target(l: Language, target: ResetTarget) -> String {
    let (label, file) = match target {
        ResetTarget::Log(name) => (l.pick("Diagnostic log", "진단 로그"), name),
        ResetTarget::Settings(name) => (l.pick("Local settings", "앱 설정"), name),
        ResetTarget::Journal => return l.pick("File replacement record", "파일 교체 기록").into(),
        ResetTarget::History => {
            return l
                .pick(
                    "Folder history and calculations",
                    "폴더별 작업 기록 및 계산 결과",
                )
                .into();
        }
        ResetTarget::Profile => return l.pick("Local data folder", "로컬 데이터 폴더").into(),
    };
    format!("{label}: {file}")
}

fn reset_guidance(l: Language, failure: &ResetError) -> (&'static str, &'static str) {
    use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
    match &failure.issue {
        ResetIssue::Pending => (
            l.pick("An earlier file replacement still needs review.", "이전에 시작한 파일 교체가 완료됐는지 확인해야 합니다."),
            l.pick("Leave the record in place. Close VaM, restart VARrecomp and review the recovery message before trying again.",
                   "교체 기록은 그대로 두세요. VaM을 종료하고 VARrecomp를 다시 실행해 복구 안내를 확인한 뒤 재시도하세요.")
        ),
        ResetIssue::Unsupported if matches!(failure.target, ResetTarget::Log(_)) => (
            l.pick("The first line does not match a known VARrecomp log format.", "첫 줄이 VARrecomp에서 사용하는 진단 로그 형식과 일치하지 않습니다."),
            l.pick("Close the app. Move only this file to a safe location and try again.\nDefault folder: %LOCALAPPDATA%\\VARrecomp",
                   "앱을 종료하고 위 파일만 다른 폴더로 옮겨 보관한 뒤 다시 시도하세요.\n기본 위치: %LOCALAPPDATA%\\VARrecomp")
        ),
        ResetIssue::Unsupported => (
            l.pick("The file is damaged or uses an unsupported format.", "파일이 손상되었거나 지원하지 않는 형식입니다."),
            l.pick("Keep the file and check which version created it. If it came from a newer version, use that version to delete local data.",
                   "파일을 보존하고 작성한 앱 버전을 확인하세요. 더 최신 버전에서 만든 데이터라면 해당 버전에서 로컬 데이터를 삭제하세요.")
        ),
        ResetIssue::UnsafePath => (
            l.pick("The file or folder is linked or its location is not supported.", "다른 위치에 연결된 파일·폴더이거나 지원하지 않는 경로입니다."),
            l.pick("Check the local data location before trying again. Do not delete the linked file or folder.",
                   "로컬 데이터 위치와 연결 상태를 확인한 뒤 다시 시도하세요. 연결 대상은 삭제하지 마세요.")
        ),
        ResetIssue::ReadOnly => (
            l.pick("This file is read-only.", "읽기 전용 파일입니다."),
            l.pick("Only if this is an app file you want to delete, clear Read-only in its properties and try again.",
                   "삭제할 앱 파일이 맞다면 해당 파일의 속성에서 읽기 전용을 해제한 뒤 다시 시도하세요.")
        ),
        ResetIssue::Access(err) if matches!(err.raw_os_error().map(|code| code as u32), Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)) => (
            l.pick("Another program is using this file or folder.", "다른 프로그램에서 이 파일이나 폴더를 사용 중입니다."),
            l.pick("Close the program using it, restart VARrecomp and try again.",
                   "사용 중인 프로그램을 닫고 VARrecomp를 다시 실행해 시도하세요.")
        ),
        ResetIssue::Access(err) if err.kind() == std::io::ErrorKind::PermissionDenied => (
            l.pick("Windows denied access to the file or folder.", "Windows에서 파일이나 폴더에 대한 접근을 거부했습니다."),
            l.pick("Check the permissions and read-only status, then restart VARrecomp and try again.",
                   "접근 권한과 읽기 전용 여부를 확인한 뒤 VARrecomp를 다시 실행해 시도하세요.")
        ),
        ResetIssue::Access(_) => (
            l.pick("Windows could not access the file or folder.", "Windows에서 파일이나 폴더에 접근할 수 없습니다."),
            l.pick("Check the location, permissions and read-only status. Restart VARrecomp and try again.",
                   "파일 위치와 접근 권한, 읽기 전용 여부를 확인하세요. VARrecomp를 다시 실행한 뒤 시도하세요.")
        ),
    }
}

pub(super) fn reset_error(ui: &mut Ui, l: Language, failure: &ResetError) {
    let colors = theme::palette(ui);
    let (reason, action) = reset_guidance(l, failure);
    egui::CentralPanel::default().show(ui, |ui| {
        ui.add_space(8.);
        ui.heading(l.pick("Local data deletion incomplete", "로컬 데이터 삭제 미완료"));
        ui.add_space(6.);
        egui::ScrollArea::vertical()
            .max_height((ui.available_height() - 52.).max(30.))
            .show(ui, |ui| {
                ui.add(egui::Label::new(reset_status(l, failure.stage)).wrap());
                ui.add_space(9.);
                egui::Frame::group(ui.style())
                    .fill(colors.panel)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(reset_target(l, failure.target)).strong(),
                            )
                            .wrap()
                            .selectable(true),
                        );
                        ui.add(
                            egui::Label::new(egui::RichText::new(reason).color(colors.error))
                                .wrap(),
                        );
                        ui.add_space(5.);
                        ui.add(egui::Label::new(action).wrap().selectable(true));
                    });
                ui.add_space(7.);
                ui.add(egui::Label::new(egui::RichText::new(l.pick(
                    "VAR files and backups were not changed. Settings will not be saved on exit.",
                    "VAR 파일과 백업은 변경하지 않았습니다. 종료할 때 설정을 저장하지 않습니다.",
                )).color(colors.muted)).wrap());
            });
        ui.add_space(10.);
        if ui
            .add_sized([96., 30.], egui::Button::new(l.pick("Close", "종료")))
            .clicked()
        {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    });
}

fn theme_card(ui: &mut Ui, choice: Theme, selected: bool) -> Response {
    let c = choice.palette();
    let active = theme::palette(ui);
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 79.), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, choice.name())
    });
    let p = ui.painter();
    let stroke = if selected {
        Stroke::new(2., active.accent)
    } else if response.hovered() || response.has_focus() {
        Stroke::new(1.5, active.text)
    } else {
        Stroke::new(1., active.border)
    };
    p.rect(rect, 5., c.background, stroke, egui::StrokeKind::Inside);
    let block = |x: f32, y: f32, w: f32, h: f32, color: Color32| {
        p.rect_filled(
            egui::Rect::from_min_size(rect.min + vec2(x, y), vec2(w, h)),
            1.,
            color,
        );
    };
    let w = rect.width();
    block(8., 8., w - 16., 12., c.panel);
    block(12., 11., w * 0.21, 3., c.text);
    block(12., 17., w * 0.21, 1.5, c.tab);
    block(w * 0.33, 11., w * 0.16, 3., c.muted);
    block(w - 42., 10., 30., 8., c.primary);
    for i in 0..2 {
        let y = 24. + i as f32 * 12.;
        block(
            8.,
            y,
            w - 16.,
            10.,
            if i == 0 { c.stripe } else { c.selection },
        );
        block(12., y + 2., 5., 6., if i == 0 { c.border } else { c.tag });
        block(22., y + 4., w * 0.36, 2., c.text);
        block(w * 0.63, y + 4., w * 0.12, 2., c.muted);
        block(w - 28., y + 4., 13., 2., c.success);
    }
    let start = rect.left_bottom() + vec2(15., -16.);
    p.circle_stroke(
        start,
        5.,
        Stroke::new(1.2, if selected { c.text } else { c.muted }),
    );
    if selected {
        p.circle_filled(start, 2.6, c.text);
    }
    p.text(
        start + vec2(11., 0.),
        egui::Align2::LEFT_CENTER,
        choice.name(),
        egui::FontId::proportional(13.),
        c.text,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

impl App {
    pub(super) fn settings_page(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical()
            .id_salt("settings-page")
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.;
                self.settings_heading(ui);
                self.appearance_and_startup(ui);
                self.manage_settings(ui);
            });
        theme::sync(ui.ctx(), self.controller.theme);
    }

    fn settings_heading(&mut self, ui: &mut Ui) {
        let l = self.controller.language;

        ui.horizontal(|ui| {
            ui.heading(l.pick("Settings", "환경설정"));
            if self.controller.app_read_error.is_none() && self.controller.last_save_error.is_none()
            {
                ui.weak(l.pick(
                    "Changes are saved automatically.",
                    "변경 사항은 자동으로 저장됩니다.",
                ));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(l.pick("Back", "돌아가기"))
                    .on_hover_text("Esc")
                    .clicked()
                {
                    self.settings_open = false;
                    ui.ctx().request_discard("exit settings");
                }
            });
        });
        ui.separator();
    }

    fn appearance_and_startup(&mut self, ui: &mut Ui) {
        let l = self.controller.language;
        ui.strong(l.pick("Theme", "테마"));
        let n = if ui.available_width() < 650. { 2 } else { 4 };
        for row in Theme::ALL.chunks(n) {
            ui.columns(n, |cols| {
                for (col, t) in cols.iter_mut().zip(row) {
                    if theme_card(col, *t, *t == self.controller.theme).clicked() {
                        self.controller.set_theme(*t);
                    }
                }
            });
        }
        ui.add_space(3.);
        ui.horizontal(|ui| {
            ui.strong(l.pick("Language", "언어"));
            if ui
                .selectable_label(l == Language::English, "English")
                .clicked()
            {
                self.controller.set_language(Language::English);
            }
            let ko = theme::korean_available(ui);
            if ui
                .add_enabled(
                    ko,
                    egui::Button::selectable(
                        l == Language::Korean,
                        if ko { "한국어" } else { "Korean" },
                    ),
                )
                .on_disabled_hover_text("Install Windows Korean fonts and restart VARrecomp.")
                .clicked()
            {
                self.controller.set_language(Language::Korean);
            }
        });
        let mut animate = self.controller.show_animation;
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(
                    &mut animate,
                    l.pick("Show work animation", "작업 애니메이션 표시"),
                )
                .changed()
            {
                self.controller.set_show_animation(animate);
            }
            ui.weak(l.pick(
                "Progress and estimates stay visible when off.",
                "꺼도 진행률과 예상 시간은 표시됩니다.",
            ));
        });
        let mut reopen = self.controller.reopen_last_folder;
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(
                    &mut reopen,
                    l.pick("Reopen last folder", "마지막 폴더 자동 열기"),
                )
                .changed()
            {
                self.controller.set_reopen_last_folder(reopen);
            }
            ui.weak(l.pick(
                "Applies at next launch. Interrupted moves are still checked.",
                "다음 실행부터 적용하며, 중단된 파일 이동은 계속 확인합니다.",
            ));
        });
        ui.separator();
    }

    fn manage_settings(&mut self, ui: &mut Ui) {
        let l = self.controller.language;
        let idle = !self.busy();
        let locked = l.pick(
            "Wait for the current operation to finish.",
            "현재 작업이 끝난 뒤 사용할 수 있습니다.",
        );
        ui.strong(l.pick("Manage", "관리"));

        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    idle,
                    egui::Button::new(l.pick(
                        "Create / update desktop shortcut",
                        "바탕화면 바로가기 만들기·갱신",
                    )),
                )
                .on_disabled_hover_text(locked)
                .clicked()
            {
                self.create_shortcut();
            }
            ui.weak(l.pick(
                "Points to this copy of VARrecomp.",
                "지금 실행 중인 VARrecomp를 연결합니다.",
            ));
        });
        ui.horizontal_wrapped(|ui|{
             if ui.button(l.pick("Restore defaults","환경설정 기본값 복원")).clicked(){self.controller.reset_preferences();}
             ui.weak(l.pick("Original, English, both options on. Your records and repack options stay unchanged.","Original · 영어 · 두 옵션 켜짐. 작업 기록과 재압축 옵션은 유지합니다."));
          });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if theme::delete_button(ui, idle, l.pick("Delete local data", "로컬 데이터 삭제"))
                .on_disabled_hover_text(locked)
                .clicked()
            {
                self.confirmation = Some(Confirmation::DeleteLocalData);
            }
            ui.weak(l.pick(
                "Review before deleting settings and history. VARs and backups are kept.",
                "확인 후 설정과 기록을 삭제하고 종료합니다. VAR 파일과 백업은 유지합니다.",
            ));
        });
    }
}
