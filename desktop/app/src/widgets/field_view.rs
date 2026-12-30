//! The particle field, drawn under the conversation.
//!
//! The engine is the lead's `consilium-field` crate. It runs on its own
//! thread: the UI asks for a frame, the worker draws it into a fresh image
//! and leaves it in a shared slot, and the next paint shows it. One frame
//! is in flight at a time, so the field for the next frame is drawn while
//! the window paints this one, and nothing queues when the UI is behind.
//! The widget wraps the main area, so pointer moves and presses that no
//! control takes reach the field and stir it, as before.
//!
//! The dark veils behind blocks of words (the ledger, the index column,
//! the conversation's backing) and the iris's orbits are laid in the
//! field's own frame: blending a translucent fill per pixel, and filling a
//! large circle's whole square to stroke it, were most of what the window
//! spent drawing. Each paint reports these marks; the worker takes them for
//! the next frame, and until a frame with a mark in it arrives the window
//! draws that mark itself, so none is ever missing.

use consilium_field::{Field, Mark, Mood, Orbit, Scene, Veil};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wisp::event::{Event, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::image::Image;
use wisp::ui::{Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

const FRAME_TOKEN: u64 = 0x0066_6965_6c64;

/// What the app wants the field to show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Want {
    pub mood: Mood,
    pub empty: bool,
    pub motion: bool,
}

enum Cmd {
    Size(u32, u32, f32),
    Mood(Mood),
    Motion(bool),
    Scene(Scene),
    Pointer(f32, f32),
    Press(f32, f32),
    Marks(Vec<Mark>),
    Surge,
    Frame,
    /// Advance `n` steps at once and report back (screenshots).
    Warm(u32, Sender<()>),
}

#[derive(Default)]
struct Slot {
    image: Option<Image>,
    /// The marks laid in `image`.
    marks: Vec<Mark>,
    fresh: bool,
    next: Option<Duration>,
}

fn worker(rx: Receiver<Cmd>, slot: Arc<Mutex<Slot>>, want: Want) {
    let mut field: Option<Field> = None;
    let mut size = (0u32, 0u32, 1.0f32);
    let (mut mood, mut motion, mut scene) = (want.mood, want.motion, None::<Scene>);
    let mut marks: Vec<Mark> = Vec::new();
    let mut last: Option<Instant> = None;
    let draw = |f: &mut Field, dt: Duration, size: (u32, u32, f32)| {
        let mut buf = vec![0u32; size.0 as usize * size.1 as usize];
        f.frame(dt, &mut buf, size.0 as usize);
        Image::from_premul(size.0, size.1, buf)
    };
    while let Ok(first) = rx.recv() {
        // Apply everything waiting before drawing, so a frame shows the latest.
        let mut cmds = vec![first];
        cmds.extend(rx.try_iter());
        let mut frame = false;
        for c in cmds {
            match c {
                Cmd::Size(w, h, s) => {
                    size = (w.max(2), h.max(2), s);
                    match field.as_mut() {
                        Some(f) => f.resize(size.0, size.1, s),
                        None => {
                            let mut f = Field::new(size.0, size.1, s);
                            f.set_motion(motion);
                            if let Some(sc) = scene {
                                f.set_scene(sc);
                            }
                            f.set_marks(&marks);
                            f.show(mood);
                            field = Some(f);
                        }
                    }
                }
                Cmd::Mood(m) => {
                    mood = m;
                    if let Some(f) = field.as_mut() {
                        f.show(m);
                    }
                }
                Cmd::Motion(on) => {
                    motion = on;
                    if let Some(f) = field.as_mut() {
                        f.set_motion(on);
                    }
                }
                Cmd::Scene(sc) => {
                    scene = Some(sc);
                    if let Some(f) = field.as_mut() {
                        f.set_scene(sc);
                    }
                }
                Cmd::Pointer(x, y) => {
                    if let Some(f) = field.as_mut() {
                        f.pointer_moved(x, y);
                    }
                }
                Cmd::Press(x, y) => {
                    if let Some(f) = field.as_mut() {
                        f.pressed(x, y);
                    }
                }
                Cmd::Marks(m) => {
                    if let Some(f) = field.as_mut() {
                        f.set_marks(&m);
                    }
                    marks = m;
                }
                Cmd::Surge => {
                    if let Some(f) = field.as_mut() {
                        f.surge();
                    }
                }
                Cmd::Frame => frame = true,
                Cmd::Warm(n, done) => {
                    if let Some(f) = field.as_mut() {
                        let mut img = None;
                        for i in 0..n {
                            // A screenshot shows the plate: wait for it
                            // once the first frame has asked for it.
                            if i == 1 {
                                f.settle();
                            }
                            img = Some(draw(f, Duration::from_millis(16), size));
                        }
                        let mut s = slot.lock().unwrap_or_else(|e| e.into_inner());
                        s.image = img;
                        s.marks.clone_from(&marks);
                        s.fresh = true;
                        s.next = f.frame_interval();
                        last = Some(Instant::now());
                    }
                    let _ = done.send(());
                }
            }
        }
        if let (true, Some(f)) = (frame, field.as_mut()) {
            let now = Instant::now();
            let dt = last.map_or(Duration::from_millis(16), |l| now.duration_since(l));
            last = Some(now);
            let img = draw(f, dt, size);
            let mut s = slot.lock().unwrap_or_else(|e| e.into_inner());
            s.image = Some(img);
            s.marks.clone_from(&marks);
            s.fresh = true;
            s.next = f.frame_interval();
        }
    }
}

/// The UI's side of the field.
pub struct FieldHost {
    tx: Sender<Cmd>,
    slot: Arc<Mutex<Slot>>,
    want: Want,
    image: Option<Image>,
    in_flight: bool,
    /// When the last image arrived, and when the engine wants the next.
    shown_at: Option<Instant>,
    next: Option<Duration>,
    /// Draw a frame at the next paint whatever the interval (the pointer moved).
    kick: bool,
    size: (u32, u32, f32),
    /// Where the empty-state title was last drawn (window, logical).
    title: Option<Rect>,
    /// The field's own origin in the window (logical).
    origin: Point,
    /// The middle of the space the messages stand in (window x, logical).
    stage_x: Option<f32>,
    scene: Option<Scene>,
    /// The marks reported by this paint so far, the ones last sent to the
    /// worker, and the ones laid in the image shown.
    marks: Vec<Mark>,
    sent_marks: Vec<Mark>,
    shown_marks: Vec<Mark>,
}

pub type SharedField = Rc<RefCell<FieldHost>>;

impl FieldHost {
    pub fn shared(motion: bool) -> SharedField {
        let want = Want {
            mood: Mood::Idle,
            empty: true,
            motion,
        };
        let (tx, rx) = channel();
        let slot = Arc::new(Mutex::new(Slot::default()));
        let worker_slot = slot.clone();
        std::thread::Builder::new()
            .name("consilium-field".into())
            .spawn(move || worker(rx, worker_slot, want))
            .expect("the field thread starts");
        Rc::new(RefCell::new(FieldHost {
            tx,
            slot,
            want,
            image: None,
            in_flight: false,
            shown_at: None,
            next: Some(Duration::ZERO),
            kick: true,
            size: (0, 0, 1.0),
            title: None,
            origin: Point::ZERO,
            stage_x: None,
            scene: None,
            marks: Vec::new(),
            sent_marks: Vec::new(),
            shown_marks: Vec::new(),
        }))
    }

    fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    /// The user set an agent to work (sent a prompt, opened an agent): the
    /// field surges for a few seconds (`Field::surge`).
    pub fn surge(&mut self) {
        self.send(Cmd::Surge);
        self.kick = true;
    }

    pub fn want(&mut self, w: Want) {
        if self.want == w {
            return;
        }
        let old = self.want;
        self.want = w;
        if old.motion != w.motion {
            self.send(Cmd::Motion(w.motion));
        }
        if old.mood != w.mood {
            self.send(Cmd::Mood(w.mood));
        }
        if old.empty != w.empty {
            self.sync_scene();
        }
        self.kick = true;
    }

    /// The empty-state title reports where it is, so the iris centres in
    /// the free space above it (as `irisAboveTitle` did).
    pub fn title_at(&mut self, r: Rect) -> bool {
        if self.title == Some(r) {
            return false;
        }
        self.title = Some(r);
        self.sync_scene();
        true
    }

    /// A conversation's backing reports where the messages stand, so what
    /// turns in the field turns about them and not about the window.
    pub fn stage_at(&mut self, x: f32) -> bool {
        if self.stage_x == Some(x) {
            return false;
        }
        self.stage_x = Some(x);
        self.sync_scene();
        true
    }

    fn sync_scene(&mut self) {
        let (bw, bh, s) = self.size;
        if bw == 0 {
            return;
        }
        let scene = if self.want.empty {
            // The anchor spans the stage; the iris stands across it where
            // `iris_across` says, and on a wide stage leaves the ledger room.
            let (cx, title_top, room) = match self.title {
                Some(t) => {
                    let at = iris_across(t.w);
                    let room = if t.w >= WIDE_STAGE {
                        (t.w * (1.0 - at) - LEADER - LEDGER_ROOM - LEDGER_EDGE) / ORBIT_OUT
                    } else {
                        f32::INFINITY
                    };
                    (
                        t.x + (t.w * at).round() - self.origin.x,
                        t.y - self.origin.y,
                        room,
                    )
                }
                None => (bw as f32 / s * 0.5, bh as f32 / s * 0.62, f32::INFINITY),
            };
            // The iris stands in the room between the top bar and the anchor.
            let top = crate::tokens::TOPBAR_H;
            let space = (title_top - top - 12.0).max(0.0);
            let radius = (bh as f32 / s * 0.25).min(space * 0.5).min(room).max(56.0);
            let cy = top + space * 0.5;
            Scene::Empty {
                center: (cx * s, cy * s),
                radius: radius * s,
            }
        } else {
            let w = bw as f32 / s;
            let focus_x = self
                .stage_x
                .map_or(0.5, |x| ((x - self.origin.x) / w).clamp(0.0, 1.0));
            Scene::Conversation { focus_x }
        };
        if self.scene != Some(scene) {
            self.scene = Some(scene);
            self.send(Cmd::Scene(scene));
            self.kick = true;
        }
    }

    /// Advances the field `frames` steps at once and waits for it, so a
    /// screenshot shows it formed. Call after the window has painted once
    /// (that sizes the field and places the iris).
    /// Where the iris of an empty chat stands, in window coordinates: its
    /// centre and outer radius. None in a conversation.
    pub fn iris(&self) -> Option<(Point, f32)> {
        let s = self.size.2;
        match self.scene {
            Some(Scene::Empty { center, radius }) if s > 0.0 => Some((
                Point::new(center.0 / s + self.origin.x, center.1 / s + self.origin.y),
                radius / s,
            )),
            _ => None,
        }
    }

    pub fn warm(&mut self, frames: u32) {
        if self.size.0 == 0 {
            return;
        }
        self.send_marks();
        let (done_tx, done_rx) = channel();
        self.send(Cmd::Warm(frames, done_tx));
        let _ = done_rx.recv_timeout(Duration::from_secs(60));
    }

    /// A veil behind words at `r` (logical, in the painting widget, whose
    /// origin in the window is `origin`): dark by `strength`, fading over
    /// `feather` (logical) at its sides and ends. Returns true when the
    /// image shown has it laid in; when false, the caller draws it.
    pub fn veil(&mut self, origin: Point, r: Rect, strength: f32, feather: (f32, f32)) -> bool {
        let (r, s) = (self.device(origin, r), self.size.2);
        self.lay(Mark::Veil(Veil {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
            strength,
            feather: (feather.0 * s, feather.1 * s),
        }))
    }

    /// An opaque ring `width` wide about `radius` from `center`, drawn
    /// only inside `clip` (logical, in the painting widget as for `veil`).
    /// Returns true when the image shown has it laid in.
    pub fn orbit(
        &mut self,
        origin: Point,
        center: Point,
        radius: f32,
        width: f32,
        color: wisp::Color,
        clip: Rect,
    ) -> bool {
        let (c, clip, s) = (
            self.device(origin, Rect::new(center.x, center.y, 0.0, 0.0)),
            self.device(origin, clip),
            self.size.2,
        );
        self.lay(Mark::Orbit(Orbit {
            center: (c.x, c.y),
            radius: radius * s,
            width: width * s,
            color: (color.r as u32) << 16 | (color.g as u32) << 8 | color.b as u32,
            clip: (clip.x, clip.y, clip.w, clip.h),
        }))
    }

    /// A rectangle in the painting widget (logical) in the field's pixels.
    fn device(&self, origin: Point, r: Rect) -> Rect {
        let s = self.size.2;
        Rect::new(
            (origin.x + r.x - self.origin.x) * s,
            (origin.y + r.y - self.origin.y) * s,
            r.w * s,
            r.h * s,
        )
    }

    /// Notes a mark for the next frame; true when the image shown has it.
    fn lay(&mut self, mark: Mark) -> bool {
        let laid = self.size.0 > 0 && self.shown_marks.contains(&mark);
        self.marks.push(mark);
        laid
    }

    /// Sends the last paint's marks when they differ from what the worker
    /// has, and asks for a frame with them.
    fn send_marks(&mut self) {
        if self.marks != self.sent_marks {
            self.sent_marks.clone_from(&self.marks);
            self.send(Cmd::Marks(self.marks.clone()));
            self.kick = true;
        }
    }

    /// Takes a finished frame if one is waiting; asks for the next when it
    /// is due. Returns how long until the widget should look again.
    fn tick(
        &mut self,
        w: u32,
        h: u32,
        scale: f32,
        now: Instant,
        focused: bool,
    ) -> Option<Duration> {
        if self.size != (w, h, scale) {
            self.size = (w, h, scale);
            self.send(Cmd::Size(w, h, scale));
            self.scene = None;
            self.sync_scene();
            self.kick = true;
        }
        {
            let mut s = self.slot.lock().unwrap_or_else(|e| e.into_inner());
            if s.fresh {
                s.fresh = false;
                self.image = s.image.clone();
                self.shown_marks.clone_from(&s.marks);
                self.next = s.next;
                self.in_flight = false;
                self.shown_at = Some(now);
            }
        }
        if self.in_flight {
            // Look again next display frame for the image being drawn.
            return Some(Duration::ZERO);
        }
        if !focused && !self.kick && self.image.is_some() {
            // A window in the background keeps its last frame, as before.
            return None;
        }
        let wait = match (self.kick, self.next, self.shown_at) {
            (true, _, _) | (_, _, None) => Duration::ZERO,
            (false, None, _) => return None,
            (false, Some(iv), Some(at)) => iv.saturating_sub(now.duration_since(at)),
        };
        if wait.is_zero() {
            self.kick = false;
            self.in_flight = true;
            self.send(Cmd::Frame);
            Some(Duration::ZERO)
        } else {
            Some(wait)
        }
    }
}

pub struct FieldView<M> {
    host: SharedField,
    child: Vec<Element<M>>,
}

pub fn field_view<M>(host: SharedField, child: impl Into<Element<M>>) -> FieldView<M> {
    FieldView {
        host,
        child: vec![child.into()],
    }
}

impl<M: 'static> FieldView<M> {
    pub fn el(self) -> Element<M> {
        Element::new(self).fill()
    }
}

