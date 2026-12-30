use super::*;
use std::{fs, os::windows::fs::OpenOptionsExt};

#[test]
fn mixed_backup_deletion_ignores_repack_option_and_preserves_unselected_files() {
    for clear_readonly in [false, true] {
        let (_temp, mut c, folder) = fixture();
        for name in ["a.var", "b.var", "c.var"] {
            let path = folder.join(name);
            archive(&path, false);
            if name != "b.var" {
                let mut permissions = fs::metadata(&path).unwrap().permissions();
                permissions.set_readonly(true);
                fs::set_permissions(&path, permissions).unwrap();
            }
        }
        c.set_folder(&folder).unwrap();
        c.select_all();
        c.set_clear_readonly(true);
        c.start_repack(c.selected_tasks()).unwrap();
        finish(&mut c);
        let mut backups = archive::list_backups(&folder).unwrap();
        assert_eq!(backups.len(), 3);
        let keep = backups.pop().unwrap();
        assert_eq!(keep.name, "c.var");
        let readonly = backups[0].backup_path.clone();
        let writable = backups[1].backup_path.clone();
        let cleanup_permissions = fs::metadata(&writable).unwrap().permissions();
        assert!(archive::read_only(&readonly).unwrap());
        assert!(!archive::read_only(&writable).unwrap());
        c.set_clear_readonly(clear_readonly);

        // A different, locked backup blocks the batch without changing the first.
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&writable)
            .unwrap();
        c.start_delete_backups(backups).unwrap();
        finish(&mut c);
        assert_eq!(c.completed, 0);
        assert_eq!(c.blocked_files.len(), 1);
        assert!(archive::read_only(&readonly).unwrap());
        drop(lock);

        c.retry_blocked().unwrap();
        finish(&mut c);
        let summary = c.last_summary.as_ref().unwrap();
        assert_eq!(summary.kind, JobKind::DeleteBackups);
        assert_eq!(
            (summary.success, summary.failed, summary.skipped),
            (2, 0, 0)
        );
        assert_eq!(c.clear_readonly, clear_readonly);
        assert!(!readonly.exists() && !writable.exists());
        assert!(archive::read_only(&keep.backup_path).unwrap());
        assert_eq!(
            platform::fingerprint(&keep.backup_path).unwrap(),
            keep.backup_fingerprint.unwrap()
        );
        for row in c.records.values() {
            assert_eq!(row.backed_up, row.path == keep.target_path);
            assert_eq!(platform::fingerprint(&row.path).unwrap(), row.fingerprint);
        }
        fs::set_permissions(&keep.backup_path, cleanup_permissions).unwrap();
    }
}
