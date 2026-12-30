//! Pieces both places use: text in the system's sizes, the reading column,
//! a message's Markdown, the user's bubble, wrong and quiet notes.

use crate::app::Msg;
use crate::markdown::{Block, parse};
use crate::tokens::*;
use crate::widgets::beacon::{Phase, beacon};
use crate::widgets::button::quiet;
use crate::widgets::field_view::{SharedField, veiled};
use crate::widgets::rich::MessageText;
use crate::widgets::{mono, style};
use std::rc::Rc;
use wisp::prelude::*;

pub fn txt(s: impl Into<String>, size: f32, weight: Weight, color: Color) -> Text {
    Text::new(s.into()).size(size).weight(weight).color(color)
}

pub fn mono_txt(s: impl Into<String>, size: f32, color: Color) -> Text {
    Text::new(s.into()).mono().size(size).color(color)
}

/// The wide capitals that name a region ("TODAY", "FOLDER").
pub fn region_label(s: &str) -> Text {
    Text::new(s.to_uppercase())
        .family(DISPLAY)
        .size(SIZE_LABEL)
        .color(INK_3)
        .no_wrap()
}

/// A region label with a hairline running on to the column's edge.
pub fn region_rule(s: &str) -> Element<Msg> {
    row![
        region_label(s).el(),
        gap(S2),
        Divider::new(Axis::Horizontal).color(RULE).el().fill_width(),
    ]
    .align(Align::Center)
    .fill_width()
}

/// The index column at the left of a place: a veil over the field so its
/// rows read, parted from the object by a rule.
pub fn index_column(field: SharedField, child: Element<Msg>) -> Element<Msg> {
    row![
        // Dark enough that the web behind stays out of the list's words.
        veiled(field, 0.9, container(child).el())
            .el()
            .width(Length::Px(INDEX_W - 1.0))
            .fill_height(),
        Divider::new(Axis::Vertical).color(RULE),
    ]
    .align(Align::Stretch)
    .fill_height()
}

/// The reading column: centred, no wider than the measure.
/// One element at the head of the message column, above what scrolls,
/// over a hairline.
pub fn head_of_column(child: Element<Msg>) -> Element<Msg> {
    let col = col![child, Divider::new(Axis::Horizontal).color(RULE)]
        .gap(S3)
        .padding(Insets::new(S4, S6, 0.0, S6))
        .el()
        .fill_width();
    container(container(col).max_width(COLUMN_W))
        .align(Align::Center, Align::Start)
        .el()
        .fill_width()
}

pub fn column_of(children: Vec<Element<Msg>>, pad: Insets) -> Element<Msg> {
    let col = Flex::new(Axis::Vertical, children)
        .gap(S6)
        .padding(pad)
        .el()
        .fill_width();
    container(container(col).max_width(COLUMN_W))
        .align(Align::Center, Align::Start)
        .el()
        .fill_width()
}

/// The head of a conversation or of an agent's feed: the cluster small,
/// then a title in the display face with the state in words beside it (the
/// mark is only the state's picture), and under them a detail in mono.
pub fn station(
    phase: Phase,
    motion: bool,
    mark: f32,
    title: &str,
    state: Option<(&str, Color)>,
    detail: &str,
) -> Element<Msg> {
    let mut head: Vec<Element<Msg>> = Vec::new();
    if !title.is_empty() {
        head.push(region_label(title).color(INK_2).into());
    }
    if let Some((words, c)) = state {
        head.push(region_label(words).color(c).into());
    }
    let mut lines: Vec<Element<Msg>> = vec![
        Flex::new(Axis::Horizontal, head)
            .gap(S3)
            .align(Align::Center)
            .el(),
    ];
    if !detail.is_empty() {
        lines.push(crate::widgets::caption(detail));
    }
    row![
        beacon(phase, motion, mark).el(),
        Flex::new(Axis::Vertical, lines).gap(2.0).el()
    ]
    .gap(S3)
    .align(Align::Center)
    .into()
}

/// A thin bar at the left of quoted or secondary text.
pub fn barred(child: Element<Msg>, bar: Color) -> Element<Msg> {
    let rule = boxed().background(bar).el().width(Length::Px(2.0));
    Flex::new(Axis::Horizontal, vec![rule, child])
        .gap(S3)
        .align(Align::Stretch)
        .el()
        .fill_width()
}

pub fn user_bubble(text: &str, files: &[String]) -> Element<Msg> {
    let mut inner = vec![
        Element::from(region_label("You")),
        MessageText::default().literal(
            text,
            wisp::text::TextStyle {
                line_height: LEADING,
                ..style(SIZE_M, Weight::Regular)
            },
        ),
    ];
    if !files.is_empty() {
        inner.push(
            txt(
                format!("Attached: {}", files.join(", ")),
                SIZE_XS,
                Weight::Regular,
                INK_2,
            )
            .into(),
        );
    }
    // The user's words set right, on one hairline at their right edge.
    let body = container(Flex::new(Axis::Vertical, inner).gap(S1)).max_width(COLUMN_W * 0.82);
    let rule = boxed().background(EDGE).el().width(Length::Px(1.0));
    row![
        spacer(),
        Flex::new(Axis::Horizontal, vec![body.el(), rule])
            .gap(S3)
            .align(Align::Stretch)
            .el()
    ]
    .align(Align::Start)
    .fill_width()
}

