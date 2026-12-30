use std::cmp::Ordering;

use versions::{Chunk, MChunk, Versioning};

pub struct VersionDetector;

/// The words that name a release after `-` in a general version: the
/// qualifiers Maven's `ComparableVersion` aliases to the release itself
/// (`ga`, `final`, `release`) and the one it orders right after it (`sp`,
/// a service pack). Maven orders a word it does not know after a release
/// too; here any word other than these is a pre-release, so that a stable
/// version never moves to a tag it cannot read (`-nightly`, `-arm64`).
const RELEASE_WORDS: &[&str] = &["ga", "final", "release", "sp"];

impl VersionDetector {
    #[must_use]
    pub fn is_version(s: &str) -> bool {
        Self::parse(s).is_some()
    }

    /// How `a` and `b` order as versions; a version is newer than anything
    /// that is none. A pre-release is older than its release: semver orders
    /// it so (semver.org §11), and the `versions` crate orders a general
    /// version's release part (`2.0-rc1`) after the bare version, as it
    /// would a package revision (`1.2-2`), so general versions are ordered
    /// here: in the crate's order, pre-releases first and release parts
    /// compared by [`release_order`] (`2.0-beta2` before `2.0-RC1`, `rc9`
    /// before `rc10`).
    #[must_use]
    pub fn compare(a: &str, b: &str) -> Ordering {
        match (Self::parse(a), Self::parse(b)) {
            (Some(Versioning::General(a)), Some(Versioning::General(b))) => a
                .epoch
                .unwrap_or(0)
                .cmp(&b.epoch.unwrap_or(0))
                .then_with(|| a.chunks.cmp(&b.chunks))
                .then_with(|| Self::general_prerelease(&b).cmp(&Self::general_prerelease(&a)))
                .then_with(|| {
                    let a = a.release.as_ref().map(release_order);
                    a.cmp(&b.release.as_ref().map(release_order))
                }),
            (Some(a), Some(b)) => a.cmp(&b),
            (Some(_), None) => Ordering::Greater,
            (None, Some(_)) => Ordering::Less,
            (None, None) => Ordering::Equal,
        }
    }