impl<M> Widget<M> for FieldView<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let size = bc.max;
        let c = &mut self.child[0];
        c.layout(cx, Constraints::tight(size));
        c.set_pos(Point::ZERO);
        size
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let scale = cx.painter.scale();
        let (w, h) = (
            (size.w * scale).round().max(2.0) as u32,
            (size.h * scale).round().max(2.0) as u32,
        );
        let mut host = self.host.borrow_mut();
        host.origin = cx.painter.origin();
        // The marks the last paint reported go with the next frame; this
        // paint's children report theirs afresh.
        host.send_marks();
        host.marks.clear();
        let next = host.tick(w, h, scale, cx.now, cx.window_focused);
        if let Some(img) = host.image.as_ref() {
            // At the physical size, square, opaque: wisp copies it 1:1.
            let r = Rect::new(
                0.0,
                0.0,
                img.width() as f32 / scale,
                img.height() as f32 / scale,
            );
            cx.painter.image(img, r, Radii::ZERO, 1.0);
        }
        match next {
            Some(d) if d.is_zero() => cx.request_anim_frame(),
            Some(d) => cx.request_timer(d, FRAME_TOKEN),
            None => {}
        }
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, _size: Size) -> bool {
        match ev {
            Event::Timer(FRAME_TOKEN) => {
                cx.request_paint();
                true
            }
            Event::Pointer(p) => {
                let mut host = self.host.borrow_mut();
                let s = host.size.2;
                let (x, y) = (p.pos.x * s, p.pos.y * s);
                match p.kind {
                    PointerKind::Move => host.send(Cmd::Pointer(x, y)),
                    PointerKind::Down(_) => host.send(Cmd::Press(x, y)),
                    _ => return false,
                }
                host.kick = true;
                cx.request_paint();
                false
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

/// The anchor of an empty stage's iris. It spans the stage's width and
/// tells the field where the iris goes: over its own top edge, at 40% of
/// the width when the stage is wide enough for the notes beside it, else
/// in the middle.
pub struct IrisTitle {
    host: SharedField,
}

pub fn iris_title(host: SharedField) -> IrisTitle {
    IrisTitle { host }
}

/// The stage width from which the iris stands left of centre, with the
/// notes on its right.
pub const WIDE_STAGE: f32 = 860.0;

/// Where the iris stands across a stage `w` wide, as a fraction: left of
/// centre with the ledger on its right, or on a narrow stage right of
/// centre, clear of the short notes in the top left corner.
fn iris_across(w: f32) -> f32 {
    if w >= WIDE_STAGE { 0.4 } else { 0.64 }
}

impl IrisTitle {
    pub fn el<M: 'static>(self) -> Element<M> {
        Element::new(self).fill_width()
    }
}

impl<M> Widget<M> for IrisTitle {
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        bc.constrain(Size::new(bc.max.w, 1.0))
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let o = cx.painter.origin();
        let r = Rect::new(o.x, o.y, size.w, size.h);
        if self.host.borrow_mut().title_at(r) {
            cx.request_anim_frame();
        }
    }
}

/// One running agent, as the stage shows it.
pub struct AgentMark {
    pub name: String,
    pub standing: super::dock::Standing,
    pub when: String,
}

/// Where a message on this stage would go: the route's name, set large,
/// the model, and a few facts read from the program.
pub struct StageNote {
    pub title: String,
    pub model: String,
    pub facts: Vec<(String, String)>,
}

/// The empty stage drawn as an instrument. Around the iris two hairline
/// orbits with a reticle; the agents at work ride the inner orbit, those
/// waiting for you or idle the outer one. To the right a ledger: the route
/// in the display face with its model and facts under rules, then the
/// agents, each joined by a level leader to its body on the orbits. The
/// route's own hue marks its station. Corner marks frame the stage. When
/// the stage is too narrow for the ledger, the route sits small in the top
/// left corner with the count of agents under it.
pub struct IrisNotes {
    host: SharedField,
    route: Option<StageNote>,
    agents: Vec<AgentMark>,
    laid: Option<Laid>,
}

/// The ledger's text, laid out for one column width.
struct Laid {
    title: wisp::text::TextLayout,
    small_title: wisp::text::TextLayout,
    model: wisp::text::TextLayout,
    facts: Vec<(wisp::text::TextLayout, wisp::text::TextLayout)>,
    heading: wisp::text::TextLayout,
    count: wisp::text::TextLayout,
    count_words: wisp::text::TextLayout,
    /// Per agent: name, then state and time.
    marks: Vec<(wisp::text::TextLayout, wisp::text::TextLayout)>,
    more: Vec<wisp::text::TextLayout>,
}

pub fn iris_notes(
    host: SharedField,
    route: Option<StageNote>,
    agents: Vec<AgentMark>,
) -> IrisNotes {
    IrisNotes {
        host,
        route,
        agents,
        laid: None,
    }
}

impl IrisNotes {
    pub fn el<M: 'static>(self) -> Element<M> {
        Element::new(self).fill()
    }
}

