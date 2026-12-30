//! Only in-memory totals are used while painting the file page.
use super::{
    Controller, Language,
    controller::{SpaceEstimate, format_size},
    theme::Palette,
};
use crate::platform::DiskSpace;
use eframe::egui::{self, Color32, RichText, Ui};
use std::time::Duration;

pub(super) fn duration_text(l: Language, d: Duration) -> String {
    if d < Duration::from_secs(1) {
        return l.pick("<1 s", "1초 미만").to_owned();
    }
    let seconds = d.as_secs_f64().round() as u64;
    let minutes = (seconds + 30) / 60;
    if seconds < 60 {
        format!("{seconds}{}", l.pick("s", "초"))
    } else if seconds < 600 && !seconds.is_multiple_of(60) {
        format!(
            "{}{} {}{}",
            seconds / 60,
            l.pick("m", "분"),
            seconds % 60,
            l.pick("s", "초")
        )
    } else if minutes < 60 {
        format!("{minutes}{}", l.pick("m", "분"))
    } else if minutes.is_multiple_of(60) {
        format!("{}{}", minutes / 60, l.pick("h", "시간"))
    } else {
        format!(
            "{}{} {}{}",
            minutes / 60,
            l.pick("h", "시간"),
            minutes % 60,
            l.pick("m", "분")
        )
    }
}

fn selection_times(l: Language, calculation: Option<Duration>, repack: Option<Duration>) -> String {
    let mut times = Vec::new();
    if let Some(t) = calculation {
        times.push(format!(
            "{}: {}",
            l.pick("Est. calculation", "계산 예상"),
            duration_text(l, t)
        ));
    }
    if let Some(t) = repack {
        times.push(format!(
            "{}: {}",
            l.pick("Est. repack", "재압축 예상"),
            duration_text(l, t)
        ));
    }
    times.join("    ·    ")
}

pub(super) fn selection(ui: &mut Ui, c: &Controller, shown: usize, hidden: usize, filtered: bool) {
    let palette = c.theme.palette();
    let (n, current, output, unknown) = c.selection_totals();
    let l = c.language;
    let mut label = if filtered {
        format!(
            "{} {shown} / {} {}   ·   ",
            l.pick("Shown", "표시"),
            l.pick("Total", "전체"),
            c.records.len()
        )
    } else {
        String::new()
    };
    label += &match l {
        Language::English => format!("Selected: {n}"),
        Language::Korean => format!("선택 {n}개"),
    };
    if hidden > 0 {
        label += &match l {
            Language::English => {
                format!("  ·  {hidden} hidden. Clear search or hidden selection to continue.")
            }
            Language::Korean => format!(
                "  ·  숨겨진 선택 {hidden}개. 검색을 지우거나 선택 메뉴에서 숨겨진 선택을 해제하세요."
            ),
        };
        ui.add(egui::Label::new(RichText::new(&label).color(palette.warning)).truncate())
            .on_hover_text(label);
        return;
    }
    if n > 0 {
        label += &format!("  ·  {}", format_size(current));
        if unknown == 0 {
            label += &format!(" → {}", format_size(output));
        }
    }
    ui.add(egui::Label::new(label).truncate())
        .on_hover_text(l.pick(
            "VAR sizes only. Disk usage below accounts for originals moved to backup.",
            "선택한 VAR의 크기입니다. 백업으로 옮기는 원본은 아래 디스크 사용량에 반영됩니다.",
        ));
    if n == 0 || c.working {
        return;
    }
    let calculation = if unknown > 0 {
        c.estimate_calculation()
    } else {
        None
    };
    let time = selection_times(l, calculation, c.estimate_repack());
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let hint = l.pick(
            "Estimates vary by drive and package. Calculate first to refine the repack estimate.",
            "드라이브와 패키지에 따라 달라집니다. 계산 후에는 예상 크기를 반영합니다.",
        );
        ui.add(egui::Label::new(RichText::new(&time).color(palette.eta)).truncate())
            .on_hover_text(format!("{time}\n{hint}"));
    });
}

