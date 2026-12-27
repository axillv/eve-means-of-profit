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

/// Nothing is published unless the checks pass, and nothing unchecked goes into a release.
#[cfg(test)]
mod gates {
    const RELEASE: &str = include_str!("../../../.github/workflows/release.yml");
    const CHECKS: &str = include_str!("../../../.github/workflows/checks.yml");
    const LIBRARIES: &str = include_str!("../../../.github/workflows/libraries.yml");
    const FINISHED: &str = include_str!("../../../.github/workflows/publish-finished.yml");

    /// The lines of one job, without comments.
    fn job(text: &str, name: &str) -> Option<String> {
        let start = format!("  {name}:");
        let lines: Vec<&str> = text
            .lines()
            .skip_while(|line| *line != "jobs:")
            .skip_while(|line| *line != start)
            .skip(1)
            .take_while(|line| line.is_empty() || line.starts_with("   "))
            .filter(|line| !line.trim_start().starts_with('#'))
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// The value of a job's own `key: value` line, not one of its steps'.
    fn setting<'a>(job: &'a str, key: &str) -> Option<&'a str> {
        job.lines()
            .find_map(|line| {
                line.strip_prefix("    ")?
                    .strip_prefix(key)?
                    .strip_prefix(':')
            })
            .map(str::trim)
    }

    /// Why this release file could publish without passing checks, if it could.
    fn publish_gap(release: &str) -> Option<String> {
        let Some(publish) = job(release, "publish") else {
            return Some("there is no publish job".to_owned());
        };
        let needs: Vec<&str> = setting(&publish, "needs")
            .unwrap_or_default()
            .trim_matches(['[', ']'])
            .split(',')
            .map(str::trim)
            .collect();
        for name in [
            "check",
            "system-checks",
            "libraries",
            "windows",
            "linux",
            "macos",
        ] {
            if !needs.contains(&name) {
                return Some(format!("publish does not wait for {name}"));
            }
            let Some(needed) = job(release, name) else {
                return Some(format!("there is no {name} job"));
            };
            if needed.contains("continue-on-error") {
                return Some(format!("{name} may fail and still count as passed"));
            }
        }
        for only_here in [
            "gh release create",
            "contents: write",
            "secrets.MINISIGN_SECRET_KEY",
        ] {
            if !publish.contains(only_here) || release.matches(only_here).count() != 1 {
                return Some(format!("{only_here} is not in the publish job alone"));
            }
        }
        if release.contains("write-all") {
            return Some("every job may publish".to_owned());
        }
        if setting(&publish, "if").is_some() {
            return Some("publish has a condition, so it can run after a failure".to_owned());
        }
        for (name, file) in [("system-checks", "checks"), ("libraries", "libraries")] {
            let called = job(release, name).unwrap_or_default();
            let expected = format!("./.github/workflows/{file}.yml");
            if setting(&called, "uses") != Some(expected.as_str()) {
                return Some(format!("{name} does not run {file}.yml"));
            }
        }
        None
    }

    #[test]
    fn publish_waits_for_the_checks_and_every_build() {
        assert_eq!(publish_gap(RELEASE), None);
    }

    #[test]
    fn a_release_file_that_skips_the_checks_is_caught() {
        let needs = "needs: [check, system-checks, libraries, windows, linux, macos]";
        let checks = "uses: ./.github/workflows/checks.yml";
        for (from, to, gap) in [
            (
                needs,
                "needs: [check, libraries, windows, linux, macos]",
                "publish does not wait for system-checks",
            ),
            (
                needs,
                "needs: [check, system-checks, windows, linux, macos]",
                "publish does not wait for libraries",
            ),
            (
                needs,
                "needs: [check, system-checks, libraries, windows, linux, macos]\n    if: ${{ always() }}",
                "publish has a condition, so it can run after a failure",
            ),
            (
                checks,
                "uses: ./.github/workflows/other.yml",
                "system-checks does not run checks.yml",
            ),
            (
                "  publish:\n",
                "  early:\n    needs: [check, linux]\n    steps:\n      - run: gh release create \"v1\"\n\n  publish:\n",
                "gh release create is not in the publish job alone",
            ),
            (
                "  publish:\n",
                "  early:\n    permissions:\n      contents: write\n\n  publish:\n",
                "contents: write is not in the publish job alone",
            ),
            (
                "\njobs:\n",
                "\npermissions: write-all\n\njobs:\n",
                "every job may publish",
            ),
            (
                "  system-checks:\n",
                "  # system-checks:\n",
                "there is no system-checks job",
            ),
        ] {
            assert!(RELEASE.contains(from), "the release file has no {from}");
            let changed = RELEASE.replacen(from, to, 1);
            assert_eq!(publish_gap(&changed).as_deref(), Some(gap));
        }
    }

    /// Why a program could be published without having been started, if it could.
    fn start_gap(release: &str) -> Option<String> {
        const VERSION: &str = "${{ needs.check.outputs.version }}";
        for (name, script, program, body) in [
            (
                "windows",
                "./.github/start-check.ps1",
                format!("\"eve-means-of-profit-{VERSION}-windows-x86_64.exe\""),
                r#"        timeout-minutes: 5
        shell: pwsh
        run: COMMAND"#,
            ),
            (
                "linux",
                ".github/start-check.sh",
                format!("\"./eve-means-of-profit-{VERSION}-linux-x86_64.AppImage\""),
                r#"        timeout-minutes: 5
        shell: bash
        env:
          APPIMAGE_EXTRACT_AND_RUN: '1'
        run: |
          set -euo pipefail
          chmod +x "eve-means-of-profit-${{ needs.check.outputs.version }}-linux-x86_64.AppImage"
          COMMAND"#,
            ),
            (
                "macos",
                ".github/start-check.sh",
                "\"$RUNNER_TEMP/finished/EVE Means of Profit.app/Contents/MacOS/eve-means-of-profit\""
                    .to_owned(),
                r#"        timeout-minutes: 5
        shell: bash
        run: |
          set -euo pipefail
          ditto -x -k "dist/eve-means-of-profit-${{ needs.check.outputs.version }}-macos-arm64.zip" "$RUNNER_TEMP/finished"
          COMMAND"#,
            ),
        ] {
            let build = job(release, name).unwrap_or_default();
            let Some((before, _)) = build.split_once("- uses: actions/upload-artifact") else {
                return Some(format!("{name} hands over no program"));
            };
            let Some(start) = step(before, "Start the finished program") else {
                return Some(format!("{name} does not start its program first"));
            };
            if start.contains(" if: ") {
                return Some(format!("{name} can skip the start"));
            }
            // The whole step, so nothing before or after the command can hide its result.
            let command = format!("{script} {program} \"{VERSION}\"");
            if start.trim_end() != body.replace("COMMAND", &command) {
                return Some(format!("{name} does not start the finished program"));
            }
        }
        None
    }

    #[test]
    fn every_finished_program_is_started_before_it_is_handed_over() {
        assert_eq!(start_gap(RELEASE), None);
        for (from, to, gap) in [
            (
                "      - name: Start the finished program\n",
                "      - name: Start the finished program\n        if: false\n",
                "windows can skip the start",
            ),
            (
                "          chmod +x \"eve-means",
                "          exit 0\n          chmod +x \"eve-means",
                "linux does not start the finished program",
            ),
            (
                ".github/start-check.sh \"./eve-means",
                "echo \"./eve-means",
                "linux does not start the finished program",
            ),
            (
                "Contents/MacOS/eve-means-of-profit\" \"${{ needs.check.outputs.version }}\"",
                "Contents/MacOS/eve-means-of-profit\" \"${{ needs.check.outputs.version }}\" || true",
                "macos does not start the finished program",
            ),
        ] {
            assert!(RELEASE.contains(from), "the release file has no {from}");
            let changed = RELEASE.replacen(from, to, 1);
            assert_eq!(start_gap(&changed).as_deref(), Some(gap));
        }
    }

    /// The condition of a check that runs even when an earlier check failed.
    const AFTER_SETUP: &str = "${{ !cancelled() && steps.checkout.outcome == 'success' && steps.toolchain.outcome == 'success' && (steps.deps.outcome == 'success' || steps.deps.outcome == 'skipped') }}";

    /// One step of a job, up to the next step.
    fn step<'a>(job: &'a str, name: &str) -> Option<&'a str> {
        let (_, rest) = job.split_once(&format!("      - name: {name}\n"))?;
        rest.split("\n      - ").next()
    }

    /// The condition and the script of the step that decides whether a security notice blocks.
    const NOTICES_STEP: &str = r#"        if: ${{ !cancelled() && steps.tool.outcome == 'success' }}
        shell: bash
        env:
          NOTICES_BLOCK: ${{ github.event_name == 'schedule' || github.ref_type == 'tag' }}
        run: |
          set -euo pipefail
          if cargo-deny --locked check --hide-inclusion-graph --warn unmaintained advisories; then
            exit 0
          fi
          if [ "$NOTICES_BLOCK" = "false" ]; then
            echo "::warning::A library has a security notice, or the notices could not be read. See the log of this step."
            exit 0
          fi
          exit 1"#;

    /// Why these checks could pass although one of them failed, if they could.
    fn checks_gap(checks: &str, libraries: &str) -> Option<String> {
        for text in [checks, libraries] {
            if text.contains("continue-on-error") {
                return Some("a failure is ignored".to_owned());
            }
        }
        let (Some(checks), Some(libraries)) = (job(checks, "checks"), job(libraries, "libraries"))
        else {
            return Some("a job is missing".to_owned());
        };
        if setting(&checks, "if").is_some() || setting(&libraries, "if").is_some() {
            return Some("a job can be skipped".to_owned());
        }
        if checks.contains("exclude:") {
            return Some("a system can be left out".to_owned());
        }
        // The checks run only after these steps, so a skipped one would skip them without a failure.
        // Later conditions name them by id: a step without its id skips the checks as well.
        for (job, name, id, condition) in [
            (&checks, "Check out", Some("checkout"), None),
            (&checks, "Install Rust toolchain", Some("toolchain"), None),
            (
                &checks,
                "Install Linux system packages",
                Some("deps"),
                Some("runner.os == 'Linux'"),
            ),
            (&libraries, "Check out", None, None),
            (&libraries, "Install Rust toolchain", None, None),
            (&libraries, "Install cargo-deny", Some("tool"), None),
        ] {
            let Some(step) = step(job, name) else {
                return Some(format!("there is no step {name}"));
            };
            let value = |key: &str| step.lines().find_map(|line| line.trim().strip_prefix(key));
            if value("if: ") != condition {
                return Some(format!("{name} can be skipped"));
            }
            if value("id: ") != id {
                return Some(format!(
                    "{name} lost its id, so the checks after it are skipped"
                ));
            }
        }
        if step(&libraries, "Check security notices").map(str::trim_end) != Some(NOTICES_STEP) {
            return Some("a security notice may not stop a release".to_owned());
        }
        for (job, name, command, condition) in [
            (&checks, "Check formatting", "cargo fmt --all --check", None),
            (
                &checks,
                "Lint",
                "cargo clippy --workspace --all-targets --locked -- -D warnings",
                Some(AFTER_SETUP),
            ),
            (
                &checks,
                "Test",
                "cargo test --workspace --locked --no-fail-fast",
                Some(AFTER_SETUP),
            ),
            (
                &libraries,
                "Check licences and sources",
                "cargo-deny --locked check licenses sources",
                None,
            ),
        ] {
            let Some(step) = step(job, name) else {
                return Some(format!("there is no step {name}"));
            };
            let value = |key: &str| step.lines().find_map(|line| line.trim().strip_prefix(key));
            if value("run: ") != Some(command) {
                return Some(format!("{name} does not run exactly its command"));
            }
            if value("if: ") != condition {
                return Some(format!("{name} can be skipped"));
            }
        }
        None
    }

    #[test]
    fn the_checks_cover_every_system_and_cannot_pass_after_a_failure() {
        assert_eq!(checks_gap(CHECKS, LIBRARIES), None);
        for text in [CHECKS, LIBRARIES] {
            assert!(
                text.contains("\n  workflow_call:\n"),
                "a release cannot call it"
            );
        }
        let checks = job(CHECKS, "checks").expect("there is no checks job");
        for system in ["ubuntu-24.04", "windows-latest", "macos-latest"] {
            assert!(
                checks.contains(&format!("\n          - {system}\n")),
                "the checks do not run on {system}"
            );
        }
        let libraries = job(LIBRARIES, "libraries").expect("there is no libraries job");
        assert!(
            libraries.contains(
                "NOTICES_BLOCK: ${{ github.event_name == 'schedule' || github.ref_type == 'tag' }}\n"
            ),
            "a security notice does not stop a release"
        );
    }

    #[test]
    fn windows_tests_keep_their_files_on_the_faster_disk() {
        let checks = job(CHECKS, "checks").expect("there is no checks job");
        let name = "Keep temporary files on the faster disk on Windows";
        let moved = step(&checks, name).expect("the temporary folder is not moved");
        assert!(moved.contains("if: runner.os == 'Windows'\n"));
        assert!(moved.contains(
            r#"printf 'TEMP=%s\nTMP=%s\n' "$RUNNER_TEMP" "$RUNNER_TEMP" >> "$GITHUB_ENV""#
        ));
        let (before, _) = checks
            .split_once("- name: Test\n")
            .expect("there is no test step");
        assert!(before.contains(name), "the tests run before the move");
    }

    #[test]
    fn a_weakened_check_is_caught() {
        for (from, to, gap) in [
            (
                "--no-fail-fast\n",
                "--no-fail-fast || true\n",
                "Test does not run exactly its command",
            ),
            (
                "-- -D warnings\n",
                "\n",
                "Lint does not run exactly its command",
            ),
            (
                "        run: cargo fmt",
                "        if: ${{ github.ref_type != 'tag' }}\n        run: cargo fmt",
                "Check formatting can be skipped",
            ),
            (
                "        run: cargo test",
                "        continue-on-error: true\n        run: cargo test",
                "a failure is ignored",
            ),
            (
                "    runs-on:",
                "    if: ${{ github.ref_type != 'tag' }}\n    runs-on:",
                "a job can be skipped",
            ),
        ] {
            assert!(CHECKS.contains(from), "the checks have no {from}");
            let changed = CHECKS.replacen(from, to, 1);
            assert_eq!(checks_gap(&changed, LIBRARIES).as_deref(), Some(gap));
        }
        let skipped = CHECKS.replace(
            "&& steps.checkout.outcome",
            "&& github.ref_type != 'tag' && steps.checkout.outcome",
        );
        assert_eq!(
            checks_gap(&skipped, LIBRARIES).as_deref(),
            Some("Lint can be skipped")
        );
        for (from, to, gap) in [
            (
                "        id: toolchain\n",
                "        id: toolchain\n        if: runner.os != 'macOS'\n",
                "Install Rust toolchain can be skipped",
            ),
            (
                "        os:\n",
                "        exclude:\n          - os: macos-latest\n        os:\n",
                "a system can be left out",
            ),
        ] {
            assert!(CHECKS.contains(from), "the checks have no {from}");
            let changed = CHECKS.replacen(from, to, 1);
            assert_eq!(checks_gap(&changed, LIBRARIES).as_deref(), Some(gap));
        }
        for (id, name) in [
            ("checkout", "Check out"),
            ("toolchain", "Install Rust toolchain"),
            ("deps", "Install Linux system packages"),
            ("tool", "Install cargo-deny"),
        ] {
            let from = format!("        id: {id}\n");
            let gap = format!("{name} lost its id, so the checks after it are skipped");
            let without = |text: &str| text.replacen(&from, "", 1);
            assert!(CHECKS.contains(&from) || LIBRARIES.contains(&from), "{id}");
            assert_eq!(checks_gap(&without(CHECKS), &without(LIBRARIES)), Some(gap));
        }
        for (from, to) in [
            (
                "        if: ${{ !cancelled() && steps.tool",
                "        if: ${{ github.ref_type != 'tag' && steps.tool",
            ),
            ("          exit 1", "          exit 0"),
        ] {
            assert!(LIBRARIES.contains(from), "the library check has no {from}");
            let changed = LIBRARIES.replacen(from, to, 1);
            assert_eq!(
                checks_gap(CHECKS, &changed).as_deref(),
                Some("a security notice may not stop a release")
            );
        }
        let ignored = LIBRARIES.replace(
            "check licenses sources\n",
            "check licenses sources || true\n",
        );
        assert_eq!(
            checks_gap(CHECKS, &ignored).as_deref(),
            Some("Check licences and sources does not run exactly its command")
        );
    }

    /// Why the hand-started file could publish something the release file would not, if it could.
    fn finished_gap(finished: &str) -> Option<&'static str> {
        let (Some(check), Some(publish)) = (job(finished, "check"), job(finished, "publish"))
        else {
            return Some("a job is missing");
        };
        if !finished.contains("\non:\n  workflow_dispatch:\n") {
            return Some("it is not started by hand");
        }
        if setting(&publish, "needs") != Some("check") || setting(&publish, "if").is_some() {
            return Some("publish does not wait for the check");
        }
        if !check.contains(
            "\n          set -euo pipefail\n          .github/finished-build-check.sh \"$VERSION\" \"$RUN_ID\"\n",
        ) || finished.contains("continue-on-error")
        {
            return Some("the finished build is not checked");
        }
        if !publish.contains("run-id: ${{ needs.check.outputs.run }}\n") {
            return Some("the programs do not come from the checked run");
        }
        let release = job(RELEASE, "publish").unwrap_or_default();
        let steps = |text: &str| {
            text.split_once("      - name: Install ")
                .map(|(_, steps)| steps.to_owned())
        };
        if steps(&publish).is_none() || steps(&publish) != steps(&release) {
            return Some("it does not sign and publish like the release file");
        }
        None
    }

    #[test]
    fn a_finished_build_is_published_only_after_its_check() {
        assert_eq!(finished_gap(FINISHED), None);
        for (from, to, gap) in [
            (
                "    needs: check\n",
                "",
                "publish does not wait for the check",
            ),
            (
                "\"$VERSION\" \"$RUN_ID\"\n",
                "\"$VERSION\" \"$RUN_ID\" || true\n",
                "the finished build is not checked",
            ),
            (
                "run-id: ${{ needs.check.outputs.run }}",
                "run-id: 1",
                "the programs do not come from the checked run",
            ),
            (
                "--verify-tag ",
                "",
                "it does not sign and publish like the release file",
            ),
        ] {
            assert!(FINISHED.contains(from), "the file has no {from}");
            assert_eq!(finished_gap(&FINISHED.replacen(from, to, 1)), Some(gap));
        }
    }

    #[test]
    fn the_signing_key_stays_out_of_the_checks() {
        assert!(!RELEASE.contains("secrets: inherit"));
        assert!(!CHECKS.contains("secrets."));
        assert!(!LIBRARIES.contains("secrets."));
    }

    #[test]
    fn the_release_uses_the_same_rust_version_as_the_checks() {
        let version = |text: &str| {
            text.lines()
                .find_map(|line| line.trim().strip_prefix("RUSTUP_TOOLCHAIN: "))
                .map(str::to_owned)
        };
        let fixed = version(CHECKS).expect("the checks do not fix a Rust version");
        assert!(fixed.starts_with(|first: char| first.is_ascii_digit()));
        assert_eq!(version(RELEASE).as_deref(), Some(fixed.as_str()));
        assert_eq!(version(LIBRARIES).as_deref(), Some(fixed.as_str()));
        let install = format!("- run: rustup toolchain install {fixed} --profile minimal\n");
        for name in ["windows", "linux", "macos"] {
            let build = job(RELEASE, name).expect("a build job is missing");
            let (before, _) = build
                .split_once("cargo build --release")
                .expect("a build job builds nothing");
            assert!(before.contains(&install), "{name} does not install {fixed}");
        }
    }

    #[test]
    fn downloaded_tools_are_checked_before_they_run() {
        for (text, name, files, first_use) in [
            (
                RELEASE,
                "linux",
                &["appimagetool-x86_64.AppImage", "runtime-x86_64"][..],
                "chmod +x",
            ),
            (
                LIBRARIES,
                "libraries",
                &["cargo-deny-0.22.3-x86_64-unknown-linux-musl.tar.gz"][..],
                "tar -xzf",
            ),
        ] {
            let job = job(text, name).expect("the job is missing");
            assert_eq!(job.matches("curl ").count(), files.len(), "{name}");
            assert!(!job.contains("/continuous/"), "{name} loads a moving file");
            let (_, rest) = job
                .split_once("sha256sum -c - <<'SUMS'\n")
                .expect("nothing is checked");
            let (sums, after) = rest.split_once("SUMS\n").expect("the list does not end");
            assert!(after.contains(first_use), "{name} runs before the check");
            for file in files {
                let listed = sums.lines().any(|line| {
                    line.trim().split_once("  ").is_some_and(|(sum, listed)| {
                        listed == *file
                            && sum.len() == 64
                            && sum.chars().all(|digit| digit.is_ascii_hexdigit())
                    })
                });
                assert!(listed, "{file} has no fingerprint");
            }
        }
        let linux = job(RELEASE, "linux").expect("there is no Linux job");
        assert!(
            linux.contains("--runtime-file runtime-x86_64"),
            "the packaging tool downloads a file of its own"
        );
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