/// The orbits' radii, as multiples of the iris's outer radius.
const ORBIT_IN: f32 = 1.18;
const ORBIT_OUT: f32 = 1.32;
/// The gap between the outer orbit and the ledger.
const LEADER: f32 = 36.0;
/// The width the iris leaves the ledger on a wide stage.
const LEDGER_ROOM: f32 = 250.0;
/// The ledger's widest, its narrowest, and its margin from the stage edge.
const LEDGER_W: f32 = 300.0;
const LEDGER_MIN: f32 = 210.0;
const LEDGER_EDGE: f32 = 36.0;
/// The width of a fact's label.
const FACT_KEY_W: f32 = 90.0;
/// The most agents named; the rest are counted.
const MARKS_MAX: usize = 6;
/// How far the corner marks stand in from the stage's edges, and their arms.
const CORNER_IN: f32 = 20.0;
const CORNER_ARM: f32 = 10.0;

impl IrisNotes {
    fn count_words(&self) -> String {
        match self.agents.len() {
            1 => "1 agent running".into(),
            n => format!("{n} agents running"),
        }
    }

    fn hairline(cx: &mut PaintCx, x0: f32, x1: f32, y: f32, c: wisp::Color) {
        let (a, b) = (x0.min(x1), x0.max(x1));
        cx.painter.fill(
            Rect::new(a.round(), y.round(), (b - a).round(), 1.0),
            Radii::ZERO,
            c,
        );
    }

