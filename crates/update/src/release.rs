//! Reading GitHub's answer about the newest release, and the file names it carries.

use serde_json::Value;

use crate::{UpdateError, Version};

/// One downloadable file of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub url: String,
}

/// The newest release as GitHub describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub notes: String,
    pub assets: Vec<Asset>,
}

/// The build this computer runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    LinuxAppImage,
    /// The plain Linux program, shipped in a `.tar.gz`.
    LinuxPlain,
    MacApp,
}

impl Platform {
    /// The platform of the running program, or `None` where updates are not built.
    pub fn current() -> Option<Platform> {
        if cfg!(target_os = "windows") && cfg!(target_arch = "x86_64") {
            Some(Platform::Windows)
        } else if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
            Some(Platform::LinuxAppImage)
        } else if cfg!(target_os = "macos") && cfg!(target_arch = "aarch64") {
            Some(Platform::MacApp)
        } else {
            None
        }
    }
}

/// Reads the fields of GitHub's `GET /releases/latest` answer.
pub fn read_release(json: &str) -> Result<Release, UpdateError> {
    let root: Value = serde_json::from_str(json)
        .map_err(|_error| UpdateError::BadRelease("not JSON".to_owned()))?;
    let tag = root
        .get("tag_name")
        .and_then(Value::as_str)
        .ok_or_else(|| UpdateError::BadRelease("no tag_name".to_owned()))?;
    if is_true(&root, "draft") || is_true(&root, "prerelease") {
        return Err(UpdateError::BadRelease("a draft or pre-release".to_owned()));
    }
    let version = Version::parse(tag)?;
    let notes = root
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let list = root
        .get("assets")
        .and_then(Value::as_array)
        .ok_or_else(|| UpdateError::BadRelease("no assets list".to_owned()))?;
    let mut assets = Vec::with_capacity(list.len());
    for (i, item) in list.iter().enumerate() {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| UpdateError::BadRelease(format!("asset {i} has no name")))?;
        let size = item
            .get("size")
            .and_then(Value::as_u64)
            .ok_or_else(|| UpdateError::BadRelease(format!("asset {i} has no size")))?;
        let url = item
            .get("browser_download_url")
            .and_then(Value::as_str)
            .ok_or_else(|| UpdateError::BadRelease(format!("asset {i} has no download address")))?;
        assets.push(Asset {
            name: name.to_owned(),
            size,
            url: url.to_owned(),
        });
    }
    Ok(Release {
        version,
        notes,
        assets,
    })
}

fn is_true(root: &Value, field: &str) -> bool {
    root.get(field).and_then(Value::as_bool) == Some(true)
}

/// The program file's name for a release of this platform.
pub fn program_name(version: Version, platform: Platform) -> String {
    let suffix = match platform {
        Platform::Windows => "windows-x86_64.exe",
        Platform::LinuxAppImage => "linux-x86_64.AppImage",
        Platform::LinuxPlain => return format!("{}.tar.gz", plain_folder(version)),
        Platform::MacApp => "macos-arm64.zip",
    };
    format!("eve-means-of-profit-{version}-{suffix}")
}

/// The plain Linux archive's name without `.tar.gz`, which is also the folder inside it.
pub(crate) fn plain_folder(version: Version) -> String {
    format!("eve-means-of-profit-{version}-linux-x86_64")
}

/// The signature file's name for a program file.
pub fn signature_name(program: &str) -> String {
    format!("{program}.minisig")
}

impl Release {
    /// The program and its signature for `platform`, or which name is missing.
    pub fn files_for(&self, platform: Platform) -> Result<(&Asset, &Asset), UpdateError> {
        let program = program_name(self.version, platform);
        let signature = signature_name(&program);
        let program_asset = self
            .asset(&program)
            .ok_or_else(|| UpdateError::NoFile(program.clone()))?;
        let signature_asset = self
            .asset(&signature)
            .ok_or_else(|| UpdateError::NoFile(signature.clone()))?;
        Ok((program_asset, signature_asset))
    }

    fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::{Asset, Platform, Release, program_name, read_release, signature_name};
    use crate::{UpdateError, Version};

    const ANSWER: &str = r#"{"tag_name":"v0.2.0","body":"Faster Today page.","draft":false,"prerelease":false,"assets":[{"name":"eve-means-of-profit-0.2.0-linux-x86_64.AppImage","size":48234496,"browser_download_url":"https://example.invalid/a"},{"name":"eve-means-of-profit-0.2.0-linux-x86_64.AppImage.minisig","size":331,"browser_download_url":"https://example.invalid/a.minisig"},{"name":"eve-means-of-profit-0.2.0-windows-x86_64.exe","size":31457280,"browser_download_url":"https://example.invalid/w"}]}"#;

