use super::*;

#[test]
fn preferences_preserve_scroll_checks_and_sort_for_both_lists() {
    for page in [Page::Files, Page::Backups] {
        let (_tmp, mut app) = fake_app(150);
        app.controller.sort_by("size");
        app.controller.select_all();
        app.backups_stale = false;
        app.apply_backup_result(Ok(app
            .controller
            .sorted_names
            .iter()
            .map(|name| backup(name, "recorded", true))
            .collect()));
        app.backup_selected.insert(app.backups[4].name.clone());
        app.page = page;
        let checks = (app.controller.selected.clone(), app.backup_selected.clone());
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let draw =
            |app: &mut App, events| render_test(&ctx, screen_input(events), |ui| app.render(ui));
        for _ in 0..3 {
            draw(&mut app, vec![]);
        }
        draw(&mut app, wheel(egui::pos2(160., 330.)));
        for _ in 0..40 {
            draw(&mut app, vec![]);
        }
        let scrolled = draw(&mut app, vec![]);
        let (name, rect) = app
            .controller
            .sorted_names
            .iter()
            .skip(15)
            .filter_map(|n| {
                let label = if page == Page::Files {
                    n.clone()
                } else {
                    format!("{n}.bak")
                };
                find_text_rect(&scrolled, &label)
                    .filter(|r| r.top() > 235. && r.bottom() < 480.)
                    .map(|r| (label, r))
            })
            .next()
            .expect("visible row after scrolling");
        open_settings(&ctx, &mut app);
        click_label(&ctx, &mut app, "DMRZ Premium", 1.);
        draw(&mut app, vec![key_event(egui::Key::Escape)]);
        assert!(!app.settings_open);
        let after = draw(&mut app, vec![]);
        assert_eq!(app.page, page);
        assert_eq!(text_rect(&after, &name), rect);
        assert_eq!(app.controller.sort_column, "size");
        assert_eq!(
            (app.controller.selected.clone(), app.backup_selected.clone()),
            checks
        );
    }
}

#[test]
fn animation_off_keeps_repack_time_and_stop_control() {
    let (_tmp, mut app) = fake_app(1);
    let ctx = egui::Context::default();
    configure_visuals(&ctx);
    let c = &mut app.controller;
    c.set_show_animation(false);
    c.select_all();
    c.job_kind = Some(JobKind::Repack);
    c.working = true;
    c.total = 1;
    c.mascot_run += 1;
    c.mascot_status = controller::MascotStatus::Running;
    c.current_file = c.sorted_names[0].clone();
    for _ in 0..3 {
        let frame = render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
        text_rect(&frame, "Estimated time remaining: <1 s");
        text_rect(&frame, "Stop safely");
        assert!(!frame.shapes.iter().any(|s| matches!(&s.shape,egui::Shape::Mesh(m) if m.vertices.iter().any(|v|v.color==egui::Color32::from_rgb(255,202,43)))));
    }
}

fn open_settings(ctx: &egui::Context, app: &mut App) {
    let pos = ctx
        .data(|d| d.get_temp::<egui::Pos2>(egui::Id::unique("gear-position")))
        .unwrap();
    click_position(ctx, app, pos, 1.);
    assert!(app.settings_open);
}
fn wheel(pos: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., -1800.),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

