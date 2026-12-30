//! A vertical scroll view that keeps to the end while it is at the end, so a
//! streaming answer stays in view, and stays put once the reader scrolls up.
//! Scrolled up, a button at the bottom returns to the end.

use super::{GLYPH, Glyph, draw_glyph};
use crate::tokens::*;
use wisp::event::{Event, Key, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::ui::access::{Access, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

const BAR: f32 = 6.0;

struct St {
    offset: f32,
    content: f32,
    viewport: f32,
    follow: bool,
    serial: u64,
    disclosures: usize,
    drag: Option<(f32, f32)>,
    jump: Option<Rect>,
}

impl Default for St {
    fn default() -> Self {
        St {
            offset: 0.0,
            content: 0.0,
            viewport: 0.0,
            follow: true,
            serial: 0,
            disclosures: 0,
            drag: None,
            jump: None,
        }
    }
}

impl St {
    fn max(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }
    fn track(&self) -> f32 {
        if self.jump.is_some() {
            self.viewport - S8
        } else {
            self.viewport
        }
    }
    fn thumb(&self, w: f32) -> Option<Rect> {
        if self.content <= self.viewport + 0.5 || self.viewport <= 0.0 {
            return None;
        }
        let track = self.track();
        let h = (track * self.viewport / self.content).max(S6).min(track);
        let y = (track - h) * (self.offset / self.max().max(1e-6));
        Some(Rect::new(w - BAR - 3.0, y, BAR, h))
    }
    fn set(&mut self, offset: f32) {
        self.offset = offset.clamp(0.0, self.max());
        self.follow = self.offset >= self.max() - 4.0;
    }
}

pub struct Follow<M> {
    child: Vec<Element<M>>,
    serial: u64,
    disclosures: usize,
}

/// `serial` changes when the app wants the end in view again (a message
/// was sent, a chat was opened).
pub fn follow<M>(child: impl Into<Element<M>>, serial: u64) -> Follow<M> {
    Follow {
        child: vec![child.into()],
        serial,
        disclosures: 0,
    }
}

impl<M: 'static> Follow<M> {
    /// When the reader expands a long thought or preview, keep the
    /// disclosure and its first lines under the pointer.
    pub fn disclosures(mut self, open: usize) -> Self {
        self.disclosures = open;
        self
    }

    pub fn el(self) -> Element<M> {
        Element::new(self).fill()
    }
}

impl<M> Widget<M> for Follow<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let c = &mut self.child[0];
        let cs = c.layout_fill(
            cx,
            Constraints {
                min: Size::new(bc.min.w, 0.0),
                max: Size::new(bc.max.w, f32::INFINITY),
            },
        );
        let vh = if bc.max.h.is_finite() { bc.max.h } else { cs.h };
        let size = bc.constrain(Size::new(cs.w, vh));
        let serial = self.serial;
        let st = cx.state::<St>();
        if st.serial != serial {
            st.serial = serial;
            st.follow = true;
        } else if self.disclosures > st.disclosures {
            st.follow = false;
        }
        st.disclosures = self.disclosures;
        st.content = cs.h;
        st.viewport = size.h;
        if st.follow {
            st.offset = st.max();
        } else {
            // Collapsing back to the end resumes automatic following.
            st.set(st.offset);
        }
        // The text column leaves S6 on each side. Keep the control in
        // this gutter, including while a long thought grows underneath.
        st.jump = (size.h >= S8 * 3.0 && st.max() - st.offset > size.h * 0.5)
            .then(|| Rect::new(size.w - S6, size.h - S6 - S1, S6, S6));
        let offset = st.offset;
        self.child[0].set_pos(Point::new(0.0, -offset));
        size
    }

    fn paint_over(&self, cx: &mut PaintCx, size: Size) {
        let Some((thumb, dragging, jump, offset)) = cx
            .state::<St>()
            .map(|st| (st.thumb(size.w), st.drag.is_some(), st.jump, st.offset))
        else {
            return;
        };
        // Words scrolled up fade out under the head of the column instead
        // of being cut at its edge.
        if offset > 0.5 {
            let h = S6;
            cx.painter.fill(
                Rect::new(0.0, 0.0, size.w, h),
                Radii::ZERO,
                wisp::render::raster::Paint::Linear {
                    from: Point::new(0.0, 0.0),
                    to: Point::new(0.0, h),
                    stops: vec![
                        (0.0, GROUND.with_alpha(0.94)),
                        (1.0, GROUND.with_alpha(0.0)),
                    ],
                },
            );
        }
        if let Some(t) = thumb {
            let ink = if dragging {
                INK_2
            } else if cx.is_hovered() {
                INK_3
            } else {
                EDGE
            };
            cx.painter.fill(
                Rect::new(t.x, t.y + 2.0, t.w, (t.h - 4.0).max(8.0)),
                Radii::all(t.w * 0.5),
                ink,
            );
        }
        if let Some(j) = jump {
            let r = j.inflate(-1.0);
            cx.painter.fill(r, Radii::all(S3), RAISED);
            cx.painter.border(r, Radii::all(S3), 1.0, EDGE);
            let inset = (j.w - GLYPH) * 0.5;
            draw_glyph(
                cx,
                Glyph::ChevronDown,
                Point::new(j.x + inset, j.y + inset),
                CORONA,
            );
        }
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Wheel { dy, .. } => {
                    let st = cx.state::<St>();
                    let before = st.offset;
                    st.set(st.offset + dy);
                    let moved = st.offset != before;
                    if moved {
                        cx.request_layout();
                    }
                    moved
                }
                PointerKind::Down(MouseButton::Left) => {
                    let st = cx.state::<St>();
                    if st.jump.is_some_and(|j| j.contains(p.pos)) {
                        st.follow = true;
                        cx.request_layout();
                        return true;
                    }
                    let Some(thumb) = st.thumb(size.w) else {
                        return false;
                    };
                    if p.pos.x < thumb.x - 4.0 {
                        return false;
                    }
                    if p.pos.y < thumb.y || p.pos.y > thumb.bottom() {
                        let frac = ((p.pos.y - thumb.h * 0.5) / (st.track() - thumb.h).max(1.0))
                            .clamp(0.0, 1.0);
                        let to = frac * st.max();
                        st.set(to);
                    }
                    st.drag = Some((p.pos.y, st.offset));
                    cx.capture_pointer();
                    cx.request_layout();
                    true
                }
                PointerKind::Move => {
                    let st = cx.state::<St>();
                    let Some((y0, o0)) = st.drag else {
                        return false;
                    };
                    let track = st.track() - st.thumb(size.w).map_or(0.0, |t| t.h);
                    let k = st.max() / track.max(1.0);
                    st.set(o0 + (p.pos.y - y0) * k);
                    cx.request_layout();
                    true
                }
                PointerKind::Up(MouseButton::Left) => {
                    if cx.state::<St>().drag.take().is_some() {
                        cx.request_paint();
                        return true;
                    }
                    false
                }
                _ => false,
            },
            // Keys that reach here came from something inside that did not want them.
            Event::Key(k) => {
                let st = cx.state::<St>();
                let page = (st.viewport - 48.0).max(40.0);
                let to = match k.key {
                    Key::PageUp => st.offset - page,
                    Key::PageDown => st.offset + page,
                    Key::Home => 0.0,
                    Key::End => st.max(),
                    _ => return false,
                };
                st.set(to);
                cx.request_layout();
                true
            }
            _ => false,
        }
    }

    fn access(&self, _cx: &AccessCx) -> Access {
        Access {
            description: "Home for the start, End for the latest message".into(),
            ..Access::new(Role::ScrollArea)
        }
    }
    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
    fn clips(&self) -> bool {
        true
    }
}
