//! Windows integration tests: every filesystem operation is confined to a
//! newly generated temporary directory; no real VARs or Desktop are touched.
use std::{fs, io::Write, os::windows::fs::MetadataExt, path::Path, process::Command};
use varrecomp::platform::*;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM, FILE_ATTRIBUTE_TEMPORARY,
};

fn file(folder: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = folder.join(name);
    fs::write(&path, bytes).unwrap();
    path
}

/// Run separately: while alive this isolated copy of the test runner has the
/// game's basename and therefore must not overlap other tests that mutate ZIPs.
#[test]
#[ignore = "Run alone: exercises live process detection with a synthetic child"]
fn game_process_blocks_all_mutations_but_not_calculation() {
    use std::{
        io::Read,
        os::windows::process::CommandExt,
        process::Stdio,
        time::{Duration, Instant},
    };
    use varrecomp::{app::controller::Controller, archive, safety, state::StateStore};
    const CHILD: &str = "VARRECOMP_GAME_NAME_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let _ = std::io::stdin().read(&mut [0u8; 1]); // exits on EOF, including parent exit
        return;
    }
    let wait = |c: &mut Controller| {
        let start = Instant::now();
        while c.working {
            c.poll();
            assert!(start.elapsed() < Duration::from_secs(12));
            std::thread::sleep(Duration::from_millis(3));
        }
    };
    let already_running = match safety::check_vam() {
        Ok(()) => false,
        Err(error) if error.to_string().starts_with("VaM.exe is running") => true,
        Err(error) => panic!("Cannot check processes: {error:#}"),
    };
    let temp = tempfile::tempdir().unwrap();
    let packages = temp.path().join("AddonPackages");
    fs::create_dir(&packages).unwrap();
    let path = packages.join("Synthetic.Test.1.var");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    zip.start_file(
        "data.txt",
        zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated),
    )
    .unwrap();
    zip.write_all(&[42; 8192]).unwrap();
    drop(zip.finish().unwrap());
    let before = fs::read(&path).unwrap();
    let mut c = Controller::new(StateStore::new(temp.path().join("settings")), false);
    c.set_folder(&packages).unwrap();
    c.select_all();
    if already_running {
        // Do not interact with or stop the running game. All jobs reference
        // ONLY this test's temporary files, even if the game exits mid-test.
        c.start_calculate(c.selected_tasks()).unwrap();
        wait(&mut c);
        assert_eq!(c.records["Synthetic.Test.1.var"].unpacked_size, Some(8192));
        c.start_repack(c.selected_tasks()).unwrap();
        wait(&mut c);
        assert!(c.vam_blocked);
        assert!(!packages.join(archive::BACKUP_FOLDER_NAME).exists());
        c.dismiss_blocked();
        let backup_dir = packages.join(archive::BACKUP_FOLDER_NAME);
        fs::create_dir(&backup_dir).unwrap();
        let backup = backup_dir.join("Synthetic.Test.1.var.bak");
        fs::copy(&path, &backup).unwrap();
        let backups = archive::list_backups(&packages).unwrap();
        assert_eq!(backups.len(), 1);
        let fp = fingerprint(&path).unwrap();
        c.start_restore(backups).unwrap();
        wait(&mut c);
        assert!(c.vam_blocked);
        assert_eq!(fingerprint(&path).unwrap(), fp);
        assert_eq!(fs::read(&path).unwrap(), before);
        c.dismiss_blocked();
        c.start_delete_backups(archive::list_backups(&packages).unwrap())
            .unwrap();
        wait(&mut c);
        assert!(c.vam_blocked);
        assert_eq!(fs::read(&backup).unwrap(), before);
        c.shutdown();
        return;
    }
    let child_exe = temp.path().join("VaM.exe");
    fs::copy(std::env::current_exe().unwrap(), &child_exe).unwrap();
    let launch = || {
        Command::new(&child_exe)
            .current_dir(temp.path())
            .env(CHILD, "1")
            .creation_flags(0x08000000)
            .args([
                "--ignored",
                "--exact",
                "game_process_blocks_all_mutations_but_not_calculation",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut child = launch();
    c.start_calculate(c.selected_tasks()).unwrap();
    wait(&mut c);
    assert_eq!(c.records["Synthetic.Test.1.var"].unpacked_size, Some(8192));
    c.start_repack(c.selected_tasks()).unwrap();
    wait(&mut c);
    assert!(c.vam_blocked);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!packages.join(archive::BACKUP_FOLDER_NAME).exists());
    assert!(child.wait().unwrap().success()); // wait closes the child's stdin
    c.retry_blocked().unwrap();
    wait(&mut c);
    let repacked = fs::read(&path).unwrap();
    assert_ne!(before, repacked);
    let backups = archive::list_backups(&packages).unwrap();
    assert_eq!(backups.len(), 1);
    let backup = backups[0].backup_path.clone();
    let mut child = launch();
    c.start_restore(backups).unwrap();
    wait(&mut c);
    assert!(c.vam_blocked);
    assert_eq!(fs::read(&path).unwrap(), repacked);
    assert_eq!(fs::read(&backup).unwrap(), before);
    assert!(child.wait().unwrap().success());
    c.retry_blocked().unwrap();
    wait(&mut c);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!backup.exists());
    assert!(archive::list_backups(&packages).unwrap().is_empty());
    // A successful move consumed the first backup. Seed a separate synthetic
    // backup for the deletion guard test without mutating the restored VAR.
    fs::write(&backup, &before).unwrap();
    let backups = archive::list_backups(&packages).unwrap();
    let mut child = launch();
    c.start_delete_backups(backups).unwrap();
    wait(&mut c);
    assert!(c.vam_blocked);
    assert_eq!(fs::read(&backup).unwrap(), before);
    assert!(child.wait().unwrap().success());
    c.retry_blocked().unwrap();
    wait(&mut c);
    assert!(!backup.exists());
    assert_eq!(fs::read(&path).unwrap(), before);
    c.shutdown();
}

