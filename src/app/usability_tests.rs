//! Headless interaction tests: filtered lists, search focus, and selection safety.
use super::tests::{backup, fake_app, pointer_click, render_test, screen_input, text_rect};
use super::*;
use egui::{Event, Key, Modifiers, PointerButton};

fn fixture(page: Page) -> (tempfile::TempDir, App, egui::Context) {
    let (dir, mut app) = fake_app(12);
    app.controller.set_language(Language::English);
    app.controller.folder = Some(dir.path().to_owned());
    app.page = page;
    app.backups_stale = false;
    let backups = ["A.1.var", "B.2.var", "C.1.var"]
        .into_iter()
        .map(|name| {
            let mut item = backup(name, "recorded", true);
            item.target_path = dir.path().join(name);
            item.backup_path = dir
                .path()
                .join(archive::BACKUP_FOLDER_NAME)
                .join(format!("{name}.bak"));
            item
        })
        .collect();
    app.apply_backup_result(Ok(backups));
    let ctx = egui::Context::default();
    configure_visuals(&ctx);
    (dir, app, ctx)
}

fn draw(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) -> egui::FullOutput {
    render_test(ctx, screen_input(events), |ui| app.render(ui))
}

fn press(ctx: &egui::Context, app: &mut App, modifiers: Modifiers, key: Key) {
    for pressed in [true, false] {
        let modifiers = if pressed { modifiers } else { Modifiers::NONE };
        draw(
            ctx,
            app,
            vec![
                Event::ModifiersChanged(modifiers),
                Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                },
            ],
        );
    }
}

fn click(ctx: &egui::Context, app: &mut App, pos: egui::Pos2, modifiers: Modifiers) {
    pointer_click(ctx, app, pos, 1.0, PointerButton::Primary, modifiers);
}

fn open_priority(ctx: &egui::Context, app: &mut App, header: &str) -> egui::FullOutput {
    draw(ctx, app, vec![]);
    let initial = draw(ctx, app, vec![]);
    let pos = text_rect(&initial, header).center();
    pointer_click(ctx, app, pos, 1., PointerButton::Secondary, Modifiers::NONE);
    let frame = draw(ctx, app, vec![]);
    text_rect(
        &frame,
        app.controller.language.pick("Show first", "우선 정렬 기준"),
    );
    frame
}

