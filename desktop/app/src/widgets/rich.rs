//! Text with inline styles (strong, emphasis, code, links), wrapped as one
//! paragraph. wisp's text widget takes one style per text; this lays out
//! words of mixed styles on shared lines and keeps the result while the
//! words and the width stay the same, so a long conversation does not lay
//! itself out again on every streamed token.

use super::{math, mono, style};
use crate::tokens::*;
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use wisp::Color;
use wisp::event::{Cursor, Event, Key, MouseButton, PointerKind};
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
    Math {
        display: bool,
    },
    Link(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    pub text: String,
    pub kind: SpanKind,
}

enum Content {
    Text(TextLayout),
    Math(wisp::image::Image),
}

struct Piece {
    bytes: Range<usize>,
    line_bottom: f32,
    content: Content,
    size: Size,
    baseline: f32,
    display: bool,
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

impl Flow {
    fn hit(&self, pos: Point) -> usize {
        let i = self.pieces.partition_point(|p| p.line_bottom <= pos.y);
        let Some(first) = self.pieces.get(i) else {
            return self.pieces.last().map_or(0, |p| p.bytes.end);
        };
        let p = self.pieces[i..]
            .iter()
            .take_while(|p| p.line_bottom == first.line_bottom && p.at.x <= pos.x)
            .last()
            .unwrap_or(first);
        let local = pos - p.at;
        p.bytes.start
            + match &p.content {
                Content::Text(l) => l.hit_test(local, p.bytes.len()),
                Content::Math(_) if local.x >= p.size.w * 0.5 => p.bytes.len(),
                Content::Math(_) => 0,
            }
    }
}

#[derive(Default, Copy, Clone)]
struct Selection {
    owner: usize,
    anchor: usize,
    caret: usize,
}

impl Selection {
    fn range(self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }
}

struct Block {
    start: usize,
    layout: Option<(Rect, Rc<Flow>)>,
}

/// One selectable message. Blocks share byte offsets in reading order,
/// independent of Markdown styling, word wrapping and widget nesting.
#[derive(Default)]
struct Document {
    text: String,
    blocks: Vec<Block>,
    selection: Rc<Cell<Selection>>,
}

impl Document {
    fn hit(&self, position: Point) -> usize {
        self.blocks
            .iter()
            .filter_map(|b| {
                let (rect, flow) = b.layout.as_ref()?;
                let dx = position.x - position.x.clamp(rect.x, rect.right());
                let dy = position.y - position.y.clamp(rect.y, rect.bottom());
                Some((dy.abs(), dx.abs(), b.start, rect, flow))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)))
            .map_or(0, |(_, _, start, rect, flow)| {
                start
                    + if position.y < rect.y {
                        0
                    } else {
                        flow.hit(position - rect.origin())
                    }
            })
    }
}

#[derive(Default)]
struct Cache {
    selection: Rc<Cell<Selection>>,
    pressed_link: Option<String>,
    key: u64,
    width: u32,
    flow: Option<Rc<Flow>>,
}

pub struct RichText<M> {
    document: Rc<RefCell<Document>>,
    index: usize,
    literal: Option<TextStyle>,
    spans: Vec<Span>,
    size: f32,
    weight: Weight,
    color: Color,
    on_link: Option<Rc<dyn Fn(String) -> M>>,
    flow: Option<Rc<Flow>>,
}

#[derive(Default)]
pub struct MessageText(Rc<RefCell<Document>>);

impl MessageText {
    pub fn rich<M>(&self, spans: Vec<Span>, size: f32, separator: &str) -> RichText<M> {
        let mut doc = self.0.borrow_mut();
        let index = doc.blocks.len();
        if index != 0 {
            doc.text.push_str(separator);
        }
        let start = doc.text.len();
        doc.blocks.push(Block {
            start,
            layout: None,
        });
        for span in &spans {
            doc.text.push_str(&span.text);
        }
        RichText {
            document: self.0.clone(),
            index,
            literal: None,
            spans,
            size,
            weight: Weight::Regular,
            color: INK,
            on_link: None,
            flow: None,
        }
    }