#[test]
fn normalized_paths_resolve_missing_components_and_case() {
    let tmp = tempfile::tempdir().unwrap();
    let child = tmp.path().join("한글 폴더");
    fs::create_dir(&child).unwrap();
    let canonical = fs::canonicalize(&child).unwrap();
    assert!(canonical.to_string_lossy().starts_with("\\\\?\\"));
    let normal = normalized_path(&canonical).unwrap();
    assert!(!normal.to_string_lossy().starts_with("\\\\?\\"));
    assert_eq!(normal, normalized_path(&child).unwrap());
    assert_eq!(
        normalized_path(&child.join("missing").join("a.var")).unwrap(),
        normal.join("missing").join("a.var")
    );
    assert_eq!(
        path_key(&child).unwrap(),
        normal.to_string_lossy().to_lowercase()
    );
}

#[test]
fn fingerprints_include_128_bit_identity_and_1601_change_time() {
    let tmp = tempfile::tempdir().unwrap();
    let path = file(tmp.path(), "sample.var", b"12345");
    let value = fingerprint(&path).unwrap();
    assert_eq!(value.size, 5);
    assert_ne!(value.inode, 0);
    assert!(value.changed_ns > i64::MAX as u64);
    let encoded = serde_json::to_string(&value).unwrap();
    assert_eq!(
        serde_json::from_str::<varrecomp::model::Fingerprint>(&encoded).unwrap(),
        value
    );
}

#[test]
fn timestamp_roundtrips_exactly_and_does_not_modify_contents() {
    let tmp = tempfile::tempdir().unwrap();
    let path = file(tmp.path(), "날짜.var", b"payload");
    let stamp = 946_684_800_123_456_700i64;
    set_modified_ns(&path, stamp).unwrap();
    assert_eq!(fingerprint(&path).unwrap().modified_ns, stamp);
    assert_eq!(fs::read(&path).unwrap(), b"payload");
    assert!(set_modified_ns(&path, stamp + 1).is_err());
    assert_eq!(fingerprint(&path).unwrap().modified_ns, stamp);
}

#[test]
fn pre_unix_timestamp_is_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let path = file(tmp.path(), "old.var", b"data");
    let stamp = -315_619_200_000_000_000i64;
    set_modified_ns(&path, stamp).unwrap();
    assert_eq!(fingerprint(&path).unwrap().modified_ns, stamp);
}

#[test]
fn source_guard_blocks_writes_and_conflicting_jobs() {
    let tmp = tempfile::tempdir().unwrap();
    let path = file(tmp.path(), "sample.var", b"source");
    {
        let _guard = source_guard(&path).unwrap();
        assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
        assert!(source_guard(&path).is_err());
        assert!(path_guard(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"source");
    }
    assert!(fs::OpenOptions::new().write(true).open(&path).is_ok());
    let entries: Vec<_> = fs::read_dir(tmp.path()).unwrap().collect();
    assert_eq!(entries.len(), 1, "delete-on-close lock must disappear");
}

#[test]
fn missing_target_can_be_path_locked() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("missing.var");
    let guard = path_guard(&missing).unwrap();
    assert!(path_guard(&missing).is_err());
    assert!(!missing.exists());
    drop(guard);
    assert!(path_guard(&missing).is_ok());
}

#[test]
fn failed_source_guard_releases_its_path_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("missing.var");
    assert!(source_guard(&missing).is_err());
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    assert!(path_guard(&missing).is_ok());
}

#[test]
fn path_lock_matches_a_case_variant() {
    let tmp = tempfile::tempdir().unwrap();
    let source = file(tmp.path(), "CaseCheck.var", b"data");
    let _guard = path_guard(&source).unwrap();
    assert!(path_guard(&tmp.path().join("casecheck.VAR")).is_err());
}

