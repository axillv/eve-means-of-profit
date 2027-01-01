//! Checking a downloaded file against the release: its size and its signature.

use minisign_verify::{PublicKey, Signature};

use crate::{UpdateError, Version};

/// The release public key built into the app: the minisign public key the releases are signed with (key id 674336C40E2C9504).
pub const RELEASE_PUBLIC_KEY: Option<&str> =
    Some("RWQElSwOxDZDZ8PkyEdnhLEfWgejPJnoMvUKY3Hy/i0TgR7algJueIea");

/// The release public key, or `NoReleaseKey` when this copy has none built in.
pub fn release_key() -> Result<&'static str, UpdateError> {
    RELEASE_PUBLIC_KEY.ok_or(UpdateError::NoReleaseKey)
}

/// What the release says about the file this build wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expected<'a> {
    pub version: Version,
    pub file: &'a str,
    pub size: u64,
}

/// The trusted comment a release signs with for `version` and `file`.
pub fn trusted_comment(version: Version, file: &str) -> String {
    format!("eve-means-of-profit {version} {file}")
}

/// Checks a download's size and signature against the release.
///
/// The size is checked first, then the key, then the signature, then the trusted comment; the
/// first failure wins.
pub fn check_file(
    bytes: &[u8],
    signature: &str,
    public_key: &str,
    expected: &Expected<'_>,
) -> Result<(), UpdateError> {
    // A usize never exceeds u64 on the systems the app is built for.
    let got = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if got != expected.size {
        return Err(UpdateError::WrongSize {
            expected: expected.size,
            got,
        });
    }
    let key = PublicKey::from_base64(public_key).map_err(|_error| UpdateError::BadKey)?;
    let sig = Signature::decode(signature).map_err(|_error| UpdateError::BadSignature)?;
    key.verify(bytes, &sig, false)
        .map_err(|_error| UpdateError::BadSignature)?;
    let found = sig.trusted_comment();
    if found != trusted_comment(expected.version, expected.file) {
        return Err(UpdateError::WrongRelease(found.to_owned()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Expected, check_file, release_key, trusted_comment};
    use crate::{UpdateError, Version};

    const FILE: &str = "eve-means-of-profit-0.2.0-linux-x86_64.AppImage";
    const OLD_FILE: &str = "eve-means-of-profit-0.1.0-linux-x86_64.AppImage";
    const BYTES: &[u8] = b"new program";

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    fn expected(size: u64) -> Expected<'static> {
        Expected {
            version: version("0.2.0"),
            file: FILE,
            size,
        }
    }

    /// A fresh key pair in memory and a signature over `bytes` with `comment` as the trusted
    /// comment. Returns the public key (base64) and the signature text.
    fn signed(bytes: &[u8], comment: &str) -> (String, String) {
        let keypair = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let signature =
            minisign::sign(Some(&keypair.pk), &keypair.sk, bytes, Some(comment), None).unwrap();
        (keypair.pk.to_base64(), signature.into_string())
    }

    fn release_comment() -> String {
        trusted_comment(version("0.2.0"), FILE)
    }

    #[test]
    fn accepts_a_matching_release() {
        let (key, signature) = signed(BYTES, &release_comment());
        assert_eq!(check_file(BYTES, &signature, &key, &expected(11)), Ok(()));
    }

    #[test]
    #[expect(
        clippy::redundant_pattern_matching,
        reason = "the key decodes only if the constructor returns a key; the test lints reject is_ok"
    )]
    fn the_owners_release_key_is_built_in() {
        assert_eq!(
            release_key(),
            Ok("RWQElSwOxDZDZ8PkyEdnhLEfWgejPJnoMvUKY3Hy/i0TgR7algJueIea")
        );
        assert!(matches!(
            minisign_verify::PublicKey::from_base64(release_key().unwrap()),
            Ok(_)
        ));
    }

    #[test]
    fn the_built_in_key_refuses_a_file_signed_by_another_key() {
        let (_, signature) = signed(BYTES, &release_comment());
        assert_eq!(
            check_file(BYTES, &signature, release_key().unwrap(), &expected(11)),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn a_wrong_size_wins_over_a_bad_key() {
        let (key, signature) = signed(BYTES, &release_comment());
        assert_eq!(
            check_file(BYTES, &signature, &key, &expected(12)),
            Err(UpdateError::WrongSize {
                expected: 12,
                got: 11,
            })
        );
        assert_eq!(
            check_file(BYTES, &signature, "x", &expected(12)),
            Err(UpdateError::WrongSize {
                expected: 12,
                got: 11,
            })
        );
    }

    #[test]
    fn an_unreadable_key_is_refused() {
        let (_, signature) = signed(BYTES, &release_comment());
        assert_eq!(
            check_file(BYTES, &signature, "x", &expected(11)),
            Err(UpdateError::BadKey)
        );
    }

    #[test]
    fn an_unreadable_signature_is_refused() {
        let (key, _) = signed(BYTES, &release_comment());
        assert_eq!(
            check_file(BYTES, "x", &key, &expected(11)),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn changed_bytes_are_refused() {
        let (key, signature) = signed(BYTES, &release_comment());
        assert_eq!(
            check_file(b"new progran", &signature, &key, &expected(11)),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn another_keys_signature_is_refused() {
        let (_, signature) = signed(BYTES, &release_comment());
        let (other_key, _) = signed(BYTES, &release_comment());
        assert_eq!(
            check_file(BYTES, &signature, &other_key, &expected(11)),
            Err(UpdateError::BadSignature)
        );
    }

    #[test]
    fn an_older_release_is_refused() {
        let old_comment = trusted_comment(version("0.1.0"), OLD_FILE);
        let (key, signature) = signed(BYTES, &old_comment);
        assert_eq!(
            check_file(BYTES, &signature, &key, &expected(11)),
            Err(UpdateError::WrongRelease(old_comment))
        );
    }

    #[test]
    fn the_plain_archive_is_signed_under_its_own_name() {
        let file = "eve-means-of-profit-0.2.0-linux-x86_64.tar.gz";
        let comment = trusted_comment(version("0.2.0"), file);
        assert_eq!(
            comment,
            "eve-means-of-profit 0.2.0 eve-means-of-profit-0.2.0-linux-x86_64.tar.gz"
        );
        let (key, signature) = signed(BYTES, &comment);
        let expected = Expected {
            version: version("0.2.0"),
            file,
            size: 11,
        };
        assert_eq!(check_file(BYTES, &signature, &key, &expected), Ok(()));
    }

    #[test]
    fn wrong_size_display_names_both_counts() {
        let error = UpdateError::WrongSize {
            expected: 12,
            got: 11,
        };
        assert_eq!(
            error.to_string(),
            "the download is 11 bytes, the release says 12"
        );
    }
}