    /// The newest of `versions` shaped like `current` (same prefix and
    /// form), when it is newer than `current`. A pre-release counts only
    /// when `current` is one: a stable version follows releases, a
    /// pre-release whatever comes next.
    #[must_use]
    pub fn newer_matching<'a>(versions: &'a [&str], current: &str) -> Option<&'a str> {
        let follows_prereleases = Self::is_prerelease(current);
        versions
            .iter()
            .filter(|v| Self::look_similar(v, current))
            .filter(|v| follows_prereleases || !Self::is_prerelease(v))
            .max_by(|a, b| Self::compare(a, b))
            .filter(|latest| Self::compare(current, latest) == Ordering::Less)
            .copied()
    }

    /// Whether `s` is a pre-release: a semantic version with a pre-release
    /// part (`1.0.0-beta.2`, semver.org §9), or a general version whose
    /// release part is not a release (`2.0-rc1`, `2.0-nightly`). A complex
    /// version (`1.2_1`, `1.2~rc1`) has no part the crate splits out as a
    /// pre-release and counts as a release; it only ever moves to another
    /// complex version ([`Self::look_similar`]), so one answer for all of
    /// them lets it move to any newer one.
    fn is_prerelease(s: &str) -> bool {
        match Self::parse(s) {
            Some(Versioning::Ideal(semver)) => semver.pre_rel.is_some(),
            Some(Versioning::General(version)) => Self::general_prerelease(&version),
            Some(Versioning::Complex(_)) | None => false,
        }
    }

    /// Whether a general version's release part names a pre-release. The
    /// `versions` crate reads `-<part>` as a pre-release or a package
    /// revision alike, so its words decide: a release when it starts with a
    /// digit (a package revision, whatever follows: `2`, `2ubuntu1`,
    /// `2.1ubuntu1` on a Debian NMU), or when its first chunk is one of
    /// [`RELEASE_WORDS`] followed by nothing but digits and every later chunk
    /// is a number (`final`, `sp1`, `sp1.2`); a pre-release otherwise (`rc1`,
    /// `M2`, `lts`, `nightly`, `final-rc1`).
    fn general_prerelease(version: &versions::Version) -> bool {
        let Some(release) = &version.release else {
            return false;
        };
        let mut chunks = release.0.iter();
        let Some(Chunk::Alphanum(first)) = chunks.next() else {
            return false;
        };
        if first.starts_with(|c: char| c.is_ascii_digit()) {
            return false;
        }
        let (word, rest) = first.split_at(
            first
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(first.len()),
        );
        let names_a_release = RELEASE_WORDS.contains(&word.to_ascii_lowercase().as_str())
            && rest.bytes().all(|b| b.is_ascii_digit())
            && chunks.all(|chunk| matches!(chunk, Chunk::Numeric(_)));
        !names_a_release
    }

    fn look_similar(a: &str, b: &str) -> bool {
        if Self::split_prefix(a).0 != Self::split_prefix(b).0 {
            return false;
        }

        let Some(va) = Self::parse(a) else {
            return false;
        };
        let Some(vb) = Self::parse(b) else {
            return false;
        };

        match (&va, &vb) {
            (Versioning::Ideal(_), Versioning::Ideal(_)) => true,
            (Versioning::General(a_ver), Versioning::General(b_ver)) => {
                if a_ver.chunks.0.len() != b_ver.chunks.0.len() {
                    return false;
                }
                a_ver
                    .chunks
                    .0
                    .iter()
                    .zip(b_ver.chunks.0.iter())
                    .all(|(ac, bc)| std::mem::discriminant(ac) == std::mem::discriminant(bc))
            }
            (Versioning::Complex(a_mess), Versioning::Complex(b_mess)) => {
                Self::mess_shape_similar(a_mess, b_mess)
            }
            // Versions the crate reads as different kinds have different shapes.
            _ => false,
        }
    }

    /// Whether two complex versions have the same separators and, between
    /// them, the same kinds of chunks.
    fn mess_shape_similar(a: &versions::Mess, b: &versions::Mess) -> bool {
        let a: Vec<_> = mess_segments(a).collect();
        let b: Vec<_> = mess_segments(b).collect();
        a.len() == b.len()
            && a.iter().zip(&b).all(|((a_sep, a), (b_sep, b))| {
                a_sep == b_sep
                    && a.chunks.len() == b.chunks.len()
                    && a.chunks
                        .iter()
                        .zip(&b.chunks)
                        .all(|(ac, bc)| std::mem::discriminant(ac) == std::mem::discriminant(bc))
            })
    }

    /// `s` split before its first digit: the prefix (`v`, `release-`) and
    /// the version after it.
    #[must_use]
    pub fn split_prefix(s: &str) -> (&str, &str) {
        s.split_at(s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len()))
    }

    /// The ways a source writes the version tag `tag`, in the order they are
    /// looked for: the tag, the version after its prefix, and that version
    /// with `.` for `_` (`curl-8_5_0`, `8_5_0`, `8.5.0`).
    #[must_use]
    pub fn spellings(tag: &str) -> [String; 3] {
        let version = Self::split_prefix(tag).1;
        [
            tag.to_string(),
            version.to_string(),
            version.replace('_', "."),
        ]
    }

    fn parse(s: &str) -> Option<Versioning> {
        Versioning::new(Self::split_prefix(s).1).filter(|v| match v {
            Versioning::Ideal(_) => true,
            Versioning::General(version) => version
                .chunks
                .0
                .iter()
                .any(|chunk| matches!(chunk, Chunk::Numeric(_))),
            Versioning::Complex(version) => Self::mess_has_numerics(version),
        })
    }

    fn mess_has_numerics(mess: &versions::Mess) -> bool {
        mess_segments(mess).any(|(_, segment)| {
            segment
                .chunks
                .iter()
                .any(|chunk| matches!(chunk, MChunk::Digits(_, _) | MChunk::Rev(_, _)))
        })
    }
}