#[test]
fn preferences_can_open_without_folder_and_sync_both_language_controls() {
    let (_tmp, mut app) = fake_app(0);
    let ctx = egui::Context::default();
    configure_visuals(&ctx);
    for _ in 0..2 {
        render_test(&ctx, screen_input(vec![]), |ui| app.render(ui));
    }
    open_settings(&ctx, &mut app);
    for t in [
        Theme::Modern,
        Theme::Premium,
        Theme::Original,
        Theme::Classic,
    ] {
        let out = click_label(&ctx, &mut app, t.name(), 1.);
        assert_eq!(app.controller.theme, t);
        assert_eq!(
            ctx.global_style().visuals.panel_fill,
            t.palette().background
        );
        assert!(find_text_rect(&out, "Settings").is_some());
    }
    click_label(&ctx, &mut app, "한국어", 1.);
    assert_eq!(app.controller.language, Language::Korean);
    click_label(&ctx, &mut app, "작업 애니메이션 표시", 1.);
    click_label(&ctx, &mut app, "마지막 폴더 자동 열기", 1.);
    assert!(!app.controller.show_animation && !app.controller.reopen_last_folder);
    click_label(&ctx, &mut app, "A", 1.);
    assert_eq!(app.controller.language, Language::English);
    click_label(&ctx, &mut app, "Restore defaults", 1.);
    assert_eq!(app.controller.theme, Theme::Original);
    assert!(app.controller.show_animation && app.controller.reopen_last_folder);
    click_label(&ctx, &mut app, "Back", 1.);
    assert!(!app.settings_open);
    let frame = click_label(&ctx, &mut app, "Help", 1.);
    assert!(find_text_rect(&frame, "Delete local data").is_none());
    assert!(find_text_rect(&frame, "Create / update desktop shortcut").is_none());
    assert!(find_text_rect(&frame, "About").is_some());
    assert!(find_text_rect(&frame, "Changelog").is_some());
}

#[test]
fn about_compact_keeps_all_tabs_and_scrolls_to_both_license_buttons() {
    for lang in [Language::English, Language::Korean] {
        let (_tmp, mut app) = fake_app(0);
        app.controller.set_language(lang);
        app.page = Page::Help;
        app.help_view.tab = help::Tab::About;
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let mut draw = |events| {
            let mut input = screen_input(events);
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(776., 382.),
            ));
            render_test(&ctx, input, |ui| app.render(ui))
        };
        draw(vec![]);
        let start = draw(vec![]);
        let left = text_rect(&start, lang.pick("Quick Start", "사용 방법"));
        let right = text_rect(&start, lang.pick("About", "프로그램 정보"));
        assert!((left.top() - right.top()).abs() < 2. && right.right() < 776.);
        draw(wheel(egui::pos2(381., 208.)));
        for _ in 0..35 {
            draw(vec![]);
        }
        let frame = draw(vec![]);
        for title in [
            lang.pick("VARrecomp license", "VARrecomp 이용 조건"),
            lang.pick("Third-party licenses", "외부 라이선스"),
        ] {
            let rect = text_rect(&frame, title);
            assert!(rect.top() > 84. && rect.bottom() < 303., "{rect:?}");
        }
    }
}

#[test]
fn preferences_compact_scroll_reaches_delete_without_changing_any_data() {
    for lang in [Language::English, Language::Korean] {
        let (_tmp, mut app) = fake_app(0);
        app.controller.set_language(lang);
        app.settings_open = true;
        let ctx = egui::Context::default();
        configure_visuals(&ctx);
        let mut draw = |events| {
            let mut input = screen_input(events);
            input.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(776., 382.),
            ));
            render_test(&ctx, input, |ui| app.render(ui))
        };
        for _ in 0..3 {
            draw(vec![]);
        }
        draw(wheel(egui::pos2(381., 208.)));
        for _ in 0..35 {
            draw(vec![]);
        }
        let frame = draw(vec![]);
        let button = text_rect(&frame, lang.pick("Delete local data", "로컬 데이터 삭제"));
        let footer = text_rect(&frame, lang.pick("Copy diagnostics", "진단 정보 복사"));
        // The settings viewport ends above the resizable activity handle.
        assert!(
            button.top() > 38. && button.bottom() + 20. < footer.top(),
            "{button:?} {footer:?}"
        );
        assert!(frame.shapes.iter().any(|item| matches!(
            &item.shape, egui::Shape::Text(text)
                if text.galley.job.text == lang.pick("Delete local data", "로컬 데이터 삭제")
                    && item.clip_rect.contains_rect(button.expand(5.))
        )));
        assert!(app.confirmation.is_none());
    }
}
