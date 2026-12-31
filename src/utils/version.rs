use std::cmp::Ordering;

pub struct VersionDetector;

/// Whether `s` is a full commit id.
///
/// That is a SHA-1 object name as `git ls-remote` prints one, 40 lowercase hex
/// digits. This decides what the rules treat as
/// a commit, not how a checkout fetches `rev` (`UserRev` in nix-prefetch-git,
/// which, as nixpkgs' `clone_user_rev`, fetches lowercase hex of any length as
/// a commit).
#[must_use]
pub fn is_commit_hash(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A version tag's parts: `release-2.0-rc1+b5` is the prefix `release-`, the
/// release `2.0` and the pre-release `rc1`. A pre-release starts at the first
/// `-` before a letter; a number after `-` belongs to the release (`76-1`,
/// `2025-01-31`). Build metadata (after `+`) names no other version
/// (semver.org §10), so it is left out.
struct TagParts<'a> {
    prefix: &'a str,
    release: &'a str,
    pre_release: Option<&'a str>,
}

impl<'a> TagParts<'a> {
    fn of(tag: &'a str) -> Self {
        let (prefix, version) = VersionDetector::split_prefix(tag);
        let version = version.split_once('+').map_or(version, |(v, _)| v);
        let (release, pre_release) = version
            .match_indices('-')
            .map(|(hyphen, _)| (&version[..hyphen], &version[hyphen + 1..]))
            .find(|(_, rest)| rest.starts_with(|c: char| c.is_ascii_alphabetic()))
            .map_or((version, None), |(release, pre)| (release, Some(pre)));
        Self {
            prefix,
            release,
            pre_release,
        }
    }

    /// Whether the release has the form of `other`'s, after the same prefix:
    /// the same separators, with numbers and words in the same places.
    fn shaped_like(&self, other: &Self) -> bool {
        self.prefix == other.prefix
            && runs(self.release)
                .map(Run::shape)
                .eq(runs(other.release).map(Run::shape))
    }
}

impl VersionDetector {
    /// Whether `s` holds a version after its prefix, one that starts with a
    /// number no letter follows: `v1.0` and `release-2`, but not `main`,
    /// `2024a` or a commit hash.
    #[must_use]
    pub fn is_version(s: &str) -> bool {
        let mut runs = runs(Self::split_prefix(s).1);
        !is_commit_hash(s)
            && matches!(runs.next(), Some(Run::Number(_)))
            && !matches!(runs.next(), Some(Run::Word(_)))
    }

    /// Whether `a` and `b` have the same prefix and the same form
    /// (`2024a` and `2025b`).
    #[must_use]
    pub fn same_shape(a: &str, b: &str) -> bool {
        TagParts::of(a).shaped_like(&TagParts::of(b))
    }

    /// How `a` and `b` order as versions, whatever their prefixes: by their
    /// releases, then a pre-release before its release, then by their
    /// pre-releases. Numbers order by value (`rc9` before `rc10`) and before
    /// words, and words ignoring case (`beta2` before `RC1`).
    #[must_use]
    pub fn compare(a: &str, b: &str) -> Ordering {
        let (a, b) = (TagParts::of(a), TagParts::of(b));
        runs(a.release)
            .cmp(runs(b.release))
            .then_with(|| a.pre_release.is_none().cmp(&b.pre_release.is_none()))
            .then_with(|| {
                runs(a.pre_release.unwrap_or_default()).cmp(runs(b.pre_release.unwrap_or_default()))
            })
    }

    /// The newest of `versions` shaped like `current`, when it is newer than
    /// `current`. A pre-release counts only when `current` is one: a stable
    /// version follows releases, a pre-release whatever comes next.
    #[must_use]
    pub fn newer_matching<'a>(versions: &'a [&str], current: &str) -> Option<&'a str> {
        let current_parts = TagParts::of(current);
        versions
            .iter()
            .filter(|v| Self::is_version(v))
            .filter(|v| {
                let parts = TagParts::of(v);
                parts.shaped_like(&current_parts)
                    && (current_parts.pre_release.is_some() || parts.pre_release.is_none())
            })
            .max_by(|a, b| Self::compare(a, b))
            .filter(|latest| Self::compare(current, latest) == Ordering::Less)
            .copied()
    }

    /// `s` split before its version: the prefix (`v`, `release-`) and the
    /// rest. The version starts at the first number, unless that is part of a
    /// name (`log4j-2.17`): a letter comes before and after it, and the first
    /// number without a letter after it follows a separator.
    #[must_use]
    pub fn split_prefix(s: &str) -> (&str, &str) {
        let bytes = s.as_bytes();
        let is_digit = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
        let mut numbers = (0..s.len()).filter(|&i| is_digit(i) && (i == 0 || !is_digit(i - 1)));
        let Some(first) = numbers.next() else {
            return (s, "");
        };
        let no_letter_after = |&start: &usize| {
            !s[start..]
                .trim_start_matches(|c: char| c.is_ascii_digit())
                .starts_with(|c: char| c.is_ascii_alphabetic())
        };
        let after_name = std::iter::once(first)
            .chain(numbers)
            .find(no_letter_after)
            .filter(|&start| {
                first > 0
                    && bytes[first - 1].is_ascii_alphabetic()
                    && !bytes[start - 1].is_ascii_alphanumeric()
            });
        s.split_at(after_name.unwrap_or(first))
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
}

