use std::cell::Cell;
use std::rc::Rc;

use egui::OutputCommand;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use mop_update::Version;

use super::*;

/// The text of release 0.1.1, as it was published.
const RELEASE_TEXT: &str = include_str!("../../tests/fixtures/release-0.1.1.md");

fn run(text: &str) -> Span {
    plain(text)
}

fn bold(text: &str) -> Span {
    Span {
        bold: true,
        ..plain(text)
    }
}

fn code(text: &str) -> Span {
    Span {
        code: true,
        ..plain(text)
    }
}

fn link(text: &str, address: &str) -> Span {
    Span {
        link: Some(address.to_owned()),
        ..plain(text)
    }
}

fn bullet(spans: Vec<Span>) -> Block {
    Block::Bullet {
        nested: false,
        spans,
    }
}

fn paragraph(spans: Vec<Span>) -> Block {
    Block::Paragraph(spans)
}

#[test]
fn headings_are_one_to_three_marks_or_a_line_that_is_only_bold() {
    assert_eq!(
        parse("# One\n## Two\n### Three\n**New**\n#### Four\n#5 is fixed"),
        vec![
            Block::Heading(1, vec![run("One")]),
            Block::Heading(2, vec![run("Two")]),
            Block::Heading(3, vec![run("Three")]),
            Block::Heading(3, vec![run("New")]),
            paragraph(vec![run("#### Four")]),
            paragraph(vec![run("#5 is fixed")]),
        ]
    );
    assert_eq!(
        parse("**New** and **old**"),
        vec![paragraph(vec![bold("New"), run(" and "), bold("old")])]
    );
}

#[test]
fn bullets_have_one_nested_level_and_take_their_indented_lines() {
    assert_eq!(
        parse("- one\n  * two\n      - three\n* four\n  more of four\n\n\nafter"),
        vec![
            bullet(vec![run("one")]),
            Block::Bullet {
                nested: true,
                spans: vec![run("two")]
            },
            Block::Bullet {
                nested: true,
                spans: vec![run("three")]
            },
            bullet(vec![run("four"), run(" "), run("more of four")]),
            Block::Gap,
            paragraph(vec![run("after")]),
        ]
    );
}

#[test]
fn bold_code_and_links_are_read_inside_a_line() {
    assert_eq!(
        spans("Run `chmod +x`, then **Windows:** see [the guide](https://example.com/a)."),
        vec![
            run("Run "),
            code("chmod +x"),
            run(", then "),
            bold("Windows:"),
            run(" see "),
            link("the guide", "https://example.com/a"),
            run("."),
        ]
    );
    assert_eq!(
        spans("**Feedback:** https://discord.gg/YTbCbuYGR5."),
        vec![
            bold("Feedback:"),
            run(" "),
            link(
                "https://discord.gg/YTbCbuYGR5",
                "https://discord.gg/YTbCbuYGR5"
            ),
            run("."),
        ]
    );
}

#[test]
fn only_https_addresses_are_links() {
    for typed in [
        "http://example.com",
        "[a](http://example.com)",
        "[a](file:///etc/passwd)",
        "[a](javascript:alert(1))",
        "https://",
        "xhttps://example.com",
    ] {
        assert_eq!(spans(typed), vec![run(typed)], "{typed}");
    }
}

#[test]
fn issue_numbers_at_the_end_of_a_line_are_left_out() {
    assert_eq!(without_numbers("Make a part. (#99)"), "Make a part.");
    assert_eq!(
        without_numbers("All and Clear. (#93, #87)"),
        "All and Clear."
    );
    assert_eq!(without_numbers("Both. (#1) (#2)"), "Both.");
    for kept in [
        "about 100 MB (Mac only)",
        "see (#99) first",
        "rule (#)",
        "(#9a)",
        "no open (#1",
    ] {
        assert_eq!(without_numbers(kept), kept);
    }
}

#[test]
fn marks_that_are_never_closed_show_as_typed() {
    for typed in [
        "**bold",
        "a ** b",
        "****",
        "`code",
        "``",
        "[label](https://example.com",
        "[label]",
        "](https://",
        "*",
    ] {
        let shown: String = spans(typed).into_iter().map(|span| span.text).collect();
        assert_eq!(shown, typed);
    }
}

#[test]
fn no_text_makes_the_reader_fail() {
    let pieces = [
        "#", " ", "*", "**", "`", "[", "]", "(", ")", "https://", "-", "\n", "\r", "é", "€",
        "(#1)", "  ", "a",
    ];
    for first in pieces {
        for second in pieces {
            for third in pieces {
                parse(&format!("{first}{second}{third}"));
                parse(&format!("{first}{second}é{third}{first}"));
            }
        }
    }
}

