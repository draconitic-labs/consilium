//! What opens over the window: a layer the size of the window that places
//! its child (a menu against its picker) and closes on a press anywhere
//! outside the child.

use wisp::event::{Event, PointerKind};
use wisp::geom::{Point, Rect, Size};
use wisp::ui::{Constraints, Element, EventCx, LayoutCx, Widget};

pub enum Anchor {
    /// Against a picker's rectangle (window coordinates); above it when
    /// asked and there is room, otherwise below.
    At { rect: Rect, above: bool },
}

pub struct Layer<M> {
    child: Vec<Element<M>>,
    anchor: Anchor,
    on_outside: M,
}

pub fn layer<M>(child: impl Into<Element<M>>, anchor: Anchor, on_outside: M) -> Layer<M> {
    Layer {
        child: vec![child.into()],
        anchor,
        on_outside,
    }
}

impl<M: Clone + 'static> Layer<M> {
    pub fn el(self) -> Element<M> {
        Element::new(self).fill()
    }
}

impl<M: Clone> Widget<M> for Layer<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let size = bc.max;
        let margin = 8.0;
        let gap = 4.0;
        let c = &mut self.child[0];
        let cs = c.layout(
            cx,
            Constraints::loose(Size::new(
                (size.w - margin * 6.0).max(0.0),
                (size.h - margin * 2.0).max(0.0),
            )),
        );
        let pos = match self.anchor {
            Anchor::At { rect, above } => {
                let x = rect.x.min(size.w - margin - cs.w).max(margin);
                let room_above = rect.y - gap - margin;
                let room_below = size.h - rect.bottom() - gap - margin;
                let y = if (above && room_above >= cs.h)
                    || (room_below < cs.h && room_above > room_below)
                {
                    (rect.y - gap - cs.h).max(margin)
                } else {
                    (rect.bottom() + gap)
                        .min(size.h - margin - cs.h)
                        .max(margin)
                };
                Point::new(x, y)
            }
        };
        c.set_pos(pos);
        size
    }
    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, _size: Size) -> bool {
        match ev {
            // Reaching the layer means the press missed the child.
            Event::Pointer(p) => {
                if let PointerKind::Down(_) = p.kind {
                    cx.emit(self.on_outside.clone());
                }
                true
            }
            _ => false,
        }
    }
    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
}
