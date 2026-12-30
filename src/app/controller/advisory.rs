//! Read-only observations, separate from a package's saved operation result.
//! They inform the list but never replace the job's final admission checks.
use super::{Controller, FailureContext, Fingerprint, JobKind, Language, Record, platform};
use std::{fs::DirEntry, os::windows::fs::MetadataExt, path::PathBuf};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

pub(super) fn scan_entry(
    entry: DirEntry,
    path: PathBuf,
    backed_up: bool,
    warnings: &mut Vec<String>,
) -> Option<Record> {
    let metadata = entry.metadata();
    let mut issue = FileIssue::UnknownIdentity;
    let inspection = metadata.map_err(anyhow::Error::from).and_then(|info| {
        if info.is_dir() {
            return Ok(None);
        }
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            issue = FileIssue::Redirected;
            anyhow::bail!("Symbolic-link or redirected files are not supported");
        }
        if !info.is_file() {
            return Ok(None);
        }
        // Query attributes/identity only. A deny-delete sharing mode should
        // never require or delay opening the list.
        let fp = platform::fingerprint(&path)?;
        let problem = info.permissions().readonly().then_some(FileIssue::ReadOnly);
        Ok(Some((fp, problem)))
    });
    let (fingerprint, issue) = match inspection {
        Ok(value) => value?,
        Err(error) => {
            warnings.push(format!(
                "{}: {error:#}",
                entry.file_name().to_string_lossy()
            ));
            // This display-only row cannot be selected, cached, compared with an
            // old identity, or used in a task. Unknown size/date render as —.
            let unknown = Fingerprint {
                size: 0,
                modified_ns: 0,
                changed_ns: 0,
                device: 0,
                inode: 0,
            };
            (unknown, Some(issue))
        }
    };
    let mut record = Record::fresh(path, fingerprint, backed_up);
    record.issue = issue;
    record.read_only = issue == Some(FileIssue::ReadOnly);
    Some(record)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum FileIssue {
    ReadOnly,
    Busy,
    Denied,
    UnknownIdentity,
    Redirected,
    Invalid,
    Duplicate,
    Unsupported,
    Changed,
    Backup,
    Check,
}

impl FileIssue {
    fn sharing_error(code: Option<i32>) -> bool {
        matches!(
            code.map(|n| n as u32),
            Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
        )
    }

    pub(super) fn from_failure(failure: &FailureContext) -> Option<Self> {
        if !matches!(failure.operation, JobKind::Calculate | JobKind::Repack) {
            return None;
        }
        let msg = failure.detail.as_str();
        Some(if msg.starts_with("File is read-only") {
            Self::ReadOnly
        } else if msg.starts_with("Empty backup")
            || msg.starts_with("Cannot open existing backup")
            || failure.stage == "backup"
        {
            Self::Backup
        } else if msg.starts_with("Source changed")
            || msg.starts_with("File changed")
            || msg.starts_with("VAR changed")
            || failure.target_changed == Some(true)
        {
            Self::Changed
        } else if Self::sharing_error(failure.os_code) {
            Self::Busy
        } else if failure.os_code == Some(ERROR_ACCESS_DENIED as i32)
            || msg.starts_with("File is in use or cannot be replaced.")
        {
            Self::Denied
        } else if msg.starts_with("Duplicate ZIP") || msg.starts_with("Duplicate normalized ZIP") {
            Self::Duplicate
        } else if msg.starts_with("Unsupported ZIP")
            || msg.starts_with("Encrypted or patched")
            || msg.starts_with("Multi-disk")
            || msg.starts_with("ZIP metadata exceeds")
            || msg.starts_with("Symbolic-link or redirected")
        {
            Self::Unsupported
        } else if msg.starts_with("Invalid VAR/ZIP")
            || msg.starts_with("ZIP end record")
            || msg.starts_with("ZIP central directory")
            || msg.starts_with("Invalid local ZIP")
            || msg.starts_with("ZIP size or CRC")
            || msg.starts_with("Local and central")
        {
            Self::Invalid
        } else {
            return None;
        })
    }