#[test]
fn backup_read_guard_denies_write_delete_and_rename() {
    let tmp = tempfile::tempdir().unwrap();
    let backup = file(tmp.path(), "sample.var.bak", b"backup");
    let guard = read_guard(&backup, false).unwrap();
    assert!(fs::OpenOptions::new().write(true).open(&backup).is_err());
    assert!(fs::remove_file(&backup).is_err());
    assert!(fs::rename(&backup, tmp.path().join("other.bak")).is_err());
    assert_eq!(fs::read(&backup).unwrap(), b"backup");
    drop(guard);
    fs::remove_file(&backup).unwrap();
}

#[test]
fn verified_output_is_sealed_until_same_handle_publication() {
    let tmp = tempfile::tempdir().unwrap();
    let output = file(tmp.path(), "sealed.tmp", b"new");
    let dest = file(tmp.path(), "Example.1.var", b"original");
    let guard = guard_output(&output).unwrap();
    assert_eq!(fs::read(&output).unwrap(), b"new");
    assert!(fs::OpenOptions::new().write(true).open(&output).is_err());
    assert!(fs::rename(&output, tmp.path().join("elsewhere")).is_err());
    assert!(publish_guarded(&guard, &dest, false).is_err());
    assert_eq!(fs::read(&dest).unwrap(), b"original");
    publish_guarded(&guard, &dest, true).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"new");
    assert!(fs::OpenOptions::new().write(true).open(&dest).is_err());
    drop(guard);
    assert!(fs::OpenOptions::new().write(true).open(&dest).is_ok());
}

#[test]
fn protected_replacement_preserves_guard_and_exact_destination_name() {
    let tmp = tempfile::tempdir().unwrap();
    let source = file(tmp.path(), "sample.var", b"original");
    let replacement = file(tmp.path(), "replacement.tmp", b"replacement");
    let stamp = 946_684_800_000_000_000;
    set_modified_ns(&replacement, stamp).unwrap();
    let expected = fingerprint(&replacement).unwrap();
    let _guard = source_guard(&source).unwrap();
    replace_file(&replacement, &source).unwrap();
    assert!(!replacement.exists());
    assert_eq!(fs::read(&source).unwrap(), b"replacement");
    let actual = fingerprint(&source).unwrap();
    assert_eq!(actual.inode, expected.inode);
    assert_eq!(actual.device, expected.device);
    assert_eq!(actual.modified_ns, stamp);
    assert_eq!(actual.size, expected.size);
    assert!(!tmp.path().join("sample.vark").exists());
}

#[test]
fn protected_replacement_supports_unicode_and_long_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let mut dir = tmp.path().to_owned();
    for index in 0..7 {
        dir.push(format!("한글-😀-{index}-{}", "x".repeat(40)));
    }
    fs::create_dir_all(&dir).unwrap();
    let source = file(&dir, "패키지.작가.1.var", b"original");
    let replacement = file(&dir, "temp.tmp", b"replacement");
    let _guard = source_guard(&source).unwrap();
    replace_file(&replacement, &source).unwrap();
    assert_eq!(fs::read(&source).unwrap(), b"replacement");
}

#[test]
fn readonly_target_is_not_forced_writable() {
    let tmp = tempfile::tempdir().unwrap();
    let source = file(tmp.path(), "readonly.var", b"original");
    let replacement = file(tmp.path(), "replacement.tmp", b"new");
    let original_permissions = fs::metadata(&source).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&source, permissions.clone()).unwrap();
    assert!(replace_file(&replacement, &source).is_err());
    assert_eq!(fs::read(&source).unwrap(), b"original");
    assert!(fs::metadata(&source).unwrap().permissions().readonly());
    // Undo only the test's own attribute so its temporary directory can clean up.
    fs::set_permissions(&source, original_permissions).unwrap();
}

#[test]
fn publication_cannot_overwrite_concurrent_target() {
    let tmp = tempfile::tempdir().unwrap();
    let source = file(tmp.path(), "output.tmp", b"replacement");
    let target = file(tmp.path(), "target.var", b"arrived first");
    assert!(publish_new_file(&source, &target).is_err());
    assert_eq!(fs::read(&target).unwrap(), b"arrived first");
    assert_eq!(fs::read(&source).unwrap(), b"replacement");
}

#[test]
fn publication_renames_without_copy_or_extra_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let source = file(tmp.path(), "output.tmp", b"replacement");
    let expected = fingerprint(&source).unwrap();
    let target = tmp.path().join("target.var");
    publish_new_file(&source, &target).unwrap();
    assert!(!source.exists());
    assert_eq!(fingerprint(&target).unwrap().inode, expected.inode);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 1);
}

#[test]
fn publication_clears_tempfile_attribute_and_preserves_date_and_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let mut output = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    output.write_all(b"persistent data").unwrap();
    output.as_file().sync_all().unwrap();
    let output = output.into_temp_path();
    assert_ne!(
        fs::metadata(&output).unwrap().file_attributes() & FILE_ATTRIBUTE_TEMPORARY,
        0
    );
    let stamp = 946_684_800_123_456_700;
    set_modified_ns(&output, stamp).unwrap();
    let expected = fingerprint(&output).unwrap();
    let target = tmp.path().join("permanent.var");
    publish_new_file(&output, &target).unwrap();
    assert_eq!(
        fs::metadata(&target).unwrap().file_attributes() & FILE_ATTRIBUTE_TEMPORARY,
        0
    );
    assert_eq!(fs::read(&target).unwrap(), b"persistent data");
    let actual = fingerprint(&target).unwrap();
    assert_eq!(actual.inode, expected.inode);
    assert_eq!(actual.modified_ns, expected.modified_ns);
}