// Table cells can use the same label; the foreground menu is painted last.
fn menu_item(frame: &egui::FullOutput, label: &str) -> egui::Pos2 {
    frame
        .shapes
        .iter()
        .rev()
        .find_map(|draw| match &draw.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => {
                Some(text.galley.rect.translate(text.pos.to_vec2()).center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing menu entry {label}"))
}

#[test]
fn filtered_priority_menu_selects_a_group_without_hiding_rows_or_losing_checks() {
    for l in [Language::English, Language::Korean] {
        let (_dir, mut app, ctx) = fixture(Page::Files);
        app.controller.set_language(l);
        app.files_view.query = "1.var".into();
        app.controller
            .selected
            .insert("Creator.Package.00001.var".into());
        let name = "Creator.Package.00011.var";
        app.controller.records.get_mut(name).unwrap().backed_up = true;
        let initial = app.controller.selected.clone();
        let header = l.pick("Backup", "백업");
        let frame = open_priority(&ctx, &mut app, header);
        text_rect(&frame, "1");
        click(
            &ctx,
            &mut app,
            text_rect(&frame, l.pick("With backup", "백업 있음")).center(),
            Modifiers::NONE,
        );
        assert_eq!(app.controller.category_priority(), Some("yes"));
        assert_eq!(app.controller.sorted_names[app.files_view.index(0)], name);
        assert_eq!(app.filtered_counts(false), (2, 1, 0));
        let frame = open_priority(&ctx, &mut app, header);
        click(
            &ctx,
            &mut app,
            text_rect(
                &frame,
                l.pick("Reset to filename (A–Z)", "기본 정렬로 복원"),
            )
            .center(),
            Modifiers::NONE,
        );
        assert_eq!(app.controller.sort_column, "name");
        assert_eq!(app.controller.selected, initial);
        assert_eq!(app.files_view.query, "1.var");
        assert!(!app.controller.sort_reverse);
    }
}

#[test]
fn priority_cycle_skips_categories_outside_the_current_search() {
    let (_dir, mut app, ctx) = fixture(Page::Files);
    app.controller
        .records
        .get_mut("Creator.Package.00000.var")
        .unwrap()
        .status = "Failed".into();
    app.controller
        .records
        .get_mut("Creator.Package.00011.var")
        .unwrap()
        .status = "Stored".into();
    app.files_view.query = "1.var".into();
    for expected in ["Calculated", "Stored", "Calculated"] {
        click_caption(&ctx, &mut app, "State");
        assert_eq!(app.controller.category_priority(), Some(expected));
    }
}

#[test]
fn status_priority_does_not_hide_files_or_consume_the_search_escape() {
    let (_dir, mut app, ctx) = fixture(Page::Files);
    let last = app.controller.sorted_names.last().unwrap().clone();
    app.controller.records.get_mut(&last).unwrap().status = "Stored".into();
    app.files_view.query = "Creator".into();
    let frame = open_priority(&ctx, &mut app, "State");
    let disabled = text_rect(&frame, "Read-only").center();
    text_rect(&frame, "11");
    text_rect(&frame, "0");
    click(&ctx, &mut app, disabled, Modifiers::NONE);
    assert_eq!(app.controller.sort_column, "name");
    if !egui::Popup::is_any_open(&ctx) {
        open_priority(&ctx, &mut app, "State");
    }
    press(&ctx, &mut app, Modifiers::NONE, Key::Escape);
    assert_eq!(app.files_view.query, "Creator");
    let frame = open_priority(&ctx, &mut app, "State");
    click(
        &ctx,
        &mut app,
        menu_item(&frame, "Uncompressed"),
        Modifiers::NONE,
    );
    assert_eq!(app.controller.category_priority(), Some("Stored"));
    assert_eq!(app.controller.sorted_names[0], last);
    assert_eq!(app.filtered_counts(false), (12, 0, 0));
}

#[test]
fn backup_priority_popup_uses_the_visible_backups_and_preserves_checks() {
    let (_dir, mut app, ctx) = fixture(Page::Backups);
    app.backups.last_mut().unwrap().target_fingerprint = None;
    app.backup_selected.insert("A.1.var".into());
    let frame = open_priority(&ctx, &mut app, "VAR present");
    text_rect(&frame, "2");
    click(
        &ctx,
        &mut app,
        menu_item(&frame, "Missing"),
        Modifiers::NONE,
    );
    assert_eq!(app.backup_priority.as_deref(), Some("missing"));
    assert_eq!(app.backups[0].name, "C.1.var");
    assert_eq!(app.backup_selected, BTreeSet::from(["A.1.var".into()]));
}

#[test]
fn calculation_scroll_reaches_first_row_and_unchecking_one_keeps_rows_in_place() {
    use std::io::Write;
    let (dir, mut app) = fake_app(76);
    let ctx = egui::Context::default();
    configure_visuals(&ctx);
    app.controller.set_language(Language::English);
    app.controller.folder = Some(dir.path().to_owned());
    app.observed_folder = app.controller.folder.clone();
    let names = app.controller.sorted_names.clone();
    // Only the two selected rows need real package contents.
    for i in [74, 75] {
        let name = &names[i];
        let row = app.controller.records.get_mut(name).unwrap();
        let mut zip = zip::ZipWriter::new(std::fs::File::create_new(&row.path).unwrap());
        zip.start_file(
            "data.txt",
            zip::write::SimpleFileOptions::default().compression_method(if i == 74 {
                zip::CompressionMethod::Deflated
            } else {
                zip::CompressionMethod::Stored
            }),
        )
        .unwrap();
        zip.write_all(b"synthetic package").unwrap();
        zip.finish().unwrap();
        row.fingerprint = platform::fingerprint(&row.path).unwrap();
        app.controller.selected.insert(name.clone());
    }
    app.controller.mark_dirty();
    draw(&ctx, &mut app, vec![]);
    let first_y = text_rect(&draw(&ctx, &mut app, vec![]), &names[0])
        .center()
        .y;
    app.scroll_to = Some(75);
    for _ in 0..35 {
        draw(&ctx, &mut app, vec![]);
    }
    let bottom = draw(&ctx, &mut app, vec![]);
    assert!(text_rect(&bottom, &names[74]).center().y > first_y + 50.);
    click(
        &ctx,
        &mut app,
        text_rect(&bottom, "Calculate selected").center(),
        Modifiers::NONE,
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.controller.working && Instant::now() < deadline {
        app.tick(&ctx);
        thread::sleep(Duration::from_millis(2));
    }
    assert!(!app.controller.working);
    assert_eq!(app.controller.sorted_names[..2], names[74..]);
    draw(&ctx, &mut app, vec![]);
    let after = draw(&ctx, &mut app, vec![]);
    assert!((text_rect(&after, &names[74]).center().y - first_y).abs() < 0.5);
    assert_eq!(app.controller.selected.len(), 2);
    let x = text_rect(&after, "Filename").left() - 26.;
    for i in [74, 75] {
        let row = text_rect(&after, &names[i]);
        click(
            &ctx,
            &mut app,
            egui::pos2(x, row.center().y),
            Modifiers::NONE,
        );
        if i == 74 {
            assert_eq!(app.controller.sorted_names[..2], names[74..]);
            assert_eq!(app.controller.selected.len(), 1);
        }
    }
    assert!(app.controller.selected.is_empty());
    assert_eq!(app.controller.sorted_names, names);
}

#[test]
fn hidden_backup_blocks_restore_and_delete_until_hidden_selection_cleared() {
    let (_dir, mut app, ctx) = fixture(Page::Backups);
    app.choose(true, Choice::All);
    app.backups_view.query = "1.VAR".into();
    draw(&ctx, &mut app, vec![]);
    let frame = draw(&ctx, &mut app, vec![]);
    assert_eq!(app.filtered_counts(true), (2, 2, 1));
    text_rect(&frame, "1 hidden · clear search or selection");
    let delete = format!("Delete 3 backups permanently  ·  {}", format_size(300));
    for label in ["Restore selected…", &delete] {
        click(
            &ctx,
            &mut app,
            text_rect(&frame, label).center(),
            Modifiers::NONE,
        );
        assert!(!app.busy() && !app.blocked(), "unexpected action: {label}");
    }
    // The command handlers must also reject the selection independently of the buttons.
    app.prepare_restore();
    assert!(app.notice.take().is_some() && app.confirmation.is_none());
    app.delete_selected_backups();
    assert!(app.notice.take().is_some() && !app.busy());
    assert_eq!(app.backup_selected.len(), 3);
    app.choose(true, Choice::ClearHidden);
    assert_eq!(app.filtered_counts(true), (2, 2, 0));
    app.prepare_restore();
    let Some(Confirmation::Restore { tasks }) = app.confirmation else {
        panic!("visible items should now be eligible for the restore confirmation");
    };
    assert_eq!(tasks.len(), 2);
    assert!(tasks.iter().all(|b| b.name.ends_with(".1.var")));
}

#[test]
fn filtered_file_selection_blocks_both_jobs_until_resolved() {
    let (_dir, mut app, ctx) = fixture(Page::Files);
    app.controller.select_all();
    app.files_view.query = "1.var".into();
    draw(&ctx, &mut app, vec![]);
    let frame = draw(&ctx, &mut app, vec![]);
    assert_eq!(app.filtered_counts(false), (2, 2, 10));
    for label in ["Calculate selected", "Repack selected"] {
        click(
            &ctx,
            &mut app,
            text_rect(&frame, label).center(),
            Modifiers::NONE,
        );
        assert!(!app.busy() && !app.blocked(), "unexpected action: {label}");
    }
    app.choose(false, Choice::Invert);
    assert_eq!(app.filtered_counts(false), (2, 0, 10));
    app.choose(false, Choice::ClearHidden);
    assert!(app.controller.selected.is_empty());
}

#[test]
fn ctrl_f_select_all_and_escape_are_scoped_to_the_current_search_field() {
    for page in [Page::Files, Page::Backups] {
        let (_dir, mut app, ctx) = fixture(page);
        let backups = page == Page::Backups;
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        draw(&ctx, &mut app, vec![]);
        press(&ctx, &mut app, ctrl, Key::F);
        draw(&ctx, &mut app, vec![Event::Text("1.var".into())]);
        assert_eq!(app.filtered_counts(backups), (2, 0, 0), "{page:?}");
        press(&ctx, &mut app, ctrl, Key::A);
        assert!(app.controller.selected.is_empty() && app.backup_selected.is_empty());
        draw(&ctx, &mut app, vec![Event::Text("2.var".into())]);
        assert_eq!(app.filtered_counts(backups), (1, 0, 0), "{page:?}");
        assert_eq!(app.backups_view.active(), backups);
        assert_eq!(app.files_view.active(), !backups);
        press(&ctx, &mut app, Modifiers::NONE, Key::Escape);
        assert!(!app.files_view.active() && !app.backups_view.active());
        assert!(app.controller.selected.is_empty() && app.backup_selected.is_empty());
    }
}

#[test]
fn refresh_icon_beside_selection_reads_only_its_own_list() {
    for page in [Page::Files, Page::Backups] {
        let (_dir, mut app, ctx) = fixture(page);
        draw(&ctx, &mut app, vec![]);
        let frame = draw(&ctx, &mut app, vec![]);
        let menu = text_rect(&frame, "Selection  ▼");
        let icon = egui::pos2(menu.left() - 28.0, menu.center().y);
        click(&ctx, &mut app, icon, Modifiers::NONE);
        assert_eq!(app.controller.loading_folder, page == Page::Files);
        assert_eq!(app.backup_load.is_some(), page == Page::Backups);
        assert!(!app.controller.working && app.notice.is_none());
        app.stop_current_operation();
        for worker in app.backup_read_workers.drain(..) {
            worker.join().unwrap();
        }
    }
}

#[test]
fn f5_refreshes_only_the_active_list_and_never_starts_a_write_job() {
    for page in [Page::Files, Page::Backups, Page::Help] {
        let (_dir, mut app, ctx) = fixture(page);
        draw(&ctx, &mut app, vec![]);
        press(&ctx, &mut app, Modifiers::NONE, Key::F5);
        // render() does not poll workers; the request remains observable even on fast drives.
        assert_eq!(app.controller.loading_folder, page == Page::Files);
        assert_eq!(app.backup_load.is_some(), page == Page::Backups);
        assert!(!app.controller.working && app.notice.is_none());
        app.stop_current_operation();
        for worker in app.backup_read_workers.drain(..) {
            worker.join().unwrap();
        }
    }
}

#[test]
fn file_shift_navigation_and_ctrl_a_select_only_visible_names_after_sorting() {
    let (_dir, mut app, ctx) = fixture(Page::Files);
    app.files_view.query = "1.var".into();
    draw(&ctx, &mut app, vec![]);
    let expected = BTreeSet::from([
        "Creator.Package.00001.var".to_owned(),
        "Creator.Package.00011.var".to_owned(),
    ]);
    press(&ctx, &mut app, Modifiers::NONE, Key::Home);
    press(&ctx, &mut app, Modifiers::SHIFT, Key::ArrowDown);
    assert_eq!(app.controller.selected, expected);
    app.choose(false, Choice::None);
    app.controller.sort_by("name");
    draw(&ctx, &mut app, vec![]);
    press(&ctx, &mut app, Modifiers::CTRL | Modifiers::COMMAND, Key::A);
    assert_eq!(app.controller.selected, expected);
}

#[test]
fn backup_shift_and_header_checkbox_do_not_select_filtered_out_rows() {
    let (_dir, mut app, ctx) = fixture(Page::Backups);
    app.backups_view.query = ".1.var".into();
    draw(&ctx, &mut app, vec![]);
    let frame = draw(&ctx, &mut app, vec![]);
    let first = text_rect(&frame, "A.1.var.bak").center();
    let last = text_rect(&frame, "C.1.var.bak").center();
    let header = text_rect(&frame, "Backup filename").left_center() - egui::vec2(26.0, 0.0);
    let expected = BTreeSet::from(["A.1.var".to_owned(), "C.1.var".to_owned()]);
    click(&ctx, &mut app, first, Modifiers::NONE);
    click(&ctx, &mut app, last, Modifiers::SHIFT);
    assert_eq!(app.backup_selected, expected);
    click(&ctx, &mut app, header, Modifiers::NONE);
    assert!(app.backup_selected.is_empty());
    click(&ctx, &mut app, header, Modifiers::NONE);
    assert_eq!(app.backup_selected, expected);
    click(
        &ctx,
        &mut app,
        egui::pos2(header.x, first.y),
        Modifiers::NONE,
    );
    assert_eq!(app.backup_selected, BTreeSet::from(["C.1.var".into()]));
    assert!(app.controller.selected.is_empty());
}

fn click_caption(ctx: &egui::Context, app: &mut App, caption: &str) {
    draw(ctx, app, vec![]);
    let frame = draw(ctx, app, vec![]);
    let pos = text_rect(&frame, caption).center();
    assert!(egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(900., 600.)).contains(pos));
    click(ctx, app, pos, Modifiers::NONE);
}

#[test]
fn restore_completed_on_backup_tab_scrolls_all_files_to_top_and_survives_round_trip() {
    let (dir, mut app) = fake_app(0);
    let folder = dir.path().join("Synthetic packages");
    let backups = folder.join(archive::BACKUP_FOLDER_NAME);
    std::fs::create_dir_all(&backups).unwrap();
    // Restore moves the opaque backup, so the fixture only needs distinct bytes.
    for i in 0..76 {
        let name = format!("item{i:02}.var");
        std::fs::write(folder.join(&name), b"current").unwrap();
        if i >= 74 {
            std::fs::write(backups.join(format!("{name}.bak")), b"original").unwrap();
        }
    }
    app.controller.set_language(Language::English);
    app.controller.set_folder(&folder).unwrap();
    app.observed_folder = app.controller.folder.clone();
    let checked = BTreeSet::from(["item03.var".to_owned()]);
    app.controller.selected = checked.clone();
    app.controller.mark_dirty();
    let ctx = egui::Context::default();
    configure_visuals(&ctx);
    draw(&ctx, &mut app, vec![]);
    let first_y = text_rect(&draw(&ctx, &mut app, vec![]), "item00.var")
        .center()
        .y;
    app.scroll_to = Some(75);
    for _ in 0..35 {
        draw(&ctx, &mut app, vec![]);
    }
    let bottom = draw(&ctx, &mut app, vec![]);
    assert!(text_rect(&bottom, "item74.var").center().y > first_y + 50.);

    let wait_backups = |app: &mut App| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.busy() || app.backups_stale {
            assert!(Instant::now() < deadline, "Backup operation did not finish");
            app.tick(&ctx);
            draw(&ctx, app, vec![]);
            thread::yield_now();
        }
        assert_eq!(app.page, Page::Backups);
    };
    click_caption(&ctx, &mut app, "Backup / Restore");
    wait_backups(&mut app);
    app.choose(true, Choice::All);
    assert_eq!(app.backup_selected.len(), 2);
    click_caption(&ctx, &mut app, "Restore selected…");
    click_caption(&ctx, &mut app, "Overwrite and restore");
    assert!(app.controller.working);
    wait_backups(&mut app);
    assert!(app.backups.is_empty());
    assert_eq!(
        app.scroll_to,
        Some(0),
        "the backup tab must not consume the file scroll"
    );
    for name in ["item74.var", "item75.var"] {
        assert_eq!(std::fs::read(folder.join(name)).unwrap(), b"original");
    }

    let check_all_files = |app: &mut App| {
        let frame = draw(&ctx, app, vec![]);
        assert_eq!(app.page, Page::Files);
        assert!(app.previous_view.is_none() && app.scroll_to.is_none());
        assert_eq!(app.filtered_counts(false), (76, 1, 0));
        assert_eq!(app.controller.selected, checked);
        assert_eq!(
            app.controller.sorted_names[..3],
            ["item74.var", "item75.var", "item00.var"]
        );
        assert!((text_rect(&frame, "item74.var").center().y - first_y).abs() < 0.5);
    };
    click_caption(&ctx, &mut app, "Files");
    check_all_files(&mut app);
    click_caption(&ctx, &mut app, "Show restored files");
    assert_eq!(app.filtered_counts(false), (2, 0, 0));
    click_caption(&ctx, &mut app, "Back to all files");
    check_all_files(&mut app);
}

#[test]
fn restore_result_opens_only_this_batch_and_back_restores_the_original_view() {
    for l in [Language::English, Language::Korean] {
        let (_dir, mut app, ctx) = fixture(Page::Backups);
        let original = BTreeSet::from([
            "Creator.Package.00001.var".to_owned(),
            "Creator.Package.00005.var".to_owned(),
        ]);
        let restored = BTreeSet::from([
            "Creator.Package.00002.var".to_owned(),
            "Creator.Package.00003.var".to_owned(),
        ]);
        app.files_view.query = "1.VAR".into();
        app.backup_selected.insert("A.1.var".into());
        let c = &mut app.controller;
        c.set_language(l);
        c.selected = original.clone();
        // The same status from an older restore must not leak into this batch.
        for n in 2..=4 {
            let row = c
                .records
                .get_mut(&format!("Creator.Package.{n:05}.var"))
                .unwrap();
            row.status = "Restored".into();
            row.estimated_size = None;
            row.change_percent = None;
            row.fully_stored = None;
        }
        c.sort_by("status");
        c.sort_by("status");
        assert_eq!(c.category_priority(), Some("Restored"));
        let previous_order = c.sorted_names.clone();
        c.restored_names = restored.clone();
        c.last_summary = Some(controller::JobSummary {
            kind: JobKind::Restore,
            success: 2,
            skipped: 0,
            readonly_skipped: 0,
            failed: 0,
            review: 0,
            stopped: false,
            elapsed: Duration::from_secs(1),
        });
        click_caption(
            &ctx,
            &mut app,
            l.pick("Show restored files", "복구한 파일 보기"),
        );
        assert_eq!(app.page, Page::Files);
        assert!(app.previous_view.is_some());
        assert!(app.files_view.query.is_empty());
        assert_eq!(app.filtered_counts(false), (2, 0, 0));
        assert!(app.controller.selected_tasks().is_empty());
        press(&ctx, &mut app, Modifiers::CTRL | Modifiers::COMMAND, Key::A);
        assert_eq!(app.controller.selected, restored);
        app.controller.sort_by("modified");
        app.files_view.query = "00003".into();
        click_caption(
            &ctx,
            &mut app,
            l.pick("Back to all files", "전체 목록으로 돌아가기"),
        );
        assert!(app.previous_view.is_none());
        assert_eq!(app.files_view.query, "1.VAR");
        assert_eq!(app.controller.selected, original);
        assert_eq!(app.filtered_counts(false), (2, 1, 1));
        assert_eq!(app.controller.sort_column, "status");
        assert!(!app.controller.sort_reverse);
        assert_eq!(app.controller.category_priority(), Some("Restored"));
        assert_eq!(app.controller.sorted_names, previous_order);
        assert_eq!(app.backup_selected, BTreeSet::from(["A.1.var".to_owned()]));
        assert!(!app.busy() && !app.blocked());
    }
}

#[test]
fn restored_view_drops_changed_rows_and_never_rechecks_replaced_originals() {
    let (_dir, mut app, _ctx) = fixture(Page::Files);
    let changed = "Creator.Package.00001.var";
    let stable = "Creator.Package.00002.var";
    app.controller.selected = BTreeSet::from([changed.to_owned(), stable.to_owned()]);
    app.controller.restored_names = app.controller.selected.clone();
    app.controller.sort_by("change");
    app.controller.sort_by("change");
    app.show_restored_files();
    assert_eq!(app.filtered_counts(false), (2, 0, 0));
    app.controller
        .records
        .get_mut(changed)
        .unwrap()
        .fingerprint
        .inode += 100;
    app.controller.sort_by("name");
    app.refresh_filter();
    assert_eq!(app.filtered_counts(false), (1, 0, 0));
    app.return_to_files();
    assert_eq!(app.controller.selected, BTreeSet::from([stable.to_owned()]));
    assert_eq!(app.controller.sort_column, "change");
    assert!(app.controller.sort_reverse);
    assert_eq!(app.filtered_counts(false), (12, 1, 0));
}

#[test]
fn pasted_backup_filename_matches_the_var_in_the_file_list() {
    let (_dir, mut app, ctx) = fixture(Page::Files);
    draw(&ctx, &mut app, vec![]);
    press(&ctx, &mut app, Modifiers::CTRL | Modifiers::COMMAND, Key::F);
    let pasted = "CREATOR.PACKAGE.00009.VAR.BAK";
    draw(&ctx, &mut app, vec![Event::Paste(pasted.to_owned())]);
    assert_eq!(app.files_view.query, pasted);
    assert_eq!(app.filtered_counts(false), (1, 0, 0));
    assert_eq!(
        app.controller.sorted_names[app.files_view.index(0)],
        "Creator.Package.00009.var"
    );
}

#[test]
fn no_match_clear_button_preserves_selection_in_both_lists() {
    for l in [Language::English, Language::Korean] {
        for page in [Page::Files, Page::Backups] {
            let (_dir, mut app, ctx) = fixture(page);
            app.controller.set_language(l);
            let backup = page == Page::Backups;
            let total = if backup { 3 } else { 12 };
            app.choose(backup, Choice::All);
            if backup {
                app.backups_view.query = "no-such-backup".into();
            } else {
                app.files_view.query = "no-such-package".into();
            }
            draw(&ctx, &mut app, vec![]);
            assert_eq!(app.filtered_counts(backup), (0, 0, total));
            click_caption(&ctx, &mut app, l.pick("Clear search", "검색 지우기"));
            assert_eq!(app.filtered_counts(backup), (total, total, 0));
            assert!(!app.busy() && !app.blocked());
        }
    }
}