    fn corners(cx: &mut PaintCx, size: Size) {
        let (l, t) = (CORNER_IN, CORNER_IN);
        let (r, b) = (size.w - CORNER_IN, size.h - CORNER_IN);
        for (x, y, sx, sy) in [
            (l, t, 1.0, 1.0),
            (r, t, -1.0, 1.0),
            (l, b, 1.0, -1.0),
            (r, b, -1.0, -1.0),
        ] {
            let x0 = if sx > 0.0 { x } else { x - CORNER_ARM };
            let y0 = if sy > 0.0 { y } else { y - CORNER_ARM };
            let line = crate::tokens::LINE;
            cx.painter
                .fill(Rect::new(x0, y.round(), CORNER_ARM, 1.0), Radii::ZERO, line);
            cx.painter
                .fill(Rect::new(x.round(), y0, 1.0, CORNER_ARM), Radii::ZERO, line);
        }
    }

    /// Where the ledger stands: its left edge and width in this widget, or
    /// None when it does not fit beside the iris. `cx0` and `r` are the
    /// iris's centre in this widget and its radius.
    /// The title stands on one line: in the display size when that fits
    /// the column, a size smaller when not, and never broken.
    fn column(&self, size: Size, cx0: f32, r: f32, laid: &Laid) -> Option<(f32, f32, bool)> {
        let x = cx0 + r * ORBIT_OUT + LEADER;
        let w = (size.w - x - LEDGER_EDGE).min(LEDGER_W);
        let need = |t: &wisp::text::TextLayout| LEDGER_MIN.max(t.size.w).max(laid.model.size.w);
        if w >= need(&laid.title) {
            Some((x, w, true))
        } else if w >= need(&laid.small_title) {
            Some((x, w, false))
        } else {
            None
        }
    }