#[test]
fn protected_replacement_clears_tempfile_attribute_without_releasing_guard() {
    let tmp = tempfile::tempdir().unwrap();
    let source = file(tmp.path(), "source.var", b"old");
    let mut output = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    output.write_all(b"new").unwrap();
    let output = output.into_temp_path();
    assert_ne!(
        fs::metadata(&output).unwrap().file_attributes() & FILE_ATTRIBUTE_TEMPORARY,
        0
    );
    let stamp = 946_684_800_123_456_700;
    set_modified_ns(&output, stamp).unwrap();
    let _guard = source_guard(&source).unwrap();
    replace_file(&output, &source).unwrap();
    assert_eq!(fs::read(&source).unwrap(), b"new");
    assert_eq!(
        fs::metadata(&source).unwrap().file_attributes() & FILE_ATTRIBUTE_TEMPORARY,
        0
    );
    assert_eq!(fingerprint(&source).unwrap().modified_ns, stamp);
}

#[test]
fn publication_removes_only_the_temporary_attribute() {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::SetFileAttributesW;
    let tmp = tempfile::tempdir().unwrap();
    let output = tempfile::NamedTempFile::new_in(tmp.path())
        .unwrap()
        .into_temp_path();
    let name: Vec<u16> = output.as_os_str().encode_wide().chain(Some(0)).collect();
    let retained = FILE_ATTRIBUTE_ARCHIVE | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
    assert_ne!(
        unsafe { SetFileAttributesW(name.as_ptr(), retained | FILE_ATTRIBUTE_TEMPORARY) },
        0
    );
    let target = tmp.path().join("attributes.var");
    publish_new_file(&output, &target).unwrap();
    assert_eq!(fs::metadata(&target).unwrap().file_attributes(), retained);
}

#[test]
fn failed_tempfile_publication_does_not_modify_existing_target() {
    let tmp = tempfile::tempdir().unwrap();
    let mut output = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
    output.write_all(b"new").unwrap();
    let output = output.into_temp_path();
    let target = file(tmp.path(), "existing.var", b"keep");
    let expected = fingerprint(&target).unwrap();
    assert!(publish_new_file(&output, &target).is_err());
    assert_eq!(fingerprint(&target).unwrap(), expected);
    assert_eq!(fs::read(&target).unwrap(), b"keep");
    assert!(output.exists());
}

#[test]
fn available_space_and_regular_missing_redirect_checks() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(available_space(tmp.path()).unwrap() > 0);
    let regular = file(tmp.path(), "regular.var", b"data");
    assert!(!is_redirected(&regular).unwrap());
    assert!(!is_redirected(&tmp.path().join("missing.var")).unwrap());
    assert!(!is_redirected(tmp.path()).unwrap());
}

#[test]
fn single_instance_is_profile_scoped_and_released() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let first_guard = single_instance(first.path()).unwrap();
    assert!(single_instance(first.path()).is_err());
    assert!(single_instance(second.path()).is_ok());
    drop(first_guard);
    assert!(single_instance(first.path()).is_ok());
}

#[test]
fn single_instance_does_not_create_or_read_profile_files() {
    let tmp = tempfile::tempdir().unwrap();
    let missing_profile = tmp.path().join("isolated").join("profile");
    let _guard = single_instance(&missing_profile).unwrap();
    assert!(!missing_profile.exists());
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn shortcut_roundtrip_is_consoleless_and_uses_exact_exe() {
    let tmp = tempfile::tempdir().unwrap();
    let desktop = tmp.path().join("fake Desktop");
    fs::create_dir(&desktop).unwrap();
    let exe = file(tmp.path(), "프로그램 spaces.exe", b"not executed");
    let shortcut = create_desktop_shortcut(&exe, Some(&desktop)).unwrap();
    assert_eq!(shortcut.file_name().unwrap(), SHORTCUT_NAME);
    assert_eq!(
        fs::metadata(&shortcut).unwrap().file_attributes()
            & (FILE_ATTRIBUTE_TEMPORARY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM),
        0,
        "A published Desktop shortcut must not retain temporary/hidden/system flags"
    );
    let (target, working, arguments) = read_shortcut_details(&shortcut).unwrap();
    assert_eq!(path_key(&target).unwrap(), path_key(&exe).unwrap());
    assert_eq!(path_key(&working).unwrap(), path_key(tmp.path()).unwrap());
    assert_eq!(arguments, "");
    assert_eq!(fs::read_dir(&desktop).unwrap().count(), 1);
    let original = fs::read(&shortcut).unwrap();
    let original_identity = fingerprint(&shortcut).unwrap();
    let (icon, index) = read_shortcut_icon(&shortcut).unwrap();
    assert_eq!(path_key(&icon).unwrap(), path_key(&exe).unwrap());
    assert_eq!(index, 0);
    assert_eq!(
        create_desktop_shortcut(&exe, Some(&desktop)).unwrap(),
        shortcut
    );
    assert_eq!(fs::read(&shortcut).unwrap(), original);
    assert_eq!(fingerprint(&shortcut).unwrap(), original_identity);
}

fn edit_synthetic_shortcut(
    path: &Path,
    edit: impl FnOnce(&windows::Win32::UI::Shell::IShellLinkW),
) {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, IPersistFile, STGM_READ,
            },
            UI::Shell::{IShellLinkW, ShellLink},
        },
        core::{Interface, PCWSTR},
    };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _apartment = Apartment;
    let link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap() };
    let persist: IPersistFile = link.cast().unwrap();
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        persist.Load(PCWSTR(name.as_ptr()), STGM_READ).unwrap();
    }
    edit(&link);
    unsafe {
        persist.Save(PCWSTR(name.as_ptr()), true).unwrap();
    }
}

