use super::*;

#[test]
fn direct_group_choice_and_reset_use_the_same_order_as_clicks() {
    let (_tmp, mut c, folder) = fixture();
    for name in ["b.var", "a.var", "c.var"] {
        add(&mut c, &folder, name, false);
    }
    let selected = c.selected.clone();
    c.records.get_mut("a.var").unwrap().status = "Stored".into();
    c.records.get_mut("b.var").unwrap().issue = Some(FileIssue::ReadOnly);
    c.records.get_mut("c.var").unwrap().backed_up = true;
    c.sort_priority_first("status", "Stored");
    assert_eq!(c.sorted_names, ["a.var", "b.var", "c.var"]);
    c.sort_by("status");
    assert_eq!(c.category_priority(), Some("Read-only"));
    assert_eq!(c.sorted_names, ["b.var", "c.var", "a.var"]);
    c.sort_priority_first("backup", "yes");
    assert_eq!(c.sorted_names, ["c.var", "a.var", "b.var"]);
    let revision = c.sort_revision;
    c.sort_priority_first("status", "Failed"); // disappeared or disabled
    c.sort_priority_first("size", "yes");
    assert_eq!(c.sort_revision, revision);
    c.reset_sort();
    assert_eq!(c.sort_column, "name");
    assert_eq!(c.category_priority(), None);
    assert_eq!(c.sorted_names, ["a.var", "b.var", "c.var"]);
    c.sort_by("name");
    assert!(c.sort_reverse);
    c.reset_sort();
    assert!(!c.sort_reverse);
    assert_eq!(c.selected, selected);
}

#[test]
fn result_priority_is_ephemeral_and_checked_files_do_not_jump() {
    let (_tmp, mut c, folder) = fixture();
    for name in ["a.var", "b.var", "c.var", "d.var"] {
        add(&mut c, &folder, name, name == "b.var");
    }
    c.sort_by("name"); // descending
    c.selected = BTreeSet::from(["a.var".into(), "b.var".into()]);
    c.start_calculate(c.selected_tasks()).unwrap();
    finish(&mut c);
    assert_eq!(c.sorted_names, ["b.var", "a.var", "d.var", "c.var"]);
    assert_eq!(c.records["b.var"].status, "Stored");
    assert_eq!(c.selected, BTreeSet::from(["a.var".into(), "b.var".into()]));
    assert!(c.take_result_scroll());
    assert!(!c.take_result_scroll());
    c.selected.remove("b.var");
    c.selected.insert("c.var".into());
    c.mark_dirty();
    c.set_folder(&folder).unwrap();
    assert_eq!(c.sorted_names, ["b.var", "a.var", "d.var", "c.var"]);
    c.start_calculate(c.selected_tasks()).unwrap();
    finish(&mut c);
    assert_eq!(c.sorted_names, ["c.var", "a.var", "d.var", "b.var"]);
    assert!(!c.result_prioritized("b.var"));

    let mut reopened = Controller::new(c.store.clone(), true);
    finish(&mut reopened);
    assert_eq!(reopened.selected, c.selected);
    assert_eq!(reopened.sorted_names, ["d.var", "c.var", "b.var", "a.var"]);
    assert!(!reopened.take_result_scroll());

    std::fs::write(folder.join("a.var"), b"external replacement").unwrap();
    c.set_folder(&folder).unwrap();
    assert!(!c.result_prioritized("a.var"));
    assert!(!c.selected.contains("a.var"));
    assert_eq!(c.sorted_names, ["c.var", "d.var", "b.var", "a.var"]);
    c.deselect_all();
    assert_eq!(c.sorted_names, reopened.sorted_names);
    assert!(!c.take_result_scroll());
    c.selected.insert("c.var".into());
    c.start_calculate(c.selected_tasks()).unwrap();
    finish(&mut c);
    c.start_repack(c.selected_tasks()).unwrap();
    finish(&mut c);
    assert!(!c.result_prioritized("c.var"));
    assert_eq!(c.sorted_names, reopened.sorted_names);
}

fn calculated(c: &Controller, name: &str, output_size: u64) -> Event {
    Event::Result(
        name.into(),
        TaskResult::Calculated(Inspection {
            unpacked_size: output_size,
            output_size,
            fully_stored: false,
            fingerprint: c.records[name].fingerprint.clone(),
        }),
    )
}