/// A run of characters of one kind, ordered as [`VersionDetector::compare`]
/// says.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Run {
    Separator(String),
    /// The length and the digits of a number without its leading zeros, so
    /// that a longer number is a larger one.
    Number((usize, String)),
    /// Letters, in lowercase.
    Word(String),
}

impl Run {
    /// What two runs in the same place of similar versions share: a separator
    /// itself, and the kind of a number or word.
    fn shape(self) -> Self {
        match self {
            Self::Separator(separator) => Self::Separator(separator),
            Self::Number(_) => Self::Number((0, String::new())),
            Self::Word(_) => Self::Word(String::new()),
        }
    }
}

/// `s` as its runs of digits, letters and separators.
fn runs(s: &str) -> impl Iterator<Item = Run> {
    let kind = |b: u8| (b.is_ascii_digit(), b.is_ascii_alphabetic());
    s.as_bytes()
        .chunk_by(move |&a, &b| kind(a) == kind(b))
        .map(move |run| {
            let text = String::from_utf8_lossy(run);
            match kind(run[0]) {
                (true, _) => {
                    let digits = text.trim_start_matches('0');
                    Run::Number((digits.len(), digits.to_string()))
                }
                (_, true) => Run::Word(text.to_ascii_lowercase()),
                _ => Run::Separator(text.into_owned()),
            }
        })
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
        assert_eq!(VersionDetector::split_prefix("log4j-2.17.0").0, "log4j-");
        assert_eq!(VersionDetector::split_prefix("p11kit-0.24").0, "p11kit-");
        for unclear in ["8s1.29.0", "8s1_29_0", "8s1.29.0-1"] {
            let tag = format!("k{unclear}");
            assert_eq!(VersionDetector::split_prefix(&tag), ("k", unclear));
        }
        assert_eq!(VersionDetector::split_prefix("2024a-1").0, "");
        assert_eq!(
            VersionDetector::split_prefix("release-2024a-1").0,
            "release-"
        );
        assert_eq!(VersionDetector::split_prefix("2024a"), ("", "2024a"));
        assert_eq!(VersionDetector::split_prefix("0f14e03").1, "0f14e03");
        assert_eq!(VersionDetector::split_prefix("nightly"), ("nightly", ""));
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
    fn a_word_after_a_hyphen_is_a_pre_release_older_than_its_release() {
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
        for pre_release in ["1.3-M2", "1.3-final", "1.3-lts", "1.3-arm64"] {
            assert_eq!(VersionDetector::newer_matching(&[pre_release], "1.2"), None);
        }
        assert_eq!(
            VersionDetector::newer_matching(&["pcre2-10.47", "pcre2-10.48-RC1"], "pcre2-10.46"),
            Some("pcre2-10.47")
        );
    }

    #[test]
    fn a_number_after_a_hyphen_belongs_to_the_release() {
        assert_eq!(
            VersionDetector::newer_matching(
                &["release-77-1", "release-78-rc", "release-78"],
                "release-76-1"
            ),
            Some("release-77-1")
        );
        assert_eq!(
            VersionDetector::newer_matching(&["2025-02-01"], "2025-01-31"),
            Some("2025-02-01")
        );
        assert_eq!(VersionDetector::newer_matching(&["1.2-2"], "1.2"), None);
    }

    #[test]
    fn a_number_with_leading_zeros_orders_by_its_value() {
        assert_eq!(
            VersionDetector::newer_matching(&["v9.2.0999", "v9.2.1638"], "v9.2.0899"),
            Some("v9.2.1638")
        );
    }

    #[test]
    fn words_in_the_same_place_order_by_the_numbers_before_them() {
        assert_eq!(
            VersionDetector::newer_matching(&["3.5b", "3.6a", "3.7"], "3.5a"),
            Some("3.6a")
        );
    }

    #[test]
    fn build_metadata_names_no_other_version() {
        assert_eq!(
            VersionDetector::newer_matching(&["v1.2.0+build-6"], "v1.2.0+build-5"),
            None
        );
        assert_eq!(
            VersionDetector::newer_matching(&["v1.2.1+build-1"], "v1.2.0+build-5"),
            Some("v1.2.1+build-1")
        );
    }

    #[test]
    fn a_version_moves_only_to_one_with_the_same_separators() {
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
        // Zero is a number like any other.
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

    #[test]
    fn test_is_commit_hash_valid() {
        assert!(is_commit_hash("4f56fd184ef6020626492a6f954a486d54f8b7ba"));
        assert!(is_commit_hash("0000000000000000000000000000000000000000"));
    }

    #[test]
    fn test_is_commit_hash_invalid() {
        assert!(!is_commit_hash("v1.0.0"));
        assert!(!is_commit_hash("main"));
        assert!(!is_commit_hash("short"));
        assert!(!is_commit_hash("4f56fd184ef6020626492a6f954a486d54f8b7ba0"));
        assert!(!is_commit_hash("4f56fd184ef6020626492a6f954a486d54f8b7b"));
        assert!(!is_commit_hash("4F56FD184EF6020626492A6F954A486D54F8B7BA"));
    }
}
