//! Clipboard report built only on request. No raw message, filename, arbitrary
//! history tag or free-form path is safe to interpolate (including ZIP members).
use super::{Controller, Notice};
use std::fmt::Write as _;

#[cfg(windows)]
fn windows_version() -> String {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let mut value = [0u16; 32];
    let mut bytes = std::mem::size_of_val(&value) as u32;
    // SAFETY: constant NUL-terminated keys and a sized, writable UTF-16 buffer.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            windows_sys::w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            windows_sys::w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    let build = String::from_utf16_lossy(&value);
    match build.trim_end_matches('\0').parse::<u32>() {
        Ok(n @ 1000..=99999) if result == 0 => format!("Windows (build {n})"),
        _ => "Windows (build unavailable)".to_owned(),
    }
}
#[cfg(not(windows))]
fn windows_version() -> String {
    std::env::consts::OS.to_owned()
}

fn answer(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

fn clean_time(s: &str) -> &str {
    // Persisted activity is untrusted. A loose character filter would also
    // accept phone numbers, IDs and IP addresses as timestamps.
    const FORMAT: &[u8] = b"0000-00-00 00:00:00 UTC";
    const UNKNOWN: &str = "unknown time";
    if s.len() != FORMAT.len()
        || !s.bytes().zip(FORMAT).all(|(value, &part)| match part {
            b'0' => value.is_ascii_digit(),
            _ => value == part,
        })
    {
        return UNKNOWN;
    }
    // All positions are ASCII and fixed-width after the check above.
    let number = |at: usize| {
        u32::from(s.as_bytes()[at] - b'0') * 10 + u32::from(s.as_bytes()[at + 1] - b'0')
    };
    let year = number(0) * 100 + number(2);
    let days = match number(5) {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100)) => {
            29
        }
        2 => 28,
        _ => return UNKNOWN,
    };
    if year == 0
        || !(1..=days).contains(&number(8))
        || number(11) >= 24
        || number(14) >= 60
        || number(17) >= 60
    {
        return UNKNOWN;
    }
    s
}

fn clean_stage(stage: &str) -> &'static str {
    const STAGES: &[&str] = &[
        "prepare",
        "preflight",
        "inspect",
        "verify_index",
        "verify",
        "repack",
        "hash",
        "backup",
        "restore",
        "delete_backup",
    ];
    STAGES
        .iter()
        .copied()
        .find(|&s| s == stage)
        .unwrap_or("unknown")
}

fn reason(msg: &str, code: Option<i32>) -> &'static str {
    // Export known messages, not untrusted suffixes (including nested OS paths).
    const KNOWN: &[&str] = &[
        "VaM.exe is running",
        "Cannot verify whether VaM is running",
        "Insufficient disk space",
        "Insufficient space for restore temporary file",
        "Insufficient space for output and backup temporary files",
        "Cannot read disk space",
        "File is read-only",
        "File changed since selection",
        "Source changed after selection",
        "Source changed during inspection",
        "Source changed during copy",
        "Source changed during repack",
        "Backup changed after selection",
        "Backup location changed during operation",
        "Restore target changed",
        "VAR changed before replacement",
        "Cannot publish first backup",
        "Cannot open existing backup",
        "Empty backup cannot protect or restore the VAR",
        "Could not verify backup removal",
        "Output verification failed",
        "Could not preserve original modified date",
        "Could not restore original modified date",
        "Invalid VAR/ZIP archive",
        "ZIP end record is missing",
        "ZIP end record/comment is malformed or trailing data is present",
        "ZIP metadata exceeds supported",
        "ZIP central directory record missing",
        "ZIP size or CRC mismatch",
        "Duplicate ZIP filenames are not supported",
        "Duplicate normalized ZIP filename",
        "Encrypted or patched ZIP entries are not supported",
        "Unsupported ZIP compression method",
        "Invalid local ZIP header",
        "Invalid UTF-8 ZIP filename",
        "ZIP filename would be altered by rewriting",
        "ZIP output size differs from plan",
        "File is in use or cannot be replaced",
        "Could not read backups",
        "Could not load the folder",
        "The operation could not start",
        "Diagnostic logging is unavailable",
        "The previous operation did not finish",
        "Previous operation did not finish",
    ];
    // Activity errors include a filename prefix. Discard it before classifying;
    // an archive or member named after another error must not override it.
    let msg = msg
        .split_once(": ")
        .filter(|(name, _)| {
            // A history prefix is a single Windows filename, never a path.
            // A real error can also include "... C:\folder\file.var: detail".
            if name.contains(['\\', '/', ':']) {
                return false;
            }
            let name = name.to_ascii_lowercase();
            name.ends_with(".var") || name.ends_with(".var.bak")
        })
        .map_or(msg, |(_, detail)| detail);
    if let Some(reason) = KNOWN.iter().find(|v| msg.starts_with(**v)) {
        return reason;
    }
    match code {
        Some(2) => "File not found",
        Some(3) => "Path not found",
        Some(5) => "Access denied",
        Some(32) => "Sharing violation",
        Some(33) => "Lock violation",
        Some(112) => "Disk full",
        Some(183) => "File already exists",
        Some(206) => "Path or file name too long",
        _ if msg.contains("ZIP") => "Archive processing error",
        _ if msg.contains("reparse") || msg.contains("redirected") => "Unsupported redirected path",
        _ if msg.contains("needs review") => "File replacement could not be confirmed",
        _ => "Unclassified error (raw details withheld)",
    }
}