    fn release(json: &str) -> Release {
        read_release(json).unwrap()
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn reads_the_version_notes_and_assets() {
        let release = release(ANSWER);
        assert_eq!(release.version, version("0.2.0"));
        assert_eq!(release.notes, "Faster Today page.");
        assert_eq!(release.assets.len(), 3);
        assert_eq!(
            release.assets.first(),
            Some(&Asset {
                name: "eve-means-of-profit-0.2.0-linux-x86_64.AppImage".to_owned(),
                size: 48_234_496,
                url: "https://example.invalid/a".to_owned(),
            })
        );
    }

    #[test]
    fn finds_the_files_for_each_platform() {
        let release = release(ANSWER);
        let (program, signature) = release.files_for(Platform::LinuxAppImage).unwrap();
        assert_eq!(program.size, 48_234_496);
        assert_eq!(signature.size, 331);
        assert_eq!(
            release.files_for(Platform::Windows),
            Err(UpdateError::NoFile(
                "eve-means-of-profit-0.2.0-windows-x86_64.exe.minisig".to_owned()
            ))
        );
    }

    #[test]
    fn a_missing_program_is_named_first() {
        let release = Release {
            version: version("0.2.0"),
            notes: String::new(),
            assets: Vec::new(),
        };
        assert_eq!(
            release.files_for(Platform::Windows),
            Err(UpdateError::NoFile(
                "eve-means-of-profit-0.2.0-windows-x86_64.exe".to_owned()
            ))
        );
    }

    #[test]
    fn a_null_body_gives_empty_notes() {
        let json = r#"{"tag_name":"v0.2.0","body":null,"assets":[]}"#;
        assert_eq!(release(json).notes, "");
        let missing = r#"{"tag_name":"v0.2.0","assets":[]}"#;
        assert_eq!(release(missing).notes, "");
    }

    #[test]
    fn a_missing_draft_or_prerelease_counts_as_false() {
        let json = r#"{"tag_name":"v0.2.0","assets":[]}"#;
        assert_eq!(release(json).version, version("0.2.0"));
    }

    #[test]
    fn a_bad_version_comes_through_as_is() {
        let json = r#"{"tag_name":"v0.2","assets":[]}"#;
        assert_eq!(
            read_release(json),
            Err(UpdateError::BadVersion("v0.2".to_owned()))
        );
    }

    #[test]
    fn a_prerelease_is_refused() {
        let json = r#"{"tag_name":"v0.2.0","prerelease":true,"assets":[]}"#;
        assert_eq!(
            read_release(json),
            Err(UpdateError::BadRelease("a draft or pre-release".to_owned()))
        );
        let draft = r#"{"tag_name":"v0.2.0","draft":true,"assets":[]}"#;
        assert_eq!(
            read_release(draft),
            Err(UpdateError::BadRelease("a draft or pre-release".to_owned()))
        );
    }

    #[test]
    fn an_asset_with_a_negative_size_is_refused() {
        let json = r#"{"tag_name":"v0.2.0","assets":[{"name":"a","size":1,"browser_download_url":"u"},{"name":"b","size":-1,"browser_download_url":"u"}]}"#;
        assert_eq!(
            read_release(json),
            Err(UpdateError::BadRelease("asset 1 has no size".to_owned()))
        );
    }

    #[test]
    fn bad_assets_and_lists_are_named_by_index() {
        assert_eq!(
            read_release(r#"[1]"#),
            Err(UpdateError::BadRelease("no tag_name".to_owned()))
        );
        assert_eq!(
            read_release(r#"{"tag_name":"v0.2.0"}"#),
            Err(UpdateError::BadRelease("no assets list".to_owned()))
        );
        assert_eq!(
            read_release(r#"{"tag_name":"v0.2.0","assets":{}}"#),
            Err(UpdateError::BadRelease("no assets list".to_owned()))
        );
        assert_eq!(
            read_release(
                r#"{"tag_name":"v0.2.0","assets":[{"size":1,"browser_download_url":"u"}]}"#
            ),
            Err(UpdateError::BadRelease("asset 0 has no name".to_owned()))
        );
        assert_eq!(
            read_release(r#"{"tag_name":"v0.2.0","assets":[{"name":"a","size":1}]}"#),
            Err(UpdateError::BadRelease(
                "asset 0 has no download address".to_owned()
            ))
        );
    }

    #[test]
    fn broken_json_is_not_json() {
        assert_eq!(
            read_release("{"),
            Err(UpdateError::BadRelease("not JSON".to_owned()))
        );
    }

    #[test]
    fn names_follow_the_platform() {
        let v = version("0.10.0");
        assert_eq!(
            program_name(v, Platform::Windows),
            "eve-means-of-profit-0.10.0-windows-x86_64.exe"
        );
        assert_eq!(
            program_name(v, Platform::LinuxAppImage),
            "eve-means-of-profit-0.10.0-linux-x86_64.AppImage"
        );
        assert_eq!(
            program_name(v, Platform::LinuxPlain),
            "eve-means-of-profit-0.10.0-linux-x86_64.tar.gz"
        );
        assert_eq!(
            program_name(v, Platform::MacApp),
            "eve-means-of-profit-0.10.0-macos-arm64.zip"
        );
        assert_eq!(
            signature_name("eve-means-of-profit-0.10.0-windows-x86_64.exe"),
            "eve-means-of-profit-0.10.0-windows-x86_64.exe.minisig"
        );
    }

    #[test]
    fn the_error_texts_are_the_promised_ones() {
        assert_eq!(
            UpdateError::NoFile("x".to_owned()).to_string(),
            "the release has no file x"
        );
        assert_eq!(
            UpdateError::BadRelease("nope".to_owned()).to_string(),
            "GitHub's release answer is unreadable: nope"
        );
    }

    #[test]
    fn current_is_a_known_platform_on_this_build() {
        let current = Platform::current();
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert_eq!(current, Some(Platform::LinuxAppImage));
        } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            assert_eq!(current, Some(Platform::Windows));
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            assert_eq!(current, Some(Platform::MacApp));
        } else {
            assert_eq!(current, None);
        }
    }
}
