use super::*;

#[test]
fn missing_or_invalid_preferences_keep_valid_settings_and_safe_defaults() {
    for payload in [
        json!({"language":"ko", "preserve_modified_time":false}),
        json!({"language":"ko", "preserve_modified_time":false, "theme":"future",
               "show_animation":0, "reopen_last_folder":"false"}),
        json!({"language":"ko", "preserve_modified_time":false, "theme":{},
               "show_animation":null, "reopen_last_folder":[]}),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::new(dir.path().join("profile"));
        store.save_app(&payload).unwrap();
        let c = Controller::new(store, true);
        assert!(c.app_read_error.is_none());
        assert_eq!(c.language, Language::Korean);
        assert!(!c.preserve_modified_time);
        assert_eq!(c.theme, Theme::Original);
        assert!(c.show_animation && c.reopen_last_folder);
    }
}

#[test]
fn appearance_and_startup_choices_are_global_and_survive_restarts() {
    let (tmp, mut c, folder) = fixture();
    let other = tmp.path().join("other");
    std::fs::create_dir(&other).unwrap();
    c.set_language(Language::Korean);
    c.set_show_animation(false);
    c.set_reopen_last_folder(false);
    for (theme, code) in [
        (Theme::Classic, "classic"),
        (Theme::Modern, "modern"),
        (Theme::Premium, "premium"),
        (Theme::Original, "original"),
    ] {
        c.set_theme(theme);
        assert!(c.dirty_since.is_some());
        c.shutdown();
        let app = c.store.load_app();
        assert_eq!(app["theme"], code);
        assert_eq!(app["show_animation"], false);
        assert_eq!(app["reopen_last_folder"], false);
        c = Controller::new(c.store.clone(), true);
        assert!(c.folder.is_none() && !c.loading_folder);
        c.set_folder(&other).unwrap();
        c.set_folder(&folder).unwrap();
        assert_eq!(c.theme, theme);
        assert_eq!(c.language, Language::Korean);
        assert!(!c.show_animation && !c.reopen_last_folder);
    }
}

#[test]
fn starting_empty_and_resetting_preferences_preserves_folder_history_and_job_options() {
    let (_tmp, mut c, folder) = fixture();
    add(&mut c, &folder, "item.var", false);
    c.start_calculate(c.selected_tasks()).unwrap();
    finish(&mut c);
    c.sort_by("size");
    c.set_theme(Theme::Premium);
    c.set_language(Language::Korean);
    c.set_show_animation(false);
    c.set_reopen_last_folder(false);
    c.preserve_modified_time = false;
    c.activity_open = true;
    c.activity_height = 175.;
    c.window_size = [1250., 835.];
    c.window_position = Some([-25., 50.]);
    c.window_position_pixels = Some([-50., 100.]);
    c.shutdown();
    assert!(c.store.load_app().get("geometry").is_none());
    let saved = c.store.load_folder(&folder);
    assert!(
        saved["history"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty())
    );
    let mut empty = Controller::new(c.store.clone(), true);
    assert!(empty.folder.is_none() && !empty.loading_folder && empty.records.is_empty());
    empty.shutdown();
    assert_eq!(c.store.load_app()["last_folder"], json!(folder));
    assert_eq!(c.store.load_folder(&folder), saved);

    let mut manual = Controller::new(c.store.clone(), true);
    manual.set_folder(&folder).unwrap();
    assert!(manual.selected.contains("item.var"));
    assert_eq!(manual.records["item.var"].status, "Calculated");
    assert!(manual.history.iter().any(|h| h.historical));
    manual.set_clear_readonly(true);
    manual.set_skip_backup(true);
    let before_reset = c.store.load_folder(&folder);
    manual.reset_preferences();
    assert!(manual.skip_backup && manual.clear_readonly);
    assert_eq!(manual.folder.as_ref(), Some(&folder));
    manual.shutdown();
    assert_eq!(c.store.load_folder(&folder), before_reset);

    let mut reopened = Controller::new(c.store.clone(), true);
    assert!(reopened.loading_folder);
    finish(&mut reopened);
    assert_eq!(reopened.folder.as_ref(), Some(&folder));
    assert_eq!(reopened.theme, Theme::Original);
    assert_eq!(reopened.language, Language::English);
    assert!(reopened.show_animation && reopened.reopen_last_folder);
    assert!(!reopened.preserve_modified_time && reopened.activity_open);
    assert_eq!(reopened.window_size, [1250., 835.]);
    assert_eq!(reopened.window_position, Some([-25., 50.]));
    assert_eq!(reopened.window_position_pixels, Some([-50., 100.]));
    assert_eq!(reopened.activity_height, 175.);
    assert!(reopened.selected.contains("item.var"));
    assert_eq!(reopened.records["item.var"].status, "Calculated");
    assert_eq!(reopened.sort_column, "size");
}
