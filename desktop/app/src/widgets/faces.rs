//! Registers Consilium's faces with the window's fonts, once, before
//! anything below it lays out. wisp builds its font set itself, so the
//! root of the view adds them on its first layout; the display face gets
//! `tokens::DISPLAY`, the first family added after wisp's sans and mono.
//! Inter comes along because a system may have no font wisp can use.

use crate::tokens::{DISPLAY, DISPLAY_FONT, TEXT_FONT, TEXT_FONT_STRONG};
use wisp::geom::{Point, Size};
use wisp::text::Font;
use wisp::ui::{Constraints, Element, LayoutCx, Widget};

pub struct Faces<M> {
    child: Vec<Element<M>>,
}

pub fn faces<M>(child: impl Into<Element<M>>) -> Faces<M> {
    Faces {
        child: vec![child.into()],
    }
}

impl<M: 'static> Faces<M> {
    pub fn el(self) -> Element<M> {
        Element::new(self).fill()
    }
}

#[derive(Default)]
struct Added(bool);

impl<M> Widget<M> for Faces<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        if !cx.state::<Added>().0 {
            if let Ok(font) = Font::from_bytes(DISPLAY_FONT, 0) {
                let id = cx.fonts.add_family(font, None);
                debug_assert_eq!(id, DISPLAY, "the display face is the first family added");
            }
            if let Ok(font) = Font::from_bytes(TEXT_FONT, 0) {
                let strong = Font::from_bytes(TEXT_FONT_STRONG, 0).ok();
                let id = cx.fonts.add_family(font, strong);
                cx.fonts.set_default(id);
            }
            cx.state::<Added>().0 = true;
        }
        let s = self.child[0].layout_fill(cx, bc);
        self.child[0].set_pos(Point::ZERO);
        bc.constrain(s)
    }

    fn children(&self) -> &[Element<M>] {
        &self.child
    }

    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
}
