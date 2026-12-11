//! Palettes and moods, from `ui/aurora/moods.js`.
//!
//! Colour lives in narrow spectral glints, never as rainbow noise. A mood
//! sets flow structure, energy, trail persistence and a three-stop palette.
//! The routes do not tint the field. Its art is one saturated family, the
//! red of a stained neuron under a confocal microscope: wine far off, crimson, scarlet near, with
//! pink-white cell bodies, on true black. A saturated red is a dark light
//! (pure red is a fifth as bright as white), so the web glows without
//! greying the black between its fibres or competing with the interface's
//! cool white words. A surge (`Field::surge`) swings every colour for a
//! moment to the corona's violet blue, the interface's colour for what is
//! live, and back.

pub type Rgb = [f32; 3];

const fn hx(v: u32) -> Rgb {
    [
        ((v >> 16) & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        (v & 0xff) as f32 / 255.0,
    ]
}

/// What the field is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mood {
    #[default]
    Idle,
    Thinking,
    Streaming,
    Tool,
    Error,
    /// Empty chat: the particles settle into the neural cluster.
    Iris,
    Calibrating,
    Hero,
}

impl Mood {
    /// Moods where nothing is happening; the field drops to a low frame rate.
    pub fn is_idle(self) -> bool {
        matches!(self, Mood::Idle | Mood::Iris)
    }
}

/// The mood for the request state the UI shows (`ui/field-state.js`).
pub fn mood_for_state(state: &str) -> Mood {
    match state {
        "thinking…" | "reasoning…" => Mood::Thinking,
        "writing…" | "finishing…" => Mood::Streaming,
        "startup failed" => Mood::Error,
        _ => Mood::Idle,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FormationKind {
    Scatter,
    Terrain,
    Ring,
    Cluster,
    Curtain,
}

pub(crate) struct MoodSpec {
    pub c0: Rgb,
    pub c1: Rgb,
    pub c2: Rgb,
    pub drift: f32,
    pub swirl: f32,
    pub stream: f32,
    pub formation_pull: f32,
    pub energy: f32,
    pub bright: f32,
    pub decay: f32,
    pub irid: f32,
    pub bloom: f32,
    pub formation: FormationKind,
}

impl Mood {
    pub(crate) fn spec(self) -> MoodSpec {
        use FormationKind::*;
        #[rustfmt::skip]
        let (c0, c1, c2, drift, swirl, stream, formation_pull, energy, bright, decay, irid, bloom, formation) = match self {
            Mood::Idle =>        (0x2a0510, 0xc41e3e, 0xffd8de, 1.0, 0.0, 0.0, 0.55, 0.22, 0.9, 0.90, 0.18, 0.4, Terrain),
            Mood::Thinking =>    (0x34082e, 0xe0307a, 0xffe2f0, 0.1, 1.0, 0.0, 0.25, 0.6, 1.0, 0.945, 0.5, 0.6, Scatter),
            Mood::Streaming =>   (0x3a0c08, 0xff4a36, 0xfff0e6, 0.15, 0.0, 1.0, 0.3, 0.55, 1.0, 0.93, 0.4, 0.55, Curtain),
            Mood::Tool =>        (0x3a1010, 0xff5a5a, 0xffe8e0, 0.5, 0.35, 0.0, 0.4, 0.48, 0.95, 0.925, 0.32, 0.5, Scatter),
            // Failure drains the colour out of the field; the words say what failed.
            Mood::Error =>       (0x161616, 0x9a9a9a, 0xf2f2f2, 0.25, 0.6, 0.0, 0.3, 0.7, 1.0, 0.94, 0.25, 0.6, Scatter),
            Mood::Iris =>        (0x3a0616, 0xe8284a, 0xffe6ea, 0.04, 0.03, 0.0, 1.0, 0.26, 0.6, 0.92, 0.35, 0.45, Cluster),
            Mood::Calibrating => (0x2a0a12, 0xc8a0a8, 0xffffff, 0.0, 0.15, 0.0, 1.0, 0.45, 1.0, 0.9, 0.3, 0.7, Ring),
            Mood::Hero =>        (0x34082e, 0xe0307a, 0xffffff, 0.05, 0.35, 0.0, 0.95, 0.5, 1.05, 0.94, 0.6, 0.8, Ring),
        };
        MoodSpec {
            c0: hx(c0),
            c1: hx(c1),
            c2: hx(c2),
            drift,
            swirl,
            stream,
            formation_pull,
            energy,
            bright,
            decay,
            irid,
            bloom,
            formation,
        }
    }
}

/// Spectral stops for iridescent glints (thin-film order), kept to the
/// family's side of the spectrum: rose, violet, coral, pale pink, and the
/// surge's violet blue.
pub(crate) const SPECTRAL: [Rgb; 5] = [
    hx(0xff7a9a),
    hx(0xc87aff),
    hx(0xff9a7a),
    hx(0xffd0e0),
    hx(0x9a8cf9),
];

/// The web's light, as the plate's planes are painted (see `plate`): far
/// fibres, middle fibres, near fibres and the cluster's, the cell bodies'
/// hot cores, and the pulses of the firing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Inks {
    pub far: Rgb,
    pub mid: Rgb,
    pub near: Rgb,
    pub hot: Rgb,
    pub fire: Rgb,
}

/// The web at rest: a confocal red.
pub(crate) const CALM: Inks = Inks {
    far: hx(0xa01e50),
    mid: hx(0xd81e44),
    near: hx(0xff2c48),
    hot: hx(0xffd2da),
    fire: hx(0xff6a84),
};

/// The web in a surge, and the particles' three stops then: the corona's
/// violet blue.
pub(crate) const SURGE: Inks = Inks {
    far: hx(0x3a24a8),
    mid: hx(0x5a4ef0),
    near: hx(0x7a70ff),
    hot: hx(0xd0d0ff),
    fire: hx(0x9088ff),
};
pub(crate) const SURGE_STOPS: [Rgb; 3] = [hx(0x120a48), hx(0x5a3cff), hx(0xa090ff)];