#[test]
fn the_release_text_of_0_1_1_reads_as_headings_and_bullets() {
    let blocks = parse(RELEASE_TEXT);
    let headings: Vec<&str> = blocks
        .iter()
        .filter_map(|block| match block {
            Block::Heading(_, spans) => spans.first().map(|span| span.text.as_str()),
            Block::Bullet { .. } | Block::Paragraph(_) | Block::Gap => None,
        })
        .collect();
    assert_eq!(
        headings,
        [
            "New",
            "Fixed",
            "Smaller things",
            "Before you update",
            "Download"
        ]
    );
    let bullets = blocks
        .iter()
        .filter(|block| matches!(block, Block::Bullet { .. }))
        .count();
    assert_eq!(bullets, 20);
    let shown: String = blocks
        .iter()
        .flat_map(|block| match block {
            Block::Heading(_, spans) | Block::Bullet { spans, .. } | Block::Paragraph(spans) => {
                spans.clone()
            }
            Block::Gap => Vec::new(),
        })
        .map(|span| span.text)
        .collect();
    assert!(!shown.contains("**"), "no bold mark is left");
    assert!(!shown.contains('`'), "no code mark is left");
    assert!(!shown.contains("(#"), "no issue number is left");
    assert!(blocks.iter().any(|block| matches!(
        block,
        Block::Paragraph(spans) if spans.iter().any(|span| span.link.is_some())
    )));
}

fn release(notes: &str) -> Release {
    Release {
        version: Version::parse("0.2.0").expect("the version parses"),
        notes: notes.to_owned(),
        assets: Vec::new(),
    }
}

/// What the window under test last answered.
#[derive(Default)]
struct Seen {
    reply: Option<Reply>,
}

/// The window alone on a screen of `size`, with the app's fonts.
fn window(size: Vec2, notes: &str) -> Harness<'static, Seen> {
    let release = release(notes);
    let style = Style::eve_dense();
    let ready = Rc::new(Cell::new(false));
    let mut harness = Harness::builder().with_size(size).build_ui_state(
        move |ui, seen: &mut Seen| {
            style.apply(ui.ctx());
            // egui takes new fonts one frame later.
            if ready.replace(true)
                && let Some(reply) = show(ui.ctx(), &style, &release)
            {
                seen.reply = Some(reply);
            }
        },
        Seen::default(),
    );
    harness.run_steps(4);
    harness
}

fn window_rect(harness: &Harness<'_, Seen>) -> egui::Rect {
    harness
        .ctx
        .memory(|memory| memory.area_rect(Id::new("whats new window")))
        .expect("the window is drawn")
}

#[test]
fn the_window_shows_the_notes_and_its_buttons() {
    let mut harness = window(vec2(1280.0, 720.0), "Faster Today page.");
    // The window and its title row both carry the name.
    assert!(
        harness
            .query_all_by_label("What's new in 0.2.0")
            .next()
            .is_some()
    );
    assert!(harness.query_by_label("Faster Today page.").is_some());
    assert!(harness.query_by_label("Update to 0.2.0").is_some());
    harness.get_by_label("Later").click();
    harness.run_steps(2);
    assert_eq!(harness.state().reply, Some(Reply::Later));
    harness.get_by_label("Update to 0.2.0").click();
    harness.run_steps(2);
    assert_eq!(harness.state().reply, Some(Reply::Update));

    let empty = window(vec2(1280.0, 720.0), "");
    assert!(empty.query_by_label("No notes for this release.").is_some());
}

#[test]
fn the_window_opens_at_its_size_and_stays_on_a_small_screen() {
    for (screen, width, height) in [
        (vec2(1280.0, 720.0), 560.0, 480.0),
        (vec2(840.0, 509.0), 560.0, 480.0),
        (vec2(520.0, 360.0), 496.0, 336.0),
    ] {
        let harness = window(screen, RELEASE_TEXT);
        let rect = window_rect(&harness);
        assert!((rect.width() - width).abs() <= 3.0, "{screen}: {rect}");
        assert!((rect.height() - height).abs() <= 3.0, "{screen}: {rect}");
        assert!(
            egui::Rect::from_min_size(egui::Pos2::ZERO, screen).contains_rect(rect),
            "{screen}: {rect}"
        );
        for button in ["Update to 0.2.0", "Later"] {
            assert!(
                rect.contains_rect(harness.get_by_label(button).rect()),
                "{button} is in view on {screen}"
            );
        }
    }
}

#[test]
fn the_window_is_resized_from_its_corner_and_keeps_its_buttons() {
    let mut harness = window(vec2(1280.0, 720.0), RELEASE_TEXT);
    let before = window_rect(&harness);
    for to in [vec2(200.0, 150.0), vec2(-600.0, -600.0)] {
        let corner = window_rect(&harness).right_bottom() - vec2(1.0, 1.0);
        harness.hover_at(corner);
        harness.run_steps(1);
        harness.drag_at(corner);
        harness.run_steps(1);
        harness.hover_at(corner + to);
        harness.run_steps(1);
        harness.drop_at(corner + to);
        harness.run_steps(3);
        let rect = window_rect(&harness);
        assert!((rect.width() - before.width()).abs() > 50.0, "{rect}");
        assert!((rect.height() - before.height()).abs() > 50.0, "{rect}");
        assert!(rect.contains_rect(harness.get_by_label("Later").rect()));
    }
}

#[test]
fn a_link_opens_its_address() {
    let mut harness = window(vec2(1280.0, 720.0), "[the guide](https://example.com/a)");
    harness.get_by_label("the guide").click();
    harness.run_steps(1);
    let opened = harness.output().platform_output.commands.iter().any(
        |command| matches!(command, OutputCommand::OpenUrl(open) if open.url == "https://example.com/a"),
    );
    assert!(opened);
}
