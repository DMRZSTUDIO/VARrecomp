//! Embedded release information. No web view, update polling or remote artwork.
use super::{Document, Language, ProjectLink, View, theme};
use crate::release::{self, Kind};
use eframe::egui::{self, Color32, RichText, Ui};

pub(super) fn document_title(doc: Document, l: Language) -> &'static str {
    match doc {
        Document::License => l.pick("VARrecomp license", "VARrecomp 이용 조건"),
        Document::Notices => l.pick("Third-party licenses", "외부 라이선스"),
    }
}

pub(super) fn license(ui: &mut Ui, l: Language, choice: &mut Option<Language>) {
    let mut language = choice.unwrap_or(l);
    ui.horizontal(|ui| {
        ui.selectable_value(&mut language, Language::English, "English");
        ui.selectable_value(&mut language, Language::Korean, "한국어");
    });
    *choice = (language != l).then_some(language);
    ui.add_space(5.);
    egui::ScrollArea::vertical()
        .id_salt(("project-terms", language.code()))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(language.pick(release::LICENSE, release::LICENSE_KO))
                    .wrap()
                    .selectable(true),
            );
        });
}

fn link(ui: &mut Ui, l: Language, target: ProjectLink) -> bool {
    let palette = theme::palette(ui);
    let title = match target {
        ProjectLink::Creator => "DMRZ STUDIO · VaM Hub",
        ProjectLink::Repository => l.pick("Source code", "소스 코드"),
        ProjectLink::Releases => l.pick("Latest release", "최신 버전 확인"),
        ProjectLink::Issues => l.pick("Report an issue", "오류 제보 및 개선 요청"),
    };
    let url = target.url();
    let caption = url.trim_start_matches("https://").trim_end_matches('/');
    let (row, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 33.), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, title));
    let active = response.hovered() || response.has_focus();
    let ink = if active { palette.gold } else { palette.text };
    let painter = ui.painter();
    if active {
        painter.rect_filled(row, 4., palette.hovered);
    }
    let center = row.left_center() + egui::vec2(18., 0.);
    if target == ProjectLink::Creator {
        painter.rect_filled(
            egui::Rect::from_center_size(center, egui::vec2(30., 19.)),
            4.,
            palette.raised,
        );
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            "VaM",
            egui::FontId::proportional(11.),
            palette.gold,
        );
    } else {
        // GitHub's Invertocat social mark is part of egui's built-in icon font.
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            "\u{E624}",
            egui::FontId::proportional(18.),
            Color32::WHITE,
        );
    }
    painter.text(
        row.left_center() + egui::vec2(39., 0.),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(14.),
        ink,
    );
    let addr = painter.text(
        row.left_center() + egui::vec2(210., 0.),
        egui::Align2::LEFT_CENTER,
        caption,
        egui::FontId::proportional(13.),
        if active { ink } else { palette.muted },
    );
    if active {
        painter.line_segment(
            [addr.left_bottom(), addr.right_bottom()],
            egui::Stroke::new(1., ink),
        );
    }
    painter.text(
        addr.right_center() + egui::vec2(7., 0.),
        egui::Align2::LEFT_CENTER,
        "↗",
        egui::FontId::proportional(14.),
        ink,
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(url)
        .clicked()
}

