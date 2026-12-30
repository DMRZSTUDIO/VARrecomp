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
            assert!(doc.starts_with("DMRZ Source-Available License 1.0"));
            assert!(doc.contains("VARrecomp") && doc.contains("DMRZ STUDIO"));
        }
    }
}