#[test]
fn shortcut_refreshes_only_an_outdated_icon_and_preserves_target_details() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = file(tmp.path(), "program.exe", b"not executed");
    let shortcut = create_desktop_shortcut(&exe, Some(tmp.path())).unwrap();
    edit_synthetic_shortcut(&shortcut, |link| unsafe {
        link.SetIconLocation(windows::core::w!("obsolete-icon.ico"), 3)
            .unwrap();
    });
    let details = read_shortcut_details(&shortcut).unwrap();
    let original = fs::read(&shortcut).unwrap();
    create_desktop_shortcut(&exe, Some(tmp.path())).unwrap();
    assert_eq!(read_shortcut_details(&shortcut).unwrap(), details);
    let (icon, index) = read_shortcut_icon(&shortcut).unwrap();
    assert_eq!(path_key(&icon).unwrap(), path_key(&exe).unwrap());
    assert_eq!(index, 0);
    assert_ne!(fs::read(&shortcut).unwrap(), original);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
}

#[test]
fn shortcut_refresh_rejects_other_executable_and_custom_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = file(tmp.path(), "program.exe", b"not executed");
    let other = file(tmp.path(), "other.exe", b"not executed");
    let shortcut = create_desktop_shortcut(&exe, Some(tmp.path())).unwrap();
    let original = fs::read(&shortcut).unwrap();
    assert!(create_desktop_shortcut(&other, Some(tmp.path())).is_err());
    assert_eq!(fs::read(&shortcut).unwrap(), original);
    edit_synthetic_shortcut(&shortcut, |link| unsafe {
        link.SetArguments(windows::core::w!("--user-custom-argument"))
            .unwrap();
    });
    let customized = fs::read(&shortcut).unwrap();
    assert!(create_desktop_shortcut(&exe, Some(tmp.path())).is_err());
    assert_eq!(fs::read(&shortcut).unwrap(), customized);
}

#[test]
fn moved_portable_exe_has_safe_actionable_shortcut_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let original_directory = tmp.path().join("before move");
    let moved_directory = tmp.path().join("after move");
    let desktop = tmp.path().join("synthetic Desktop");
    for directory in [&original_directory, &moved_directory, &desktop] {
        fs::create_dir(directory).unwrap();
    }
    let original = file(
        &original_directory,
        "VARrecomp.exe",
        b"synthetic executable; never run",
    );
    let shortcut = create_desktop_shortcut(&original, Some(&desktop)).unwrap();
    let link_bytes = fs::read(&shortcut).unwrap();
    let relocated = moved_directory.join("VARrecomp.exe");
    fs::rename(&original, &relocated).unwrap();

    let error = create_desktop_shortcut(&relocated, Some(&desktop)).unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains(&format!("Remove only the old {SHORTCUT_NAME}")));
    assert!(message.contains("not the EXE or package files"));
    assert_eq!(fs::read(&shortcut).unwrap(), link_bytes);
    assert_eq!(
        fs::read(&relocated).unwrap(),
        b"synthetic executable; never run"
    );

    // Follow the documented recovery only inside the synthetic Desktop.
    fs::remove_file(&shortcut).unwrap();
    let recovered = create_desktop_shortcut(&relocated, Some(&desktop)).unwrap();
    let (target, working, arguments) = read_shortcut_details(&recovered).unwrap();
    assert_eq!(path_key(&target).unwrap(), path_key(&relocated).unwrap());
    assert_eq!(
        path_key(&working).unwrap(),
        path_key(&moved_directory).unwrap()
    );
    assert!(arguments.is_empty());
    assert_eq!(fs::read_dir(&desktop).unwrap().count(), 1);
}

#[test]
fn shortcut_refresh_rejects_custom_working_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = file(tmp.path(), "program.exe", b"not executed");
    let shortcut = create_desktop_shortcut(&exe, Some(tmp.path())).unwrap();
    edit_synthetic_shortcut(&shortcut, |link| unsafe {
        link.SetWorkingDirectory(windows::core::w!("C:\\")).unwrap();
    });
    let original = fs::read(&shortcut).unwrap();
    assert!(create_desktop_shortcut(&exe, Some(tmp.path())).is_err());
    assert_eq!(fs::read(&shortcut).unwrap(), original);
}

