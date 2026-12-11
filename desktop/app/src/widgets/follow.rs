//! A vertical scroll view that keeps to the end while it is at the end, so a
//! streaming answer stays in view, and stays put once the reader scrolls up.
//! Scrolled up, a button at the bottom returns to the end.

use super::style;
use crate::tokens::*;
use wisp::event::{Event, Key, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{TextLayout, Weight};
use wisp::ui::access::{Access, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

const BAR: f32 = 6.0;
const JUMP: &str = "Jump to the end";

struct St {
    offset: f32,
    content: f32,
    viewport: f32,
    follow: bool,
    serial: u64,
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
            drag: None,
            jump: None,
        }
    }
}

impl St {
    fn max(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }
    fn thumb(&self, w: f32) -> Option<Rect> {
        if self.content <= self.viewport + 0.5 || self.viewport <= 0.0 {
            return None;
        }
        let h = (self.viewport * self.viewport / self.content)
            .max(24.0)
            .min(self.viewport);
        let y = (self.viewport - h) * (self.offset / self.max().max(1e-6));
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
    label: TextLayout,
}

/// `serial` changes when the app wants the end in view again (a message
/// was sent, a chat was opened).
pub fn follow<M>(child: impl Into<Element<M>>, serial: u64) -> Follow<M> {
    Follow {
        child: vec![child.into()],
        serial,
        label: TextLayout::default(),
    }
}

impl<M: 'static> Follow<M> {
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
        self.label = cx.fonts.layout(JUMP, &style(SIZE_S, Weight::Medium), None);
        let jump = self.label.size.w + S4 * 2.0;
        let serial = self.serial;
        let st = cx.state::<St>();
        if st.serial != serial {
            st.serial = serial;
            st.follow = true;
        }
        st.content = cs.h;
        st.viewport = size.h;
        st.offset = if st.follow {
            st.max()
        } else {
            st.offset.clamp(0.0, st.max())
        };
        st.jump = (st.max() - st.offset > size.h * 0.5).then(|| {
            Rect::new(
                ((size.w - jump) * 0.5).round(),
                size.h - CONTROL - S4,
                jump,
                CONTROL,
            )
        });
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
            cx.painter.fill(j, Radii::all(RADIUS), RAISED);
            cx.painter.border(j, Radii::all(RADIUS), 1.0, EDGE);
            let l = &self.label;
            cx.painter.text(
                l,
                Point::new(j.x + S4, (j.y + (j.h - l.size.h) * 0.5).round()),
                INK,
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
                        let frac = ((p.pos.y - thumb.h * 0.5) / (st.viewport - thumb.h).max(1.0))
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
                    let track = st.viewport - st.thumb(size.w).map_or(0.0, |t| t.h);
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
        Access::new(Role::ScrollArea)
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
