//! The agent selector: one tab for each running agent in the strip along
//! the bottom of the Agents place, like the window list of a terminal
//! multiplexer. A tab shows the agent's state as a dot (lit while it works,
//! amber and lit while it waits for the user), its channel number, its
//! name, and its state in words with how long ago it last did something.
//! Subagents follow their parent, joined to it by an elbow rule. The current
//! tab is held in corona corner brackets and set in a heavier weight.

use super::{fit, focus_ring, state_dot, style};
use crate::tokens::*;
use wisp::Color;
use wisp::event::{Cursor, Event, Key, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{TextLayout, Weight};
use wisp::ui::access::{Access, AccessAction, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

/// A tab's width when there is room, and the least it shrinks to before the
/// tabs wrap onto another row.
pub const TAB_W: f32 = 212.0;
pub const TAB_MIN: f32 = 150.0;

/// How an agent stands, as the dock draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Working,
    Waiting,
    Idle,
    Finished,
}

impl Standing {
    pub fn of(status: &str) -> Standing {
        match status {
            "busy" => Standing::Working,
            "waiting" => Standing::Waiting,
            "done" => Standing::Finished,
            _ => Standing::Idle,
        }
    }
    pub fn words(self) -> &'static str {
        match self {
            Standing::Working => "Working",
            Standing::Waiting => "Waiting for you",
            Standing::Idle => "Idle",
            Standing::Finished => "Finished",
        }
    }
    /// The words where room is short.
    pub fn short(self) -> &'static str {
        match self {
            Standing::Waiting => "Waiting",
            other => other.words(),
        }
    }
    /// The dot's colour and whether it is lit.
    pub fn dot(self) -> (Color, bool) {
        match self {
            Standing::Working => (CORONA, true),
            Standing::Waiting => (ATTENTION, true),
            Standing::Idle => (INK_3, false),
            Standing::Finished => (EDGE, false),
        }
    }
}

/// Lays the tabs out in a row, all one width: as wide as `TAB_W` when they
/// fit, narrower down to `TAB_MIN`, and onto further rows past that.
pub struct DockRow<M> {
    tabs: Vec<Element<M>>,
    height: f32,
}

pub fn dock_row<M>(tabs: Vec<Element<M>>, height: f32) -> DockRow<M> {
    DockRow { tabs, height }
}

impl<M: 'static> DockRow<M> {
    pub fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M> Widget<M> for DockRow<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let n = self.tabs.len().max(1) as f32;
        let room = if bc.max.w.is_finite() {
            bc.max.w
        } else {
            n * (TAB_W + S1)
        };
        let per_row = ((room + S1) / (TAB_MIN + S1)).floor().max(1.0).min(n);
        let w = ((room + S1) / per_row - S1).min(TAB_W).floor();
        let per_row = per_row as usize;
        let mut rows = 0;
        for (i, t) in self.tabs.iter_mut().enumerate() {
            let (r, c) = (i / per_row, i % per_row);
            t.layout(cx, Constraints::tight(Size::new(w, self.height)));
            t.set_pos(Point::new(
                c as f32 * (w + S1),
                r as f32 * (self.height + S1),
            ));
            rows = r + 1;
        }
        let h = rows as f32 * self.height + rows.saturating_sub(1) as f32 * S1;
        bc.constrain(Size::new(room, h))
    }

    fn children(&self) -> &[Element<M>] {
        &self.tabs
    }

    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.tabs
    }
}

pub struct AgentTab<M> {
    name: String,
    standing: Standing,
    when: String,
    channel: usize,
    current: bool,
    sub: bool,
    on_open: M,
    laid: [TextLayout; 4],
}

/// The room for a tab's channel number before its dot.
const CHANNEL_W: f32 = 30.0;

pub fn agent_tab<M>(
    name: impl Into<String>,
    standing: Standing,
    when: impl Into<String>,
    channel: usize,
    current: bool,
    sub: bool,
    on_open: M,
) -> AgentTab<M> {
    AgentTab {
        name: name.into(),
        standing,
        when: when.into(),
        channel,
        current,
        sub,
        on_open,
        laid: Default::default(),
    }
}

impl<M: Clone + 'static> AgentTab<M> {
    pub fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M> AgentTab<M> {
    fn inset(&self) -> f32 {
        if self.sub { S4 } else { 0.0 }
    }
}

