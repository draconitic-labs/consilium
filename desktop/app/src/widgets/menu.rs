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
    key: Option<String>,
    pub label: String,
    pub detail: Option<String>,
    pub msg: Option<M>,
    pub current: bool,
    pub kind: ItemKind,
}

impl<M> MenuItem<M> {
    pub fn item(label: impl Into<String>, detail: Option<String>, current: bool, msg: M) -> Self {
        MenuItem {
            key: None,
            label: label.into(),
            detail,
            msg: Some(msg),
            current,
            kind: ItemKind::Item,
        }
    }
    pub fn with_key(mut self, key: String) -> Self {
        self.key = Some(key);
        self
    }
    fn key(&self) -> &String {
        self.key.as_ref().unwrap_or(&self.label)
    }
    pub fn note(label: impl Into<String>) -> Self {
        MenuItem {
            key: None,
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
    keys: Vec<String>,
    scroll: f32,
    focused: bool,
}

const PAD: f32 = S1;

type Search<M> = (String, fn(String) -> M);

pub struct Menu<M> {
    items: Vec<MenuItem<M>>,
    on_close: M,
    open: u64,
    min_w: f32,
    max_w: f32,
    max_h: f32,
    row_height: f32,
    name: String,
    search: Option<Search<M>>,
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
        max_w: 440.0,
        max_h: 420.0,
        row_height: ROW,
        name: name.into(),
        search: None,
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
    pub fn search(mut self, query: String, update: fn(String) -> M) -> Self {
        self.search = Some((query, update));
        self
    }
    pub fn local_models(mut self) -> Self {
        // Keep the release, quantization and engine readable above the window.
        self.row_height = ROW + S4;
        self.max_w = 540.0;
        self.max_h = 7.0 * self.row_height + 2.0 * PAD;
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
        (self.content_h + PAD * 2.0).min(self.max_h)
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
        self.max_h = self.max_h.min(bc.max.h);
        let max_w = bc.max.w.min(self.max_w);
        let stacked = self.row_height > ROW;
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
            let width = if stacked {
                label.size.w.max(detail.size.w)
            } else if it.detail.is_some() {
                label.size.w + S4 + detail.size.w
            } else {
                label.size.w
            };
            natural = natural.max(S3 * 2.0 + width + PAD * 2.0);
            measured.push((label, detail));
        }
        let w = natural.min(max_w);
        self.laid.clear();
        self.rows.clear();
        let mut y = 0.0;
        for (it, (label, detail)) in self.items.iter().zip(measured) {
            let space = w - S3 * 2.0 - PAD * 2.0;
            let room = if stacked || it.detail.is_none() {
                space
            } else {
                space - detail.size.w - S4
            };
            let label = if label.size.w > room {
                let (size, weight) = if it.current {
                    (SIZE_S, Weight::SemiBold)
                } else {
                    (SIZE_S, Weight::Regular)
                };
                fit(cx.fonts, &it.label, &style(size, weight), room)
            } else {
                label
            };
            let h = self.row_height;
            let detail = if stacked && detail.size.w > space {
                fit(
                    cx.fonts,
                    it.detail.as_deref().unwrap_or(""),
                    &style(SIZE_XS, Weight::Regular),
                    space,
                )
            } else {
                detail
            };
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
                keys: self.items.iter().map(|item| item.key().clone()).collect(),
                ..Default::default()
            };
            self.keep_visible(st);
        } else if st.keys.iter().ne(self.items.iter().map(MenuItem::key)) {
            // A newly downloaded model can move the highlighted row. Keep
            // that row under the pointer, or clear it if it disappeared.
            if let Some(old) = st.hi {
                st.hi = self
                    .items
                    .iter()
                    .position(|item| item.key() == &st.keys[old]);
                if let Some(new) = st.hi {
                    st.scroll += (new as f32 - old as f32) * self.row_height;
                }
            }
            if self.search.is_some() && st.keys.first() != self.items.first().map(MenuItem::key) {
                st.hi = first;
                st.scroll = 0.;
            }
            st.keys = self.items.iter().map(|item| item.key().clone()).collect();
        }
        // Wheel scrolling must survive a layout pass without snapping back
        // to the previous highlight. Only opening and keys should reveal it.
        let max_scroll = (self.content_h - (self.viewport() - PAD * 2.0)).max(0.0);
        st.scroll = st.scroll.clamp(0.0, max_scroll);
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
            let stacked = self.row_height > ROW && it.detail.is_some();
            let block = label.size.h + if stacked { detail.size.h } else { 0.0 };
            let ty = (y + (h - block) * 0.5).round();
            cx.painter.text(label, Point::new(PAD + S3, ty), ink);
            if it.detail.is_some() {
                let at = if stacked {
                    Point::new(PAD + S3, ty + label.size.h)
                } else {
                    Point::new(
                        size.w - PAD - S3 - detail.size.w,
                        (y + (h - detail.size.h) * 0.5).round(),
                    )
                };
                cx.painter
                    .text(detail, at, if stacked { INK_2 } else { INK_3 });
            }
        }
        cx.painter.pop_clip();
        // A thin bar shows there is more to scroll to.
        let view = size.h - PAD * 2.0;
        if self.content_h > view {
            let h = (view * view / self.content_h).max(24.0);
            let y = PAD + (view - h) * (scroll / (self.content_h - view).max(1.0));
            cx.painter
                .fill(Rect::new(size.w - 6.0, y, 3.0, h), Radii::all(1.5), CORONA);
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
                        st.hi = self
                            .row_at(p.pos.y, st.scroll)
                            .filter(|&i| self.choosable(i));
                        cx.request_paint();
                        true
                    }
                    _ => true,
                }
            }
            Event::Key(k) => {
                if let Some((input, emit)) = &self.search {
                    let mut q = input.clone();
                    match k.key {
                        Key::Backspace => {
                            q.pop();
                        }
                        Key::Space => q.push(' '),
                        Key::Char(c)
                            if !k.mods.command()
                                && !k.mods.alt
                                && !k.mods.logo
                                && !c.is_control() =>
                        {
                            // Preserve first-letter cycling in a searchable
                            // list. A different next letter extends the query.
                            let cycle = c.is_alphanumeric()
                                && input.chars().eq(std::iter::once(c))
                                && self
                                    .items
                                    .iter()
                                    .filter(|i| {
                                        i.msg.is_some()
                                            && i.label
                                                .starts_with(|ch: char| ch.eq_ignore_ascii_case(&c))
                                    })
                                    .nth(1)
                                    .is_some();
                            if !cycle {
                                q.push(c);
                            }
                        }
                        _ => {}
                    }
                    if q != *input {
                        cx.emit(emit(q));
                        return true;
                    }
                }
                let hi = cx.state::<MenuState>().hi;
                let next = match k.key {
                    Key::Down => self.step(hi, true),
                    Key::Up => self.step(hi, false),
                    Key::Home => self.step(None, true),
                    Key::End => self.step(None, false),
                    Key::Char(c)
                        if c.is_alphanumeric()
                            && !k.mods.command()
                            && !k.mods.alt
                            && !k.mods.logo =>
                    {
                        // A repeated first letter cycles through matching options.
                        let n = self.items.len();
                        let start = hi.map_or(0, |i| i + 1);
                        (start..start + n)
                            .map(|i| i % n)
                            .find(|&i| {
                                self.choosable(i)
                                    && self.items[i]
                                        .label
                                        .starts_with(|ch: char| ch.eq_ignore_ascii_case(&c))
                            })
                            .or(hi)
                    }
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

    fn access(&self, cx: &AccessCx) -> Access {
        let mut access = Access::new(Role::List).name(self.name.clone());
        if let Some(item) = cx
            .state::<MenuState>()
            .and_then(|state| state.hi)
            .and_then(|i| self.items.get(i))
        {
            access.description = match &item.detail {
                Some(detail) => format!("{} · {detail}", item.label),
                None => item.label.clone(),
            };
        }
        access
    }
    fn focusable(&self) -> bool {
        true
    }
    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Pointer)
    }
}