/// A message's Markdown. `copy` is the key base for code blocks' Copy.
/// The items of one list sit close together; other blocks are spaced by
/// the message.
pub fn blocks(md: &str, copy: u64, copied: Option<u64>) -> Vec<Element<Msg>> {
    let mut out: Vec<Element<Msg>> = Vec::new();
    let message = MessageText::default();
    let mut list: Vec<Element<Msg>> = Vec::new();
    for (i, b) in parse(md).into_iter().enumerate() {
        let item = matches!(b, Block::Item { .. });
        if !item && !list.is_empty() {
            out.push(
                Flex::new(Axis::Vertical, std::mem::take(&mut list))
                    .gap(S1)
                    .el()
                    .fill_width(),
            );
        }
        let el = block(&message, b, copy + i as u64 + 1, copied);
        if item { list.push(el) } else { out.push(el) }
    }
    if !list.is_empty() {
        out.push(Flex::new(Axis::Vertical, list).gap(S1).el().fill_width());
    }
    out
}

fn block(message: &MessageText, b: Block, key: u64, copied: Option<u64>) -> Element<Msg> {
    let link: Rc<dyn Fn(String) -> Msg> = Rc::new(Msg::Link);
    match b {
        Block::Para(sp) => message.rich(sp, SIZE_M, "\n\n").on_link(link.clone()).el(),
        Block::Heading(level, sp) => {
            let size = if level <= 2 { SIZE_L } else { SIZE_M };
            container(
                message
                    .rich(sp, size, "\n\n")
                    .weight(Weight::SemiBold)
                    .on_link(link.clone())
                    .el(),
            )
            .padding(Insets::new(S1, 0.0, 0.0, 0.0))
            .el()
            .fill_width()
        }
        Block::Item {
            marker,
            depth,
            spans,
        } => row![
            gap(depth as f32 * S5),
            container(txt(marker, SIZE_M, Weight::Regular, INK_2).line_height(LEADING))
                .el()
                .width(Length::Px(S5 + 2.0)),
            message.rich(spans, SIZE_M, "\n").on_link(link.clone()).el(),
        ]
        .align(Align::Start)
        .fill_width(),
        Block::Quote(sp) => barred(
            message
                .rich(sp, SIZE_M, "\n\n")
                .color(INK_2)
                .on_link(link.clone())
                .el(),
            EDGE,
        ),
        Block::Code { lang, text } => code_block(message, &lang, &text, key, copied),
        Block::Table(rows) => table(message, rows),
        Block::Rule => Divider::new(Axis::Horizontal).color(LINE).into(),
    }
}

fn table(message: &MessageText, rows: Vec<Vec<String>>) -> Element<Msg> {
    let width = rows[0].len();
    let weights: Vec<_> = (0..width)
        .map(|i| {
            rows.iter()
                .map(|r| r[i].chars().count())
                .max()
                .unwrap_or_default()
                .clamp(8, 25) as u16
        })
        .collect();
    let mut lines = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let mut cells = Vec::new();
        for (j, text) in row.iter().enumerate() {
            let value = message
                .rich(
                    crate::markdown::inline(text),
                    SIZE_S,
                    if j == 0 { "\n" } else { "\t" },
                )
                .weight(if i == 0 {
                    Weight::SemiBold
                } else {
                    Weight::Regular
                })
                .on_link(Rc::new(Msg::Link))
                .el();
            cells.push(
                container(value)
                    .padding(Insets::xy(S2, S2))
                    .el()
                    .width(Length::Portion(weights[j])),
            );
        }
        lines.push(
            container(
                Flex::new(Axis::Horizontal, cells)
                    .align(Align::Start)
                    .el()
                    .fill_width(),
            )
            .background(if i == 0 {
                PRESS
            } else if i % 2 == 1 {
                RAISED
            } else {
                FIELD
            })
            .el()
            .fill_width(),
        );
    }
    Flex::new(Axis::Vertical, lines).gap(1.0).el().fill_width()
}

fn code_block(
    message: &MessageText,
    lang: &str,
    text: &str,
    key: u64,
    copied: Option<u64>,
) -> Element<Msg> {
    // The same small mark as under a reply; it says so once done.
    let label = if copied == Some(key) { "Copied" } else { "" };
    let head = row![
        mono_txt(lang, SIZE_XS, INK_3),
        spacer(),
        quiet(label)
            .lead(crate::widgets::Glyph::Copy)
            .on_press(Msg::Copy(text.to_string(), key))
            .access_name("Copy code")
            .el()
    ]
    .fill_width();
    let body = container(message.literal(
        text,
        wisp::text::TextStyle {
            line_height: 1.3,
            ..mono(SIZE_S)
        },
    ))
    .padding(Insets::new(S1, 0.0, S1, 0.0))
    .el()
    .fill_width();
    container(col![head, body].fill_width())
        .background(FIELD)
        .padding(Insets::new(S1, S3, S3, S3))
        .radius(RADIUS)
        .el()
        .fill_width()
}

pub fn wrong(title: &str, detail: &str, retry: Option<Msg>) -> Element<Msg> {
    let mut parts = vec![Element::from(txt(title, SIZE_S, Weight::SemiBold, WRONG))];
    if !detail.trim().is_empty() {
        parts.push(mono_txt(detail.trim(), SIZE_XS, INK_2).into());
    }
    if let Some(m) = retry {
        parts.push(row![crate::widgets::button::outlined("Retry").on_press(m).el()].into());
    }
    barred(
        Flex::new(Axis::Vertical, parts).gap(S2).el().fill_width(),
        WRONG,
    )
}

pub fn note(text: &str) -> Element<Msg> {
    txt(text, SIZE_S, Weight::Regular, INK_3).into()
}

/// A sentence in place of a list that has nothing, or is still coming.
pub fn placeholder(text: &str) -> Element<Msg> {
    container(txt(text, SIZE_S, Weight::Regular, INK_3))
        .padding(Insets::new(S2, S2, S2, S2))
        .el()
}