fn done(success: usize, failed: usize, stopped: bool) -> Event {
    Event::Done {
        success,
        skipped: 0,
        failed,
        stopped,
        panic: None,
        calculation_elapsed: None,
    }
}

#[test]
fn restored_batch_precedes_known_estimates_and_survives_round_trip_to_filtered_view() {
    let (_tmp, mut c, folder) = fixture();
    for name in ["a.var", "b.var", "c.var"] {
        add(&mut c, &folder, name, false);
    }
    c.sort_by("unpacked");
    c.start_calculate(c.selected_tasks()).unwrap();
    finish(&mut c);
    c.selected = BTreeSet::from(["a.var".into(), "c.var".into()]);
    let checks = c.selected.clone();
    let backups = folder.join(archive::BACKUP_FOLDER_NAME);
    std::fs::create_dir(&backups).unwrap();
    // One unchecked existing target, one checked target and one missing target.
    for name in ["b.var.bak", "c.var.bak", "z.var.bak"] {
        archive(&backups.join(name), false);
    }
    c.start_restore(archive::list_backups(&folder).unwrap())
        .unwrap();
    finish(&mut c);
    let promoted = ["b.var", "c.var", "z.var", "a.var"];
    assert_eq!(c.sorted_names, promoted);
    assert_eq!(c.selected, checks);
    assert!(c.take_result_scroll());
    assert!(!c.take_result_scroll());
    c.set_folder(&folder).unwrap();
    assert_eq!(c.sorted_names, promoted);
    let mut app = crate::app::App::from_controller(c);
    app.show_restored_files();
    assert!(app.controller.selected.is_empty());
    app.controller.sort_by("name");
    app.return_to_files();
    let c = &mut app.controller;
    assert_eq!(c.sorted_names, promoted);
    assert_eq!(c.selected, checks);
    assert_eq!(c.sort_column, "unpacked");
    assert!(!c.sort_reverse);
    c.sort_by("unpacked");
    assert_eq!(c.sorted_names[0], "a.var");
    assert!(c.result_priority.is_empty());
    assert_eq!(c.selected, checks);
}

#[test]
fn partial_restore_reorders_once_and_excludes_failed_and_unverified_rows() {
    let (_tmp, mut c, folder) = fixture();
    for name in ["a.var", "b.var", "c.var", "d.var", "e.var"] {
        add(&mut c, &folder, name, false);
    }
    c.deselect_all();
    c.sort_by("name"); // descending
    let revision = c.sort_revision;
    c.working = true;
    c.job_kind = Some(JobKind::Restore);
    c.total = 5;
    c.active_remaining = c.sorted_names.iter().cloned().collect();
    let (tx, rx) = mpsc::sync_channel(8);
    c.receiver = Some(rx);
    tx.send(Event::Failed(
        FailureContext::new(
            JobKind::Restore,
            "restore",
            Some("e.var".into()),
            "failed".into(),
        ),
        None,
    ))
    .unwrap();
    for name in ["d.var", "c.var", "b.var"] {
        let fingerprint = c.records[name].fingerprint.clone();
        tx.send(Event::Result(
            name.into(),
            TaskResult::Restored(
                RestoreResult {
                    name: name.into(),
                    path: folder.join(name),
                    read_only: false,
                    size: fingerprint.size,
                    fingerprint,
                    verified: name != "d.var",
                    warning: String::new(),
                },
                None,
            ),
        ))
        .unwrap();
    }
    tx.send(Event::Current("a.var".into())).unwrap();
    while c.poll() > 0 {}
    assert!(c.working && !c.take_result_scroll());
    assert_eq!(c.sort_revision, revision);
    assert_eq!(c.sorted_names[0], "e.var");
    tx.send(done(3, 1, true)).unwrap();
    finish(&mut c);
    assert!(c.take_result_scroll());
    assert_eq!(c.sort_revision, revision.wrapping_add(1));
    assert_eq!(
        c.sorted_names,
        ["c.var", "b.var", "e.var", "d.var", "a.var"]
    );
    assert_eq!(c.result_priority.len(), 2);
    assert_eq!(c.records["d.var"].status, "Needs review");
    assert!(c.selected.is_empty());
}