#[test]
fn shortcut_preserves_an_existing_unrelated_link() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = file(tmp.path(), "program.exe", b"not executed");
    let link = file(tmp.path(), SHORTCUT_NAME, b"user-owned shortcut");
    assert!(create_desktop_shortcut(&exe, Some(tmp.path())).is_err());
    assert_eq!(fs::read(&link).unwrap(), b"user-owned shortcut");
}

#[test]
fn shortcut_rejects_non_executable_missing_exe_and_missing_desktop() {
    let tmp = tempfile::tempdir().unwrap();
    let txt = file(tmp.path(), "program.txt", b"text");
    let exe = file(tmp.path(), "program.exe", b"not executed");
    assert!(create_desktop_shortcut(&txt, Some(tmp.path())).is_err());
    assert!(create_desktop_shortcut(&tmp.path().join("missing.exe"), Some(tmp.path())).is_err());
    assert!(create_desktop_shortcut(&exe, Some(&tmp.path().join("missing Desktop"))).is_err());
    assert!(!tmp.path().join(SHORTCUT_NAME).exists());
}

fn synthetic_shortcut_at(executable: &Path, destination: &Path) {
    let staging = tempfile::tempdir().unwrap();
    let shortcut = create_desktop_shortcut(executable, Some(staging.path())).unwrap();
    publish_new_file(&shortcut, destination).unwrap();
}

#[test]
fn shortcut_tracks_release_version_and_preserves_development_links() {
    let tmp = tempfile::tempdir().unwrap();
    let desktop = tmp.path().join("테스트 Desktop");
    fs::create_dir(&desktop).unwrap();
    let version = varrecomp::DISPLAY_VERSION;
    assert_eq!(version, env!("CARGO_PKG_VERSION"));
    assert_eq!(version.split('.').count(), 3);
    assert_eq!(EXE_NAME, format!("VARrecomp {version}.exe"));
    assert_eq!(SHORTCUT_NAME, format!("VARrecomp {version}.lnk"));
    let exe = file(tmp.path(), EXE_NAME, b"updated application");
    let mut previous = Vec::new();
    for stem in [
        "VARrecomp",
        "VARrecomp Rust",
        "VARrecomp 0.8.10",
        "VARrecomp 0.9.1",
        "VARrecomp 0.9.2",
        "VARrecomp 0.9.5",
        "VARrecomp 1.0",
    ] {
        let old_exe = file(tmp.path(), &format!("{stem}.exe"), b"old application");
        let old_link = desktop.join(format!("{stem}.lnk"));
        synthetic_shortcut_at(&old_exe, &old_link);
        previous.push((old_exe, fingerprint(&old_link).unwrap(), old_link));
    }
    let destination = create_desktop_shortcut(&exe, Some(&desktop)).unwrap();
    assert_eq!(destination, desktop.join(SHORTCUT_NAME));
    assert_eq!(read_shortcut_details(&destination).unwrap().0, exe);
    assert_eq!(read_shortcut_icon(&destination).unwrap(), (exe.clone(), 0));
    for (old_exe, before, old_link) in &previous {
        assert_eq!(&fingerprint(old_link).unwrap(), before);
        assert_eq!(fs::read(old_exe).unwrap(), b"old application");
    }
    let identity = fingerprint(&destination).unwrap();
    create_desktop_shortcut(&exe, Some(&desktop)).unwrap();
    assert_eq!(fingerprint(&destination).unwrap(), identity);
    assert_eq!(fs::read_dir(&desktop).unwrap().count(), previous.len() + 1);
}

#[test]
fn shortcut_ignores_a_development_link_to_a_missing_exe() {
    let tmp = tempfile::tempdir().unwrap();
    let desktop = tmp.path().join("synthetic Desktop");
    fs::create_dir(&desktop).unwrap();
    let old = file(tmp.path(), "VARrecomp 0.9.1.exe", b"previous");
    let link = desktop.join("VARrecomp 0.9.1.lnk");
    synthetic_shortcut_at(&old, &link);
    let current = file(tmp.path(), EXE_NAME, b"current");
    fs::remove_file(&old).unwrap();
    let result = create_desktop_shortcut(&current, Some(&desktop)).unwrap();
    assert_eq!(read_shortcut_details(&result).unwrap().0, current);
    assert!(!old.exists() && link.exists());
}

#[test]
fn shortcut_version_migration_preserves_links_shared_under_other_names() {
    let tmp = tempfile::tempdir().unwrap();
    let desktop = tmp.path().join("synthetic Desktop");
    fs::create_dir(&desktop).unwrap();
    let old = file(tmp.path(), "VARrecomp.exe", b"previous");
    let current = file(tmp.path(), EXE_NAME, b"current");
    let link = desktop.join("VARrecomp.lnk");
    let other = desktop.join("private.lnk");
    synthetic_shortcut_at(&old, &link);
    fs::hard_link(&link, &other).unwrap();
    let previous = fingerprint(&link).unwrap();
    create_desktop_shortcut(&current, Some(&desktop)).unwrap();
    assert_eq!(fingerprint(&link).unwrap(), previous);
    assert_eq!(fingerprint(&other).unwrap(), previous);
    assert!(desktop.join(SHORTCUT_NAME).exists());
}

