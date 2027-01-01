//! The `What's new` window: a release's text, and the choice to update now or later.
//!
//! The text is read as the little Markdown a release text uses: `#` to `###` headings and a line
//! that is only bold, `**bold**`, bullets with one nested level, `code`, links, and paragraphs.
//! Everything else shows as it was typed.
// Plain sums, `as` and `/` are refused here, so that a number that does not fit cannot show a wrong amount.
#![cfg_attr(
    not(test),
    deny(
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::integer_division
    )
)]

use egui::{Context, Hyperlink, Id, RichText, Ui, Vec2, vec2};
use mop_update::release::Release;

use crate::kit::cards;
use crate::kit::{ButtonKind, add_button};
use crate::theme::{Style, space, text};

/// The size the window opens at, when the screen has room for it.
const SIZE: Vec2 = vec2(560.0, 480.0);

/// What the player chose in the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reply {
    Update,
    Later,
}

/// Draws the window for `release`. Returns the player's choice; closing the window with its own
/// button counts as `Later`.
pub(crate) fn show(ctx: &Context, style: &Style, release: &Release) -> Option<Reply> {
    let mut reply = None;
    let mut later = false;
    let closed = cards::sized_window(
        ctx,
        style,
        Id::new("whats new window"),
        &format!("What's new in {}", release.version),
        SIZE,
        |ui| notes(ui, style, &release.notes),
        |ui| {
            let update = format!("Update to {}", release.version);
            if add_button(ui, style, &update, ButtonKind::Primary).clicked() {
                reply = Some(Reply::Update);
            }
            later = add_button(ui, style, "Later", ButtonKind::Plain).clicked();
        },
    );
    reply.or((later || closed).then_some(Reply::Later))
}

/// One run of text in one style.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Span {
    text: String,
    bold: bool,
    code: bool,
    link: Option<String>,
}

/// One line of the release text, as the window draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Block {
    /// A heading of level 1 to 3.
    Heading(u8, Vec<Span>),
    Bullet {
        nested: bool,
        spans: Vec<Span>,
    },
    Paragraph(Vec<Span>),
    /// One or more empty lines.
    Gap,
}

/// Reads the release text line by line. It never fails: what it does not know stays plain text.
fn parse(notes: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    for line in notes.trim().lines() {
        let line = without_numbers(line.trim_end());
        let words = line.trim_start();
        let indented = words.len() < line.len();
        if words.is_empty() {
            if !matches!(blocks.last(), None | Some(Block::Gap)) {
                blocks.push(Block::Gap);
            }
        } else if let Some((level, title)) = heading(words) {
            blocks.push(Block::Heading(level, spans(title)));
        } else if let Some(item) = words
            .strip_prefix("- ")
            .or_else(|| words.strip_prefix("* "))
        {
            // Two spaces or more put a bullet under the one before it.
            let nested = line.strip_prefix("  ").is_some();
            blocks.push(Block::Bullet {
                nested,
                spans: spans(item.trim_start()),
            });
        } else if indented && let Some(Block::Bullet { spans: held, .. }) = blocks.last_mut() {
            held.push(plain(" "));
            held.extend(spans(words));
        } else {
            blocks.push(Block::Paragraph(spans(line)));
        }
    }
    blocks
}

/// The line without the issue numbers at its end, such as `(#99)` or `(#93, #87)`.
fn without_numbers(mut line: &str) -> &str {
    while let Some((before, inside)) = line
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once('('))
    {
        let numbers = inside.split(',').all(|part| {
            part.trim().strip_prefix('#').is_some_and(|number| {
                !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
            })
        });
        if !numbers {
            break;
        }
        line = before.trim_end();
    }
    line
}

/// The level and words of a heading line: `#` to `###`, or a line that is only bold.
fn heading(words: &str) -> Option<(u8, &str)> {
    if let Some((marks, title)) = words.split_once(' ') {
        let level = match marks {
            "#" => Some(1),
            "##" => Some(2),
            "###" => Some(3),
            _ => None,
        };
        if let Some(level) = level {
            return Some((level, title.trim()));
        }
    }
    let inside = words.strip_prefix("**")?.strip_suffix("**")?;
    (!inside.trim().is_empty() && !inside.contains("**")).then_some((3, inside))
}

fn plain(text: &str) -> Span {
    Span {
        text: text.to_owned(),
        bold: false,
        code: false,
        link: None,
    }
}

/// Splits one line into its runs of text.
fn spans(line: &str) -> Vec<Span> {
    let mut out = Vec::new();
    read_spans(line, false, &mut out);
    out
}