fn bounds(width: f32, d: DiskSpace, change: i128) -> (f32, f32) {
    let used = d.total.saturating_sub(d.available);
    let projected = (i128::from(used) + change).clamp(0, d.total.into()) as u64;
    let x = |v: u64| width * (v as f64 / d.total.max(1) as f64) as f32;
    let mut a = x(used.min(projected));
    let mut b = x(used.max(projected));
    if change != 0 && b - a < 3. {
        if change > 0 {
            b = (a + 3.).min(width);
            a = (b - 3.).max(0.);
        } else {
            a = (b - 3.).max(0.);
            b = (a + 3.).min(width);
        }
    }
    (a, b)
}

fn legend(
    palette: &Palette,
    l: Language,
    d: DiskSpace,
    e: Option<SpaceEstimate>,
) -> (Vec<(Color32, String)>, String, bool) {
    let size = |n: u64| format_size(n.into());
    let used = d.total.saturating_sub(d.available);
    let mut parts = vec![(
        palette.used,
        format!("{} {}", l.pick("Used", "사용 중"), size(used)),
    )];
    let mut hint = format!("{} {}", l.pick("Free now", "현재 여유"), size(d.available));
    let mut warning = false;
    if let Some(e) = e {
        let amount = format_size(e.change.unsigned_abs());
        if e.change != 0 {
            let (color, term) = if e.change > 0 {
                (palette.growth, l.pick("Est. increase", "예상 증가"))
            } else {
                (palette.success, l.pick("Est. decrease", "예상 감소"))
            };
            parts.push((color, format!("{term} {amount}")));
        }
        hint += &format!(
            "\n{} {}\n{}",
            l.pick("Peak free space needed:", "작업 중 필요 여유 공간:"),
            format_size(e.peak),
            l.pick(
                "Includes temporary output and changes from earlier files. New backups move the original without copying it. Small changes are drawn at least 3 pixels wide.",
                "임시 파일과 앞서 처리한 파일의 용량 변화를 반영합니다. 새 백업은 원본을 복사하지 않고 옮깁니다. 작은 증감은 최소 3픽셀로 표시합니다.",
            )
        );
        if e.peak > u128::from(d.available) {
            warning = true;
            parts.push((
                palette.error,
                format!(
                    "{} {}",
                    l.pick("Short by", "공간 부족"),
                    format_size(e.peak - u128::from(d.available))
                ),
            ));
        } else {
            let after = (i128::from(d.available) - e.change).max(0) as u128;
            parts.push((
                palette.free,
                format!(
                    "{} {}",
                    l.pick("Free after", "작업 후 여유"),
                    format_size(after)
                ),
            ));
        }
    } else {
        parts.push((palette.free, hint.clone()));
        hint += l.pick(
            "\nCalculate the selection to estimate disk usage.",
            "\n선택 항목을 계산하면 작업 후 사용량이 표시됩니다.",
        );
    }
    parts.push((
        palette.text,
        format!("{} {}", l.pick("Total", "전체"), size(d.total)),
    ));
    (parts, hint, warning)
}