#[test]
fn shortcut_version_migration_leaves_newer_and_nonstandard_links_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let desktop = tmp.path().join("synthetic Desktop");
    fs::create_dir(&desktop).unwrap();
    let exe = file(tmp.path(), EXE_NAME, b"not executed");
    let keep = [
        "VARrecomp 99.0.lnk",
        "VARrecomp 99.0.0.lnk",
        "VARrecomp 1.0.0.0.lnk",
        "VARrecomp 1.0 (copy).lnk",
        "VARrecomp 1.00.lnk",
        "VARrecomp 0.09.1.lnk",
        "VARrecomp 0.9.lnk",
        "VARrecomp 0.9.1 (copy).lnk",
        "VARrecomp 0.9.1-beta.lnk",
        "VARrecomp Favorites.lnk",
    ];
    for name in keep {
        file(&desktop, name, b"user data");
    }
    create_desktop_shortcut(&exe, Some(&desktop)).unwrap();
    for name in keep {
        assert_eq!(fs::read(desktop.join(name)).unwrap(), b"user data");
    }
}

#[test]
fn shortcuts_ignore_unrelated_or_customized_development_links() {
    for conflict in ["location", "arguments", "description", "icon", "hotkey"] {
        let tmp = tempfile::tempdir().unwrap();
        let desktop = tmp.path().join("synthetic Desktop");
        fs::create_dir(&desktop).unwrap();
        let exe = file(tmp.path(), EXE_NAME, b"current application");
        let plain = file(tmp.path(), "VARrecomp.exe", b"original application");
        let plain_link = desktop.join("VARrecomp.lnk");
        synthetic_shortcut_at(&plain, &plain_link);
        let old = file(
            if conflict == "location" {
                &desktop
            } else {
                tmp.path()
            },
            "VARrecomp 0.9.1.exe",
            b"another release",
        );
        let old_link = desktop.join("VARrecomp 0.9.1.lnk");
        synthetic_shortcut_at(&old, &old_link);
        edit_synthetic_shortcut(&old_link, |link| unsafe {
            match conflict {
                "arguments" => link.SetArguments(windows::core::w!("--mine")).unwrap(),
                "description" => link
                    .SetDescription(windows::core::w!("My custom shortcut"))
                    .unwrap(),
                "icon" => link
                    .SetIconLocation(windows::core::w!("custom.ico"), 1)
                    .unwrap(),
                "hotkey" => link.SetHotkey(0x0641).unwrap(),
                _ => {}
            }
        });
        let identity = fingerprint(&old_link).unwrap();
        let original = fingerprint(&plain_link).unwrap();
        assert!(
            create_desktop_shortcut(&exe, Some(&desktop)).is_ok(),
            "{conflict}"
        );
        assert_eq!(fingerprint(&old_link).unwrap(), identity);
        assert_eq!(fingerprint(&plain_link).unwrap(), original);
        assert!(desktop.join(SHORTCUT_NAME).exists());
    }
}

fn release_shortcut_fixture(
    root: &Path,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let current = root.join("project").join("dist").join("rust");
    let previous = root.join("project").join("dist").join("onefile");
    let desktop = root.join("fake Desktop");
    fs::create_dir_all(&current).unwrap();
    fs::create_dir_all(&previous).unwrap();
    fs::create_dir(&desktop).unwrap();
    (
        file(&current, EXE_NAME, b"current release, not executed"),
        file(
            &previous,
            "VARrecomp.exe",
            b"previous release, not executed",
        ),
        desktop,
    )
}

#[test]
fn shortcut_never_retargets_a_development_exe_in_the_old_project_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let (exe, previous, desktop) = release_shortcut_fixture(tmp.path());
    let destination = desktop.join(SHORTCUT_NAME);
    synthetic_shortcut_at(&previous, &destination);
    let before = fingerprint(&destination).unwrap();
    assert!(create_desktop_shortcut(&exe, Some(&desktop)).is_err());
    assert_eq!(fingerprint(&destination).unwrap(), before);
    assert_eq!(read_shortcut_details(&destination).unwrap().0, previous);
    assert_eq!(fs::read_dir(&desktop).unwrap().count(), 1);
}

#[test]
fn shortcut_leaves_old_link_to_same_exe_alone_even_when_renamed() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = file(tmp.path(), "portable.exe", b"not executed");
    let desktop = tmp.path().join("fake Desktop");
    fs::create_dir(&desktop).unwrap();
    let existing = desktop.join("VARrecomp Rust.lnk");
    synthetic_shortcut_at(&exe, &existing);
    let before = fingerprint(&existing).unwrap();
    let current = create_desktop_shortcut(&exe, Some(&desktop)).unwrap();
    assert_eq!(read_shortcut_details(&current).unwrap().0, exe);
    assert_eq!(fingerprint(&existing).unwrap(), before);
    assert_eq!(fs::read_dir(&desktop).unwrap().count(), 2);
}