/// Adds the runs of `line` to `out`. A mark that is never closed stays as typed.
fn read_spans(line: &str, bold: bool, out: &mut Vec<Span>) {
    let mut typed = String::new();
    let mut rest = line;
    let add = |typed: &mut String, out: &mut Vec<Span>, span: Option<Span>| {
        if !typed.is_empty() {
            out.push(Span {
                text: std::mem::take(typed),
                bold,
                code: false,
                link: None,
            });
        }
        out.extend(span);
    };
    while let Some(first) = rest.chars().next() {
        if !bold
            && let Some((inside, after)) = rest
                .strip_prefix("**")
                .and_then(|after| after.split_once("**"))
            && !inside.trim().is_empty()
        {
            add(&mut typed, out, None);
            read_spans(inside, true, out);
            rest = after;
        } else if let Some((code, after)) = rest
            .strip_prefix('`')
            .and_then(|after| after.split_once('`'))
            && !code.is_empty()
        {
            let span = Span {
                text: code.to_owned(),
                bold,
                code: true,
                link: None,
            };
            add(&mut typed, out, Some(span));
            rest = after;
        } else if let Some((label, address, after)) = named_link(rest).or_else(|| {
            // An address inside a word is left alone.
            let starts_a_word = !typed.chars().next_back().is_some_and(char::is_alphanumeric);
            bare_link(rest).filter(|_| starts_a_word)
        }) {
            let span = Span {
                text: label.to_owned(),
                bold,
                code: false,
                link: Some(address.to_owned()),
            };
            add(&mut typed, out, Some(span));
            rest = after;
        } else {
            typed.push(first);
            let mut others = rest.chars();
            others.next();
            rest = others.as_str();
        }
    }
    add(&mut typed, out, None);
}

/// `[label](https://…)` at the start of `rest`, and what follows it.
fn named_link(rest: &str) -> Option<(&str, &str, &str)> {
    let (label, after) = rest.strip_prefix('[')?.split_once("](")?;
    let (address, after) = after.split_once(')')?;
    let good = !label.is_empty()
        && !label.contains('[')
        && is_https(address)
        && !address.contains(char::is_whitespace);
    good.then_some((label, address, after))
}

/// A bare `https://` address at the start of `rest`, and what follows it. Punctuation at its end
/// belongs to the sentence.
fn bare_link(rest: &str) -> Option<(&str, &str, &str)> {
    let word = rest
        .split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`'))
        .next()?;
    let address = word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '*', '\'']);
    let after = rest.strip_prefix(address)?;
    is_https(address).then_some((address, address, after))
}

fn is_https(address: &str) -> bool {
    address
        .strip_prefix("https://")
        .is_some_and(|rest| !rest.is_empty())
}

/// Draws the release text.
fn notes(ui: &mut Ui, style: &Style, notes: &str) {
    ui.spacing_mut().item_spacing = vec2(0.0, space::XS);
    // Rows are as tall as their words, not as tall as a button.
    ui.spacing_mut().interact_size.y = 0.0;
    let blocks = parse(notes);
    if blocks.is_empty() {
        ui.label(words(style, "No notes for this release."));
        return;
    }
    for block in &blocks {
        match block {
            Block::Heading(level, spans) => {
                let size = if *level == 1 { text::PAGE } else { text::TITLE };
                line(ui, style, spans, Some(size));
            }
            Block::Bullet { nested, spans } => {
                ui.horizontal_top(|ui| {
                    if *nested {
                        ui.add_space(space::L);
                    }
                    ui.label(words(style, "•"));
                    ui.add_space(space::S);
                    let width = ui.available_width();
                    ui.vertical(|ui| {
                        ui.set_max_width(width);
                        line(ui, style, spans, None);
                    });
                });
            }
            Block::Paragraph(spans) => line(ui, style, spans, None),
            Block::Gap => ui.add_space(space::S),
        }
    }
}

fn words(style: &Style, words: &str) -> RichText {
    RichText::new(words)
        .font(text::BODY.font())
        .color(style.text)
}

/// Draws one line's runs, wrapped to the width there is. A heading is set in `heading`.
fn line(ui: &mut Ui, style: &Style, spans: &[Span], heading: Option<text::Text>) {
    ui.horizontal_wrapped(|ui| {
        for span in spans {
            let mut run = words(style, &span.text);
            if let Some(size) = heading {
                run = run.font(size.font());
            } else if span.bold {
                let strong = text::Text {
                    semibold: true,
                    ..text::BODY
                };
                run = run.font(strong.font());
            }
            if span.code {
                run = run.code();
            }
            match &span.link {
                Some(address) => {
                    let link =
                        Hyperlink::from_label_and_url(run.color(style.accent).underline(), address);
                    ui.add(link.open_in_new_tab(true));
                }
                None => {
                    ui.label(run);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests;
