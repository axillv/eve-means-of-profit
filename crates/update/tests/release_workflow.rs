//! The release workflow builds the program for Windows and Linux from a version tag.

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    /// The version the build jobs read from the check job's output.
    const VERSION: &str = "${{ needs.check.outputs.version }}";

    fn read(relative: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(relative);
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    fn workflow() -> String {
        read(".github/workflows/release.yml")
    }

    #[test]
    fn builds_only_on_a_version_tag() {
        let text = workflow();
        assert!(text.contains("on:\n  push:\n    tags:\n      - 'v*'"));
        let lower = text.to_lowercase();
        assert!(!lower.contains("pull_request"), "a pull request builds too");
        assert!(!lower.contains("prerelease"), "a prerelease field is set");
        assert!(!lower.contains("macos"), "a macOS build is set up");
    }

    #[test]
    fn names_the_programs_like_the_updater_does() {
        let text = workflow();
        let pinned = text.replace(VERSION, "0.1.0");
        assert!(
            pinned.contains("eve-means-of-profit-0.1.0-windows-x86_64.exe"),
            "no Windows program named for version 0.1.0"
        );
        assert!(
            pinned.contains("eve-means-of-profit-0.1.0-linux-x86_64.AppImage"),
            "no Linux program named for version 0.1.0"
        );
        let windows = format!("eve-means-of-profit-{VERSION}-windows-x86_64.exe");
        let linux = format!("eve-means-of-profit-{VERSION}-linux-x86_64.AppImage");
        assert!(
            text.contains(&windows) && text.contains(&linux),
            "the artifact names do not both take the version from the check job"
        );
    }

    #[test]
    fn stops_when_the_tag_does_not_match_the_crate_version() {
        let text = workflow();
        assert!(
            text.contains("${GITHUB_REF_NAME#v}"),
            "the tag version is not read"
        );
        assert!(
            text.contains("crates/app/Cargo.toml"),
            "the crate version is not read"
        );
        assert!(
            text.contains("exit 1"),
            "a mismatch does not stop the build"
        );
    }

    #[test]
    fn keeps_both_programs_as_artifacts() {
        let text = workflow();
        assert!(text.contains("name: eve-means-of-profit-windows-x86_64"));
        assert!(text.contains("name: eve-means-of-profit-linux-x86_64"));
        assert_eq!(
            text.matches("actions/upload-artifact@v4").count(),
            2,
            "not exactly two artifacts are uploaded"
        );
    }

    #[test]
    fn the_appimage_has_a_menu_entry_and_an_icon() {
        let pairs = [
            (
                "packaging/linux/eve-means-of-profit.desktop",
                "Exec=eve-means-of-profit",
            ),
            (
                "packaging/linux/eve-means-of-profit.desktop",
                "Icon=eve-means-of-profit",
            ),
            (
                "packaging/linux/eve-means-of-profit.desktop",
                "Type=Application",
            ),
            ("packaging/linux/eve-means-of-profit.svg", "MoP"),
        ];
        for (file, needle) in pairs {
            let text = read(file);
            assert!(text.contains(needle), "{file} does not contain {needle}");
        }
    }
}