    fn status(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read-only",
            Self::Busy => "In use",
            Self::Denied | Self::UnknownIdentity => "No access",
            Self::Redirected | Self::Unsupported | Self::Duplicate => "Unsupported",
            Self::Invalid => "Invalid VAR",
            Self::Changed => "Changed",
            Self::Backup => "Check backup",
            Self::Check => "Check file",
        }
    }

    pub(in crate::app) fn hint(self, l: Language) -> &'static str {
        match self {
            Self::ReadOnly => l.pick(
                "Read-only. Calculation is available. Repacking skips this file unless automatic removal of read-only is enabled.",
                "읽기 전용 파일입니다. 계산은 가능합니다. ‘읽기 전용 자동 해제’를 켜지 않으면 재압축 시 건너뜁니다.",
            ),
            Self::Busy => l.pick(
                "The file was in use during the last check. Close the program using it and refresh.",
                "마지막 확인 시 다른 프로그램에서 사용 중이었습니다. 해당 프로그램을 닫고 새로 고치세요.",
            ),
            Self::Denied => l.pick(
                "Cannot open the file for replacement. Check access permissions and refresh.",
                "파일을 교체할 수 없습니다. 접근 권한을 확인한 뒤 새로 고치세요.",
            ),
            Self::UnknownIdentity => l.pick(
                "File information unavailable. Check the drive, file permissions and other programs, then refresh before selecting.",
                "파일 정보를 읽지 못했습니다. 드라이브 연결, 접근 권한과 사용 중인 프로그램을 확인하고 새로 고친 뒤 선택하세요.",
            ),
            Self::Redirected => l.pick(
                "Links and redirected files cannot be processed. Select a regular VAR file instead.",
                "링크나 리디렉션 파일은 처리할 수 없습니다. 실제 VAR 파일이 있는 폴더를 선택하세요.",
            ),
            Self::Invalid => l.pick(
                "The VAR structure could not be validated. Check that the download finished or obtain a clean copy.",
                "VAR 구조를 확인하지 못했습니다. 다운로드가 완료되었는지 확인하거나 정상 파일을 다시 받으세요.",
            ),
            Self::Duplicate => l.pick(
                "Duplicate filenames inside the VAR. To avoid losing entries, this package cannot be repacked.",
                "VAR 내부에 중복 파일명이 있습니다. 파일 누락을 방지하기 위해 재압축하지 않습니다.",
            ),
            Self::Unsupported => l.pick(
                "Unsupported package or compression format. Exclude this file and check Recent activity.",
                "지원하지 않는 패키지 또는 압축 형식입니다. 이 파일을 제외하고 ‘최근 활동’을 확인하세요.",
            ),
            Self::Changed => l.pick(
                "The file changed. Refresh and calculate again before repacking.",
                "파일이 변경되었습니다. 새로 고친 뒤 다시 계산하고 재압축하세요.",
            ),
            Self::Backup => l.pick(
                "Check the backup folder and the related backup's access permissions, then refresh.",
                "백업 폴더와 해당 백업의 접근 권한을 확인한 뒤 새로 고치세요.",
            ),
            Self::Check => l.pick(
                "The file did not pass the preflight check. Check the package and access permissions, then refresh.",
                "작업 전 검사를 통과하지 못했습니다. VAR 파일과 접근 권한을 확인하고 새로 고치세요.",
            ),
        }
    }
}

impl Record {
    pub fn has_identity(&self) -> bool {
        !matches!(
            self.issue,
            Some(FileIssue::UnknownIdentity | FileIssue::Redirected)
        )
    }

    pub fn can_calculate(&self) -> bool {
        self.has_identity()
    }

    pub fn display_status(&self) -> &str {
        match self.issue {
            Some(issue) if self.status != "Needs review" => issue.status(),
            _ => &self.status,
        }
    }

    pub fn issue_hint(&self, l: Language) -> Option<String> {
        let issue = self
            .issue
            .or_else(|| (self.status == "Changed").then_some(FileIssue::Changed));
        if let Some(issue) = issue {
            let message = issue.hint(l);
            return Some(
                if self.has_identity()
                    && self.status != "Not calculated"
                    && self.status != issue.status()
                {
                    format!("{}\n{message}", l.status(&self.status))
                } else {
                    message.to_owned()
                },
            );
        }
        (self.status == "Failed").then(|| {
            l.pick(
                "Operation failed. See Recent activity for details.",
                "작업에 실패했습니다. ‘최근 활동’에서 원인을 확인하세요.",
            )
            .to_owned()
        })
    }

    pub(super) fn clear_calculation_issue(&mut self) {
        if matches!(
            self.issue,
            Some(
                FileIssue::Changed
                    | FileIssue::Duplicate
                    | FileIssue::Invalid
                    | FileIssue::Unsupported
                    | FileIssue::Check
            )
        ) {
            self.issue = None;
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum VamNotice {
    Running,
    Unknown,
}

impl VamNotice {
    pub(super) fn from_detail(detail: &str) -> Option<Self> {
        if detail.starts_with("VaM.exe is running.") {
            Some(Self::Running)
        } else if detail.starts_with("Cannot verify whether VaM is running.") {
            Some(Self::Unknown)
        } else {
            None
        }
    }
}

impl Controller {
    pub fn vam_notice(&self) -> Option<&'static str> {
        Some(match self.vam_notice? {
            VamNotice::Running => self.language.pick(
                "VaM detected. Calculation is available. Close VaM before making changes, then refresh.",
                "VaM 실행 감지 · 계산은 가능합니다. 파일을 변경하려면 VaM을 종료한 뒤 새로 고치세요.",
            ),
            VamNotice::Unknown => self.language.pick(
                "Cannot check VaM. Calculation is available. Check permissions and refresh before making changes.",
                "VaM 실행 여부 확인 불가 · 계산은 가능합니다. 권한을 확인하고 새로 고치세요.",
            ),
        })
    }

    pub(super) fn observe_failure(&mut self, failure: &FailureContext) {
        if let Some(vam) = VamNotice::from_detail(&failure.detail) {
            self.vam_notice = Some(vam);
        } else if let Some(issue) = FileIssue::from_failure(failure)
            && let Some(name) = &failure.name
            && let Some(row) = self.records.get_mut(name)
            && row.has_identity()
        {
            row.issue = Some(issue);
            self.sort_pending |= self.sort_column == "status";
        }
    }
}