    fn lay(&self, fonts: &mut wisp::text::Fonts, width: f32, stage: f32) -> Laid {
        use crate::tokens::{SIZE_L, SIZE_LABEL, SIZE_M, SIZE_XL, SIZE_XS};
        use wisp::text::Weight;
        let e = wisp::text::TextLayout::default;
        let (title, small_title, model, facts) = match &self.route {
            Some(n) => (
                fonts.layout(&n.title.to_uppercase(), &super::display(SIZE_XL), None),
                fonts.layout(&n.title.to_uppercase(), &super::display(SIZE_L), None),
                super::fit(
                    fonts,
                    &n.model,
                    &super::style(SIZE_M, Weight::Regular),
                    (stage - 2.0 * (CORNER_IN + crate::tokens::S3)).max(1.0),
                ),
                n.facts
                    .iter()
                    .map(|(k, v)| {
                        (
                            fonts.layout(&k.to_uppercase(), &super::display(SIZE_LABEL), None),
                            super::fit(fonts, v, &super::mono(SIZE_XS), width - FACT_KEY_W),
                        )
                    })
                    .collect(),
            ),
            None => (e(), e(), e(), Vec::new()),
        };
        let marks = self
            .agents
            .iter()
            .take(MARKS_MAX)
            .map(|a| {
                let name = super::fit(
                    fonts,
                    &a.name,
                    &super::style(SIZE_XS, Weight::Medium),
                    width - 20.0,
                );
                let sub = match a.when.is_empty() {
                    true => a.standing.words().to_string(),
                    false => format!("{}, {}", a.standing.words(), a.when),
                };
                let sub = fonts.layout(&sub, &super::style(SIZE_XS, Weight::Regular), None);
                (name, sub)
            })
            .collect::<Vec<_>>();
        let hidden = self.agents.len().saturating_sub(MARKS_MAX);
        let more = (0..=MARKS_MAX)
            .map(|shown| {
                let n = self.agents.len().saturating_sub(shown).max(hidden);
                let label = if shown == 0 {
                    "See Agents for details".to_owned()
                } else {
                    format!("and {n} more in Agents")
                };
                fonts.layout(&label, &super::style(SIZE_XS, Weight::Regular), None)
            })
            .collect();
        Laid {
            title,
            small_title,
            model,
            facts,
            heading: fonts.layout("RUNNING", &super::display(SIZE_LABEL), None),
            count: fonts.layout(&self.agents.len().to_string(), &super::mono(SIZE_XS), None),
            count_words: fonts.layout(
                &self.count_words(),
                &super::style(SIZE_XS, Weight::Medium),
                None,
            ),
            marks,
            more,
        }
    }
}

