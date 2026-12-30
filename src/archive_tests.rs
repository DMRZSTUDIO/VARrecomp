use super::*;
use crate::model::Cancelled;
use std::{
    io::Cursor,
    sync::{Arc, atomic::Ordering},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const OLD_TIME: i64 = 1_577_836_800_123_456_700;

/// A rename updates NTFS ChangeTime; the volume, file ID, contents and
/// user-facing modified time must not change.
fn assert_moved_file(path: &Path, before: &Fingerprint) {
    let after = platform::fingerprint(path).unwrap();
    assert_ne!(before.inode, 0);
    assert_eq!((after.device, after.inode), (before.device, before.inode));
    assert_eq!(
        (after.size, after.modified_ns),
        (before.size, before.modified_ns)
    );
}

#[derive(Clone)]
struct Fixture {
    name: Vec<u8>,
    payload: Vec<u8>,
    extra: Vec<u8>,
    local_extra: Option<Vec<u8>>,
    flags: u16,
    method: u16,
    comment: Vec<u8>,
    crc: Option<u32>,
    declared_size: Option<u32>,
}
impl Fixture {
    fn file(name: &str, payload: &[u8]) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            payload: payload.to_vec(),
            extra: vec![],
            local_extra: None,
            flags: if name.is_ascii() { 0 } else { 0x800 },
            method: 8,
            comment: b"entry-comment\xff".to_vec(),
            crc: None,
            declared_size: None,
        }
    }
}
fn deflated(payload: &[u8]) -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file(
            "x",
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .unwrap();
    writer.write_all(payload).unwrap();
    let mut reader = ZipArchive::new(Cursor::new(writer.finish().unwrap().into_inner())).unwrap();
    let mut compressed = Vec::new();
    reader
        .by_index_raw(0)
        .unwrap()
        .read_to_end(&mut compressed)
        .unwrap();
    compressed
}
// Independent small fixture builder retains deliberate malformed metadata. It
// does not call write_stored, and integration tests also use Python ZIP readers.
fn fixture(entries: &[Fixture]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut central = Vec::new();
    for entry in entries {
        let compressed = if entry.method == 8 {
            deflated(&entry.payload)
        } else {
            entry.payload.clone()
        };
        let offset = bytes.len() as u32;
        let crc = entry.crc.unwrap_or_else(|| crc32fast::hash(&entry.payload));
        let size = entry.declared_size.unwrap_or(entry.payload.len() as u32);
        bytes.extend_from_slice(b"PK\x03\x04");
        push16(&mut bytes, 20);
        push16(&mut bytes, entry.flags);
        push16(&mut bytes, entry.method);
        push16(&mut bytes, 0x645c);
        push16(&mut bytes, 0x5b0b);
        push32(&mut bytes, crc);
        push32(&mut bytes, compressed.len() as u32);
        push32(&mut bytes, size);
        push16(&mut bytes, entry.name.len() as u16);
        let local_extra = entry.local_extra.as_ref().unwrap_or(&entry.extra);
        push16(&mut bytes, local_extra.len() as u16);
        bytes.extend_from_slice(&entry.name);
        bytes.extend_from_slice(local_extra);
        bytes.extend_from_slice(&compressed);
        central.extend_from_slice(b"PK\x01\x02");
        push16(&mut central, 0x0314);
        push16(&mut central, 20);
        push16(&mut central, entry.flags);
        push16(&mut central, entry.method);
        push16(&mut central, 0x645c);
        push16(&mut central, 0x5b0b);
        push32(&mut central, crc);
        push32(&mut central, compressed.len() as u32);
        push32(&mut central, size);
        push16(&mut central, entry.name.len() as u16);
        push16(&mut central, entry.extra.len() as u16);
        push16(&mut central, entry.comment.len() as u16);
        push16(&mut central, 0);
        push16(&mut central, 1);
        push32(&mut central, 0o100640 << 16);
        push32(&mut central, offset);
        central.extend_from_slice(&entry.name);
        central.extend_from_slice(&entry.extra);
        central.extend_from_slice(&entry.comment);
    }
    let offset = bytes.len() as u32;
    let size = central.len() as u32;
    bytes.extend_from_slice(&central);
    bytes.extend_from_slice(b"PK\x05\x06");
    push16(&mut bytes, 0);
    push16(&mut bytes, 0);
    push16(&mut bytes, entries.len() as u16);
    push16(&mut bytes, entries.len() as u16);
    push32(&mut bytes, size);
    push32(&mut bytes, offset);
    push16(&mut bytes, 15);
    bytes.extend_from_slice(b"archive-comment");
    bytes
}
fn unicode_extra(raw: &[u8], name: &[u8]) -> Vec<u8> {
    let mut extra = Vec::new();
    push16(&mut extra, 0x7075);
    push16(&mut extra, (5 + name.len()) as u16);
    extra.push(1);
    push32(&mut extra, crc32fast::hash(raw));
    extra.extend_from_slice(name);
    extra
}
struct Case {
    dir: tempfile::TempDir,
    source: PathBuf,
    original: Vec<u8>,
    stop: AtomicBool,
}
impl Case {
    fn new(entries: &[Fixture]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("Creator.테스트😀.1.var");
        let original = fixture(entries);
        fs::write(&source, &original).unwrap();
        platform::set_modified_ns(&source, OLD_TIME).unwrap();
        Self {
            dir,
            source,
            original,
            stop: AtomicBool::new(false),
        }
    }
    fn standard() -> Self {
        Self::new(&[Fixture::file("payload.bin", &vec![b'A'; 10000])])
    }
    fn repack(&self) -> Result<RepackResult> {
        repack(
            &self.source,
            &platform::fingerprint(&self.source)?,
            true,
            &self.stop,
        )
    }
    fn repack_without_backup(&self) -> Result<RepackResult> {
        repack_with_options(
            &self.source,
            &platform::fingerprint(&self.source)?,
            true,
            true,
            &self.stop,
        )
    }
    fn backup(&self) -> PathBuf {
        self.dir.path().join(BACKUP_FOLDER_NAME).join(format!(
            "{}.bak",
            self.source.file_name().unwrap().to_string_lossy()
        ))
    }
    fn legacy_backup(&self) -> PathBuf {
        self.dir
            .path()
            .join("VARrecomp/backup")
            .join(self.backup().file_name().unwrap())
    }
    fn selected(&self) -> BackupRecord {
        list_backups(self.dir.path()).unwrap().remove(0)
    }
    fn restored(&self) -> Result<RestoreResult> {
        restore(&self.selected(), &self.stop)
    }
    fn no_temps(&self) {
        for directory in [
            self.dir.path().to_path_buf(),
            self.backup().parent().unwrap().to_path_buf(),
        ] {
            if let Ok(files) = fs::read_dir(directory) {
                for item in files {
                    assert!(
                        !item
                            .unwrap()
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".varrecomp-")
                    );
                }
            }
        }
    }
}
struct Hook;
impl Drop for Hook {
    fn drop(&mut self) {
        TEST_HOOK.with(|h| *h.borrow_mut() = None);
    }
}
fn hook(f: impl FnMut(&str, &Path) -> Result<()> + 'static) -> Hook {
    TEST_HOOK.with(|h| *h.borrow_mut() = Some(Box::new(f)));
    Hook
}

#[test]
fn cancelled_backup_listing_does_not_access_the_requested_path() {
    let scratch = tempfile::tempdir().unwrap();
    let missing = scratch.path().join("does-not-exist");
    let error = list_backups_cancellable(&missing, &AtomicBool::new(true)).unwrap_err();
    assert!(error.is::<Cancelled>());
    assert!(!missing.exists());
}

#[test]
fn estimate_includes_metadata_and_is_unchanged_after_repacking() {
    let mut member = Fixture::file("name.txt", b"tiny");
    member.flags = 0x800;
    member.comment = "한글로 된 주석".as_bytes().to_vec();
    member.extra = vec![0x34, 0x12, 0x01, 0x00, 0x41];
    member.local_extra = Some(vec![0x34, 0x12, 0x02, 0x00, 0x41, 0x42]);
    let c = Case::new(&[member.clone(), Fixture::file("한글.txt", b"other")]);
    let estimate = inspect(&c.source, &c.stop).unwrap();
    assert!(estimate.output_size > estimate.unpacked_size);
    let result = c.repack().unwrap();
    assert_eq!(result.new_size, estimate.output_size);
    let uncompressed = inspect(&c.source, &c.stop).unwrap();
    assert_eq!(uncompressed.output_size, result.new_size);
    assert_eq!(uncompressed.output_size, uncompressed.fingerprint.size);
    let stored = read_package(&c.source, true, &c.stop).unwrap();
    assert!(stored.entries[0].utf8);
    assert_eq!(stored.entries[0].comment, member.comment);
    let restored = c.restored().unwrap();
    assert_eq!(restored.size, estimate.fingerprint.size);
    assert_eq!(
        inspect(&c.source, &c.stop).unwrap().output_size,
        estimate.output_size
    );
    assert_eq!(required_space(100), 100);
    assert_eq!(required_space(0), 0);
    assert_eq!(required_space(u64::MAX), u64::MAX);
}

#[test]
fn an_ascii_filename_does_not_clear_the_utf8_comment_flag() {
    let mut member = Fixture::file("ascii.txt", b"example");
    member.flags = 0x800;
    member.comment = "파일 설명".as_bytes().to_vec();
    let c = Case::new(&[member]);
    c.repack().unwrap();
    let bytes = fs::read(&c.source).unwrap();
    let central = bytes.windows(4).position(|s| s == b"PK\x01\x02").unwrap();
    assert_eq!(u16_at(&bytes, 6) & 0x800, 0x800);
    assert_eq!(u16_at(&bytes, central + 8) & 0x800, 0x800);
}

