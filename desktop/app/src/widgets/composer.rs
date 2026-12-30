//! The message field. wisp's text field does the editing; this wraps it so
//! Enter sends and Shift+Enter starts a new line (wisp's multi-line field
//! sends on Ctrl+Enter, which still works), and so the field grows with
//! what is typed, up to ten lines on a tall window, then scrolls.

use super::FOCUS_TOKEN;
use crate::tokens::*;
use std::time::Duration;
use wisp::event::{Cursor, Event, ImeState, Key};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{FamilyId, TextStyle};
use wisp::ui::access::Access;
use wisp::ui::widgets::TextInput;
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

const MAX_LINES: usize = 10;
// The parent has already subtracted model controls and open panels.
// Keep the toolbar, conversation header and recent messages in view.
const RESERVED: f32 = CONTROL + S2 + 72.0 + 132.0;

pub struct ChatInput<M> {
    inner: TextInput<M>,
    value: String,
    on_send: Option<M>,
    focus_now: Option<M>,
    /// A reply is streaming in: light runs along the rule (with motion on;
    /// without, the rule is lit and still).
    live: Option<bool>,
}

/// `on_send` is `None` while sending is not possible (the field still edits).
pub fn chat_input<M: 'static>(
    value: &str,
    placeholder: &str,
    on_input: impl Fn(String) -> M + 'static,
    on_send: Option<M>,
) -> ChatInput<M> {
    ChatInput {
        inner: TextInput::new(value.to_string())
            .placeholder(placeholder.to_string())
            .on_input(on_input)
            .text_size(SIZE_M)
            .multiline(1),
        value: value.to_string(),
        on_send,
        focus_now: None,
        live: None,
    }
}

impl<M: Clone + 'static> ChatInput<M> {
    /// Take keyboard focus; `done` tells the app it happened.
    pub fn focus_now(mut self, want: bool, done: M) -> Self {
        if want {
            self.focus_now = Some(done);
        }
        self
    }
    /// Light the rule while a reply streams; `motion` lets it run.
    pub fn live(mut self, on: bool, motion: bool) -> Self {
        self.live = on.then_some(motion);
        self
    }
    pub fn el(self) -> Element<M> {
        Element::new(self).fill_width()
    }
}

impl<M: Clone> Widget<M> for ChatInput<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        // The text field pads 10 px each side; count the lines the value
        // takes at that width and show that many.
        let width = if bc.max.w.is_finite() {
            bc.max.w
        } else {
            COLUMN_W
        };
        let st = TextStyle {
            family: FamilyId::SANS,
            size: SIZE_M,
            line_height: 1.35,
            ..Default::default()
        };
        let shown = if self.value.ends_with('\n') {
            format!("{} ", self.value)
        } else {
            self.value.clone()
        };
        let room = ((bc.max.h - RESERVED - 14.0) / cx.fonts.line_height(&st)) as usize;
        let lines = cx
            .fonts
            .layout(&shown, &st, Some((width - 20.0).max(1.0)))
            .lines
            .len()
            .clamp(1, room.clamp(1, MAX_LINES));
        let inner = std::mem::replace(&mut self.inner, TextInput::new(""));
        self.inner = inner.multiline(lines);
        let s = self.inner.layout(cx, bc);
        // At least a control's height plus room to breathe.
        Size::new(s.w, s.h.max(CONTROL + S2))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        if self.focus_now.is_some() {
            cx.request_timer(Duration::ZERO, FOCUS_TOKEN);
        }
        self.inner.paint(cx, size);
        // Keep a visible outline at rest. Wisp paints its own focus ring.
        if !cx.is_focused() && !cx.is_hovered() {
            let r = Rect::from_origin_size(Point::ZERO, size);
            cx.painter.border(r, Radii::all(RADIUS), 1.0, EDGE);
        }
        if let Some(motion) = self.live {
            let rule = Rect::new(0.0, size.h - 1.0, size.w, 1.0);
            if motion {
                // A short run of corona light crossing every 2.4 s.
                static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
                let t = cx
                    .now
                    .duration_since(*START.get_or_init(std::time::Instant::now))
                    .as_secs_f32();
                let run = 120.0;
                let x = (t / 2.4).fract() * (size.w + run) - run * 0.5;
                cx.painter.fill(
                    rule,
                    Radii::ZERO,
                    wisp::render::raster::Paint::Linear {
                        from: Point::new(x - run * 0.5, 0.0),
                        to: Point::new(x + run * 0.5, 0.0),
                        stops: vec![
                            (0.0, CORONA.with_alpha(0.0)),
                            (0.5, CORONA),
                            (1.0, CORONA.with_alpha(0.0)),
                        ],
                    },
                );
                cx.request_anim_frame();
            } else {
                cx.painter.fill(rule, Radii::ZERO, CORONA);
            }
        }
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        match ev {
            Event::Timer(FOCUS_TOKEN) => {
                cx.request_focus();
                if let Some(m) = self.focus_now.clone() {
                    cx.emit(m);
                }
                true
            }
            Event::Key(k) if k.key == Key::Enter && !k.mods.shift && !k.mods.alt => {
                // The app decides whether there is anything to send
                // (attachments alone are enough).
                if let Some(m) = self.on_send.clone() {
                    cx.emit(m);
                }
                true
            }
            _ => self.inner.event(cx, ev, size),
        }
    }

    fn access(&self, cx: &AccessCx) -> Access {
        self.inner.access(cx)
    }
    fn ime(&self, cx: &AccessCx) -> Option<ImeState> {
        self.inner.ime(cx)
    }
    fn focusable(&self) -> bool {
        true
    }
    fn cursor(&self) -> Option<Cursor> {
        self.inner.cursor()
    }
}