fn describe(msg: &str, code: Option<i32>) -> String {
    // Only trust the structured Win32 code from io::Error. Any filename,
    // ZIP member or imported log line can contain a forged "(os error N)".
    let code = code.filter(|n| (1..=i32::from(u16::MAX)).contains(n));
    let mut label = reason(msg.lines().next().unwrap_or_default(), code).to_owned();
    if let Some(n) = code {
        let _ = write!(label, " (OS error {n})");
    }
    label
}

pub(super) fn build(c: &Controller, notice: Option<&Notice>) -> String {
    let mut report = format!(
        "[VARrecomp diagnostic report]\nVersion: {}\nOS: {} / {}\nPurpose: rewrites Virt-A-Mate .var ZIP packages without compression; keeps the first original as .var.bak by default.\n",
        crate::DISPLAY_VERSION,
        windows_version(),
        std::env::consts::ARCH
    );
    let _ = writeln!(
        report,
        "Create backup (current): {}\nCreate backup (last repack request): {}\nClear read-only (current): {}\nClear read-only (last repack request): {}",
        answer(Some(!c.skip_backup)),
        answer(c.last_skip_backup.map(|skip| !skip)),
        answer(Some(c.clear_readonly)),
        answer(c.last_clear_readonly)
    );
    if let Some(last) = &c.last_summary {
        let _ = writeln!(
            report,
            "Last job: {}; success {}; skipped {} (read-only {}); failed {}; review {}; stopped {}; elapsed {} ms",
            last.kind.label(),
            last.success,
            last.skipped,
            last.readonly_skipped,
            last.failed,
            last.review,
            last.stopped,
            last.elapsed.as_millis(),
        );
    }
    if let Some(job) = c.job_kind {
        let _ = writeln!(
            report,
            "Active: {} ({}/{})",
            job.label(),
            c.completed,
            c.total
        );
    }
    if let Some(notice) = notice.filter(|n| n.error) {
        let _ = writeln!(
            report,
            "Current alert: {}",
            describe(&format!("{} {}", notice.en, notice.details), None)
        );
    }
    if let Some(f) = &c.last_failure {
        let _ = writeln!(
            report,
            "Latest operation failure: {}\nOperation: {}\nStage: {}\nError: {}\nVAR changed: {}\nBackup present: {}",
            clean_time(&f.time),
            f.operation.label(),
            clean_stage(f.stage),
            describe(&f.detail, f.os_code),
            answer(f.target_changed),
            answer(f.backup_exists)
        );
    } else if let Some(problem) = c.blocked_files.first() {
        let _ = writeln!(report, "Operation blocked: {}", describe(problem, None));
    } else {
        report.push_str("No failure details captured in this session.\n");
    }

    report.push_str("Recent activity (latest first, names and paths omitted):\n");
    for item in c.history.iter().rev().take(15) {
        let text = &item.message;
        let event = match item.tag.as_str() {
            "error" | "warning" => describe(text, None),
            _ if text.starts_with("Calculated ") => "Calculated package".into(),
            _ if text.starts_with("Restored ") => "Restored backup".into(),
            _ if text.starts_with("Permanently deleted ") => "Deleted backup".into(),
            _ if text.starts_with("Repacked ") => "Repacked package".into(),
            _ if text.starts_with("Skipped read-only") => "Skipped read-only package".into(),
            _ if text.starts_with("Skipped ") || text.starts_with("Already stored; skipped") => {
                "Skipped package".into()
            }
            _ if text.starts_with("Folder ") => "Folder loaded or refreshed".into(),
            "success" => "Completed".into(),
            _ => "Info".into(),
        };
        let _ = writeln!(
            report,
            "{} {}{}",
            clean_time(&item.time),
            if item.historical { "[previous] " } else { "" },
            event
        );
    }
    report.replace('\n', "\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::controller::{FailureContext, HistoryEntry, JobKind},
        state::StateStore,
    };
    #[test]
    fn only_controller_timestamps_pass_the_activity_filter() {
        let valid = "2024-02-29 23:59:59 UTC";
        assert_eq!(clean_time(valid), valid);
        for bad in [
            "010-0000-1234",
            "192.0.2.123",
            "6428100350983",
            "2024-02-29 23:59:59 UTC\r\n",
            "2026-02-29 23:59:59 UTC",
            "2026-04-31 10:30:21 UTC",
            "2026-11-11 24:60:60 UTC",
            "2026-11-11 00:00:00\0UTC",
            "한글-01-01 00:00:00 UTC",
        ] {
            assert_eq!(clean_time(bad), "unknown time");
        }
    }

    #[test]
    fn forged_os_codes_are_never_exported_from_raw_text() {
        let forged = "private (os error 32).var: (os error 762501234)";
        assert_eq!(
            describe(forged, None),
            "Unclassified error (raw details withheld)"
        );
        assert_eq!(describe(forged, Some(5)), "Access denied (OS error 5)");
        assert!(!describe(forged, Some(762501234)).contains("762501234"));
        assert_eq!(
            describe("File is read-only: private.var\r\nVaM.exe is running", None),
            "File is read-only"
        );
        assert_eq!(
            describe(
                "VaM.exe is running.1.var: ZIP size or CRC mismatch: VaM.exe is running",
                None
            ),
            "ZIP size or CRC mismatch"
        );
    }

    #[test]
    fn shared_report_omits_private_fields_in_alerts_history_and_worker_failures() {
        let temp = tempfile::tempdir().unwrap();
        let mut c = Controller::new(StateStore::new(temp.path().join("profile")), false);
        let private = concat!(
            r"C:\Users\TestOwner\Cloud\Author.Name.28.var: \\test-node\비공개\scene.var.bak ",
            "Custom/Scripts/PrivateScript.cs alice@example.invalid (os error 762501234)",
            "\r\nInjected: pretend-system-text\u{202e}\0"
        );
        let notice = Notice {
            en: format!("Could not read backups: {private}"),
            ko: private.into(),
            details: private.into(),
            error: true,
        };
        c.blocked_files.push(private.into());
        c.history.push_back(HistoryEntry {
            time: "010-0000-1234".into(),
            message: private.into(),
            message_ko: Some(private.into()),
            tag: private.into(),
            historical: true,
        });
        c.log(private, "error");
        c.log(format!("Repacked {private}"), "success");
        let blocked = build(&c, Some(&notice));
        assert!(blocked.contains("Operation blocked: Unclassified error"));
        c.last_failure = Some(FailureContext {
            time: "192.0.2.123".into(),
            operation: JobKind::Restore,
            stage: "test-private-stage\r\nInjected: fake",
            detail: format!("Invalid VAR/ZIP archive: {private}"),
            name: Some(private.into()),
            os_code: Some(32),
            target_changed: Some(false),
            backup_exists: Some(true),
        });
        let failure = build(&c, Some(&notice));
        assert!(failure.contains("Stage: unknown"));
        assert!(failure.contains("Error: Invalid VAR/ZIP archive (OS error 32)"));
        for report in [blocked, failure] {
            assert!(report.contains("Current alert: Could not read backups"));
            assert!(report.contains("unknown time [previous] Info"));
            assert!(report.contains("Repacked package"));
            for secret in [
                "TestOwner",
                "Author.Name",
                "test-node",
                "비공개",
                "scene.var",
                "PrivateScript",
                "alice",
                "example.invalid",
                "762501234",
                "Injected",
                "test-private-stage",
                "010-0000-1234",
                "192.0.2.123",
                "\\",
                "\u{202e}",
                "\0",
            ] {
                assert!(
                    !report.contains(secret),
                    "unexpected private field: {secret}"
                );
            }
        }
        // Redaction must not alter the user's activity log.
        assert_eq!(c.history.front().unwrap().message, private);
    }

    #[test]
    fn report_distinguishes_backup_settings_and_skip_reasons() {
        let temp = tempfile::tempdir().unwrap();
        let mut c = Controller::new(StateStore::new(temp.path().join("profile")), false);
        c.set_clear_readonly(true);
        c.set_skip_backup(true);
        c.log("Already stored; skipped private.var.", "success");
        c.log("Skipped read-only package: secret.var.", "info");
        let report = build(&c, None);
        assert!(report.contains("Create backup (current): no"));
        assert!(report.contains("Clear read-only (current): yes"));
        assert!(report.contains("Skipped package"));
        assert!(report.contains("Skipped read-only package"));
        assert!(!report.contains("private.var") && !report.contains("secret.var"));
    }
    #[test]
    fn diagnostics_use_structured_context_and_never_include_raw_paths_or_history() {
        let temp = tempfile::tempdir().unwrap();
        let mut c = Controller::new(StateStore::new(temp.path().join("profile")), false);
        let secret =
            "C:\\Users\\private-user\\Secret.Name.1.var: \\\\host\\비공개 경로\nother.secret";
        c.log(secret, "error");
        c.log(format!("Calculated {secret}."), "success");
        c.last_failure = Some(FailureContext {
            time: "2026-12-15 09:30:40 UTC".into(),
            operation: JobKind::Repack,
            stage: "repack",
            detail: format!("File is in use or cannot be replaced. {secret}"),
            name: Some(secret.into()),
            os_code: Some(32),
            target_changed: Some(false),
            backup_exists: None,
        });
        let text = build(&c, None);
        for leak in [
            "private-user",
            "Secret",
            "host",
            "비공개",
            "other.secret",
            "\\",
        ] {
            assert!(!text.contains(leak));
        }
        for expected in [
            "OS error 32",
            "VAR changed: no",
            "Backup present: unknown",
            "Operation: Repack",
            "2026-12-15",
            "Calculated package",
            "File is in use",
        ] {
            assert!(text.contains(expected), "missing diagnostic: {expected}");
        }
    }
}
