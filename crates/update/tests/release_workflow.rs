//! The release workflow builds the program for Windows, Linux and macOS from a version tag.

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
        assert!(
            pinned.contains("eve-means-of-profit-0.1.0-macos-arm64.zip"),
            "no macOS program named for version 0.1.0"
        );
        let windows = format!("eve-means-of-profit-{VERSION}-windows-x86_64.exe");
        let linux = format!("eve-means-of-profit-{VERSION}-linux-x86_64.AppImage");
        let macos = format!("eve-means-of-profit-{VERSION}-macos-arm64.zip");
        assert!(
            text.contains(&windows) && text.contains(&linux) && text.contains(&macos),
            "the artifact names do not all take the version from the check job"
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
    fn keeps_all_programs_as_artifacts() {
        let text = workflow();
        assert!(text.contains("name: eve-means-of-profit-windows-x86_64"));
        assert!(text.contains("name: eve-means-of-profit-linux-x86_64"));
        assert!(text.contains("name: eve-means-of-profit-macos-arm64"));
        assert_eq!(
            text.matches("actions/upload-artifact@v4").count(),
            3,
            "not exactly three artifacts are uploaded"
        );
    }

    #[test]
    fn publish_waits_for_every_platform() {
        let text = workflow();
        assert!(
            text.contains("needs: [check, windows, linux, macos]"),
            "publish does not need all three platform builds"
        );
    }

    #[test]
    fn the_macos_job_runs_on_apple_silicon_and_bundles_the_app() {
        let text = workflow();
        let (_, rest) = text
            .split_once("\n  macos:\n")
            .expect("there is no macOS job");
        let (job, _) = rest
            .split_once("\n  publish:\n")
            .expect("the macOS job does not end before publish");
        assert!(
            job.contains("runs-on: macos-15"),
            "the macOS job does not run on macos-15"
        );
        assert!(
            job.contains("packaging/macos/bundle.sh"),
            "the macOS job does not call bundle.sh"
        );
    }

    #[test]
    fn the_macos_app_bundle_declares_its_identity() {
        let text = read("packaging/macos/Info.plist");
        for (key, value) in [
            ("CFBundleExecutable", "<string>eve-means-of-profit</string>"),
            (
                "CFBundleIdentifier",
                "<string>io.github.axillv.eve-means-of-profit</string>",
            ),
            ("CFBundleIconFile", "<string>icon</string>"),
            ("CFBundleShortVersionString", "<string>@VERSION@</string>"),
        ] {
            let pair = format!("<key>{key}</key>\n\t{value}");
            assert!(
                text.contains(&pair),
                "Info.plist does not set {key} to its value"
            );
        }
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
            ("packaging/linux/eve-means-of-profit.svg", "<svg"),
        ];
        for (file, needle) in pairs {
            let text = read(file);
            assert!(text.contains(needle), "{file} does not contain {needle}");
        }
    }
}

#[cfg(test)]
mod signing {
    use mop_update::Version;
    use mop_update::verify::trusted_comment;

    fn signed_workflow_text() -> String {
        include_str!("../../../.github/workflows/release.yml").to_owned()
    }

    fn with_release_version(text: &str) -> String {
        text.replace("${{ needs.check.outputs.version }}", "0.1.0")
    }

    #[test]
    fn signing_uses_the_apps_trusted_comment() {
        let text = with_release_version(&signed_workflow_text());
        let v = Version::parse("0.1.0").unwrap();
        for file in [
            "eve-means-of-profit-0.1.0-windows-x86_64.exe",
            "eve-means-of-profit-0.1.0-linux-x86_64.AppImage",
            "eve-means-of-profit-0.1.0-macos-arm64.zip",
        ] {
            let expected = format!("-t \"{}\"", trusted_comment(v, file));
            assert!(
                text.contains(&expected),
                "the comment {expected} is not signed"
            );
        }
    }

    #[test]
    fn the_release_carries_all_signatures() {
        let text = with_release_version(&signed_workflow_text());
        assert!(
            text.contains("gh release create \"v0.1.0\""),
            "no release is created for v0.1.0"
        );
        assert!(
            text.contains("dist/eve-means-of-profit-0.1.0-windows-x86_64.exe.minisig"),
            "the Windows signature is not uploaded"
        );
        assert!(
            text.contains("dist/eve-means-of-profit-0.1.0-linux-x86_64.AppImage.minisig"),
            "the Linux signature is not uploaded"
        );
        assert!(
            text.contains("dist/eve-means-of-profit-0.1.0-macos-arm64.zip"),
            "the macOS zip is not uploaded"
        );
        assert!(
            text.contains("dist/eve-means-of-profit-0.1.0-macos-arm64.zip.minisig"),
            "the macOS signature is not uploaded"
        );
    }

    #[test]
    fn the_signing_key_comes_from_the_named_secret() {
        let text = with_release_version(&signed_workflow_text());
        assert!(
            text.contains("MINISIGN_SECRET_KEY: ${{ secrets.MINISIGN_SECRET_KEY }}"),
            "the signing key does not come from the named secret"
        );
    }

    #[test]
    fn the_signing_key_is_removed_in_the_signing_step() {
        let text = with_release_version(&signed_workflow_text());
        let (_, rest) = text
            .split_once("- name: Sign the release files")
            .expect("there is no signing step");
        let (step, _) = rest
            .split_once("\n      - ")
            .expect("the signing step does not end");
        assert!(
            step.contains("> \"$key\""),
            "the key is not written to a file"
        );
        assert!(
            step.contains("rm -f \"$key\""),
            "the key file is not removed"
        );
    }

    #[test]
    fn the_release_is_not_a_draft_or_prerelease() {
        let text = with_release_version(&signed_workflow_text());
        assert!(
            !text.contains("--prerelease"),
            "the release is a prerelease"
        );
        assert!(!text.contains("--draft"), "the release is a draft");
    }
}