pub(super) fn show(ui: &mut Ui, l: Language, view: &mut View) -> Option<ProjectLink> {
    let creator = view
        .creator
        .get_or_insert_with(|| {
            ui.ctx().load_texture(
                "dmrz",
                crate::branding::creator_image().expect("verified DMRZ logo"),
                egui::TextureOptions::LINEAR,
            )
        })
        .id();
    let mascot = view
        .icon
        .get_or_insert_with(|| {
            ui.ctx().load_texture(
                "varrecomp-about",
                crate::branding::load_color_image().expect("verified app icon"),
                egui::TextureOptions::LINEAR,
            )
        })
        .id();
    let colors = theme::palette(ui);
    let mut clicked = None;
    egui::ScrollArea::vertical().id_salt("about").show(ui, |ui| {
        ui.add_space(9.);
        ui.horizontal(|ui| {
            ui.image((mascot, egui::vec2(88.,88.)));
            ui.add_space(5.);
            let text_width = (ui.available_width()-88.).max(180.);
            ui.vertical(|ui| {
                ui.set_width(text_width);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("VARrecomp").size(25.).strong().color(colors.text));
                    ui.label(RichText::new(crate::DISPLAY_VERSION).size(16.).color(colors.gold));
                });
                ui.label(l.pick("Repack and restore VAR packages for Virt-A-Mate.", "Virt-A-Mate용 VAR 패키지 재압축 및 백업 복구 도구"));
                ui.weak(l.pick("Designed by DMRZ STUDIO. AI (OpenAI Codex) wrote most of the code.", "기획·설계: DMRZ STUDIO  ·  소스 코드 대부분은 AI(OpenAI Codex)가 작성했습니다."));
            });
            ui.image((creator, egui::vec2(72.,72.)));
        });
        ui.add_space(8.);
        ui.separator();
        ui.add_space(4.);
        for target in [ProjectLink::Creator,ProjectLink::Repository,ProjectLink::Releases,ProjectLink::Issues] {
            if link(ui,l,target) {
                clicked=Some(target);
            }
        }
        ui.add_space(4.);
        ui.separator();
        ui.add_space(8.);
        ui.horizontal(|ui| {
            for doc in [Document::License,Document::Notices] {
                let tip = match doc {
                    Document::License => l.pick("Read the original license or its Korean translation offline.", "영문 원문과 한국어 번역을 오프라인에서 확인합니다."),
                    Document::Notices => l.pick("Read the original notices for included components and fonts.", "외부 구성 요소와 글꼴의 라이선스 고지 원문을 확인합니다."),
                };
                if ui.button(document_title(doc,l)).on_hover_text(tip).clicked() {
                    view.license_language=None;
                    view.document=Some(doc);
                }
            }
        });
        ui.add_space(4.);
        ui.weak(l.pick("You can use this tool to make paid content and share the unchanged original for free. Do not sell the app, include it in a paid bundle, or distribute modified versions.", "유료 콘텐츠 제작에 사용할 수 있고 원본 그대로 무료 공유할 수 있습니다. 앱 판매, 유료 묶음 제공, 수정본 배포는 금지됩니다."));
    });
    clicked
}

pub(super) fn changelog(ui: &mut Ui, l: Language) {
    let colors = theme::palette(ui);
    egui::ScrollArea::vertical()
        .id_salt("history")
        .show(ui, |ui| {
            ui.add_space(7.);
            for (index, entry) in release::history().iter().enumerate() {
                let mut heading = format!(
                    "{}   ·   {}",
                    entry.version,
                    l.pick(&entry.title.en, &entry.title.ko)
                );
                if let Some(date) = &entry.date {
                    heading.push_str(&format!("   ·   {date}"));
                }
                egui::CollapsingHeader::new(
                    RichText::new(heading).size(17.).strong().color(colors.gold),
                )
                .id_salt(("release", &entry.version))
                .default_open(index == 0)
                .show(ui, |ui| {
                    ui.add_space(6.);
                    for change in &entry.changes {
                        let (tag, color) = match change.kind {
                            Kind::Added => (l.pick("Added", "추가"), colors.success),
                            Kind::Improved => (l.pick("Improved", "개선"), colors.accent),
                            Kind::Fixed => (l.pick("Fixed", "수정"), colors.warning),
                            Kind::Removed => (l.pick("Removed", "제거"), colors.error),
                        };
                        ui.horizontal_top(|ui| {
                            ui.add_sized(
                                [if l == Language::English { 78. } else { 48. }, 20.],
                                egui::Label::new(RichText::new(tag).color(color).strong()),
                            );
                            ui.add(
                                egui::Label::new(l.pick(&change.en, &change.ko))
                                    .wrap()
                                    .selectable(true),
                            );
                        });
                        ui.add_space(6.);
                    }
                });
                ui.separator();
            }
        });
}