#[test]
fn windows_case_only_rename_reuses_the_same_backup() {
    let c = Case::standard();
    c.repack().unwrap();
    fs::write(&c.source, &c.original).unwrap(); // Redownload, first backup still present.
    let renamed = c.source.with_file_name("creator.테스트😀.1.VAR");
    if !renamed.exists() {
        return; // This filesystem deliberately treats the two names as distinct.
    }
    fs::rename(&c.source, &renamed).unwrap();
    let expected = platform::fingerprint(&renamed).unwrap();
    preflight_repack(&renamed, &expected).unwrap();
    let result = repack(&renamed, &expected, true, &c.stop).unwrap();
    assert!(!result.backup_created);
    assert!(c.selected().restorable());
    assert_eq!(c.selected().backup_filename(), "Creator.테스트😀.1.var.bak");
    assert_eq!(
        c.selected().target_path,
        platform::normalized_path(&renamed).unwrap()
    );
    preflight_restore(&c.selected()).unwrap();
    c.restored().unwrap();
    assert_eq!(
        platform::normalized_path(&renamed).unwrap().file_name(),
        renamed.file_name()
    );
    assert_eq!(fs::read(renamed).unwrap(), c.original);
}

#[test]
fn raw_backup_listing_never_confuses_the_moved_vars_creation_with_the_backup_date() {
    let c = Case::standard();
    let created = fs::metadata(&c.source).unwrap().created().unwrap();
    assert!(c.repack().unwrap().backup_created);
    assert_eq!(
        fs::metadata(c.backup()).unwrap().created().unwrap(),
        created
    );
    assert_eq!(c.selected().created_ns, None);
    assert_eq!(c.selected().modified_ns, OLD_TIME);
    c.restored().unwrap();
    assert!(!c.backup().exists());
    assert_eq!(
        platform::fingerprint(&c.source).unwrap().modified_ns,
        OLD_TIME
    );
    assert!(c.repack().unwrap().backup_created);
    assert_eq!(c.selected().created_ns, None);
    assert_eq!(c.selected().modified_ns, OLD_TIME);
}

#[test]
fn standalone_backup_without_move_record_does_not_invent_a_backup_date() {
    let c = Case::standard();
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    fs::write(c.backup(), &c.original).unwrap();
    let row = c.selected();
    assert_eq!(row.created_ns, None);
    assert!(row.restorable());
}

#[test]
fn changing_the_approved_original_date_is_not_a_verified_restore() {
    let c = Case::standard();
    c.repack().unwrap();
    let before = fs::read(&c.source).unwrap();
    let selected = c.selected();
    platform::set_modified_ns(&c.backup(), OLD_TIME + 86_400_000_000_000).unwrap();
    assert!(preflight_restore(&selected).is_err());
    assert!(restore(&selected, &c.stop).is_err());
    let mut forged = c.selected();
    forged.modified_ns = selected.modified_ns;
    assert!(restore(&forged, &c.stop).is_err());
    assert_eq!(fs::read(&c.source).unwrap(), before);
    c.no_temps();
}

#[test]
fn sidecar_added_or_edited_after_selection_has_no_effect_on_restore() {
    let c = Case::standard();
    c.repack().unwrap();
    let selected = c.selected();
    let path = c.backup().with_extension("bak.json");
    assert!(!path.exists());
    fs::write(
        &path,
        br#"{"original_modified_ns":42,"source_name":"unrelated.var"}"#,
    )
    .unwrap();
    assert_eq!(c.selected(), selected);
    preflight_restore(&selected).unwrap();
    fs::write(&path, b"broken old sidecar").unwrap();
    restore(&selected, &c.stop).unwrap();
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_eq!(
        platform::fingerprint(&c.source).unwrap().modified_ns,
        OLD_TIME
    );
    assert_eq!(fs::read(path).unwrap(), b"broken old sidecar");
}

#[test]
fn unknown_var_disables_only_restore_and_is_distinct_from_missing() {
    let c = Case::standard();
    c.repack().unwrap();
    let item = c.selected();
    assert!(item.target_fingerprint.is_some() && !item.current_unknown);
    fs::remove_file(&c.source).unwrap();
    let missing = c.selected();
    assert!(missing.target_fingerprint.is_none() && !missing.current_unknown);
    fs::create_dir(&c.source).unwrap();
    let unknown = c.selected();
    assert!(unknown.target_fingerprint.is_none() && unknown.current_unknown);
    assert!(unknown.selectable());
    assert!(!unknown.restorable());
    assert!(missing.restorable());
    assert!(preflight_restore(&unknown).is_err());
    assert!(restore(&unknown, &c.stop).is_err());
    delete_backup(c.dir.path(), &unknown, &c.stop).unwrap();
    assert!(!c.backup().exists());
    assert!(c.source.is_dir());
}

#[test]
fn guarded_output_blocks_changes_from_verification_to_rename() {
    let c = Case::standard();
    let _hook = hook(|stage, output| {
        if matches!(stage, "repack_output_sealed" | "restore_output_sealed") {
            assert!(fs::write(output, b"modified").is_err());
            assert!(fs::rename(output, output.with_extension("moved")).is_err());
        }
        Ok(())
    });
    c.repack().unwrap();
    c.restored().unwrap();
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    c.no_temps();
}

#[test]
fn changing_only_a_valid_zip_comment_before_sealing_is_detected() {
    let c = Case::standard();
    let _hook = hook(|stage, output| {
        if stage == "repack_written" {
            let mut bytes = fs::read(output)?;
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(output, bytes)?;
        }
        Ok(())
    });
    assert!(c.repack().is_err());
    assert!(c.repack_without_backup().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
    c.no_temps();
}

#[test]
fn windows_sharing_conflicts_block_before_replacement_without_downgrading_backup() {
    use std::os::windows::fs::OpenOptionsExt;
    let c = Case::standard();
    let fp = platform::fingerprint(&c.source).unwrap();
    let held = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&c.source)
        .unwrap();
    assert!(preflight_repack(&c.source, &fp).is_err());
    assert!(preflight_repack_access_with_options(&c.source, &fp, true).is_err());
    assert!(c.repack().is_err());
    assert!(c.repack_without_backup().is_err());
    assert!(!c.backup().exists());
    drop(held);
    c.repack().unwrap();
    let selected = c.selected();
    let snapshot = platform::fingerprint(&c.backup()).unwrap();
    let before = fs::read(&c.source).unwrap();
    for file in [&c.source, &c.backup()] {
        let _held = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(file)
            .unwrap();
        assert!(preflight_restore(&selected).is_err());
        assert!(restore(&selected, &c.stop).is_err());
    }
    assert_eq!(fs::read(&c.source).unwrap(), before);
    assert_eq!(platform::fingerprint(&c.backup()).unwrap(), snapshot);
    c.no_temps();
}

#[test]
fn late_restore_lock_preserves_both_files() {
    use std::os::windows::fs::OpenOptionsExt;
    let c = Case::standard();
    c.repack().unwrap();
    let before = fs::read(&c.source).unwrap();
    let snapshot = platform::fingerprint(&c.backup()).unwrap();
    let mut held = Vec::new();
    let _hook = hook(move |stage, path| {
        if stage == "before_package_commit" {
            held.push(OpenOptions::new().read(true).share_mode(1).open(path)?);
        }
        Ok(())
    });
    let error = c.restored().unwrap_err();
    assert!(safety::is_blocked(&error));
    assert_eq!(fs::read(&c.source).unwrap(), before);
    assert_eq!(platform::fingerprint(&c.backup()).unwrap(), snapshot);
    c.no_temps();
}

