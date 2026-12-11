//! Text with inline styles (strong, emphasis, code, links), wrapped as one
//! paragraph. wisp's text widget takes one style per text; this lays out
//! words of mixed styles on shared lines and keeps the result while the
//! words and the width stay the same, so a long conversation does not lay
//! itself out again on every streamed token.

use super::{mono, style};
use crate::tokens::*;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use wisp::Color;
use wisp::event::{Event, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{Fonts, TextLayout, TextStyle, Weight};
use wisp::ui::access::{Access, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SpanKind {
    Plain,
    Strong,
    /// No italic face is loaded; emphasis is set a step heavier.
    Em,
    Code,
    Link(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    pub text: String,
    pub kind: SpanKind,
}

struct Piece {
    layout: TextLayout,
    at: Point,
    code: bool,
    link: Option<usize>,
    /// Width to underline: through the trailing space unless the link ends here.
    under: f32,
}

struct Flow {
    pieces: Vec<Piece>,
    links: Vec<String>,
    size: Size,
}

#[derive(Default)]
struct Cache {
    key: u64,
    width: u32,
    flow: Option<Rc<Flow>>,
}

pub struct RichText<M> {
    spans: Vec<Span>,
    size: f32,
    weight: Weight,
    color: Color,
    on_link: Option<Rc<dyn Fn(String) -> M>>,
    flow: Option<Rc<Flow>>,
}

pub fn rich<M>(spans: Vec<Span>, size: f32) -> RichText<M> {
    RichText {
        spans,
        size,
        weight: Weight::Regular,
        color: INK,
        on_link: None,
        flow: None,
    }
}

impl<M: 'static> RichText<M> {
    pub fn weight(mut self, w: Weight) -> Self {
        self.weight = w;
        self
    }
    pub fn color(mut self, c: Color) -> Self {
        self.color = c;
        self
    }
    pub fn on_link(mut self, f: Rc<dyn Fn(String) -> M>) -> Self {
        self.on_link = Some(f);
        self
    }
    pub fn el(self) -> Element<M> {
        Element::new(self).width(wisp::ui::Length::Fill)
    }
}

fn styled(base: f32, weight: Weight, kind: &SpanKind) -> TextStyle {
    let mut s = match kind {
        SpanKind::Code => mono(SIZE_S),
        SpanKind::Strong => style(base, Weight::SemiBold),
        SpanKind::Em => style(
            base,
            if weight == Weight::Regular {
                Weight::Medium
            } else {
                Weight::SemiBold
            },
        ),
        _ => style(base, weight),
    };
    s.line_height = 1.0;
    s
}

/// Advance of a laid-out word including its trailing spaces.
fn advance(l: &TextLayout) -> f32 {
    l.cells
        .iter()
        .map(|c| c.x + c.width)
        .fold(l.size.w, f32::max)
}

fn flow(fonts: &mut Fonts, spans: &[Span], size: f32, weight: Weight, max_w: f32) -> Flow {
    let line_box = (size * LEADING).round();
    let mut links = Vec::new();
    // Words with their trailing spaces, each in its span's style.
    let mut words: Vec<(TextLayout, f32, f32, bool, Option<usize>)> = Vec::new();
    for span in spans {
        let link = match &span.kind {
            SpanKind::Link(url) => {
                links.push(url.clone());
                Some(links.len() - 1)
            }
            _ => None,
        };
        let st = styled(size, weight, &span.kind);
        let code = span.kind == SpanKind::Code;
        let text = span.text.replace('\n', " ");
        let mut start = 0;
        let bytes = text.as_bytes();
        let mut i = 0;
        while i <= bytes.len() {
            let at_end = i == bytes.len();
            // A word ends after its run of spaces.
            if at_end || (i > start && bytes[i] != b' ' && bytes[i - 1] == b' ') {
                if i > start {
                    let piece = &text[start..i];
                    let l = fonts.layout(piece, &st, None);
                    let adv = advance(&l);
                    let vis = l.size.w;
                    words.push((l, adv, vis, code, link));
                }
                start = i;
            }
            i += 1;
        }
    }
    let mut pieces = Vec::with_capacity(words.len());
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let mut line_start = 0usize;
    let mut widest = 0.0f32;
    let finish_line = |pieces: &mut Vec<Piece>, from: usize, y: f32| {
        // Sit every word of the line on one baseline.
        let base = pieces[from..]
            .iter()
            .map(|p| p.layout.lines.first().map_or(0.0, |l| l.baseline))
            .fold(0.0, f32::max);
        let pad = ((line_box
            - pieces[from..]
                .iter()
                .map(|p| p.layout.size.h)
                .fold(0.0, f32::max))
            * 0.5)
            .max(0.0);
        for p in &mut pieces[from..] {
            let b = p.layout.lines.first().map_or(0.0, |l| l.baseline);
            p.at.y = y + pad + base - b;
        }
    };
    for (layout, adv, vis, code, link) in words {
        if x > 0.0 && x + vis > max_w {
            finish_line(&mut pieces, line_start, y);
            line_start = pieces.len();
            y += line_box;
            x = 0.0;
        }
        widest = widest.max(x + vis);
        pieces.push(Piece {
            layout,
            at: Point::new(x, 0.0),
            code,
            link,
            under: adv,
        });
        x += adv;
    }
    if pieces.len() > line_start {
        finish_line(&mut pieces, line_start, y);
        y += line_box;
    }
    // The last word of a link, and the last on a line, stop at the word.
    for i in 0..pieces.len() {
        let next_same = pieces.get(i + 1).is_some_and(|n| {
            n.link.is_some() && n.link == pieces[i].link && n.at.y == pieces[i].at.y
        });
        if !next_same {
            pieces[i].under = pieces[i].layout.size.w;
        }
    }
    Flow {
        pieces,
        links,
        size: Size::new(widest.min(max_w), y),
    }
}

impl<M> RichText<M> {
    fn key(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.spans.hash(&mut h);
        self.size.to_bits().hash(&mut h);
        format!("{:?}", self.weight).hash(&mut h);
        h.finish()
    }
    fn link_at(&self, p: Point) -> Option<String> {
        let f = self.flow.as_ref()?;
        f.pieces
            .iter()
            .find(|pc| {
                pc.link.is_some()
                    && Rect::new(
                        pc.at.x,
                        pc.at.y - 2.0,
                        advance(&pc.layout),
                        pc.layout.size.h + 4.0,
                    )
                    .contains(p)
            })
            .and_then(|pc| f.links.get(pc.link?).cloned())
    }
}

impl<M> Widget<M> for RichText<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let max_w = if bc.max.w.is_finite() {
            bc.max.w
        } else {
            COLUMN_W
        };
        let key = self.key();
        let width = max_w.round() as u32;
        let cache = cx.state::<Cache>();
        let hit = cache.key == key && cache.width == width && cache.flow.is_some();
        let f = if hit {
            cache.flow.clone().expect("checked above")
        } else {
            let f = Rc::new(flow(cx.fonts, &self.spans, self.size, self.weight, max_w));
            let cache = cx.state::<Cache>();
            *cache = Cache {
                key,
                width,
                flow: Some(f.clone()),
            };
            f
        };
        let size = Size::new(max_w, f.size.h);
        self.flow = Some(f);
        bc.constrain(size)
    }

    fn paint(&self, cx: &mut PaintCx, _size: Size) {
        let Some(f) = &self.flow else { return };
        for p in &f.pieces {
            if p.code {
                let r = Rect::new(
                    p.at.x - 3.0,
                    p.at.y - 1.0,
                    p.layout.size.w + 6.0,
                    p.layout.size.h + 2.0,
                );
                cx.painter.fill(r, Radii::all(RADIUS_MARK), FIELD);
            }
            cx.painter.text(&p.layout, p.at, self.color);
            if p.link.is_some() {
                let base = p.at.y
                    + p.layout
                        .lines
                        .first()
                        .map_or(p.layout.size.h, |l| l.baseline)
                    + 2.0;
                cx.painter.fill(
                    Rect::new(p.at.x, base.round(), p.under, 1.0),
                    Radii::ZERO,
                    INK_2,
                );
            }
        }
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, _size: Size) -> bool {
        let Some(on_link) = self.on_link.clone() else {
            return false;
        };
        if let Event::Pointer(p) = ev {
            match p.kind {
                PointerKind::Down(MouseButton::Left) if self.link_at(p.pos).is_some() => {
                    cx.capture_pointer();
                    return true;
                }
                PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                    if let Some(url) = self.link_at(p.pos) {
                        cx.emit(on_link(url));
                    }
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn access(&self, _cx: &AccessCx) -> Access {
        Access::new(Role::Label).name(
            self.spans
                .iter()
                .map(|s| s.text.as_str())
                .collect::<String>(),
        )
    }
}
