//! Single, offline source for the changelog and the two license texts.
//! A null date is intentional until the actual publication day is chosen.
use serde::Deserialize;
use std::sync::OnceLock;

pub const LICENSE: &str = include_str!("../LICENSE");
pub const LICENSE_KO: &str = include_str!("../LICENSE.ko.md");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub version: String,
    pub date: Option<String>,
    pub title: Title,
    pub changes: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Title {
    pub en: String,
    pub ko: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub kind: Kind,
    pub en: String,
    pub ko: String,
}

#[derive(Deserialize, Copy, Clone)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Added,
    Improved,
    Fixed,
    Removed,
}

pub fn history() -> &'static [Release] {
    static HISTORY: OnceLock<Vec<Release>> = OnceLock::new();
    HISTORY.get_or_init(|| {
        serde_json::from_str(include_str!("../CHANGELOG.json")).expect("validated changelog")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_matches_the_build_and_is_bilingual_and_newest_first() {
        let entries = history();
        assert_eq!(entries[0].version, crate::DISPLAY_VERSION);
        let mut last = None;
        for (index, entry) in entries.iter().enumerate() {
            let v: [u32; 3] = entry
                .version
                .split('.')
                .map(|s| s.parse().unwrap())
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            assert!(last.is_none_or(|upper| v < upper));
            last = Some(v);
            if let Some(date) = &entry.date {
                assert_eq!(date.len(), 10);
                assert!(date.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }));
            } else {
                assert_eq!(
                    index, 0,
                    "set the previous release date before adding a version"
                );
            }
            assert!(!entry.title.en.trim().is_empty() && !entry.title.ko.trim().is_empty());
            assert!(!entry.changes.is_empty());
            for change in &entry.changes {
                assert!(!change.en.trim().is_empty() && !change.ko.trim().is_empty());
            }
        }
    }

    #[test]
    fn both_licenses_are_available_offline() {
        for doc in [LICENSE, LICENSE_KO] {
            assert_eq!(
                doc.lines().next(),
                Some("DMRZ Source-Available License 1.0")
            );
            assert!(doc.contains("VARrecomp") && doc.contains("DMRZ STUDIO"));
            assert!(doc.contains("https://github.com/DMRZSTUDIO/VARrecomp"));
            let sections: Vec<_> = doc
                .lines()
                .filter_map(|line| line.split_once(". ")?.0.parse::<u8>().ok())
                .collect();
            assert_eq!(sections, [1, 2, 3, 4, 5, 6, 7, 8]);
        }
    }

    #[test]
    fn both_licenses_cover_redistribution_and_official_integration() {
        for (en, ko) in [
            ("directly grant every recipient", "모든 수령인에게"),
            ("without prior approval", "사전 승인 없이"),
            ("further derivatives", "다시 제작한 파생 버전"),
            ("this exact license", "동일한 이용 조건"),
            ("complete corresponding source", "전체 소스 코드"),
            ("prior contributors", "이전 기여자"),
            ("as unofficial", "비공식판"),
            (
                "without separate approval or payment",
                "별도 승인이나 비용 지급 없이",
            ),
            ("Do not sell or rent", "판매·대여"),
            ("Voluntary donations", "자발적인 후원"),
            ("benchmark VAR packages", "벤치마크용 VAR 패키지"),
        ] {
            assert!(LICENSE.contains(en), "{en}");
            assert!(LICENSE_KO.contains(ko), "{ko}");
        }
        assert!(!LICENSE.contains("Do not distribute modified source"));
        assert!(!LICENSE_KO.contains("무료로도 배포할 수 없습니다"));
    }

    #[test]
    fn public_derivatives_require_a_fork_but_private_edits_and_mirrors_do_not() {
        for (en, ko) in [
            (
                "must be maintained in a public GitHub fork",
                "포크(Fork)하여 관리해야 합니다",
            ),
            (
                "another fork in its network",
                "해당 저장소에서 파생된 저장소",
            ),
            (
                "Private modifications and private use do not require a fork",
                "개인적인 수정 및 비공개 사용에는 이 의무가 적용되지 않습니다",
            ),
            ("outside GitHub", "GitHub 외부에서도"),
            ("link to the corresponding fork", "해당 포크의 링크"),
            ("exact source revision", "정확한 소스 버전"),
            (
                "do not need to create another fork",
                "새로 포크할 필요는 없습니다",
            ),
        ] {
            assert!(LICENSE.contains(en), "{en}");
            assert!(LICENSE_KO.contains(ko), "{ko}");
        }
    }
}