pub(super) fn show(ui: &mut Ui, c: &Controller) {
    let l = c.language;
    let palette = c.theme.palette();
    let e = (!c.working && !c.selected.is_empty())
        .then(|| c.space_estimate())
        .flatten();
    let (rect, bar) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.), egui::Sense::hover());
    let Some(d) = c.disk_space.filter(|d| d.total > 0 && c.folder.is_some()) else {
        ui.painter().rect_filled(rect, 2, palette.raised);
        if c.folder.is_none() {
            ui.weak(l.pick(
                "Choose a VAR folder to see disk usage.",
                "VAR 폴더를 선택하면 디스크 사용량이 표시됩니다.",
            ));
        } else if let Some(error) = &c.disk_error {
            ui.colored_label(
                palette.error,
                l.pick(
                    "Disk space unavailable. Check access and refresh.",
                    "디스크 공간 확인 불가 · 접근 권한을 확인하고 새로 고치세요.",
                ),
            )
            .on_hover_text(error);
        } else {
            ui.weak(l.pick("Checking disk space…", "디스크 공간 확인 중…"));
        }
        return;
    };
    let (parts, hint, warn) = legend(palette, l, d, e);
    let change = e.map_or(0, |v| v.change);
    let (a, b) = bounds(rect.width(), d, change);
    let segment = |x: f32, y: f32, color| {
        if y > x {
            let mut r = rect;
            r.min.x += x;
            r.max.x = rect.left() + y;
            ui.painter().rect_filled(r, 0, color);
        }
    };
    segment(0., a, palette.bar);
    segment(
        a,
        b,
        if change < 0 {
            palette.success
        } else {
            palette.growth
        },
    );
    segment(b, rect.width(), palette.rail);
    if warn {
        ui.painter().rect_stroke(
            rect,
            1,
            egui::Stroke::new(2., palette.error),
            egui::StrokeKind::Inside,
        );
    }
    bar.on_hover_text(&hint);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 16.;
        for (color, text) in parts {
            ui.colored_label(color, text).on_hover_text(&hint);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Theme;
    #[test]
    fn show_subsecond_and_round_for_larger_durations() {
        for (ms, want) in [
            (500, "1초 미만"),
            (3123, "3초"),
            (135000, "2분 15초"),
            (1500000, "25분"),
            (4800000, "1시간 20분"),
        ] {
            assert_eq!(
                duration_text(Language::Korean, Duration::from_millis(ms)),
                want
            );
        }
        assert_eq!(
            duration_text(Language::English, Duration::from_millis(59999)),
            "1m"
        );
    }
    #[test]
    fn selection_labels_identify_estimates_without_extra_markers() {
        let calculation = Some(Duration::from_secs(3));
        let repack = Some(Duration::from_secs(900));
        assert_eq!(
            selection_times(Language::Korean, calculation, repack),
            "계산 예상: 3초    ·    재압축 예상: 15분"
        );
        assert_eq!(
            selection_times(Language::English, calculation, repack),
            "Est. calculation: 3s    ·    Est. repack: 15m"
        );
        assert_eq!(
            selection_times(Language::English, None, Some(Duration::from_millis(500))),
            "Est. repack: <1 s"
        );
    }
    #[test]
    fn nonzero_change_has_a_visible_marker_without_overflow() {
        for available in [0, 1, 100, 500000, 999999, 1000000] {
            let d = DiskSpace {
                total: 1000000,
                available,
            };
            for change in [-1, 0, 1] {
                let (a, b) = bounds(900., d, change);
                assert!(0. <= a && a <= b && b <= 900.);
                if change != 0 {
                    assert!(b - a >= 2.99);
                } else {
                    assert_eq!(a, b);
                }
            }
        }
    }
    #[test]
    fn final_change_and_temporary_shortfall_are_not_interchangeable() {
        let palette = Theme::Original.palette();
        let disk = DiskSpace {
            total: 1000,
            available: 200,
        };
        let (parts, hint, warn) = legend(
            palette,
            Language::English,
            disk,
            Some(SpaceEstimate {
                change: 130,
                peak: 230,
            }),
        );
        assert!(warn && parts.contains(&(palette.error, "Short by 30 B".into())));
        assert!(hint.contains("230 B"));
        let (parts, _, warn) = legend(
            palette,
            Language::Korean,
            disk,
            Some(SpaceEstimate {
                change: 30,
                peak: 130,
            }),
        );
        assert!(!warn && parts.contains(&(palette.free, "작업 후 여유 170 B".into())));
        let (parts, _, _) = legend(palette, Language::English, disk, None);
        assert_eq!(parts.len(), 3);
    }

    #[test]
    fn disk_colors_follow_the_theme_without_changing_the_estimate() {
        let disk = DiskSpace {
            total: 1000,
            available: 500,
        };
        for theme in [
            Theme::Original,
            Theme::Classic,
            Theme::Modern,
            Theme::Premium,
        ] {
            let palette = theme.palette();
            for (change, color) in [(50, palette.growth), (-50, palette.success)] {
                let (parts, _, warn) = legend(
                    palette,
                    Language::English,
                    disk,
                    Some(SpaceEstimate { change, peak: 100 }),
                );
                assert!(!warn);
                assert_eq!(parts[0], (palette.used, "Used 500 B".into()));
                assert_eq!(parts[1].0, color);
                assert_eq!(
                    parts[2],
                    (palette.free, format!("Free after {} B", 500 - change))
                );
                assert_eq!(parts[3].0, palette.text);
            }
        }
    }
}