/// A complex version's segments in order, each with the separator before
/// it (none before the first).
fn mess_segments(
    mess: &versions::Mess,
) -> impl Iterator<Item = (Option<&versions::Sep>, &versions::Mess)> {
    std::iter::successors(Some((None, mess)), |(_, segment)| {
        segment
            .next
            .as_ref()
            .map(|(sep, next)| (Some(sep), next.as_ref()))
    })
}

/// One run of a release part's chunk, as [`release_order`] compares it.
#[derive(PartialEq, Eq)]
enum ReleaseRun {
    /// Digits without leading zeros ([`ReleaseRun::number`]).
    Number(Vec<u8>),
    /// Anything else, lowercased.
    Text(Vec<u8>),
}

impl ReleaseRun {
    /// The run of `digits`, its leading zeros dropped so that equal numbers
    /// are equal runs and a longer run is a larger number.
    fn number(digits: &[u8]) -> Self {
        Self::Number(digits.iter().copied().skip_while(|&d| d == b'0').collect())
    }
}

impl Ord for ReleaseRun {
    /// Numbers by value (a longer run of digits is a larger number), words
    /// by their bytes, and a number before a word.
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Number(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Number(_)) => Ordering::Greater,
        }
    }
}

impl PartialOrd for ReleaseRun {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A general version's release part as the runs its order is decided by:
/// each chunk split where digits start or end, numbers compared as numbers
/// (`rc9` before `rc10`) and words ignoring case (`beta2` before `RC1`).
/// This is the tool's own order, not the `versions` crate's, which puts a
/// numeric chunk before any alphanumeric one: here `1.2-2ubuntu1` comes
/// before `1.2-3`, as 2 is less than 3.
fn release_order(release: &versions::Release) -> Vec<Vec<ReleaseRun>> {
    release
        .0
        .iter()
        .map(|chunk| match chunk {
            Chunk::Numeric(n) => vec![ReleaseRun::number(n.to_string().as_bytes())],
            Chunk::Alphanum(s) => release_runs(s),
        })
        .collect()
}

fn release_runs(chunk: &str) -> Vec<ReleaseRun> {
    chunk
        .as_bytes()
        .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit())
        .map(|run| {
            if run[0].is_ascii_digit() {
                ReleaseRun::number(run)
            } else {
                ReleaseRun::Text(run.to_ascii_lowercase())
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn test_is_version() {
        assert!(VersionDetector::is_version("v1.0.0"));
        assert!(VersionDetector::is_version("1.0.0"));
        assert!(VersionDetector::is_version("0.1.0-beta"));
        assert!(VersionDetector::is_version("140.0"));
        assert!(VersionDetector::is_version("v140.0"));
        assert!(VersionDetector::is_version("100"));

        assert!(!VersionDetector::is_version("main"));
        assert!(!VersionDetector::is_version("master"));
        assert!(!VersionDetector::is_version(
            "0f14e030b3a9391e761c03ce3c260730a78a4db6"
        ));

        assert!(VersionDetector::is_version("25.01"));
        assert!(VersionDetector::is_version("2025.01"));
        assert!(VersionDetector::is_version("2025.01.01"));
        assert!(VersionDetector::is_version("2025.01.01.123456"));

        assert!(VersionDetector::is_version("1.2.3.4"));
    }

    #[test]
    fn test_compare() {
        assert_eq!(VersionDetector::compare("v1.0.0", "v2.0.0"), Ordering::Less);
        assert_eq!(
            VersionDetector::compare("v2.0.0", "v1.0.0"),
            Ordering::Greater
        );
        assert_eq!(
            VersionDetector::compare("v1.0.0", "v1.0.0"),
            Ordering::Equal
        );
        assert_eq!(VersionDetector::compare("v1.0.0", "v1.0.1"), Ordering::Less);
        assert_eq!(VersionDetector::compare("140.0", "141.0"), Ordering::Less);
        assert_eq!(VersionDetector::compare("100", "200"), Ordering::Less);
        assert_eq!(VersionDetector::compare("2.41", "2.6"), Ordering::Greater);
    }

    #[test]
    fn test_prefix() {
        assert_eq!(VersionDetector::split_prefix("v1.0.0").0, "v");
        assert_eq!(VersionDetector::split_prefix("V2.0").0, "V");
        assert_eq!(VersionDetector::split_prefix("1.0.0").0, "");
        assert_eq!(VersionDetector::split_prefix("140.0").0, "");
        assert_eq!(VersionDetector::split_prefix("release-1.0.0").0, "release-");
        assert_eq!(VersionDetector::split_prefix("rc-2.0-beta").0, "rc-");
    }

    #[test]
    fn newer_matching_keeps_the_prefix_and_shape() {
        let versions: Vec<&str> = vec!["v1.0.0", "v2.6", "2.6", "v1.5.0"];
        assert_eq!(
            VersionDetector::newer_matching(&versions, "v2.1"),
            Some("v2.6")
        );
        assert_eq!(
            VersionDetector::newer_matching(&versions, "2.1"),
            Some("2.6")
        );

        let versions: Vec<&str> = vec!["v1.0.0", "v2.0.0", "v1.5.0"];
        assert_eq!(
            VersionDetector::newer_matching(&versions, "v1.0.0"),
            Some("v2.0.0")
        );

        let versions: Vec<&str> = vec!["1.0.0", "2.0.0", "1.5.0"];
        assert_eq!(
            VersionDetector::newer_matching(&versions, "1.0.0"),
            Some("2.0.0")
        );

        let versions: Vec<&str> = vec!["release-1.0.0", "release-2.0.0", "v3.0.0"];
        assert_eq!(
            VersionDetector::newer_matching(&versions, "release-1.0.0"),
            Some("release-2.0.0")
        );
    }

    #[test]
    fn test_look_similar_same_prefix() {
        assert!(VersionDetector::look_similar("v1.0.0", "v2.0.0"));
        assert!(VersionDetector::look_similar("v1.0", "v2.0"));
        assert!(VersionDetector::look_similar("1.0.0", "2.0.0"));
        assert!(VersionDetector::look_similar(
            "release-1.0.0",
            "release-2.0.0"
        ));
    }

    #[test]
    fn test_look_similar_different_prefix() {
        assert!(!VersionDetector::look_similar("v1.0.0", "2.0.0"));
        assert!(!VersionDetector::look_similar("v1.0.0", "release-2.0.0"));
        assert!(!VersionDetector::look_similar("1.0.0", "v2.0.0"));
    }

    #[test]
    fn a_stable_version_skips_prereleases_and_a_prerelease_takes_any_newer() {
        let tags = ["v1.0.0", "v1.1.0", "v2.0.0-alpha", "v2.0.0-rc.1"];
        assert_eq!(
            VersionDetector::newer_matching(&tags, "v1.0.0"),
            Some("v1.1.0")
        );
        assert_eq!(
            VersionDetector::newer_matching(&tags, "v2.0.0-alpha"),
            Some("v2.0.0-rc.1")
        );
        let released = ["v2.0.0-rc.1", "v2.0.0"];
        assert_eq!(
            VersionDetector::newer_matching(&released, "v2.0.0-alpha"),
            Some("v2.0.0")
        );
    }

    #[test]
    fn a_general_version_with_a_word_release_is_a_prerelease_older_than_its_release() {
        assert_eq!(
            VersionDetector::newer_matching(&["v1.1", "v2.0-rc1"], "v1.0"),
            Some("v1.1")
        );
        assert_eq!(
            VersionDetector::newer_matching(&["1.2.3.5", "1.2.4.0-rc1"], "1.2.3.4"),
            Some("1.2.3.5")
        );
        assert_eq!(
            VersionDetector::newer_matching(&["v2.0-rc2", "v2.0"], "v2.0-rc1"),
            Some("v2.0")
        );
        assert_eq!(
            VersionDetector::compare("v2.0-rc1", "v2.0"),
            std::cmp::Ordering::Less
        );
        // A numeric release part is a package revision, newer than the bare
        // version.
        assert_eq!(
            VersionDetector::newer_matching(&["1.2-2"], "1.2"),
            Some("1.2-2")
        );
        // Only a digit-led part or a release word makes a release; any
        // other word is a pre-release.
        for release in [
            "1.3-2ubuntu1",
            "1.3-1.1",
            "1.3-2.1ubuntu1",
            "1.3-1.1build1",
            "1.3-final",
            "1.3-GA",
            "1.3-sp1",
            "1.3-sp1.2",
        ] {
            assert_eq!(
                VersionDetector::newer_matching(&[release], "1.2"),
                Some(release)
            );
        }
        for prerelease in [
            "1.3-M2",
            "1.3-preview1",
            "1.3-SNAPSHOT",
            "1.3-dev",
            "1.3-lts",
            "1.3-nightly",
            "1.3-p1",
            "1.3-release-candidate-1",
            "1.3-final-rc1",
            "1.3-RELEASE-rc1",
            "1.3-release.rc1",
        ] {
            assert_eq!(VersionDetector::newer_matching(&[prerelease], "1.2"), None);
        }
        assert_eq!(
            VersionDetector::newer_matching(&["v1.3-arm64", "v1.3"], "v1.2"),
            Some("v1.3")
        );
    }

    #[test]
    fn a_complex_version_moves_only_to_one_with_the_same_separators() {
        assert_eq!(VersionDetector::newer_matching(&["1.3~1"], "1.2_1"), None);
        assert_eq!(
            VersionDetector::newer_matching(&["1.3~1", "1.3_1"], "1.2_1"),
            Some("1.3_1")
        );
    }

    #[test]
    fn an_ubuntu_revision_never_moves_back_to_its_debian_base() {
        assert_eq!(
            VersionDetector::newer_matching(
                &["import/1.3-2", "import/1.3-2.1ubuntu1"],
                "import/1.3-2.1ubuntu1"
            ),
            None
        );
    }

    #[test]
    fn a_release_part_orders_by_its_leading_number_first() {
        assert_eq!(
            VersionDetector::compare("1.2-2ubuntu1", "1.2-3"),
            std::cmp::Ordering::Less
        );
        // Zero is a number like any other, in a numeric chunk or not.
        assert_eq!(
            VersionDetector::compare("1.2-0a", "1.2-0"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            VersionDetector::compare("1.2-1.0a", "1.2-1.0"),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn prerelease_numbers_order_as_numbers() {
        assert_eq!(
            VersionDetector::newer_matching(&["2.0-rc9", "2.0-rc10"], "2.0-rc8"),
            Some("2.0-rc10")
        );
        assert_eq!(
            VersionDetector::newer_matching(&["2.0-rc10"], "2.0-rc9"),
            Some("2.0-rc10")
        );
        assert_eq!(
            VersionDetector::newer_matching(&["2.0-rc010"], "2.0-rc10"),
            None
        );
    }

    #[test]
    fn prereleases_order_the_same_in_any_case() {
        assert_eq!(
            VersionDetector::newer_matching(&["2.0-RC1", "2.0-beta2"], "2.0-alpha1"),
            Some("2.0-RC1")
        );
    }

    #[test]
    fn nothing_newer_than_the_current_version_is_offered() {
        assert_eq!(
            VersionDetector::newer_matching(&["v1.0.0", "v0.9.0"], "v1.0.0"),
            None
        );
    }

    #[test]
    fn a_version_with_another_number_of_parts_is_not_offered() {
        assert_eq!(VersionDetector::newer_matching(&["1.0.0.1"], "1.0"), None);
    }

    #[test]
    fn prereleases_and_prefixed_numbers_are_versions() {
        assert!(VersionDetector::is_version("1.0.0-beta.1"));
        assert!(VersionDetector::is_version("rc-2"));
    }
}