    pub fn literal<M: 'static>(&self, text: &str, style: TextStyle) -> Element<M> {
        let mut widget = self.rich(
            vec![Span {
                text: text.into(),
                kind: SpanKind::Plain,
            }],
            style.size,
            "\n\n",
        );
        widget.literal = Some(style);
        Element::new(widget)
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

fn flow(
    fonts: &mut Fonts,
    spans: &[Span],
    size: f32,
    weight: Weight,
    color: Color,
    max_w: f32,
) -> Flow {
    let line_box = (size * LEADING).round();
    let mut links = Vec::new();
    // Words with their trailing spaces, each in its span's style.
    let mut pieces = Vec::new();
    let mut offset = 0;
    for span in spans {
        let base = offset;
        offset += span.text.len();
        if let SpanKind::Math { display } = span.kind
            && let Some(formula) = math::formula(&span.text, display, size, color, max_w)
        {
            pieces.push(Piece {
                bytes: base..offset,
                line_bottom: 0.0,
                content: Content::Math(formula.image),
                size: formula.size,
                baseline: formula.baseline,
                display,
                at: Point::default(),
                code: false,
                link: None,
                under: formula.size.w,
            });
            continue;
        }
        let link = match &span.kind {
            SpanKind::Link(url) => {
                links.push(url.clone());
                Some(links.len() - 1)
            }
            _ => None,
        };
        let st = styled(size, weight, &span.kind);
        let code = span.kind == SpanKind::Code;
        // A rejected formula may be a single long, unbroken TeX string.
        let wrap = matches!(span.kind, SpanKind::Math { .. }).then_some(max_w);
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
                    let l = fonts.layout(piece, &st, wrap);
                    pieces.push(Piece {
                        bytes: base + start..base + i,
                        line_bottom: 0.0,
                        size: l.size,
                        baseline: l.lines.first().map_or(0.0, |line| line.baseline),
                        under: advance(&l),
                        content: Content::Text(l),
                        display: false,
                        at: Point::default(),
                        code,
                        link,
                    });
                }
                start = i;
            }
            i += 1;
        }
    }
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let mut line_start = 0;
    let mut widest = 0.0f32;
    let finish_line = |line: &mut [Piece], y: f32| {
        // A fraction can extend above and below all the other words.
        let base = line.iter().map(|p| p.baseline).fold(0.0, f32::max);
        let descent = line
            .iter()
            .map(|p| p.size.h - p.baseline)
            .fold(0.0, f32::max);
        let height = base + descent;
        let has_math = line.iter().any(|p| matches!(p.content, Content::Math(_)));
        let pad = ((line_box - height) * 0.5).max(if has_math { S1 * 0.5 } else { 0.0 });
        for p in line {
            p.line_bottom = y + height + 2.0 * pad;
            p.at.y = y + pad + base - p.baseline;
        }
        height + 2.0 * pad
    };
    for i in 0..pieces.len() {
        if i > line_start
            && (pieces[i].display || pieces[i - 1].display || x + pieces[i].size.w > max_w)
        {
            y += finish_line(&mut pieces[line_start..i], y);
            line_start = i;
            x = 0.0;
        }
        let p = &mut pieces[i];
        if p.display {
            x = (max_w - p.size.w) * 0.5;
        }
        p.at.x = x;
        widest = widest.max(x + p.size.w);
        x += p.under;
    }
    if pieces.len() > line_start {
        y += finish_line(&mut pieces[line_start..], y);
    }
    // The last word of a link, and the last on a line, stop at the word.
    for i in 0..pieces.len() {
        let next_same = pieces.get(i + 1).is_some_and(|n| {
            n.link.is_some() && n.link == pieces[i].link && n.at.y == pieces[i].at.y
        });
        if !next_same {
            pieces[i].under = pieces[i].size.w;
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
        if let Some(style) = self.literal {
            style.family.hash(&mut h);
            style.line_height.to_bits().hash(&mut h);
        }
        self.size.to_bits().hash(&mut h);
        self.color.hash(&mut h);
        format!("{:?}", self.weight).hash(&mut h);
        h.finish()
    }
    fn link_at(&self, p: Point) -> Option<String> {
        let f = self.flow.as_ref()?;
        f.pieces
            .iter()
            .find(|pc| {
                let Content::Text(layout) = &pc.content else {
                    return false;
                };
                pc.link.is_some()
                    && Rect::new(pc.at.x, pc.at.y - 2.0, advance(layout), pc.size.h + 4.0)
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
            let f = Rc::new(if let Some(style) = self.literal {
                let text = &self.spans[0].text;
                let layout = cx.fonts.layout(text, &style, Some(max_w));
                Flow {
                    size: layout.size,
                    links: Vec::new(),
                    pieces: vec![Piece {
                        bytes: 0..text.len(),
                        line_bottom: layout.size.h,
                        size: layout.size,
                        at: Point::ZERO,
                        baseline: 0.0,
                        display: false,
                        link: None,
                        code: false,
                        under: 0.0,
                        content: Content::Text(layout),
                    }],
                }
            } else {
                flow(
                    cx.fonts,
                    &self.spans,
                    self.size,
                    self.weight,
                    self.color,
                    max_w,
                )
            });
            let cache = cx.state::<Cache>();
            if cache.key != key {
                *cache = Cache::default();
            }
            cache.key = key;
            cache.width = width;
            cache.flow = Some(f.clone());
            f
        };
        // Wisp rebuilds widgets on app updates. Keep the shared selection
        // in the first block's retained state across those updates.
        let mut doc = self.document.borrow_mut();
        if self.index == 0 {
            doc.selection = cx.state::<Cache>().selection.clone();
        }
        // Scrolled-out blocks may be culled during paint.
        doc.blocks[self.index].layout = None;
        let size = if self.literal.is_some() {
            f.size
        } else {
            Size::new(max_w, f.size.h)
        };
        self.flow = Some(f);
        bc.constrain(size)
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let Some(f) = &self.flow else { return };
        let mut doc = self.document.borrow_mut();
        let block = &mut doc.blocks[self.index];
        block.layout = Some((Rect::from_origin_size(cx.painter.origin(), size), f.clone()));
        let start = block.start;
        let selection = doc.selection.get().range();
        for p in &f.pieces {
            if p.code {
                let r = Rect::new(p.at.x - 3.0, p.at.y - 1.0, p.size.w + 6.0, p.size.h + 2.0);
                cx.painter.fill(r, Radii::all(RADIUS_MARK), FIELD);
            }
            let offset = start + p.bytes.start;
            if !selection.is_empty()
                && selection.end > offset
                && selection.start < start + p.bytes.end
            {
                let color = cx.theme.selection;
                match &p.content {
                    Content::Text(layout) => {
                        for r in layout.selection_rects(
                            selection.start.saturating_sub(offset),
                            selection.end - offset,
                        ) {
                            cx.painter.fill(r.translate(p.at), Radii::ZERO, color);
                        }
                    }
                    Content::Math(_) => {
                        cx.painter
                            .fill(Rect::from_origin_size(p.at, p.size), Radii::ZERO, color)
                    }
                }
            }
            match &p.content {
                Content::Text(layout) => cx.painter.text(layout, p.at, self.color),
                Content::Math(image) => cx.painter.image(
                    image,
                    Rect::new(p.at.x, p.at.y, p.size.w, p.size.h),
                    Radii::ZERO,
                    1.0,
                ),
            }
            if p.link.is_some() {
                let base = p.at.y + p.baseline + 2.0;
                cx.painter.fill(
                    Rect::new(p.at.x, base.round(), p.under, 1.0),
                    Radii::ZERO,
                    INK_2,
                );
            }
        }
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, _size: Size) -> bool {
        let doc = self.document.borrow();
        let mut selection = doc.selection.get();
        match ev {
            Event::Pointer(p) => {
                let Some((rect, _)) = &doc.blocks[self.index].layout else {
                    return false;
                };
                let pos = rect.origin() + p.pos;
                match p.kind {
                    PointerKind::Down(MouseButton::Left) => {
                        let anchor = doc.hit(pos);
                        selection = Selection {
                            owner: self.index,
                            anchor,
                            caret: anchor,
                        };
                        cx.state::<Cache>().pressed_link = self.link_at(p.pos);
                        cx.request_focus();
                        cx.capture_pointer();
                    }
                    PointerKind::Move | PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                        selection.caret = doc.hit(pos);
                        if selection.caret != selection.anchor {
                            cx.state::<Cache>().pressed_link = None;
                        }
                        if matches!(p.kind, PointerKind::Up(_))
                            && let Some(url) = cx.state::<Cache>().pressed_link.take()
                            && let Some(on_link) = &self.on_link
                            && self.link_at(p.pos).as_ref() == Some(&url)
                        {
                            cx.emit(on_link(url));
                        }
                    }
                    _ => return false,
                }
            }
            Event::FocusLost if selection.owner == self.index => selection = Selection::default(),
            Event::Key(k) if k.mods.command() && k.key == Key::Char('c') => {
                if let Some(text) = doc.text.get(selection.range()).filter(|s| !s.is_empty()) {
                    cx.clipboard_set(text.to_owned());
                    return true;
                }
                return false;
            }
            _ => return false,
        }
        doc.selection.set(selection);
        cx.request_paint();
        true
    }

    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Text)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::inline;

    #[test]
    fn formulas_share_the_text_baseline_and_display_on_their_own_line() {
        let spans =
            inline(r"See \(\frac{a}{b}\) here.\[\boxed{F_n=\frac{\varphi^n-\psi^n}{\sqrt5}}\]Next");
        let f = flow(
            &mut Fonts::system(),
            &spans,
            SIZE_M,
            Weight::Regular,
            INK,
            320.0,
        );
        let formula = &f.pieces[1];
        assert!(matches!(formula.content, Content::Math(_)));
        let base = |p: &Piece| p.at.y + p.baseline;
        assert!((base(&f.pieces[0]) - base(formula)).abs() < 0.01);
        let display = f.pieces.iter().find(|p| p.display).unwrap();
        assert!((2.0 * display.at.x + display.size.w - 320.0).abs() < 0.01);
        assert!(formula.at.y + formula.size.h <= display.at.y);
        assert!(display.at.y + display.size.h <= f.pieces.last().unwrap().at.y);
    }

    #[test]
    fn math_is_cached_fits_narrow_columns_and_falls_back_to_source() {
        let source = r"$$\int_0^1 x^2\,dx=\frac{1}{3}$$";
        let full = math::formula(source, true, SIZE_M, INK, COLUMN_W).unwrap();
        let small = math::formula(source, true, SIZE_M, INK, 70.0).unwrap();
        assert_eq!(full.image, small.image);
        assert!(full.size.w > small.size.w && small.size.w == 70.0);
        assert!(full.image.pixels().iter().any(|&px| px != 0));
        let spans = inline(r"$\unknown{z}$");
        let f = flow(
            &mut Fonts::system(),
            &spans,
            SIZE_M,
            Weight::Regular,
            INK,
            COLUMN_W,
        );
        assert!(
            matches!(&f.pieces[0].content, Content::Text(l) if l.cells.len() == spans[0].text.len())
        );
        assert!(math::formula(r"$x\hspace{10000em}y$", false, SIZE_M, INK, COLUMN_W).is_none());
    }
}
