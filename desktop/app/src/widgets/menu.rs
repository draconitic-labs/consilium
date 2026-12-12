//! A menu of choices, opened over the window against its picker.
//!
//! Up and Down move, Enter chooses, Escape closes, a click outside closes
//! (the scrim under it does that). The item in use takes the pressed surface
//! and a semibold name; the item under the pointer or the keyboard takes the
//! hover surface.

use super::{FOCUS_TOKEN, fit, style};
use crate::tokens::*;
use std::time::Duration;
use wisp::event::{Cursor, Event, Key, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{TextLayout, Weight};
use wisp::ui::access::{Access, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Item,
    /// A sentence in place of items (nothing to choose, still loading).
    Note,
}

pub struct MenuItem<M> {
    pub label: String,
    pub detail: Option<String>,
    pub msg: Option<M>,
    pub current: bool,
    pub kind: ItemKind,
}

impl<M> MenuItem<M> {
    pub fn item(label: impl Into<String>, detail: Option<String>, current: bool, msg: M) -> Self {
        MenuItem {
            label: label.into(),
            detail,
            msg: Some(msg),
            current,
            kind: ItemKind::Item,
        }
    }
    pub fn note(label: impl Into<String>) -> Self {
        MenuItem {
            label: label.into(),
            detail: None,
            msg: None,
            current: false,
            kind: ItemKind::Note,
        }
    }
}

#[derive(Default)]
struct MenuState {
    open: u64,
    hi: Option<usize>,
    scroll: f32,
    focused: bool,
}

const MAX_H: f32 = 420.0;
const PAD: f32 = S1;

pub struct Menu<M> {
    items: Vec<MenuItem<M>>,
    on_close: M,
    open: u64,
    min_w: f32,
    name: String,
    laid: Vec<(TextLayout, TextLayout)>,
    rows: Vec<(f32, f32)>,
    content_h: f32,
}

/// `open` changes each time the menu opens, so it starts on the item in use.
pub fn menu<M>(
    name: impl Into<String>,
    items: Vec<MenuItem<M>>,
    open: u64,
    on_close: M,
) -> Menu<M> {
    Menu {
        items,
        on_close,
        open,
        min_w: 200.0,
        name: name.into(),
        laid: Vec::new(),
        rows: Vec::new(),
        content_h: 0.0,
    }
}

impl<M: Clone + 'static> Menu<M> {
    pub fn min_width(mut self, w: f32) -> Self {
        self.min_w = w;
        self
    }
    pub fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M> Menu<M> {
    fn choosable(&self, i: usize) -> bool {
        self.items
            .get(i)
            .is_some_and(|it| it.kind == ItemKind::Item && it.msg.is_some())
    }
    fn step(&self, from: Option<usize>, down: bool) -> Option<usize> {
        let n = self.items.len();
        let mut i = from
            .map(|i| i as isize)
            .unwrap_or(if down { -1 } else { n as isize });
        loop {
            i += if down { 1 } else { -1 };
            if i < 0 || i >= n as isize {
                return from;
            }
            if self.choosable(i as usize) {
                return Some(i as usize);
            }
        }
    }
    fn row_at(&self, y: f32, scroll: f32) -> Option<usize> {
        let y = y + scroll - PAD;
        self.rows
            .iter()
            .position(|&(top, h)| y >= top && y < top + h)
    }
    fn viewport(&self) -> f32 {
        (self.content_h + PAD * 2.0).min(MAX_H)
    }
    fn keep_visible(&self, st: &mut MenuState) {
        if let Some(i) = st.hi {
            let (top, h) = self.rows[i];
            let view = self.viewport() - PAD * 2.0;
            if top < st.scroll {
                st.scroll = top;
            } else if top + h > st.scroll + view {
                st.scroll = top + h - view;
            }
        }
    }
}

impl<M: Clone> Widget<M> for Menu<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let max_w = bc.max.w.min(440.0);
        let mut natural: f32 = self.min_w;
        let mut measured = Vec::with_capacity(self.items.len());
        for it in &self.items {
            let (size, weight) = if it.current {
                (SIZE_S, Weight::SemiBold)
            } else {
                (SIZE_S, Weight::Regular)
            };
            let label = cx.fonts.layout(&it.label, &style(size, weight), None);
            let detail = it
                .detail
                .as_deref()
                .map(|d| cx.fonts.layout(d, &style(SIZE_XS, Weight::Regular), None))
                .unwrap_or_default();
            natural = natural.max(
                S3 * 2.0
                    + label.size.w
                    + if it.detail.is_some() {
                        S4 + detail.size.w
                    } else {
                        0.0
                    }
                    + PAD * 2.0,
            );
            measured.push((label, detail));
        }
        let w = natural.min(max_w);
        self.laid.clear();
        self.rows.clear();
        let mut y = 0.0;
        for (it, (label, detail)) in self.items.iter().zip(measured) {
            let label = if label.size.w > w - S3 * 2.0 - PAD * 2.0 - detail.size.w {
                let (size, weight) = if it.current {
                    (SIZE_S, Weight::SemiBold)
                } else {
                    (SIZE_S, Weight::Regular)
                };
                fit(
                    cx.fonts,
                    &it.label,
                    &style(size, weight),
                    w - S3 * 2.0 - PAD * 2.0 - detail.size.w - S4,
                )
            } else {
                label
            };
            let h = ROW;
            self.rows.push((y, h));
            y += h;
            self.laid.push((label, detail));
        }
        self.content_h = y;
        let open = self.open;
        let current = self
            .items
            .iter()
            .position(|it| it.current && it.msg.is_some());
        let first = self.step(None, true);
        let st = cx.state::<MenuState>();
        if st.open != open {
            *st = MenuState {
                open,
                hi: current.or(first),
                scroll: 0.0,
                focused: false,
            };
        }
        let mut st_copy = MenuState {
            open: st.open,
            hi: st.hi,
            scroll: st.scroll,
            focused: st.focused,
        };
        self.keep_visible(&mut st_copy);
        let max_scroll = (self.content_h - (self.viewport() - PAD * 2.0)).max(0.0);
        let st = cx.state::<MenuState>();
        st.scroll = st_copy.scroll.clamp(0.0, max_scroll);
        bc.constrain(Size::new(w, self.viewport()))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let r = Rect::from_origin_size(Point::ZERO, size);
        cx.painter.fill(r, Radii::all(RADIUS_FLOAT), RAISED);
        cx.painter.border(r, Radii::all(RADIUS_FLOAT), 1.0, EDGE);
        let (hi, scroll, focused) = cx
            .state::<MenuState>()
            .map(|s| (s.hi, s.scroll, s.focused))
            .unwrap_or((None, 0.0, false));
        if !focused {
            cx.request_timer(Duration::ZERO, FOCUS_TOKEN);
        }
        cx.painter.push_clip(r.inflate(-1.0));
        for (i, (it, (label, detail))) in self.items.iter().zip(&self.laid).enumerate() {
            let (top, h) = self.rows[i];
            let y = PAD + top - scroll;
            if y + h < 0.0 || y > size.h {
                continue;
            }
            let row = Rect::new(PAD, y, size.w - PAD * 2.0, h);
            if it.current && it.kind == ItemKind::Item {
                cx.painter.fill(row, Radii::all(RADIUS_MARK + 1.0), PRESS);
            } else if hi == Some(i) {
                cx.painter.fill(row, Radii::all(RADIUS_MARK + 1.0), HOVER);
            }
            if hi == Some(i) && it.current {
                cx.painter
                    .border(row, Radii::all(RADIUS_MARK + 1.0), 1.0, EDGE);
            }
            let ink = match it.kind {
                ItemKind::Note => INK_2,
                ItemKind::Item if it.msg.is_none() => INK_3,
                ItemKind::Item => INK,
            };
            let ty = (y + (h - label.size.h) * 0.5).round();
            cx.painter.text(label, Point::new(PAD + S3, ty), ink);
            if it.detail.is_some() {
                let dy = (y + (h - detail.size.h) * 0.5).round();
                cx.painter.text(
                    detail,
                    Point::new(size.w - PAD - S3 - detail.size.w, dy),
                    INK_3,
                );
            }
        }
        cx.painter.pop_clip();
        // A thin bar shows there is more to scroll to.
        let view = size.h - PAD * 2.0;
        if self.content_h > view {
            let h = (view * view / self.content_h).max(24.0);
            let y = PAD + (view - h) * (scroll / (self.content_h - view).max(1.0));
            cx.painter
                .fill(Rect::new(size.w - 5.0, y, 3.0, h), Radii::all(1.5), EDGE);
        }
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        match ev {
            Event::Timer(FOCUS_TOKEN) => {
                cx.request_focus();
                cx.state::<MenuState>().focused = true;
                true
            }
            Event::Pointer(p) => {
                let scroll = cx.state::<MenuState>().scroll;
                let at = self.row_at(p.pos.y, scroll).filter(|&i| self.choosable(i));
                match p.kind {
                    PointerKind::Move => {
                        if at.is_some() && cx.state::<MenuState>().hi != at {
                            cx.state::<MenuState>().hi = at;
                            cx.request_paint();
                        }
                        true
                    }
                    PointerKind::Down(MouseButton::Left) => {
                        cx.capture_pointer();
                        true
                    }
                    PointerKind::Up(MouseButton::Left) => {
                        let inside = p.pos.x >= 0.0
                            && p.pos.x < size.w
                            && p.pos.y >= 0.0
                            && p.pos.y < size.h;
                        if let (true, Some(i)) = (inside, at) {
                            if let Some(m) = self.items[i].msg.clone() {
                                cx.emit(m);
                            }
                        }
                        true
                    }
                    PointerKind::Wheel { dy, .. } => {
                        let max = (self.content_h - (size.h - PAD * 2.0)).max(0.0);
                        let st = cx.state::<MenuState>();
                        st.scroll = (st.scroll + dy).clamp(0.0, max);
                        cx.request_paint();
                        true
                    }
                    _ => true,
                }
            }
            Event::Key(k) => {
                let hi = cx.state::<MenuState>().hi;
                let next = match k.key {
                    Key::Down => self.step(hi, true),
                    Key::Up => self.step(hi, false),
                    Key::Home => self.step(None, true),
                    Key::End => self.step(None, false),
                    Key::Enter | Key::Space => {
                        if let Some(m) = hi.and_then(|i| self.items[i].msg.clone()) {
                            cx.emit(m);
                        }
                        return true;
                    }
                    Key::Escape | Key::Tab => {
                        cx.emit(self.on_close.clone());
                        return true;
                    }
                    _ => return false,
                };
                let mut st = MenuState {
                    hi: next,
                    ..std::mem::take(cx.state::<MenuState>())
                };
                self.keep_visible(&mut st);
                *cx.state::<MenuState>() = st;
                cx.request_paint();
                true
            }
            _ => false,
        }
    }

    fn access(&self, _cx: &AccessCx) -> Access {
        Access::new(Role::List).name(self.name.clone())
    }
    fn focusable(&self) -> bool {
        true
    }
    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Pointer)
    }
}