impl<M: Clone> Widget<M> for AgentTab<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let w = if bc.max.w.is_finite() {
            bc.max.w
        } else {
            TAB_W
        };
        let text_x = self.inset() + CHANNEL_W + DOT + S2;
        let room = w - text_x - S3;
        let weight = if self.current {
            Weight::SemiBold
        } else {
            Weight::Medium
        };
        let name = fit(cx.fonts, &self.name, &style(SIZE_S, weight), room);
        // "Waiting for you" gives way to "Waiting" when the time would not
        // fit beside it; the amber dot and the top bar still say for whom.
        let words_style = style(SIZE_XS, Weight::Medium);
        let mut words = cx.fonts.layout(self.standing.words(), &words_style, None);
        let time_w = cx
            .fonts
            .layout(&self.when, &super::mono(SIZE_XS), None)
            .size
            .w;
        if words.size.w + S2 + time_w > room {
            words = cx.fonts.layout(self.standing.short(), &words_style, None);
        }
        let when = fit(
            cx.fonts,
            &self.when,
            &super::mono(SIZE_XS),
            room - words.size.w - S2,
        );
        let channel = cx
            .fonts
            .layout(&format!("{:02}", self.channel), &super::mono(SIZE_XS), None);
        self.laid = [name, words, when, channel];
        let h = if bc.max.h.is_finite() {
            bc.max.h
        } else {
            DOCK_H
        };
        bc.constrain(Size::new(w, h))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let x0 = self.inset();
        let r = Rect::new(x0, 0.0, size.w - x0, size.h);
        if self.sub {
            // The elbow that joins a subagent to its parent.
            cx.painter.fill(
                Rect::new(S1, 0.0, 1.0, (size.h * 0.5).round()),
                Radii::ZERO,
                LINE,
            );
            cx.painter.fill(
                Rect::new(S1, (size.h * 0.5).round(), x0 - S2, 1.0),
                Radii::ZERO,
                LINE,
            );
        }
        let bg = if cx.is_active() {
            PRESS
        } else if cx.is_hovered() {
            HOVER
        } else {
            Color::TRANSPARENT
        };
        cx.painter.fill(r, Radii::all(RADIUS), bg);
        if self.current {
            super::brackets(cx, r.inflate(-1.0), 8.0, CORONA);
        }
        if cx.is_focused() {
            focus_ring(cx, r.inflate(-1.0), RADIUS);
        }
        let [name, words, when, channel] = &self.laid;
        let block = name.size.h + 2.0 + words.size.h;
        let top = ((size.h - block) * 0.5).round();
        cx.painter.text(
            channel,
            Point::new(r.x + S2, top + (name.size.h - channel.size.h) * 0.5),
            INK_3,
        );
        let (dot, lit) = self.standing.dot();
        state_dot(
            cx,
            Point::new(r.x + CHANNEL_W + DOT * 0.5, top + name.size.h * 0.5),
            dot,
            lit,
        );
        let tx = r.x + CHANNEL_W + DOT + S2;
        cx.painter.text(name, Point::new(tx, top), INK);
        let y2 = top + name.size.h + 2.0;
        let ink = if self.standing == Standing::Waiting {
            ATTENTION
        } else {
            INK_2
        };
        cx.painter.text(words, Point::new(tx, y2), ink);
        cx.painter
            .text(when, Point::new(tx + words.size.w + S2, y2), INK_3);
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Down(MouseButton::Left) => {
                    cx.capture_pointer();
                    cx.request_paint();
                    true
                }
                PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                    if p.pos.x >= 0.0 && p.pos.y >= 0.0 && p.pos.x < size.w && p.pos.y < size.h {
                        cx.emit(self.on_open.clone());
                    }
                    true
                }
                _ => false,
            },
            Event::Key(k) if k.key == Key::Enter || k.key == Key::Space => {
                cx.emit(self.on_open.clone());
                true
            }
            Event::Access(AccessAction::Click) => {
                cx.emit(self.on_open.clone());
                true
            }
            _ => false,
        }
    }

    fn access(&self, _cx: &AccessCx) -> Access {
        Access {
            name: self.name.clone(),
            description: format!("{}, {}", self.standing.words(), self.when),
            checked: Some(self.current),
            ..Access::new(Role::Button)
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Pointer)
    }
}