#[test]
fn cancellation_in_the_commit_window_keeps_the_previous_backup() {
    let c = Case::standard();
    c.repack().unwrap();
    fs::write(&c.source, &c.original).unwrap();
    let snapshot = platform::fingerprint(&c.backup()).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let trigger = stop.clone();
    let _hook = hook(move |stage, _| {
        if stage == "before_package_commit" {
            trigger.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    let error = repack(
        &c.source,
        &platform::fingerprint(&c.source).unwrap(),
        true,
        &stop,
    )
    .unwrap_err();
    assert!(error.is::<Cancelled>());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_eq!(platform::fingerprint(&c.backup()).unwrap(), snapshot);
    c.no_temps();
}

#[test]
fn backup_listing_cancels_between_entries_without_publishing_partial_results() {
    let c = Case::standard();
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    fs::write(c.backup(), &c.original).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let cancellation = stop.clone();
    let _hook = hook(move |stage, _| {
        if stage == "backup_list_entry" {
            cancellation.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    let error = list_backups_cancellable(c.dir.path(), &stop).unwrap_err();
    assert!(error.is::<Cancelled>());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
}

#[test]
fn metadata_and_payload_survive_repack() {
    let mut f = Fixture::file("한글/データ😀.bin", &vec![7; 20000]);
    f.extra = vec![0x55, 0x54, 5, 0, 1, 0, 0xf1, 0x53, 0x65];
    let c = Case::new(&[f.clone()]);
    let result = c.repack().unwrap();
    assert!(result.backup_created && !result.skipped && result.verified);
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
    let mut reader = ZipArchive::new(File::open(&c.source).unwrap()).unwrap();
    assert_eq!(reader.comment(), b"archive-comment");
    let entries = read_entries(&c.source, &mut reader, &c.stop).unwrap();
    let e = &entries[0];
    assert_eq!(e.name, "한글/データ😀.bin");
    assert_eq!(e.extra, f.extra);
    assert_eq!(e.comment, f.comment);
    assert_eq!(e.made_by, 0x0314);
    assert_eq!(e.internal_attr, 1);
    assert_eq!(e.external_attr, 0o100640 << 16);
    assert_eq!(e.time, 0x645c);
    assert_eq!(e.date, 0x5b0b);
    let mut payload = Vec::new();
    reader
        .by_index(0)
        .unwrap()
        .read_to_end(&mut payload)
        .unwrap();
    assert_eq!(payload, f.payload);
    assert_eq!(
        platform::fingerprint(&c.source).unwrap().modified_ns,
        OLD_TIME
    );
    c.no_temps();
}
#[test]
fn independent_local_and_central_extra_fields_survive_on_the_correct_headers() {
    let mut f = Fixture::file("payload", b"one-byte-at-a-time");
    // Extended timestamp: local mtime/atime/ctime, central mtime only.
    let mut local = vec![0x55, 0x54, 13, 0, 7, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0];
    local.extend_from_slice(&[0xef, 0xbe, 2, 0, 8, 9]); // private local-only data
    f.local_extra = Some(local.clone());
    f.extra = vec![0x55, 0x54, 5, 0, 7, 1, 0, 0, 0, 0xad, 0xde, 1, 0, 17];
    let c = Case::new(&[f.clone()]);
    c.repack().unwrap();
    let bytes = fs::read(&c.source).unwrap();
    let offset = bytes.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let ln = 30 + u16_at(&bytes, 26) as usize;
    let cn = offset + 46 + u16_at(&bytes, offset + 28) as usize;
    assert_eq!(&bytes[ln..ln + u16_at(&bytes, 28) as usize], &local);
    assert_eq!(
        &bytes[cn..cn + u16_at(&bytes, offset + 30) as usize],
        &f.extra
    );
}
#[test]
fn local_only_unicode_path_is_used_but_conflicting_names_are_rejected() {
    let mut f = Fixture::file("raw", b"payload");
    f.local_extra = Some(unicode_extra(&f.name, "한글".as_bytes()));
    let c = Case::new(&[f.clone()]);
    c.repack().unwrap();
    let mut z = ZipArchive::new(File::open(&c.source).unwrap()).unwrap();
    let entries = read_entries(&c.source, &mut z, &c.stop).unwrap();
    assert_eq!(entries[0].name, "한글");
    assert!(entries[0].local_extra.is_empty() && entries[0].extra.is_empty());
    f.extra = unicode_extra(&f.name, b"different");
    let c = Case::new(&[f]);
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
}
#[test]
fn inspection_sums_payload_and_detects_stored() {
    let mut b = Fixture::file("b", b"123");
    b.method = 0;
    let c = Case::new(&[Fixture::file("a", b"12"), b]);
    let i = inspect(&c.source, &c.stop).unwrap();
    assert_eq!(i.unpacked_size, 5);
    assert!(!i.fully_stored);
}
#[test]
fn already_stored_is_untouched_without_backup() {
    let mut f = Fixture::file("x", b"stored");
    f.method = 0;
    let c = Case::new(&[f]);
    let before = platform::fingerprint(&c.source).unwrap();
    let result = c.repack().unwrap();
    assert!(result.skipped);
    assert_eq!(before, result.fingerprint);
    assert!(!c.backup().exists());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
}
#[test]
fn empty_archive_is_untouched() {
    let c = Case::new(&[]);
    assert!(c.repack().unwrap().skipped);
}
#[test]
fn disabled_date_preservation_updates_date() {
    let c = Case::standard();
    let fp = platform::fingerprint(&c.source).unwrap();
    let r = repack(&c.source, &fp, false, &c.stop).unwrap();
    assert_ne!(r.fingerprint.modified_ns, OLD_TIME);
    c.restored().unwrap();
    assert_eq!(
        platform::fingerprint(&c.source).unwrap().modified_ns,
        OLD_TIME
    );
}
#[test]
fn duplicate_names_fail_closed_without_dropping_members() {
    let c = Case::new(&[
        Fixture::file("same", b"first"),
        Fixture::file("same", b"second"),
    ]);
    assert!(format!("{:#}", c.repack().unwrap_err()).contains("Duplicate ZIP filenames"));
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
}
#[test]
fn unicode_path_field_resolved_and_removed() {
    let mut f = Fixture::file("raw.bin", b"payload");
    f.extra = unicode_extra(&f.name, "한글.bin".as_bytes());
    let c = Case::new(&[f]);
    c.repack().unwrap();
    let mut z = ZipArchive::new(File::open(&c.source).unwrap()).unwrap();
    let entries = read_entries(&c.source, &mut z, &c.stop).unwrap();
    assert_eq!(entries[0].name, "한글.bin");
    assert!(entries[0].extra.is_empty());
}
#[test]
fn invalid_unicode_crc_rejected() {
    let mut extra = unicode_extra(b"raw", b"name");
    extra[5] ^= 1;
    assert!(parse_name_extra(b"raw", 0, &extra, "raw").is_err());
}
#[test]
fn duplicate_unicode_fields_rejected() {
    let extra = unicode_extra(b"raw", b"name").repeat(2);
    assert!(parse_name_extra(b"raw", 0, &extra, "raw").is_err());
}
#[test]
fn conflicting_utf8_unicode_field_rejected() {
    assert!(parse_name_extra(b"raw", 0x800, &unicode_extra(b"raw", b"different"), "raw").is_err());
}
#[test]
fn unicode_field_cannot_change_directory_type() {
    assert!(parse_name_extra(b"raw", 0, &unicode_extra(b"raw", b"name/"), "raw").is_err());
}
#[test]
fn invalid_unicode_payloads_rejected() {
    for payload in [
        vec![],
        vec![1, 0],
        vec![2, 0, 0, 0, 0],
        vec![1, 0, 0, 0, 0, 255],
    ] {
        let mut extra = Vec::new();
        push16(&mut extra, 0x7075);
        push16(&mut extra, payload.len() as u16);
        extra.extend(payload);
        assert!(parse_name_extra(b"raw", 0, &extra, "raw").is_err());
    }
}
#[test]
fn malformed_extra_fields_rejected() {
    for extra in [&[1u8, 2][..], &[2, 0, 9, 0, 1][..]] {
        assert!(parse_name_extra(b"x", 0, extra, "x").is_err());
    }
}
#[test]
fn unsafe_names_rejected() {
    for raw in [b"".as_slice(), b"x\0y", b"a\\b"] {
        assert!(parse_name_extra(raw, 0, &[], std::str::from_utf8(raw).unwrap()).is_err());
    }
}
#[test]
fn invalid_utf8_rejected() {
    assert!(parse_name_extra(&[255], 0x800, &[], "replacement").is_err());
}
#[test]
fn corrupt_payload_fails_before_backup_or_commit() {
    let mut f = Fixture::file("payload", b"bad CRC");
    f.crc = Some(0);
    let c = Case::new(&[f]);
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
    c.no_temps();
}
#[test]
fn directory_with_data_rejected() {
    let c = Case::new(&[Fixture::file("folder/", b"not empty")]);
    assert!(inspect(&c.source, &c.stop).is_err());
    assert!(c.repack().is_err());
}
#[test]
fn directory_with_bad_crc_rejected() {
    let mut f = Fixture::file("folder/", b"");
    f.crc = Some(1);
    let c = Case::new(&[f]);
    assert!(inspect(&c.source, &c.stop).is_err());
}
#[test]
fn empty_directory_is_preserved() {
    let c = Case::new(&[
        Fixture::file("folder/", b""),
        Fixture::file("folder/a", b"x"),
    ]);
    c.repack().unwrap();
    let sizes = inspect_inner(&c.source, true, &c.stop).unwrap();
    assert_eq!((sizes.payload, sizes.stored), (1, true));
}
#[test]
fn wrong_local_filename_rejected() {
    let c = Case::standard();
    let mut bytes = c.original.clone();
    bytes[30] ^= 1;
    fs::write(&c.source, bytes).unwrap();
    assert!(c.repack().is_err());
}
#[test]
fn stale_selection_rejected() {
    let c = Case::standard();
    let expected = platform::fingerprint(&c.source).unwrap();
    fs::write(&c.source, b"replacement").unwrap();
    assert!(repack(&c.source, &expected, true, &c.stop).is_err());
    assert_eq!(fs::read(&c.source).unwrap(), b"replacement");
}
#[test]
fn pre_cancelled_repack_does_nothing() {
    let c = Case::standard();
    c.stop.store(true, Ordering::Relaxed);
    assert!(c.repack().unwrap_err().is::<crate::model::Cancelled>());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    c.no_temps();
}
#[test]
fn repack_does_not_open_existing_backup_as_a_zip() {
    let c = Case::standard();
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    fs::write(c.backup(), b"partial").unwrap();
    assert!(!c.repack().unwrap().backup_created);
    assert!(inspect(&c.source, &c.stop).unwrap().fully_stored);
    assert_eq!(fs::read(c.backup()).unwrap(), b"partial");
    c.no_temps();
}
#[test]
fn restore_returns_original_file_id_bytes_and_date_consuming_only_the_selected_backup() {
    let c = Case::standard();
    let original = platform::fingerprint(&c.source).unwrap();
    c.repack().unwrap();
    assert_moved_file(&c.backup(), &original);
    assert_ne!(
        platform::fingerprint(&c.source).unwrap().inode,
        original.inode
    );
    let selected = c.selected();
    assert!(selected.restorable());
    let r = restore(&selected, &c.stop).unwrap();
    assert_eq!(r.size, c.original.len() as u64);
    assert!(r.verified);
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_moved_file(&c.source, &original);
    assert!(!c.backup().exists());
    assert_eq!(r.fingerprint.modified_ns, OLD_TIME);
    assert_eq!(
        fs::read_dir(c.backup().parent().unwrap()).unwrap().count(),
        0
    );
    assert!(list_backups(c.dir.path()).unwrap().is_empty());
    assert!(restore(&selected, &c.stop).is_err());
    assert_eq!(platform::fingerprint(&c.source).unwrap(), r.fingerprint);
    c.no_temps();
}
#[test]
fn missing_target_is_restored() {
    let c = Case::standard();
    c.repack().unwrap();
    fs::remove_file(&c.source).unwrap();
    let backup = platform::fingerprint(&c.backup()).unwrap();
    assert!(c.selected().target_fingerprint.is_none());
    c.restored().unwrap();
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_moved_file(&c.source, &backup);
    assert!(!c.backup().exists());
    c.no_temps();
}

#[test]
fn delete_backup_removes_only_the_selected_bak_and_permits_a_new_first_backup() {
    let c = Case::standard();
    c.repack().unwrap();
    let folder = c.dir.path();
    let selected = c.selected();
    let current = fs::read(&c.source).unwrap();
    let fp = platform::fingerprint(&c.source).unwrap();
    let other = c.backup().with_file_name("other.var.bak");
    fs::write(&other, &c.original).unwrap();
    let other_fp = platform::fingerprint(&other).unwrap();
    let old_path = c.backup().with_extension("bak.json");
    fs::write(&old_path, b"old metadata").unwrap();
    let old_id = platform::fingerprint(&old_path).unwrap();
    preflight_delete_backup(folder, &selected).unwrap();
    assert!(c.backup().is_file());
    delete_backup(folder, &selected, &c.stop).unwrap();
    assert!(!c.backup().exists());
    assert_eq!(platform::fingerprint(&old_path).unwrap(), old_id);
    assert!(!backup_exists(folder, &selected.name).unwrap());
    assert_eq!(list_backups(folder).unwrap().len(), 1);
    assert_eq!(platform::fingerprint(&other).unwrap(), other_fp);
    assert_eq!(fs::read(&c.source).unwrap(), current);
    assert_eq!(platform::fingerprint(&c.source).unwrap(), fp);
    c.no_temps();

    // Simulate a fresh download with the same filename, not a stored-only repack.
    let replacement = fixture(&[Fixture::file("new.txt", b"new package")]);
    fs::write(&c.source, &replacement).unwrap();
    assert!(c.repack().unwrap().backup_created);
    assert!(delete_backup(folder, &selected, &c.stop).is_err());
    assert_eq!(fs::read(c.backup()).unwrap(), replacement);
    assert_eq!(platform::fingerprint(&old_path).unwrap(), old_id);
}

#[test]
fn delete_backup_ignores_missing_var_even_after_preflight() {
    let c = Case::standard();
    c.repack().unwrap();
    let folder = c.dir.path();
    let present = c.selected();
    preflight_delete_backup(folder, &present).unwrap();
    fs::remove_file(&c.source).unwrap();
    preflight_delete_backup(folder, &present).unwrap();
    delete_backup(folder, &present, &c.stop).unwrap();
    assert!(!c.source.exists());
    assert!(list_backups(folder).unwrap().is_empty());
    c.no_temps();
}

#[test]
fn delete_backup_never_uses_a_file_moved_out_of_the_backup_directory() {
    let c = Case::standard();
    c.repack().unwrap();
    let mut selected = c.selected();
    fs::create_dir_all(c.legacy_backup().parent().unwrap()).unwrap();
    fs::rename(c.backup(), c.legacy_backup()).unwrap();
    let before = platform::fingerprint(&c.source).unwrap();
    let moved = platform::fingerprint(&c.legacy_backup()).unwrap();
    assert!(list_backups(c.dir.path()).unwrap().is_empty());
    assert!(delete_backup(c.dir.path(), &selected, &c.stop).is_err());
    // Even when the caller supplies the exact new identity, its path is not valid.
    selected.backup_path = platform::normalized_path(&c.legacy_backup()).unwrap();
    selected.backup_fingerprint = Some(moved.clone());
    assert!(preflight_delete_backup(c.dir.path(), &selected).is_err());
    assert!(delete_backup(c.dir.path(), &selected, &c.stop).is_err());
    assert!(preflight_restore(&selected).is_err());
    assert!(restore(&selected, &c.stop).is_err());
    assert_eq!(platform::fingerprint(&c.legacy_backup()).unwrap(), moved);
    assert_eq!(platform::fingerprint(&c.source).unwrap(), before);
}

fn assert_delete_rejected(c: &Case, selected: &BackupRecord) {
    let before = platform::fingerprint(&c.source).unwrap();
    let backup = fs::read(c.backup()).unwrap();
    assert!(preflight_delete_backup(c.dir.path(), selected).is_err());
    assert!(delete_backup(c.dir.path(), selected, &c.stop).is_err());
    assert_eq!(platform::fingerprint(&c.source).unwrap(), before);
    assert_eq!(fs::read(c.backup()).unwrap(), backup);
    c.no_temps();
}

#[test]
fn delete_backup_rejects_a_swapped_copy_after_preflight_even_if_timestamps_match() {
    let c = Case::standard();
    c.repack().unwrap();
    let chosen = c.selected();
    preflight_delete_backup(c.dir.path(), &chosen).unwrap();
    let moved = c.backup().with_extension("old");
    fs::rename(c.backup(), &moved).unwrap();
    fs::copy(&moved, c.backup()).unwrap();
    platform::set_modified_ns(
        &c.backup(),
        chosen.backup_fingerprint.as_ref().unwrap().modified_ns,
    )
    .unwrap();
    assert_delete_rejected(&c, &chosen);
}

#[test]
fn delete_backup_rejects_foreign_paths_and_invalid_rows() {
    let c = Case::standard();
    c.repack().unwrap();
    let chosen = c.selected();
    let other = Case::standard();
    other.repack().unwrap();
    assert_delete_rejected(&c, &other.selected());
    assert_eq!(fs::read(other.backup()).unwrap(), other.original);
    let mut forged = chosen.clone();
    forged.backup_path = chosen.target_path.clone();
    forged.backup_fingerprint = chosen.target_fingerprint.clone();
    assert_delete_rejected(&c, &forged);
    let mut forged = chosen.clone();
    forged.target_path = other.source.clone();
    assert_delete_rejected(&c, &forged);
    let mut forged = chosen.clone();
    forged.name = "../outside.var".into();
    assert_delete_rejected(&c, &forged);
    let mut unknown = chosen.clone();
    unknown.backup_fingerprint = None;
    assert_delete_rejected(&c, &unknown);
    fs::create_dir_all(c.legacy_backup().parent().unwrap()).unwrap();
    fs::write(c.legacy_backup(), &c.original).unwrap();
    delete_backup(c.dir.path(), &chosen, &c.stop).unwrap();
    assert!(!c.backup().exists());
    assert!(list_backups(c.dir.path()).unwrap().is_empty());
    assert_eq!(fs::read(c.legacy_backup()).unwrap(), c.original);
}

#[test]
fn delete_backup_refuses_hard_linked_payloads() {
    let c = Case::standard();
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    fs::hard_link(&c.source, c.backup()).unwrap();
    assert_delete_rejected(&c, &c.selected());
    let writable = mark_readonly(&c.source);
    assert_delete_rejected(&c, &c.selected());
    assert!(read_only(&c.source).unwrap());
    fs::set_permissions(&c.source, writable).unwrap();
}

#[test]
fn delete_backup_readonly_exception_does_not_apply_to_vars_or_recovery_files() {
    let c = Case::standard();
    let journal = c.dir.path().join(".varrecomp-move.tmp");
    fs::write(&journal, b"synthetic journal").unwrap();
    for path in [&c.source, &journal] {
        let writable = mark_readonly(path);
        let original = platform::fingerprint(path).unwrap();
        assert!(platform::BackupDeletion::pin(path, &original).is_err());
        assert!(platform::discard_temporary(path, &original).is_err());
        assert!(read_only(path).unwrap());
        assert_eq!(platform::fingerprint(path).unwrap(), original);
        fs::set_permissions(path, writable).unwrap();
    }
}

#[test]
fn delete_backup_readonly_failure_or_cancellation_leaves_attributes_for_retry() {
    let c = Case::standard();
    c.repack().unwrap();
    let backup = c.backup();
    mark_readonly(&backup);
    let chosen = c.selected();
    let original = platform::fingerprint(&backup).unwrap();
    preflight_delete_backup(c.dir.path(), &chosen).unwrap();
    assert_eq!(platform::fingerprint(&backup).unwrap(), original);
    for cancel in [false, true] {
        let stop = Arc::new(AtomicBool::new(false));
        let trigger = stop.clone();
        let _hook = hook(move |stage, _| {
            if stage == "before_delete_backup" {
                if !cancel {
                    anyhow::bail!("Synthetic deletion failure");
                }
                trigger.store(true, Ordering::Relaxed);
            }
            Ok(())
        });
        let error = delete_backup(c.dir.path(), &chosen, &stop).unwrap_err();
        if cancel {
            assert!(error.is::<Cancelled>());
        } else {
            assert!(error.to_string().contains("Synthetic deletion failure"));
        }
        assert!(read_only(&backup).unwrap());
        assert_eq!(platform::fingerprint(&backup).unwrap(), original);
        assert_eq!(fs::read(&backup).unwrap(), c.original);
    }
    let writable = mark_readonly(&c.source);
    let current = platform::fingerprint(&c.source).unwrap();
    delete_backup(c.dir.path(), &chosen, &c.stop).unwrap();
    assert!(!backup.exists());
    assert!(read_only(&c.source).unwrap());
    assert_eq!(platform::fingerprint(&c.source).unwrap(), current);
    fs::set_permissions(&c.source, writable).unwrap();
    c.no_temps();
}

#[test]
fn delete_backup_respects_cancel_and_sharing_conflicts_on_the_selected_backup() {
    use std::os::windows::fs::OpenOptionsExt;
    let c = Case::standard();
    c.repack().unwrap();
    let chosen = c.selected();
    let cancelled = AtomicBool::new(true);
    let error = delete_backup(c.dir.path(), &chosen, &cancelled).unwrap_err();
    assert!(error.is::<Cancelled>());
    let held = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(c.backup())
        .unwrap();
    assert!(preflight_delete_backup(c.dir.path(), &chosen).is_err());
    assert!(delete_backup(c.dir.path(), &chosen, &c.stop).is_err());
    drop(held);
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
    c.no_temps();
}

#[test]
fn delete_backup_ignores_a_reappearing_var_at_commit() {
    let c = Case::standard();
    c.repack().unwrap();
    fs::remove_file(&c.source).unwrap();
    let chosen = c.selected();
    let source = c.source.clone();
    let _hook = hook(move |stage, _| {
        if stage == "before_delete_backup" {
            fs::write(&source, b"new arrival")?;
        }
        Ok(())
    });
    delete_backup(c.dir.path(), &chosen, &c.stop).unwrap();
    assert_eq!(fs::read(&c.source).unwrap(), b"new arrival");
    assert!(!c.backup().exists());
    c.no_temps();
}

#[test]
fn delete_backup_pins_only_the_backup_and_respects_cancellation_at_commit() {
    let c = Case::standard();
    c.repack().unwrap();
    let chosen = c.selected();
    let stop = Arc::new(AtomicBool::new(false));
    let trigger = stop.clone();
    let _hook = hook(move |stage, backup| {
        if stage == "before_delete_backup" {
            assert!(fs::write(backup, b"not allowed").is_err());
            assert!(fs::rename(backup, backup.with_extension("moved")).is_err());
            trigger.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    let error = delete_backup(c.dir.path(), &chosen, &stop).unwrap_err();
    assert!(error.is::<Cancelled>());
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
    assert_eq!(
        platform::fingerprint(&c.source).unwrap(),
        chosen.target_fingerprint.unwrap()
    );
    c.no_temps();
}

#[test]
fn delete_backup_does_not_require_read_access_to_the_var_or_old_record() {
    use std::os::windows::fs::OpenOptionsExt;
    let c = Case::standard();
    c.repack().unwrap();
    let chosen = c.selected();
    let path = c.backup().with_extension("bak.json");
    fs::write(&path, b"unrelated metadata").unwrap();
    fs::write(&c.source, b"new package").unwrap();
    {
        let _var = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&c.source)
            .unwrap();
        let _record = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        preflight_delete_backup(c.dir.path(), &chosen).unwrap();
        delete_backup(c.dir.path(), &chosen, &c.stop).unwrap();
    }
    assert!(!c.backup().exists());
    assert_eq!(fs::read(&c.source).unwrap(), b"new package");
    assert_eq!(fs::read(&path).unwrap(), b"unrelated metadata");
}

#[test]
fn standalone_backup_is_restored_without_creating_other_files() {
    let c = Case::standard();
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    fs::write(c.backup(), &c.original).unwrap();
    platform::set_modified_ns(&c.backup(), OLD_TIME).unwrap();
    c.restored().unwrap();
    assert!(!c.backup().exists());
    assert!(!c.backup().with_extension("bak.json").exists());
    assert_eq!(
        platform::fingerprint(&c.source).unwrap().modified_ns,
        OLD_TIME
    );
}
#[test]
fn existing_backup_is_preserved_when_the_var_contents_differ() {
    let c = Case::standard();
    let other = fixture(&[Fixture::file("x", b"another original")]);
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    fs::write(c.backup(), &other).unwrap();
    let old_id = platform::fingerprint(&c.backup()).unwrap();
    assert!(!c.repack().unwrap().backup_created);
    assert_eq!(platform::fingerprint(&c.backup()).unwrap(), old_id);
    assert_eq!(fs::read(c.backup()).unwrap(), other);
    assert!(!c.backup().with_extension("bak.json").exists());
}

#[test]
fn skip_backup_rebuilds_and_verifies_without_creating_a_backup_directory() {
    let c = Case::standard();
    let fp = platform::fingerprint(&c.source).unwrap();
    assert!(!preflight_repack_access_with_options(&c.source, &fp, true).unwrap());
    let _hook = hook(|stage, _| {
        assert!(!matches!(stage, "backup_move_pinned" | "backup_moved"));
        Ok(())
    });
    let result = c.repack_without_backup().unwrap();
    assert!(result.verified && !result.skipped && !result.backup_created);
    assert_eq!(result.fingerprint.modified_ns, fp.modified_ns);
    assert_eq!(
        result.fingerprint,
        platform::fingerprint(&c.source).unwrap()
    );
    let mut archive = ZipArchive::new(File::open(&c.source).unwrap()).unwrap();
    let mut payload = Vec::new();
    {
        let mut entry = archive.by_name("payload.bin").unwrap();
        assert_eq!(entry.compression(), CompressionMethod::Stored);
        entry.read_to_end(&mut payload).unwrap();
    }
    assert_eq!(payload, vec![b'A'; 10000]);
    drop(archive);
    let again = c.repack_without_backup().unwrap();
    assert!(again.skipped && !again.backup_created);
    assert_eq!(again.fingerprint, result.fingerprint);
    assert_eq!(fs::read_dir(c.dir.path()).unwrap().count(), 1);
}

#[test]
fn skip_backup_never_opens_or_replaces_an_existing_backup_payload() {
    use std::os::windows::fs::OpenOptionsExt;
    for legacy in [false, true] {
        let c = Case::standard();
        let path = if legacy {
            c.legacy_backup()
        } else {
            c.backup()
        };
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"independent first backup").unwrap();
        let before = platform::fingerprint(&path).unwrap();
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let fp = platform::fingerprint(&c.source).unwrap();
        assert_eq!(preflight_repack(&c.source, &fp).is_ok(), legacy);
        assert_eq!(
            preflight_repack_access_with_options(&c.source, &fp, true).unwrap(),
            !legacy
        );
        let result = repack_with_options(&c.source, &fp, false, true, &c.stop).unwrap();
        assert!(result.verified && !result.skipped && !result.backup_created);
        assert_ne!(result.fingerprint.modified_ns, fp.modified_ns);
        drop(locked);
        assert_eq!(platform::fingerprint(&path).unwrap(), before);
        assert_eq!(fs::read(&path).unwrap(), b"independent first backup");
        assert_eq!(c.backup().exists(), !legacy);
        c.no_temps();
    }
}

#[test]
fn skip_backup_cancellation_at_commit_preserves_the_original() {
    let c = Case::standard();
    let fp = platform::fingerprint(&c.source).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let trigger = stop.clone();
    let _hook = hook(move |stage, _| {
        if stage == "before_package_commit" {
            trigger.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    let err = repack_with_options(&c.source, &fp, true, true, &stop).unwrap_err();
    assert!(err.is::<Cancelled>());
    assert_eq!(platform::fingerprint(&c.source).unwrap(), fp);
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().parent().unwrap().exists());
    c.no_temps();
}

#[test]
fn validation_and_listing_never_create_backup_directories() {
    let c = Case::standard();
    let name = c.source.file_name().unwrap().to_str().unwrap();
    assert!(list_backups(c.dir.path()).unwrap().is_empty());
    assert!(!backup_exists(c.dir.path(), name).unwrap());
    assert!(
        !c.backup().parent().unwrap().exists() && !c.legacy_backup().parent().unwrap().exists()
    );
    assert!(c.repack().unwrap().backup_created);
    assert!(c.backup().is_file() && !c.legacy_backup().parent().unwrap().exists());
}
#[test]
fn only_the_official_backup_directory_is_checked_for_redirection() {
    use std::os::windows::fs::symlink_dir;
    let c = Case::standard();
    let storage = c.dir.path().join("unrelated");
    fs::create_dir(&storage).unwrap();
    match symlink_dir(&storage, c.dir.path().join("VARrecomp")) {
        Ok(()) => {}
        Err(error) if error.raw_os_error() == Some(1314) => return, // No symlink privilege.
        Err(error) => panic!("{error}"),
    }
    let name = c.source.file_name().unwrap().to_str().unwrap();
    assert!(!backup_exists(c.dir.path(), name).unwrap());
    assert!(list_backups(c.dir.path()).unwrap().is_empty());
    assert!(!planned_backup(&c.source, false).unwrap());

    symlink_dir(&storage, c.backup().parent().unwrap()).unwrap();
    assert!(backup_exists(c.dir.path(), name).is_err());
    assert!(backup_names(c.dir.path(), &c.stop).is_err());
    assert!(list_backups(c.dir.path()).is_err());
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_eq!(fs::read_dir(storage).unwrap().count(), 0);
}

#[test]
fn old_layout_and_adjacent_metadata_are_ignored_during_repack_and_restore() {
    let c = Case::standard();
    fs::create_dir_all(c.legacy_backup().parent().unwrap()).unwrap();
    fs::write(c.legacy_backup(), b"independent old copy").unwrap();
    let sidecar = c.legacy_backup().with_extension("bak.json");
    fs::write(&sidecar, b"old record").unwrap();
    let name = c.source.file_name().unwrap().to_str().unwrap();
    assert!(!backup_exists(c.dir.path(), name).unwrap());
    assert!(backup_names(c.dir.path(), &c.stop).unwrap().is_empty());
    assert!(list_backups(c.dir.path()).unwrap().is_empty());
    assert!(!planned_backup(&c.source, false).unwrap());
    assert!(c.repack().unwrap().backup_created);
    let selected = c.selected();
    assert!(selected.restorable());
    assert_eq!(
        selected.backup_path,
        platform::normalized_path(&c.backup()).unwrap()
    );
    c.restored().unwrap();
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
    assert!(list_backups(c.dir.path()).unwrap().is_empty());
    assert_eq!(
        fs::read(c.legacy_backup()).unwrap(),
        b"independent old copy"
    );
    assert_eq!(fs::read(sidecar).unwrap(), b"old record");
}
#[test]
fn unrelated_locked_copy_does_not_block_the_selected_backup() {
    use std::os::windows::fs::OpenOptionsExt;
    let c = Case::standard();
    fs::create_dir_all(c.legacy_backup().parent().unwrap()).unwrap();
    fs::write(c.legacy_backup(), b"unrelated").unwrap();
    let lock = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(c.legacy_backup())
        .unwrap();
    fs::create_dir(c.backup().parent().unwrap()).unwrap();
    fs::write(c.backup(), &c.original).unwrap();
    let rows = list_backups(c.dir.path()).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].restorable());
    assert!(rows[0].selectable());
    assert!(!c.repack().unwrap().backup_created);
    c.restored().unwrap();
    drop(lock);
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_eq!(fs::read(c.legacy_backup()).unwrap(), b"unrelated");
}
#[test]
fn orphan_record_does_not_block_new_backup_or_appear_in_the_list() {
    let c = Case::standard();
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    let broken = c.backup().with_extension("bak.json");
    fs::write(&broken, b"invalid").unwrap();
    assert!(list_backups(c.dir.path()).unwrap().is_empty());
    assert!(c.repack().unwrap().backup_created);
    assert!(c.selected().restorable());
    assert_eq!(fs::read(&broken).unwrap(), b"invalid");
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
}
#[test]
fn orphan_record_does_not_make_an_unrelated_backup_visible() {
    let c = Case::standard();
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    fs::create_dir_all(c.legacy_backup().parent().unwrap()).unwrap();
    fs::write(c.backup().with_extension("bak.json"), b"orphan").unwrap();
    fs::write(c.legacy_backup(), &c.original).unwrap();
    let rows = list_backups(c.dir.path()).unwrap();
    assert!(rows.is_empty());
    assert_eq!(fs::read(c.legacy_backup()).unwrap(), c.original);
    assert_eq!(
        fs::read(c.backup().with_extension("bak.json")).unwrap(),
        b"orphan"
    );
}

#[test]
fn a_new_version_with_the_same_name_reuses_the_first_backup() {
    let c = Case::standard();
    c.repack().unwrap();
    let current = fixture(&[Fixture::file(
        "payload.bin",
        b"different valid current source",
    )]);
    fs::write(&c.source, &current).unwrap();
    let old = c.selected();
    assert!(!c.repack().unwrap().backup_created);
    assert!(inspect(&c.source, &c.stop).unwrap().fully_stored);
    assert_eq!(old.backup_fingerprint, c.selected().backup_fingerprint);
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
}
#[test]
fn changed_identity_after_real_commit_returns_needs_review_for_both_operations() {
    let c = Case::standard();
    let _hook = hook(|stage, path| {
        if stage == "identity_after_commit" {
            platform::set_modified_ns(path, OLD_TIME + 2_000_000_000)?;
        }
        Ok(())
    });
    let result = c.repack().unwrap();
    assert!(!result.verified && result.warning.contains("identity differs"));
    assert!(c.selected().selectable());
    let result = c.restored().unwrap();
    assert!(!result.verified && result.warning.contains("identity differs"));
    assert!(!c.backup().exists());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
}
#[test]
fn a_concurrently_created_first_backup_is_never_overwritten() {
    let c = Case::standard();
    let backup = c.backup();
    let _hook = hook(move |stage, _| {
        if stage == "backup_move_pinned" {
            fs::write(&backup, b"concurrent backup")?;
        }
        Ok(())
    });
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_eq!(fs::read(c.backup()).unwrap(), b"concurrent backup");
    c.no_temps();
}

#[test]
fn a_file_appearing_in_an_unrelated_directory_at_commit_is_ignored() {
    let c = Case::standard();
    let other = c.legacy_backup();
    let _hook = hook(move |stage, _| {
        if stage == "before_package_commit" {
            fs::create_dir_all(other.parent().unwrap())?;
            fs::write(&other, b"another version")?;
        }
        Ok(())
    });
    assert!(c.repack().unwrap().backup_created);
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
    assert_eq!(fs::read(c.legacy_backup()).unwrap(), b"another version");
    c.no_temps();
}
#[test]
fn concurrently_renamed_existing_target_is_not_overwritten_by_restore() {
    let c = Case::standard();
    c.repack().unwrap();
    let _hook = hook(|stage, target| {
        if stage == "restore_before_publish" {
            let tmp = temp_path(target.parent().unwrap(), "newcomer")?;
            fs::write(&tmp, b"new current")?;
            platform::replace_file(&tmp, target)?;
        }
        Ok(())
    });
    assert!(c.restored().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), b"new current");
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
}
#[test]
fn fast_backup_name_scan_is_cancellable_and_only_indexes_the_backup_directory() {
    let c = Case::standard();
    let flat = c.backup();
    let legacy = c.legacy_backup();
    fs::create_dir_all(flat.parent().unwrap()).unwrap();
    fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    fs::write(&flat, b"not read by index").unwrap();
    fs::write(&legacy, b"not read").unwrap();
    fs::write(legacy.with_file_name("Old.VAR.bak"), b"").unwrap();
    fs::write(flat.with_file_name("orphan.var.bak.json"), b"").unwrap();
    fs::write(flat.with_file_name("Shared.VAR.bak"), b"").unwrap();
    assert_eq!(
        backup_names(c.dir.path(), &c.stop).unwrap(),
        HashSet::from([
            c.source
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .to_lowercase(),
            "shared.var".to_string(),
        ])
    );
    assert!(
        backup_names(c.dir.path(), &AtomicBool::new(true))
            .unwrap_err()
            .is::<Cancelled>()
    );
}
#[test]
fn changed_current_before_selection_is_a_normal_restore() {
    let c = Case::standard();
    c.repack().unwrap();
    fs::write(&c.source, b"changed current").unwrap();
    assert!(c.selected().restorable());
    c.restored().unwrap();
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
}

#[test]
fn restore_moves_the_selected_version_without_a_reference_hash() {
    let c = Case::standard();
    c.repack().unwrap();
    let replacement = fixture(&[Fixture::file("x", b"replacement")]);
    fs::write(c.backup(), &replacement).unwrap();
    let fp = platform::fingerprint(&c.backup()).unwrap();
    let result = c.restored().unwrap();
    assert_eq!(result.fingerprint.modified_ns, fp.modified_ns);
    assert_eq!(fs::read(&c.source).unwrap(), replacement);
    assert_moved_file(&c.source, &fp);
    assert!(!c.backup().exists());
    c.no_temps();
}

#[test]
fn locked_legacy_metadata_never_needs_to_be_parsed_or_rewritten() {
    use std::os::windows::fs::OpenOptionsExt;
    let c = Case::standard();
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    let sidecar = c.backup().with_extension("bak.json");
    fs::write(&sidecar, b"obsolete").unwrap();
    let lock = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&sidecar)
        .unwrap();
    preflight_repack(&c.source, &platform::fingerprint(&c.source).unwrap()).unwrap();
    assert!(c.repack().unwrap().backup_created);
    preflight_restore(&c.selected()).unwrap();
    c.restored().unwrap();
    assert!(c.repack().unwrap().backup_created);
    drop(lock);
    assert_eq!(fs::read(sidecar).unwrap(), b"obsolete");
    c.no_temps();
}

#[test]
fn non_regular_backup_is_visible_but_not_an_operation_target() {
    let c = Case::standard();
    fs::create_dir_all(c.backup()).unwrap();
    let row = c.selected();
    assert!(!row.selectable());
    assert!(!row.restorable());
    assert!(delete_backup(c.dir.path(), &row, &c.stop).is_err());
    assert!(restore(&row, &c.stop).is_err());
    assert!(c.repack().is_err());
    assert!(c.backup().is_dir());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
}
#[test]
fn target_changed_after_selection_is_not_overwritten() {
    let c = Case::standard();
    c.repack().unwrap();
    let chosen = c.selected();
    fs::write(&c.source, b"new current").unwrap();
    assert!(restore(&chosen, &c.stop).is_err());
    assert_eq!(fs::read(&c.source).unwrap(), b"new current");
}
#[test]
fn backup_changed_after_selection_is_not_used() {
    let c = Case::standard();
    c.repack().unwrap();
    let chosen = c.selected();
    fs::write(c.backup(), b"new backup").unwrap();
    assert!(restore(&chosen, &c.stop).is_err());
}
#[test]
fn newly_created_missing_target_is_not_overwritten() {
    let c = Case::standard();
    c.repack().unwrap();
    fs::remove_file(&c.source).unwrap();
    let chosen = c.selected();
    fs::write(&c.source, b"arrived").unwrap();
    assert!(restore(&chosen, &c.stop).is_err());
    assert_eq!(fs::read(&c.source).unwrap(), b"arrived");
}
#[test]
fn wrong_target_filename_is_rejected() {
    let c = Case::standard();
    c.repack().unwrap();
    let mut chosen = c.selected();
    chosen.target_path = c.dir.path().join("other.var");
    chosen.target_fingerprint = None;
    assert!(restore(&chosen, &c.stop).is_err());
    assert!(!chosen.target_path.exists());
}
#[test]
fn readonly_original_not_forced_writable() {
    let c = Case::standard();
    let original_permissions = fs::metadata(&c.source).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&c.source, permissions).unwrap();
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    fs::set_permissions(&c.source, original_permissions).unwrap();
}

fn mark_readonly(source: &Path) -> fs::Permissions {
    let original = fs::metadata(source).unwrap().permissions();
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(source, readonly).unwrap();
    original
}

#[test]
fn readonly_opt_in_only_replaces_the_selected_original_at_publication() {
    for skip in [false, true] {
        let c = Case::standard();
        let permissions = mark_readonly(&c.source);
        let before = platform::fingerprint(&c.source).unwrap();
        let guard = hook(|stage, path| {
            if stage == "before_package_commit" {
                assert!(read_only(path)?);
            }
            Ok(())
        });
        let result = repack_configured(&c.source, &before, true, skip, true, &c.stop).unwrap();
        drop(guard);
        assert!(result.verified && !result.skipped);
        assert_eq!(result.backup_created, !skip);
        assert!(!read_only(&c.source).unwrap());
        assert_eq!(
            platform::fingerprint(&c.source).unwrap().modified_ns,
            OLD_TIME
        );
        assert!(inspect(&c.source, &c.stop).unwrap().fully_stored);
        assert_eq!(c.backup().exists(), !skip);
        if !skip {
            assert_eq!(fs::read(c.backup()).unwrap(), c.original);
            assert_moved_file(&c.backup(), &before);
            assert!(read_only(&c.backup()).unwrap());
            assert!(c.restored().unwrap().verified);
            assert!(read_only(&c.source).unwrap());
            assert_moved_file(&c.source, &before);
            fs::set_permissions(&c.source, permissions).unwrap();
        }
        c.no_temps();
    }
}

#[test]
fn readonly_opt_in_leaves_cancelled_or_failed_source_and_existing_backup_intact() {
    for cancel in [false, true] {
        let c = Case::standard();
        c.repack().unwrap();
        fs::write(&c.source, &c.original).unwrap();
        let backup = platform::fingerprint(&c.backup()).unwrap();
        let permissions = mark_readonly(&c.source);
        let before = platform::fingerprint(&c.source).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let trigger = stop.clone();
        let _hook = hook(move |stage, path| {
            if stage == "before_package_commit" {
                assert!(read_only(path)?);
                if cancel {
                    trigger.store(true, Ordering::Relaxed);
                } else {
                    anyhow::bail!("synthetic commit error");
                }
            }
            Ok(())
        });
        let err = repack_configured(&c.source, &before, true, false, true, &stop).unwrap_err();
        assert_eq!(err.is::<Cancelled>(), cancel);
        assert!(read_only(&c.source).unwrap());
        assert_eq!(platform::fingerprint(&c.source).unwrap(), before);
        assert_eq!(fs::read(&c.source).unwrap(), c.original);
        assert_eq!(platform::fingerprint(&c.backup()).unwrap(), backup);
        fs::set_permissions(&c.source, permissions).unwrap();
        c.no_temps();
    }
}

#[test]
fn readonly_opt_in_skips_stored_and_refuses_linked_sources() {
    let c = Case::standard();
    c.repack_without_backup().unwrap();
    let permissions = mark_readonly(&c.source);
    let before = platform::fingerprint(&c.source).unwrap();
    let stored = repack_configured(&c.source, &before, true, false, true, &c.stop).unwrap();
    assert!(stored.skipped && !c.backup().exists());
    assert!(read_only(&c.source).unwrap());
    assert_eq!(platform::fingerprint(&c.source).unwrap(), before);
    fs::set_permissions(&c.source, permissions).unwrap();
    let c = Case::standard();
    let alias = c.dir.path().join("also.var");
    fs::hard_link(&c.source, &alias).unwrap();
    let permissions = mark_readonly(&c.source);
    let before = platform::fingerprint(&c.source).unwrap();
    assert!(repack_configured(&c.source, &before, true, false, true, &c.stop).is_err());
    assert_eq!(platform::fingerprint(&alias).unwrap(), before);
    assert!(read_only(&alias).unwrap());
    assert!(!c.backup().exists());
    fs::set_permissions(&c.source, permissions).unwrap();
    c.no_temps();
}

#[test]
fn late_readonly_lock_prevents_original_move_and_allows_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let c = Case::standard();
    let permissions = mark_readonly(&c.source);
    let before = platform::fingerprint(&c.source).unwrap();
    {
        let mut held = Vec::new();
        let _hook = hook(move |stage, path| {
            if stage == "before_package_commit" {
                held.push(OpenOptions::new().read(true).share_mode(1).open(path)?);
            }
            Ok(())
        });
        assert!(repack_configured(&c.source, &before, false, false, true, &c.stop).is_err());
    }
    assert!(read_only(&c.source).unwrap());
    assert_eq!(platform::fingerprint(&c.source).unwrap(), before);
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
    let result = repack_configured(&c.source, &before, false, false, true, &c.stop).unwrap();
    assert!(result.verified && result.backup_created);
    assert_ne!(result.fingerprint.modified_ns, OLD_TIME);
    assert!(!read_only(&c.source).unwrap());
    assert_moved_file(&c.backup(), &before);
    fs::set_permissions(c.backup(), permissions).unwrap();
    c.no_temps();
}

#[test]
fn zero_byte_backup_cannot_guard_or_restore_but_can_be_deleted() {
    let c = Case::standard();
    fs::create_dir(c.backup().parent().unwrap()).unwrap();
    File::create(c.backup()).unwrap();
    let selected = c.selected();
    assert!(selected.selectable() && !selected.restorable());
    assert!(planned_backup(&c.source, false).is_err());
    assert!(c.repack().is_err());
    assert!(preflight_restore(&selected).is_err());
    assert!(restore(&selected, &c.stop).is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_eq!(fs::metadata(c.backup()).unwrap().len(), 0);
    delete_backup(c.dir.path(), &selected, &c.stop).unwrap();
    assert!(!c.backup().exists());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    c.no_temps();
}

#[test]
fn backup_and_restore_pin_the_same_file_against_equal_size_rewrites() {
    let c = Case::standard();
    let size = c.original.len();
    let _hook = hook(move |stage, path| {
        if matches!(
            stage,
            "backup_move_pinned" | "backup_moved" | "restore_output_sealed"
        ) {
            assert!(fs::write(path, vec![0; size]).is_err());
            assert!(fs::rename(path, path.with_extension("other")).is_err());
        }
        Ok(())
    });
    c.repack().unwrap();
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
    c.restored().unwrap();
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    c.no_temps();
}
#[test]
fn readonly_backup_can_be_restored_unchanged() {
    let c = Case::standard();
    c.repack().unwrap();
    let original_permissions = fs::metadata(c.backup()).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(c.backup(), permissions).unwrap();
    c.restored().unwrap();
    assert!(!c.backup().exists());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(read_only(&c.source).unwrap());
    fs::set_permissions(&c.source, original_permissions).unwrap();
}
#[test]
fn failed_publication_after_original_move_rolls_back_same_file() {
    let c = Case::standard();
    let source = c.source.clone();
    let original = platform::fingerprint(&source).unwrap();
    let _hook = hook(move |stage, backup| {
        if stage == "backup_moved" {
            assert!(!source.exists());
            assert!(backup.exists());
            anyhow::bail!("injected failure before replacement");
        }
        Ok(())
    });
    let error = c.repack().unwrap_err();
    assert!(format!("{error:#}").contains("injected failure before replacement"));
    assert_moved_file(&c.source, &original);
    assert!(!c.backup().exists());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    c.no_temps();
}
#[test]
fn restore_move_failure_preserves_the_backup_and_current_file() {
    let c = Case::standard();
    c.repack().unwrap();
    let before = fs::read(&c.source).unwrap();
    let backup = platform::fingerprint(&c.backup()).unwrap();
    let _hook = hook(|stage, _| {
        if stage == "restore_output_sealed" {
            anyhow::bail!("injected failure before restore");
        }
        Ok(())
    });
    assert!(c.restored().is_err());
    assert_eq!(platform::fingerprint(&c.backup()).unwrap(), backup);
    assert_eq!(fs::read(&c.source).unwrap(), before);
    c.no_temps();
}
#[test]
fn backup_ordinary_writes_are_blocked_during_restore() {
    let c = Case::standard();
    c.repack().unwrap();
    let _hook = hook(|stage, p| {
        if stage == "restore_validated" {
            assert!(fs::write(p, b"wrong").is_err());
        }
        Ok(())
    });
    c.restored().unwrap();
    assert!(!c.backup().exists());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
}
#[test]
fn source_ordinary_writes_are_blocked_during_repack() {
    let c = Case::standard();
    let _hook = hook(|stage, p| {
        if stage == "repack_flushed" {
            assert!(fs::write(p, b"wrong").is_err());
        }
        Ok(())
    });
    c.repack().unwrap();
}
#[test]
fn target_arriving_at_publish_is_never_overwritten() {
    let c = Case::standard();
    c.repack().unwrap();
    fs::remove_file(&c.source).unwrap();
    let _hook = hook(|stage, p| {
        if stage == "restore_before_publish" {
            fs::write(p, b"arrived at commit")?;
        }
        Ok(())
    });
    assert!(c.restored().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), b"arrived at commit");
    c.no_temps();
}
#[test]
fn source_file_swapped_during_repack_is_not_overwritten() {
    for skip_backup in [false, true] {
        let c = Case::standard();
        let _hook = hook(|stage, path| {
            if stage == "before_package_commit" {
                let newcomer = temp_path(path.parent().unwrap(), "concurrent")?;
                fs::write(&newcomer, b"new VAR")?;
                platform::replace_file(&newcomer, path)?;
            }
            Ok(())
        });
        let fp = platform::fingerprint(&c.source).unwrap();
        assert!(repack_with_options(&c.source, &fp, true, skip_backup, &c.stop).is_err());
        assert_eq!(fs::read(&c.source).unwrap(), b"new VAR");
        assert!(!c.backup().exists());
        if skip_backup {
            assert!(!c.backup().parent().unwrap().exists());
        }
        c.no_temps();
    }
}

#[test]
fn backup_cannot_be_replaced_in_the_restore_publication_window() {
    let c = Case::standard();
    c.repack().unwrap();
    let backup = c.backup();
    let _hook = hook(move |stage, _| {
        if stage == "before_package_commit" {
            assert!(fs::write(&backup, b"other data").is_err());
            assert!(fs::rename(&backup, backup.with_extension("moved")).is_err());
        }
        Ok(())
    });
    let result = c.restored().unwrap();
    assert!(result.verified);
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    c.no_temps();
}
#[test]
fn cancel_during_final_repack_flush_preserves_original() {
    let c = Case::standard();
    let stop = Arc::new(AtomicBool::new(false));
    let trigger = stop.clone();
    let _hook = hook(move |stage, _| {
        if stage == "repack_flushed" {
            trigger.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    let result = repack(
        &c.source,
        &platform::fingerprint(&c.source).unwrap(),
        true,
        &stop,
    );
    assert!(result.unwrap_err().is::<crate::model::Cancelled>());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    c.no_temps();
}
#[test]
fn cancel_before_restore_publication_preserves_both_files() {
    let c = Case::standard();
    c.repack().unwrap();
    let before = fs::read(&c.source).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let trigger = stop.clone();
    let _hook = hook(move |stage, _| {
        if stage == "restore_before_publish" {
            trigger.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    assert!(
        restore(&c.selected(), &stop)
            .unwrap_err()
            .is::<crate::model::Cancelled>()
    );
    assert_eq!(fs::read(&c.source).unwrap(), before);
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
    c.no_temps();
}

#[test]
fn repack_identity_read_failure_is_never_certified() {
    let c = Case::standard();
    let _hook = hook(|stage, _| {
        if stage == "identity_after_commit" {
            anyhow::bail!("synthetic read denial");
        }
        Ok(())
    });
    let result = c.repack().unwrap();
    assert!(!result.verified);
    assert!(
        result.warning.contains("replaced the file") && result.warning.contains("NOT be verified")
    );
    assert!(inspect(&c.source, &c.stop).unwrap().fully_stored);
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
}
#[test]
fn restore_identity_read_failure_is_never_certified() {
    let c = Case::standard();
    c.repack().unwrap();
    let _hook = hook(|stage, _| {
        if stage == "identity_after_commit" {
            anyhow::bail!("synthetic read denial");
        }
        Ok(())
    });
    let result = c.restored().unwrap();
    assert!(!result.verified);
    assert!(
        result.warning.contains("replaced the file") && result.warning.contains("NOT be verified")
    );
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
}

#[test]
fn cp437_filename_is_losslessly_reencoded_to_utf8() {
    let mut f = Fixture::file("cafX.bin", b"payload");
    f.name[3] = 0x82;
    let c = Case::new(&[f]);
    c.repack().unwrap();
    let mut z = ZipArchive::new(File::open(&c.source).unwrap()).unwrap();
    assert_eq!(
        read_entries(&c.source, &mut z, &c.stop).unwrap()[0].name,
        "café.bin"
    );
}
#[test]
fn unsupported_compression_fails_without_backup_or_commit() {
    let mut f = Fixture::file("payload", b"bytes");
    f.method = 99;
    let c = Case::new(&[f]);
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
}
#[test]
fn encrypted_archive_fails_without_backup_or_commit() {
    let mut f = Fixture::file("payload", b"bytes");
    f.flags |= 1;
    let c = Case::new(&[f]);
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
}
#[test]
fn declared_size_mismatch_never_published() {
    let mut f = Fixture::file("payload", b"bytes");
    f.declared_size = Some(1);
    let c = Case::new(&[f]);
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert!(!c.backup().exists());
}
#[test]
fn readonly_current_file_is_not_overwritten_by_restore() {
    let c = Case::standard();
    c.repack().unwrap();
    let before = fs::read(&c.source).unwrap();
    let original_permissions = fs::metadata(&c.source).unwrap().permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&c.source, permissions).unwrap();
    assert!(c.restored().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), before);
    fs::set_permissions(&c.source, original_permissions).unwrap();
}
#[test]
fn cancelled_restore_does_not_replace_current() {
    let c = Case::standard();
    c.repack().unwrap();
    let before = fs::read(&c.source).unwrap();
    c.stop.store(true, Ordering::Relaxed);
    assert!(c.restored().unwrap_err().is::<crate::model::Cancelled>());
    assert_eq!(fs::read(&c.source).unwrap(), before);
    c.no_temps();
}
#[test]
fn restore_is_a_single_opaque_move_and_never_inspects_archive_contents() {
    let c = Case::standard();
    fs::create_dir_all(c.backup().parent().unwrap()).unwrap();
    let data = vec![12u8; CHUNK + 137];
    fs::write(c.backup(), &data).unwrap();
    platform::set_modified_ns(&c.backup(), OLD_TIME).unwrap();
    let backup = platform::fingerprint(&c.backup()).unwrap();
    let progress = progress::Progress::default();
    let _scope = progress.install();
    let result = c.restored().unwrap();
    assert_eq!(result.fingerprint.modified_ns, OLD_TIME);
    assert_eq!(result.size, data.len() as u64);
    assert_eq!(progress.snapshot(), ("restore", 1, 1));
    assert_eq!(fs::read(&c.source).unwrap(), data);
    assert_moved_file(&c.source, &backup);
    assert!(!c.backup().exists());
    c.no_temps();
}
#[test]
fn restore_rejects_forged_backup_size_and_unrelated_target() {
    let c = Case::standard();
    c.repack().unwrap();
    let mut forged = c.selected();
    forged.size += 1;
    assert!(preflight_restore(&forged).is_err());
    assert!(restore(&forged, &c.stop).is_err());
    let mut forged = c.selected();
    forged.name = "other.var".into();
    assert!(preflight_restore(&forged).is_err());
    assert!(restore(&forged, &c.stop).is_err());
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
    c.no_temps();
}
#[test]
fn stop_before_backup_move_leaves_original_intact() {
    let c = Case::standard();
    let stop = Arc::new(AtomicBool::new(false));
    let trigger = stop.clone();
    let _hook = hook(move |stage, _| {
        if stage == "backup_move_pinned" {
            trigger.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    let fp = platform::fingerprint(&c.source).unwrap();
    let err = repack(&c.source, &fp, true, &stop).unwrap_err();
    assert!(err.is::<Cancelled>());
    assert_eq!(platform::fingerprint(&c.source).unwrap(), fp);
    assert!(!c.backup().exists());
    c.no_temps();
}
#[test]
fn stop_before_restore_move_keeps_backup() {
    let c = Case::standard();
    c.repack().unwrap();
    let selected = c.selected();
    let stop = Arc::new(AtomicBool::new(false));
    let trigger = stop.clone();
    let _hook = hook(move |stage, _| {
        if stage == "restore_output_sealed" {
            trigger.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    let err = restore(&selected, &stop).unwrap_err();
    assert!(err.is::<Cancelled>());
    assert_eq!(c.selected(), selected);
    c.no_temps();
}

#[test]
fn verified_output_precedes_move_and_stop_between_renames_finishes_this_one_file() {
    let c = Case::standard();
    let original = platform::fingerprint(&c.source).unwrap();
    let source = c.source.clone();
    let backup = c.backup();
    let stop = Arc::new(AtomicBool::new(false));
    let trigger = stop.clone();
    let mut sealed = false;
    let _hook = hook(move |stage, path| {
        match stage {
            "repack_output_sealed" => {
                assert!(source.exists() && !backup.exists());
                sealed = true;
            }
            "backup_moved" => {
                assert!(sealed && !source.exists() && path.exists());
                trigger.store(true, Ordering::Relaxed);
            }
            _ => {}
        }
        Ok(())
    });
    let result = repack(&c.source, &original, true, &stop).unwrap();
    assert!(stop.load(Ordering::Relaxed));
    assert!(result.verified && result.backup_created);
    assert_moved_file(&c.backup(), &original);
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
    assert!(inspect(&c.source, &c.stop).unwrap().fully_stored);
    c.no_temps();
}

#[test]
fn newcomer_between_backup_and_publication_survives_rollback() {
    let c = Case::standard();
    let original = platform::fingerprint(&c.source).unwrap();
    let source = c.source.clone();
    let _hook = hook(move |stage, _| {
        if stage == "backup_moved" {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&source)?
                .write_all(b"external VAR")?;
        }
        Ok(())
    });
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), b"external VAR");
    assert_moved_file(&c.backup(), &original);
    assert_eq!(fs::read(c.backup()).unwrap(), c.original);
    c.no_temps();
}

#[test]
fn linked_original_and_linked_backup_are_not_renamed() {
    let c = Case::standard();
    let alias = c.dir.path().join("alias.var");
    fs::hard_link(&c.source, &alias).unwrap();
    assert!(c.repack().is_err());
    assert!(!c.backup().exists());
    assert_eq!(fs::read(&c.source).unwrap(), c.original);
    assert_eq!(fs::read(&alias).unwrap(), c.original);
    fs::remove_file(&alias).unwrap();
    c.repack().unwrap();
    fs::hard_link(c.backup(), &alias).unwrap();
    let current = platform::fingerprint(&c.source).unwrap();
    let backup = platform::fingerprint(&c.backup()).unwrap();
    assert!(preflight_restore(&c.selected()).is_err());
    assert!(c.restored().is_err());
    assert_eq!(platform::fingerprint(&c.source).unwrap(), current);
    assert_eq!(platform::fingerprint(&c.backup()).unwrap(), backup);
    assert_eq!(fs::read(&alias).unwrap(), c.original);
    c.no_temps();
}
#[test]
fn small_zip64_input_is_rewritten_without_stale_extra_sizes() {
    let c = Case::standard();
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    writer
        .start_file(
            "large-flag-small-payload",
            SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .large_file(true),
        )
        .unwrap();
    writer.write_all(b"small ZIP64 test").unwrap();
    fs::write(&c.source, writer.finish().unwrap().into_inner()).unwrap();
    c.repack().unwrap();
    let mut archive = ZipArchive::new(File::open(&c.source).unwrap()).unwrap();
    let entries = read_entries(&c.source, &mut archive, &c.stop).unwrap();
    assert!(entries[0].extra.is_empty());
    assert!(entries[0].local_extra.is_empty());
    let mut bytes = Vec::new();
    archive
        .by_index(0)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, b"small ZIP64 test");
}

#[test]
fn zip64_member_count_roundtrip() {
    // Cross the actual 16-bit member-count boundary using empty entries, not
    // multi-gigabyte payloads. This exercises the writer's ZIP64 end records.
    let c = Case::standard();
    let mut writer = ZipWriter::new(File::create(&c.source).unwrap());
    for i in 0..u16::MAX as usize {
        writer
            .start_file(
                format!("empty-{i:05}"),
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
    }
    writer
        .start_file(
            "compressed",
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .unwrap();
    writer.write_all(b"zip64 count boundary").unwrap();
    writer.finish().unwrap();
    let output = temp_path(c.dir.path(), ".varrecomp-zip64-test-").unwrap();
    let package = read_package(&c.source, false, &c.stop).unwrap();
    assert_eq!(package.sizes.payload, 20);
    let estimate = package.sizes.output;
    write_stored(package, &output, &c.stop).unwrap();
    assert_eq!(estimate, fs::metadata(&output).unwrap().len());
    let mut z = ZipArchive::new(File::open(&output).unwrap()).unwrap();
    assert_eq!(z.len(), 65536);
    assert!(!z.has_duplicate_names());
    let mut payload = Vec::new();
    z.by_name("compressed")
        .unwrap()
        .read_to_end(&mut payload)
        .unwrap();
    assert_eq!(payload, b"zip64 count boundary");
    let raw = fs::read(&output).unwrap();
    assert!(raw.windows(4).any(|p| p == b"PK\x06\x06"));
    assert!(raw.windows(4).any(|p| p == b"PK\x06\x07"));
}

#[test]
fn central_directory_count_cannot_hide_members() {
    let c = Case::standard();
    let mut bytes = c.original.clone();
    let end = bytes
        .windows(4)
        .rposition(|part| part == b"PK\x05\x06")
        .unwrap();
    bytes[end + 8..end + 12].fill(0);
    fs::write(&c.source, &bytes).unwrap();
    assert!(inspect(&c.source, &c.stop).is_err());
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), bytes);
}

#[test]
fn prefixed_archive_is_rewritten_without_losing_members() {
    let c = Case::standard();
    let mut prefixed = b"synthetic prepended stub".to_vec();
    prefixed.extend_from_slice(&c.original);
    fs::write(&c.source, &prefixed).unwrap();
    c.repack().unwrap();
    let sizes = inspect_inner(&c.source, true, &c.stop).unwrap();
    assert_eq!((sizes.payload, sizes.stored), (10000, true));
    assert_eq!(fs::read(c.backup()).unwrap(), prefixed);
}
#[test]
fn oversized_declared_metadata_rejected_before_zip_index() {
    let c = Case::standard();
    let mut bytes = c.original.clone();
    let end = bytes
        .windows(4)
        .rposition(|part| part == b"PK\x05\x06")
        .unwrap();
    bytes[end + 12..end + 16].copy_from_slice(&((METADATA_LIMIT + 1) as u32).to_le_bytes());
    fs::write(&c.source, &bytes).unwrap();
    assert!(
        format!("{:#}", preflight_directory(&c.source, &c.stop).unwrap_err()).contains("limits")
    );
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), bytes);
}
#[test]
fn inconsistent_footer_counts_are_rejected() {
    let c = Case::standard();
    let mut bytes = c.original.clone();
    let end = bytes
        .windows(4)
        .rposition(|part| part == b"PK\x05\x06")
        .unwrap();
    bytes[end + 8..end + 10].fill(0);
    fs::write(&c.source, &bytes).unwrap();
    assert!(inspect(&c.source, &c.stop).is_err());
}
#[test]
fn trailing_ambiguous_bytes_are_rejected_without_changes() {
    let c = Case::standard();
    let mut bytes = c.original.clone();
    bytes.extend_from_slice(b"trailing ambiguity");
    fs::write(&c.source, &bytes).unwrap();
    assert!(c.repack().is_err());
    assert_eq!(fs::read(&c.source).unwrap(), bytes);
}