impl<M> Widget<M> for IrisNotes {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        // The column's width, from where the iris title puts the iris: the
        // two fill the same stage.
        let size = bc.max;
        let at = iris_across(size.w);
        let width = self.host.borrow().iris().map_or(LEDGER_W, |(_, r)| {
            let x = (size.w * at).round() + r * ORBIT_OUT + LEADER;
            (size.w - x - LEDGER_EDGE).clamp(LEDGER_MIN, LEDGER_W)
        });
        self.laid = Some(self.lay(cx.fonts, width, size.w));
        size
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        use super::dock::Standing;
        use crate::tokens::{ATTENTION, INK, INK_2, INK_3, LINE, RULE, S1, S2, S3, S4, S5};
        Self::corners(cx, size);
        let Some(laid) = &self.laid else {
            return;
        };
        let Some((c, r)) = self.host.borrow().iris() else {
            return;
        };
        let o = cx.painter.origin();
        let (cx0, cy0) = (c.x - o.x, c.y - o.y);
        // The orbits keep inside the stage when the iris nearly fills it.
        let r_out = (r * ORBIT_OUT).min(cy0 - CORNER_IN).max(r * 1.06);
        let r_in = (r * ORBIT_IN).min(r_out - 8.0);

        // The orbits and a reticle stop above the composer, where the
        // iris's anchor is.
        let floor = self
            .host
            .borrow()
            .title
            .map_or(size.h, |t| (t.y - o.y).clamp(0.0, size.h));
        let clip = Rect::new(0.0, 0.0, size.w, floor);
        cx.painter.push_clip(clip);
        for radius in [r_in, r_out] {
            let centre = Point::new(cx0, cy0);
            let origin = cx.painter.origin();
            if self
                .host
                .borrow_mut()
                .orbit(origin, centre, radius, 1.0, LINE, clip)
            {
                continue;
            }
            let ring = Rc::new(wisp::render::path::Path::circle(centre, radius));
            cx.painter
                .path(&ring, Some((1.0, wisp::render::path::LineCap::Butt)), LINE);
        }
        for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let (x, y) = (cx0 + dx * r_out, cy0 + dy * r_out);
            let tick = if dx != 0.0 {
                Rect::new((x - 4.0).round(), y.round(), 8.0, 1.0)
            } else {
                Rect::new(x.round(), (y - 4.0).round(), 1.0, 8.0)
            };
            cx.painter.fill(tick, Radii::ZERO, LINE);
        }
        cx.painter.pop_clip();

        let body = |y: f32, orbit: f32| -> Option<f32> {
            let dy = y - cy0;
            (dy.abs() < orbit * 0.97).then(|| cx0 + (orbit * orbit - dy * dy).sqrt())
        };

        let Some((x, width, big)) = self.column(size, cx0, r, laid) else {
            // Narrow: the route small in the top left corner, the count of
            // agents under it.
            let (mut y, left) = (CORNER_IN + S3, CORNER_IN + S3);
            let w = laid
                .small_title
                .size
                .w
                .max(laid.model.size.w)
                .max(laid.count_words.size.w);
            veil(
                cx,
                &self.host,
                Rect::new(
                    left - S5,
                    y - S5,
                    w + S5 * 2.0,
                    laid.small_title.size.h
                        + laid.model.size.h
                        + laid.count_words.size.h
                        + S5 * 2.0
                        + S2 * 2.0,
                ),
            );
            if self.route.is_some() {
                cx.painter.text(&laid.small_title, Point::new(left, y), INK);
                y += laid.small_title.size.h + 2.0;
                cx.painter.text(&laid.model, Point::new(left, y), INK_3);
                y += laid.model.size.h + S2;
            }
            if !self.agents.is_empty() {
                cx.painter
                    .text(&laid.count_words, Point::new(left, y), INK_2);
            }
            return;
        };
        let bottom = floor - S4;
        let mut y = (cy0 - r_out).max(CORNER_IN + S3);
        // The web is dimmed behind the words, so a fibre never runs through
        // a letter at full light.
        veil(
            cx,
            &self.host,
            Rect::new(x - S5, y - S5, width + S5 * 2.0, bottom - y + S5 * 2.0),
        );

        if self.route.is_some() {
            // The station: a corona body on the outer orbit, level with
            // the name.
            let title = if big { &laid.title } else { &laid.small_title };
            let mid = y + title.lines.first().map_or(title.size.h, |l| l.height) * 0.5;
            if let Some(bx) = body(mid, r_out) {
                Self::hairline(cx, bx + 6.0, x - 8.0, mid, LINE);
                super::state_dot(cx, Point::new(bx, mid), crate::tokens::CORONA, true);
            }
            cx.painter.text(title, Point::new(x, y), INK);
            y += title.size.h + S1;
            cx.painter.text(&laid.model, Point::new(x, y), INK_2);
            y += laid.model.size.h + S3;
            for (k, v) in &laid.facts {
                let row_h = k.size.h.max(v.size.h);
                if y + row_h + S4 > bottom {
                    break;
                }
                Self::hairline(cx, x, x + width, y, RULE);
                y += S2;
                cx.painter
                    .text(k, Point::new(x, y + (row_h - k.size.h) * 0.5), INK_3);
                cx.painter.text(
                    v,
                    Point::new(x + FACT_KEY_W, y + (row_h - v.size.h) * 0.5),
                    INK,
                );
                y += row_h + S2;
            }
            if !laid.facts.is_empty() {
                Self::hairline(cx, x, x + width, y, RULE);
            }
            y += S5;
        }

        if self.agents.is_empty() || y + laid.heading.size.h > bottom {
            return;
        }
        cx.painter.text(&laid.heading, Point::new(x, y), INK_3);
        cx.painter.text(
            &laid.count,
            Point::new(
                x + laid.heading.size.w + S2,
                y + (laid.heading.size.h - laid.count.size.h) * 0.5,
            ),
            INK_2,
        );
        y += laid.heading.size.h + S2;
        let mut shown = 0;
        for (a, (name, sub)) in self.agents.iter().zip(&laid.marks) {
            let row_h = name.size.h + 2.0 + sub.size.h;
            // Keep room for the "and N more" line under the last row.
            let room = if shown + 1 < self.agents.len() {
                laid.more[0].size.h + S2
            } else {
                0.0
            };
            if y + row_h + room > bottom {
                break;
            }
            let mid = y + name.size.h * 0.5;
            let orbit = match a.standing {
                Standing::Working => r_in,
                _ => r_out,
            };
            let (hue, lit) = a.standing.dot();
            match body(mid, orbit) {
                Some(bx) => {
                    Self::hairline(cx, bx + 6.0, x - 8.0, mid, LINE);
                    super::state_dot(cx, Point::new(bx, mid), hue, lit);
                }
                None => super::state_dot(cx, Point::new(x - 12.0, mid), hue, lit),
            }
            cx.painter.text(name, Point::new(x, y), INK);
            let sub_ink = if a.standing == Standing::Waiting {
                ATTENTION
            } else {
                INK_3
            };
            cx.painter
                .text(sub, Point::new(x, y + name.size.h + 2.0), sub_ink);
            y += row_h + S3;
            shown += 1;
        }
        if shown < self.agents.len() {
            let more = &laid.more[shown.min(MARKS_MAX)];
            if y - S1 + more.size.h <= bottom {
                cx.painter.text(more, Point::new(x, y - S1), INK_3);
            }
        }
    }
}

