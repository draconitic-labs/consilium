//! Consilium's interface system. Every colour, face size, step and duration
//! the interface uses is declared here once; nothing outside this file
//! writes a colour or a type size of its own.
//!
//! Consilium. The particle field fills the whole window on a true black
//! ground; the interface is drawn over it in light, not on panels. Regions
//! are parted by hairline rules (RULE), never by grey slabs; messages, code
//! and tool calls are ruled, not boxed, and the only filled surfaces are the
//! ones that float or take typing (menus, fields). One ink at three
//! strengths, each measured against every surface it sits on (the tests at
//! the end of this file check them):
//!   INK     what is read and pressed
//!   INK_2   labels and supporting words
//!   INK_3   the least that is still text
//!   EDGE    the outline of a control (3:1 or more)
//! Colour has two jobs in the interface and no others:
//!   CORONA     what is live or chosen: a reply arriving, an agent at work,
//!              the current place, chat and agent, keyboard focus, the one
//!              filled button, the route's station on the orbit. Live things
//!              carry a lit dot (a dot with a glow), drawn only while live.
//!   ATTENTION  something waits for you (an agent waiting for an answer);
//!              WRONG, it did not happen. Both always come with words.
//! Vendors have no colour, in the interface or in the art.
//! The art is the field's: a web of neurons across the whole window on true
//! black, in the red of a stained neuron under a confocal microscope (wine
//! far off, crimson, scarlet near, pink-white bodies), each cell as bright
//! as its stain, so a few blaze in front of many faint ones and the black
//! between them stays black. A saturated red is a dark light, so the art
//! glows without greying the ground or matching the cool white words. It
//! fires all the time, faster while there is work. When you set an
//! agent to work (sends a prompt, opens an agent) the field surges for a
//! few seconds: a cascade of firing from its centre, the particles boil and
//! swirl, and every colour swings to the corona's violet blue (the colour
//! of what is live) and back. On an empty chat the
//! particles settle into a cluster of neural tissue, lobed and folded, and
//! the ledger stands beside it, dimmed behind its words (a veil) so a fibre
//! never runs through a letter. Over the cluster an orrery in hairlines
//! (LINE): orbits, level leaders to the agents' bodies, and corner marks.
//! The cluster small (`widgets::beacon`, the app's logo and icon, drawn from
//! `desktop/icons/cluster/mark.png`; NEURON_CORE for its firing: art,
//! meaning nothing) heads a conversation and an agent's feed with its state
//! in words beside it.
//! Faces: Michroma, a wide display face, for the name and the small capital
//! labels that name a region; the system sans (Inter) for everything read;
//! the system mono for code, paths and the terminal. Sizes 11 (labels), 12,
//! 13, 15, 18 and 28 (the name on an empty chat); 15 is reading size, 13 the
//! controls.
//! Spacing in steps of 4. Controls 32 px tall, corners 2, floating 3.
//! What moves: the field; controls answer at once. Region labels are wide
//! capitals and live things glow, against the usual rule for tools, because
//! the interface is drawn in light over the art rather than on panels. The
//! plate, the orbits and the corner marks give the art a craft layer of its
//! own. The surge marks the moment work starts, in the colour of what is
//! live.

use wisp::prelude::*;

// Surfaces, each lighter than the one beneath it, tinted toward the corona.
pub const GROUND: Color = Color::hex(0x000000);
pub const RAISED: Color = Color::hex(0x101218);
pub const FIELD: Color = Color::hex(0x15171f);
pub const HOVER: Color = Color::hex(0x1d2029);
pub const PRESS: Color = Color::hex(0x262a35);
/// Hairlines inside controls and between a menu's parts.
pub const LINE: Color = Color::hex(0x2a2e3a);
/// The quiet rules that part regions and the rows of an index.
pub const RULE: Color = Color::hex(0x1c1f28);
/// The outline of a control.
pub const EDGE: Color = Color::hex(0x6f7689);

// Ink, cool like the corona.
pub const INK: Color = Color::hex(0xedf0f7);
pub const INK_2: Color = Color::hex(0xb6bccb);
pub const INK_3: Color = Color::hex(0x959cad);

/// Live and chosen (the corona).
pub const CORONA: Color = Color::hex(0xa9b8ff);
/// The filled button under the pointer, and pressed.
pub const CORONA_HOVER: Color = Color::hex(0xc4cfff);
pub const CORONA_DOWN: Color = Color::hex(0x8e9ff2);
/// Text drawn on the corona.
pub const ON_CORONA: Color = Color::hex(0x0a0c18);

/// A neuron's lit body: art, meaning nothing, in the field's own ink
/// (`desktop/field/src/moods.rs`, `CALM.hot`).
pub const NEURON_CORE: Color = Color::hex(0xffd2da);
/// Needs attention (an agent waiting for you, a partial answer).
pub const ATTENTION: Color = Color::hex(0xffb86b);
/// Did not happen.
pub const WRONG: Color = Color::hex(0xf68482);