#[test]
fn partial_calculation_promotes_only_completed_rows_and_never_rechecks_changed_files() {
    let (_tmp, mut c, folder) = fixture();
    for name in ["a.var", "b.var", "c.var", "d.var"] {
        add(&mut c, &folder, name, false);
    }
    c.working = true;
    c.job_kind = Some(JobKind::Calculate);
    c.total = 4;
    c.active_remaining = c.sorted_names.iter().cloned().collect();
    let (tx, rx) = mpsc::sync_channel(8);
    c.receiver = Some(rx);
    let mut changed = c.records["a.var"].fingerprint.clone();
    changed.inode += 1;
    tx.send(Event::Failed(
        FailureContext::new(
            JobKind::Calculate,
            "inspect",
            Some("a.var".into()),
            "changed".into(),
        ),
        Some(changed),
    ))
    .unwrap();
    tx.send(calculated(&c, "b.var", 101)).unwrap();
    tx.send(Event::Current("c.var".into())).unwrap();
    tx.send(done(1, 1, true)).unwrap();
    finish(&mut c);
    assert_eq!(c.sorted_names, ["b.var", "a.var", "c.var", "d.var"]);
    assert_eq!(c.result_priority.len(), 1);
    assert!(c.result_prioritized("b.var"));
    assert_eq!(c.records["c.var"].status, "Interrupted");
    assert_eq!(c.records["d.var"].status, "Not calculated");
    assert_eq!(
        c.selected,
        BTreeSet::from(["b.var".into(), "c.var".into(), "d.var".into()])
    );
    assert!(c.take_result_scroll());
    c.sort_priority_first("status", "Not calculated");
    assert!(!c.result_prioritized("b.var"));
    assert_eq!(c.sorted_names[0], "d.var");
}

#[test]
fn large_list_is_reordered_once_and_uses_the_same_queue_and_peak_budget() {
    // No archives or large filesystem fixture needed: simulate real worker
    // events, keeping the controller's queue, estimates and polling intact.
    let tmp = tempfile::tempdir().unwrap();
    let mut c = Controller::new(StateStore::new(tmp.path().join("profile")), false);
    for i in 0..11_370 {
        let name = format!("File.{i:05}.var");
        let fp = Fingerprint {
            device: 1,
            inode: i + 1,
            changed_ns: 10,
            modified_ns: 20,
            size: 100,
        };
        let mut row = Record::fresh(tmp.path().join(&name), fp, true);
        if i == 0 {
            row.status = "Calculated".into();
            row.fully_stored = Some(false);
            row.estimated_size = Some(200);
        }
        if i >= 11_320 {
            c.selected.insert(name.clone());
        }
        c.records.insert(name, row);
    }
    c.sort_records();
    let revision = c.sort_revision;
    c.working = true;
    c.job_kind = Some(JobKind::Calculate);
    c.total = 50;
    c.active_remaining = c.selected.iter().cloned().collect();
    let (tx, rx) = mpsc::sync_channel(64);
    c.receiver = Some(rx);
    for name in &c.selected {
        tx.send(calculated(&c, name, 10)).unwrap();
    }
    while c.poll() > 0 {}
    assert!(c.working && !c.take_result_scroll());
    assert_eq!(c.sorted_names[0], "File.00000.var");
    assert_eq!(c.sort_revision, revision);
    tx.send(done(50, 0, false)).unwrap();
    finish(&mut c);
    assert_eq!(c.sort_revision, revision.wrapping_add(1));
    assert!(c.take_result_scroll());
    assert_eq!(c.sorted_names[0], "File.11320.var");
    assert_eq!(c.sorted_names[49], "File.11369.var");
    assert_eq!(c.sorted_names[50], "File.00000.var");
    assert_eq!(c.sorted_names.len(), 11_370);
    c.selected.insert("File.00000.var".into());
    c.mark_dirty();
    assert_eq!(c.selected_tasks()[0].name, "File.11320.var");
    assert_eq!(c.space_estimate().unwrap().peak, 10);
    c.reset_sort();
    assert_eq!(c.selected_tasks()[0].name, "File.00000.var");
    assert_eq!(c.space_estimate().unwrap().peak, 200);
    assert_eq!(c.selected.len(), 51);
}