/// A band of near-black behind the conversation column, fading out at its
/// sides, so reading text keeps its contrast over the field while the field
/// still shows either side of it.
pub struct Backing {
    host: SharedField,
    width: f32,
}

pub fn backing(host: SharedField, width: f32) -> Backing {
    Backing { host, width }
}

impl Backing {
    pub fn el<M: 'static>(self) -> Element<M> {
        Element::new(self).fill()
    }
}

impl<M> Widget<M> for Backing {
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        bc.max
    }
    fn paint(&self, cx: &mut PaintCx, size: Size) {
        use wisp::render::raster::Paint;
        // Full dark over the whole column, then a wide soft edge outside
        // it, so the column has no hard side and no dust under the words.
        const FADE: f32 = 96.0;
        let w = (self.width + FADE * 2.0).min(size.w);
        let x = ((size.w - w) * 0.5).round();
        // At minimum width the only spare space is the column's own
        // padding. Keep the bright surge out of the first and last words.
        let fade = FADE.min(((w - self.width) * 0.5).max(crate::tokens::S6));
        let f = (fade / w).min(0.5);
        // Dark enough that the dust never competes with the words.
        let solid = crate::tokens::GROUND.with_alpha(0.94);
        let clear = crate::tokens::GROUND.with_alpha(0.0);
        let paint = Paint::Linear {
            from: Point::new(x, 0.0),
            to: Point::new(x + w, 0.0),
            stops: vec![(0.0, clear), (f, solid), (1.0 - f, solid), (1.0, clear)],
        };
        let r = Rect::new(x, 0.0, w, size.h);
        let laid =
            self.host
                .borrow_mut()
                .veil(cx.painter.origin(), r, 0.94, (fade.min(w * 0.5), 0.0));
        if !laid {
            cx.painter.fill(r, Radii::ZERO, paint);
        }
        let mid = cx.painter.origin().x + (size.w * 0.5).round();
        if self.host.borrow_mut().stage_at(mid) {
            cx.request_anim_frame();
        }
    }
}

