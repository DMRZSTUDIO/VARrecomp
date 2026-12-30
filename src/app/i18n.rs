//! Presentation language only. Persisted archive/status identifiers stay stable.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Korean,
}

impl Language {
    pub fn from_code(code: &str) -> Self {
        match code {
            "ko" => Self::Korean,
            _ => Self::English,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Korean => "ko",
        }
    }

    pub fn pick<'a>(self, en: &'a str, ko: &'a str) -> &'a str {
        match self {
            Self::English => en,
            Self::Korean => ko,
        }
    }

    pub fn status(self, code: &str) -> &str {
        if self == Self::English {
            return if code == "Stored" {
                "Uncompressed"
            } else {
                code
            };
        }
        match code {
            "Not calculated" => "미계산",
            "Calculated" => "계산 완료",
            "Stored" => "무압축",
            "Repacked" => "재압축 완료",
            "Restored" => "복구 완료",
            "Changed" => "외부 변경",
            "Interrupted" => "중단됨",
            "Needs review" => "확인 필요",
            "Failed" => "실패",
            "In use" => "사용 중",
            "Read-only" => "읽기 전용",
            "No access" => "접근 불가",
            "Unsupported" => "지원 불가",
            "Invalid VAR" => "구조 오류",
            "Check backup" => "백업 확인",
            "Check file" => "파일 확인",
            _ => code,
        }
    }

    pub fn job(self, code: &str) -> &str {
        if self == Self::English {
            return code;
        }
        match code {
            "Calculate" => "계산",
            "Repack" => "재압축",
            "Restore" => "복구",
            "Delete backups" => "백업 영구 삭제",
            "Operation" => "작업",
            _ => code,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_language_codes_are_accepted() {
        assert_eq!(Language::default(), Language::English);
        assert_eq!(Language::from_code("ko"), Language::Korean);
        for code in ["", "en", "KO", "ja", "unsupported"] {
            assert_eq!(Language::from_code(code), Language::English);
        }
    }

    #[test]
    fn unknown_identifiers_and_original_text_are_preserved() {
        assert_eq!(Language::Korean.status("Repacked"), "재압축 완료");
        assert_eq!(Language::English.status("Repacked"), "Repacked");
        assert_eq!(Language::Korean.status("future state"), "future state");
        assert_eq!(Language::Korean.job("Restore"), "복구");
        assert_eq!(Language::English.pick("English", "한국어"), "English");
    }
}
