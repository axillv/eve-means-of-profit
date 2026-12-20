#![cfg(test)]
//! Pages call the kit instead of writing their own sizes and colours. The kit and the theme are
//! the two places allowed to name a number or a colour; every other file carries an allowance
//! that only goes down, and a page rebuild lowers its own entry to zero.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The files of the app's design system: `src/kit.rs`, the folder `src/kit/` and `src/theme.rs`
/// are where sizes and colours are named, so the counter skips them.
fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Whether `path` is part of the kit or the theme, which may write sizes and colours.
fn is_kit(path: &str) -> bool {
    path == "kit.rs" || path == "theme.rs" || path.starts_with("kit/")
}

/// Every `.rs` file under `src`, as a path relative to `src` with `/` separators, sorted.
fn page_files() -> Vec<String> {
    fn walk(dir: &Path, base: &Path, found: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let rel = path.strip_prefix(base).unwrap_or(&path);
                found.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut found = Vec::new();
    walk(&src_dir(), &src_dir(), &mut found);
    found.sort();
    found
}

/// The five hand-written patterns: a size by hand, a font by hand, a text size by hand, a colour
/// by hand and a frame by hand. A kit token passed as the argument does not count, because the
/// patterns only match a digit, `from_rgb` or `Frame::new`.
fn count(source: &str) -> usize {
    const DIGIT_AFTER: [&str; 2] = ["add_space(", ".size("];
    const ALWAYS: [&str; 3] = ["FontId::proportional(", "Color32::from_rgb", "Frame::new()"];
    let mut total = 0;
    for pattern in DIGIT_AFTER {
        for found in source.match_indices(pattern) {
            let Some(rest) = source.get(found.0 + pattern.len()..) else {
                continue;
            };
            let rest = rest.trim_start_matches(' ');
            if rest.starts_with(|c: char| c.is_ascii_digit()) {
                total += 1;
            }
        }
    }
    for pattern in ALWAYS {
        total += source.matches(pattern).count();
    }
    total
}

/// The count of every page file, including the ones at zero.
fn counts() -> BTreeMap<String, usize> {
    page_files()
        .into_iter()
        .filter(|path| !is_kit(path))
        .map(|path| {
            let source = fs::read_to_string(src_dir().join(&path)).unwrap_or_default();
            (path, count(&source))
        })
        .collect()
}

// Each page rebuild lowers its own entry to zero and removes it. Never raise a number.
const ALLOWED: &[(&str, usize)] = &[
    ("app.rs", 1),
    ("card_page.rs", 1),
    ("characters/list.rs", 1),
    ("characters/permissions.rs", 1),
    ("dock.rs", 1),
    ("first_run.rs", 4),
    ("jobs.rs", 1),
    ("markets.rs", 7),
    ("markets/menu.rs", 16),
    ("markets/receipt.rs", 13),
    ("net_worth/plot.rs", 2),
    ("net_worth/today.rs", 1),
    ("rail.rs", 1),
    ("settings_window.rs", 6),
    ("setup.rs", 8),
    ("setup/history.rs", 1),
    ("setup/market_data.rs", 20),
    ("setup/value_prices.rs", 2),
    ("status.rs", 3),
    ("stockpiles/edit.rs", 5),
    ("table.rs", 5),
];

#[test]
fn pages_write_no_sizes_or_colours_of_their_own() {
    let counts = counts();
    let mut problems = Vec::new();
    for (path, n) in &counts {
        let allowed = ALLOWED
            .iter()
            .find(|(listed, _)| listed == path)
            .map(|(_, n)| *n);
        match allowed {
            None if *n > 0 => problems.push(format!(
                "{path}: {n} hand-written sizes or colours; use crate::theme tokens and crate::kit"
            )),
            Some(a) if *n > a => problems.push(format!(
                "{path}: {n} hand-written sizes or colours (allowed {a}); use crate::theme tokens and crate::kit"
            )),
            Some(a) if *n < a => problems.push(format!("{path}: now {n}, lower its entry in ALLOWED to {n}")),
            _ => {}
        }
    }
    for (path, _) in ALLOWED {
        if !src_dir().join(path).is_file() {
            problems.push(format!("{path}: remove it from ALLOWED"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn the_counter_finds_each_pattern() {
    let sample = r#"
        ui.add_space(4.0);
        let font = FontId::proportional(12.0);
        label.size(8.0);
        let colour = Color32::from_rgb(1, 2, 3);
        let frame = Frame::new();
        ui.add_space(space::M);
        label.size(text::BODY.size);
        colour = Color32::TRANSPARENT;
    "#;
    assert_eq!(count(sample), 5);
}