/// Dims the field behind a block of words: dark across `r`, fading to
/// nothing over its outer 32 px on every side. The field lays it in its
/// frame; until that frame is shown it is drawn here in bands.
fn veil(cx: &mut PaintCx, host: &SharedField, r: Rect) {
    use crate::tokens::GROUND;
    use wisp::render::raster::Paint;
    const FEATHER: f32 = 32.0;
    const STRENGTH: f32 = 0.82;
    const STEPS: usize = 8;
    let (x, y, w, h) = (r.x.round(), r.y.round(), r.w.round(), r.h.round());
    if w <= FEATHER * 2.0 || h <= FEATHER * 2.0 {
        return;
    }
    let r = Rect::new(x, y, w, h);
    if host
        .borrow_mut()
        .veil(cx.painter.origin(), r, STRENGTH, (FEATHER, FEATHER))
    {
        return;
    }
    let fx = FEATHER / w;
    let mut band = |top: f32, height: f32, k: f32| {
        let c = GROUND.with_alpha(STRENGTH * k);
        cx.painter.fill(
            Rect::new(x, top, w, height),
            Radii::ZERO,
            Paint::Linear {
                from: Point::new(x, 0.0),
                to: Point::new(x + w, 0.0),
                stops: vec![
                    (0.0, GROUND.with_alpha(0.0)),
                    (fx, c),
                    (1.0 - fx, c),
                    (1.0, GROUND.with_alpha(0.0)),
                ],
            },
        );
    };
    // The ends in steps, rising linearly as the field's do.
    let step = FEATHER / STEPS as f32;
    for i in 0..STEPS {
        let k = (i as f32 + 0.5) / STEPS as f32;
        band(y + i as f32 * step, step, k);
        band(y + h - (i + 1) as f32 * step, step, k);
    }
    band(y + FEATHER, h - FEATHER * 2.0, 1.0);
}

/// A child with the field dimmed behind it by `strength`, edge to edge:
/// the index column's ground.
pub struct Veiled<M> {
    host: SharedField,
    strength: f32,
    child: Vec<Element<M>>,
}

pub fn veiled<M>(host: SharedField, strength: f32, child: impl Into<Element<M>>) -> Veiled<M> {
    Veiled {
        host,
        strength,
        child: vec![child.into()],
    }
}

impl<M: 'static> Veiled<M> {
    pub fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M> Widget<M> for Veiled<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        let size = bc.max;
        let c = &mut self.child[0];
        c.layout(cx, Constraints::tight(size));
        c.set_pos(Point::ZERO);
        size
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let r = Rect::new(0.0, 0.0, size.w, size.h);
        let laid = self
            .host
            .borrow_mut()
            .veil(cx.painter.origin(), r, self.strength, (0.0, 0.0));
        if !laid {
            let ground = crate::tokens::GROUND.with_alpha(self.strength);
            cx.painter.fill(r, Radii::ZERO, ground);
        }
    }

    fn children(&self) -> &[Element<M>] {
        &self.child
    }
    fn children_mut(&mut self) -> &mut [Element<M>] {
        &mut self.child
    }
}