#[test]
fn shortcut_migration_rejects_another_apps_canonical_link_and_keeps_both_links() {
    let tmp = tempfile::tempdir().unwrap();
    let (exe, _previous, desktop) = release_shortcut_fixture(tmp.path());
    let other = file(tmp.path(), "VARrecomp.exe", b"unrelated app, not executed");
    let destination = desktop.join(SHORTCUT_NAME);
    let obsolete = desktop.join("VARrecomp Rust.lnk");
    synthetic_shortcut_at(&other, &destination);
    synthetic_shortcut_at(&exe, &obsolete);
    let original = fs::read(&destination).unwrap();
    let original_identity = fingerprint(&destination).unwrap();
    let obsolete_bytes = fs::read(&obsolete).unwrap();
    let obsolete_identity = fingerprint(&obsolete).unwrap();
    assert!(create_desktop_shortcut(&exe, Some(&desktop)).is_err());
    assert_eq!(fs::read(&destination).unwrap(), original);
    assert_eq!(fingerprint(&destination).unwrap(), original_identity);
    assert_eq!(fs::read(&obsolete).unwrap(), obsolete_bytes);
    assert_eq!(fingerprint(&obsolete).unwrap(), obsolete_identity);
    assert_eq!(fs::read_dir(&desktop).unwrap().count(), 2);
}

#[test]
fn shortcut_migration_is_not_enabled_for_other_distribution_layouts() {
    for (directory, filename) in [
        ("portable", "VARrecomp.exe"),
        ("releases/rust", "VARrecomp.exe"),
        ("dist/current", "VARrecomp.exe"),
        ("dist/rust", "another.exe"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let current = tmp.path().join(directory);
        let previous = current.parent().unwrap().join("onefile");
        let desktop = tmp.path().join("fake Desktop");
        fs::create_dir_all(&current).unwrap();
        fs::create_dir_all(&previous).unwrap();
        fs::create_dir(&desktop).unwrap();
        let exe = file(&current, filename, b"current, not executed");
        let old = file(&previous, "VARrecomp.exe", b"other, not executed");
        let destination = desktop.join(SHORTCUT_NAME);
        synthetic_shortcut_at(&old, &destination);
        let original = fs::read(&destination).unwrap();
        let original_identity = fingerprint(&destination).unwrap();
        assert!(
            create_desktop_shortcut(&exe, Some(&desktop)).is_err(),
            "{directory}/{filename}"
        );
        assert_eq!(fs::read(&destination).unwrap(), original);
        assert_eq!(fingerprint(&destination).unwrap(), original_identity);
        assert_eq!(fs::read_dir(&desktop).unwrap().count(), 1);
    }
}

#[test]
fn shortcut_migration_rejects_custom_previous_arguments_or_working_directory() {
    for custom_arguments in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (exe, previous, desktop) = release_shortcut_fixture(tmp.path());
        let destination = desktop.join(SHORTCUT_NAME);
        let obsolete = desktop.join("VARrecomp Rust.lnk");
        synthetic_shortcut_at(&previous, &destination);
        synthetic_shortcut_at(&exe, &obsolete);
        edit_synthetic_shortcut(&destination, |link| unsafe {
            if custom_arguments {
                link.SetArguments(windows::core::w!("--user-choice"))
                    .unwrap();
            } else {
                link.SetWorkingDirectory(windows::core::w!("C:\\")).unwrap();
            }
        });
        let original = fs::read(&destination).unwrap();
        let original_identity = fingerprint(&destination).unwrap();
        let obsolete_bytes = fs::read(&obsolete).unwrap();
        assert!(create_desktop_shortcut(&exe, Some(&desktop)).is_err());
        assert_eq!(fs::read(&destination).unwrap(), original);
        assert_eq!(fingerprint(&destination).unwrap(), original_identity);
        assert_eq!(fs::read(&obsolete).unwrap(), obsolete_bytes);
        assert_eq!(fs::read_dir(&desktop).unwrap().count(), 2);
    }
}

#[test]
fn fingerprint_preserves_file_identity_across_a_move_and_changes_on_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let path = file(tmp.path(), "한글 😀.var", b"test data");
    set_modified_ns(&path, 946_684_800_123_456_700).unwrap();
    let original = fingerprint(&path).unwrap();
    let moved = tmp.path().join("moved.var");
    fs::rename(&path, &moved).unwrap();
    let after = fingerprint(&moved).unwrap();
    assert_eq!(
        (after.device, after.inode),
        (original.device, original.inode)
    );
    assert_eq!(after.modified_ns, original.modified_ns);
    fs::copy(&moved, &path).unwrap();
    let replacement = fingerprint(&path).unwrap();
    assert_ne!(replacement.inode, original.inode);
}