// Faces. The display face is registered when the window first lays out
// (see `widgets::faces`); it is the first family added after wisp's own
// sans and mono, so its id is fixed.
pub const DISPLAY: wisp::text::FamilyId = wisp::text::FamilyId(2);
pub const DISPLAY_FONT: &[u8] = include_bytes!("../fonts/Michroma-Regular.ttf");

// Type scale.
/// Michroma capitals that name a region.
pub const SIZE_LABEL: f32 = 11.0;
pub const SIZE_XS: f32 = 12.0;
pub const SIZE_S: f32 = 13.0;
pub const SIZE_M: f32 = 15.0;
pub const SIZE_L: f32 = 18.0;
pub const SIZE_XL: f32 = 28.0;
/// Line height for reading text, as a multiple of the size.
pub const LEADING: f32 = 1.5;

// Spacing, in steps of 4.
pub const S1: f32 = 4.0;
pub const S2: f32 = 8.0;
pub const S3: f32 = 12.0;
pub const S4: f32 = 16.0;
pub const S5: f32 = 20.0;
pub const S6: f32 = 24.0;
pub const S8: f32 = 32.0;
pub const S10: f32 = 40.0;

pub const CONTROL: f32 = 32.0;
pub const ROW: f32 = 32.0;
pub const RADIUS: f32 = 2.0;
pub const RADIUS_FLOAT: f32 = 3.0;
pub const RADIUS_MARK: f32 = 3.0;
pub const FOCUS_WIDTH: f32 = 2.0;
/// A lit dot: the dot, and the glow around it.
pub const DOT: f32 = 6.0;
pub const GLOW: f32 = 9.0;

/// The index column at the left: saved chats, or the chosen agent.
pub const INDEX_W: f32 = 272.0;
pub const TOPBAR_H: f32 = 52.0;
/// The strip of agents at the bottom of the Agents place.
pub const DOCK_H: f32 = 60.0;
/// The reading measure of the conversation column.
pub const COLUMN_W: f32 = 760.0;

/// The theme wisp's own widgets read (the text field and scroll bars).
pub fn theme() -> Theme {
    Theme {
        dark: true,
        background: GROUND,
        // Fields are drawn as hairline boxes over the field, nearly black.
        surface: GROUND.with_alpha(0.86),
        muted: HOVER,
        border: EDGE,
        text: INK,
        text_muted: INK_3,
        primary: CORONA,
        on_primary: ON_CORONA,
        danger: WRONG,
        on_danger: GROUND,
        success: INK_2,
        // A focused field shows its border in INK; no second ring outside it.
        focus: Color::TRANSPARENT,
        selection: CORONA.with_alpha(0.32),
        radius: RADIUS,
        font_size: SIZE_S,
        spacing: S2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lin(c: u8) -> f64 {
        let c = c as f64 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn lum(c: Color) -> f64 {
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn ratio(a: Color, b: Color) -> f64 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    const SURFACES: [(&str, Color); 5] = [
        ("ground", GROUND),
        ("raised", RAISED),
        ("field", FIELD),
        ("hover", HOVER),
        ("press", PRESS),
    ];

    #[test]
    fn every_ink_reaches_4_5_on_every_surface() {
        for (ink_name, ink) in [
            ("ink", INK),
            ("ink-2", INK_2),
            ("ink-3", INK_3),
            ("attention", ATTENTION),
            ("wrong", WRONG),
        ] {
            for (s_name, s) in SURFACES {
                let r = ratio(ink, s);
                assert!(r >= 4.5, "{ink_name} on {s_name} is {r:.2}");
            }
        }
    }

    #[test]
    fn text_reads_on_the_filled_button() {
        for fill in [CORONA, CORONA_HOVER, CORONA_DOWN] {
            assert!(ratio(ON_CORONA, fill) >= 4.5);
        }
    }

    #[test]
    fn the_corona_reads_as_text_and_as_a_mark() {
        for (s_name, s) in SURFACES {
            let r = ratio(CORONA, s);
            assert!(r >= 4.5, "corona on {s_name} is {r:.2}");
        }
    }

    #[test]
    fn outlines_and_marks_reach_3() {
        for (s_name, s) in SURFACES {
            assert!(
                ratio(EDGE, s) >= 3.0,
                "edge on {s_name} is {:.2}",
                ratio(EDGE, s)
            );
        }
        // The rules are quiet on purpose; they still show on the ground.
        assert!(ratio(RULE, GROUND) >= 1.2);
    }

    #[test]
    fn surfaces_step_up() {
        let l: Vec<f64> = SURFACES.iter().map(|(_, c)| lum(*c)).collect();
        assert!(
            l.windows(2).all(|w| w[0] < w[1]),
            "each surface is lighter than the one beneath it"
        );
    }
}
