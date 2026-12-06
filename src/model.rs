//! The document: a background colour plus a stack of gradients.

use serde::{Deserialize, Serialize};

use crate::color;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shape {
    Linear,
    Radial,
    Angle,
    Reflected,
    Diamond,
}

impl Shape {
    pub const ALL: [Shape; 5] = [Shape::Linear, Shape::Radial, Shape::Angle, Shape::Reflected, Shape::Diamond];
    pub fn label(self) -> &'static str {
        match self {
            Shape::Linear => "Linear",
            Shape::Radial => "Radial",
            Shape::Angle => "Angle",
            Shape::Reflected => "Reflected",
            Shape::Diamond => "Diamond",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blend {
    Normal,
    Multiply,
    Screen,
    Overlay,
    SoftLight,
    Add,
    Lighten,
    Darken,
}

impl Blend {
    pub const ALL: [Blend; 8] = [
        Blend::Normal,
        Blend::Multiply,
        Blend::Screen,
        Blend::Overlay,
        Blend::SoftLight,
        Blend::Add,
        Blend::Lighten,
        Blend::Darken,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Blend::Normal => "Normal",
            Blend::Multiply => "Multiply",
            Blend::Screen => "Screen",
            Blend::Overlay => "Overlay",
            Blend::SoftLight => "Soft light",
            Blend::Add => "Add",
            Blend::Lighten => "Lighten",
            Blend::Darken => "Darken",
        }
    }
}

/// How `t` (0 at the start of the line, 1 at the end) is shaped before the
/// colour stops are looked up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Easing {
    Linear,
    Smooth,
    EaseIn,
    EaseOut,
}

impl Easing {
    pub const ALL: [Easing; 4] = [Easing::Linear, Easing::Smooth, Easing::EaseIn, Easing::EaseOut];
    pub fn label(self) -> &'static str {
        match self {
            Easing::Linear => "Linear",
            Easing::Smooth => "Smooth",
            Easing::EaseIn => "Ease in",
            Easing::EaseOut => "Ease out",
        }
    }
    pub fn apply(self, t: f32) -> f32 {
        match self {
            Easing::Linear => t,
            Easing::Smooth => t * t * t * (t * (t * 6.0 - 15.0) + 10.0),
            Easing::EaseIn => t * t,
            Easing::EaseOut => 1.0 - (1.0 - t) * (1.0 - t),
        }
    }
}

/// Colour space the stops are blended in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Interp {
    /// Perceptually even; no muddy midpoints between saturated colours.
    Oklab,
    /// Classic CSS / Photoshop look.
    Srgb,
    /// Physically mixed light; brighter midpoints.
    LinearRgb,
}

impl Interp {
    pub const ALL: [Interp; 3] = [Interp::Oklab, Interp::Srgb, Interp::LinearRgb];
    pub fn label(self) -> &'static str {
        match self {
            Interp::Oklab => "OKLab",
            Interp::Srgb => "sRGB",
            Interp::LinearRgb => "Linear RGB",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    pub pos: f32,
    /// sRGB, straight (unpremultiplied) alpha.
    pub color: [u8; 4],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gradient {
    pub id: u64,
    pub name: String,
    pub visible: bool,
    pub shape: Shape,
    /// Line endpoints in normalised canvas coordinates (0..1 across width / height).
    pub start: [f32; 2],
    pub end: [f32; 2],
    pub stops: Vec<Stop>,
    pub opacity: f32,
    pub blend: Blend,
    pub easing: Easing,
    pub interp: Interp,
}

impl Gradient {
    /// Stops sorted by position (the stored order is the user's editing order).
    pub fn sorted_stops(&self) -> Vec<Stop> {
        let mut s = self.stops.clone();
        s.sort_by(|a, b| a.pos.total_cmp(&b.pos));
        s
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Document {
    pub background: [u8; 3],
    /// Bottom-most first.
    pub gradients: Vec<Gradient>,
    /// Film grain strength, 0..1.
    pub grain: f32,
    pub width: u32,
    pub height: u32,
    pub next_id: u64,
}

impl Default for Document {
    fn default() -> Self {
        Self { background: [14, 12, 28], gradients: Vec::new(), grain: 0.0, width: 3840, height: 2160, next_id: 1 }
    }
}

impl Document {
    pub fn aspect(&self) -> f32 {
        self.width.max(1) as f32 / self.height.max(1) as f32
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.gradients.iter().position(|g| g.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Gradient> {
        self.gradients.iter_mut().find(|g| g.id == id)
    }

    /// A handful of soft colour blobs over a dark background.
    pub fn surprise(&mut self) {
        let hue = fastrand::f32() * 360.0;
        let spread = 40.0 + fastrand::f32() * 100.0;
        let bg = color::oklch_to_srgb(0.13 + fastrand::f32() * 0.08, 0.03 + fastrand::f32() * 0.04, hue + 180.0);
        self.background = color::f32_to_u8(bg);
        self.gradients.clear();
        let n = 3 + fastrand::usize(0..4);
        for i in 0..n {
            let h = hue + spread * (i as f32 / (n - 1).max(1) as f32 - 0.5) * 2.0;
            let c = color::f32_to_u8(color::oklch_to_srgb(0.6 + fastrand::f32() * 0.2, 0.12 + fastrand::f32() * 0.08, h));
            let start = [fastrand::f32() * 1.2 - 0.1, fastrand::f32() * 1.2 - 0.1];
            let r = 0.35 + fastrand::f32() * 0.45;
            let a = fastrand::f32() * std::f32::consts::TAU;
            let end = [start[0] + r * a.cos() / self.aspect(), start[1] + r * a.sin()];
            let id = self.alloc_id();
            let mut g = new_gradient(id, Shape::Radial, [c[0], c[1], c[2], 255], None, start, end);
            g.opacity = 0.75 + fastrand::f32() * 0.25;
            if i % 3 == 2 {
                g.blend = Blend::Screen;
            }
            self.gradients.push(g);
        }
    }
}

/// A gradient fresh from the drawing tool. `b = None` fades `a` to transparent.
pub fn new_gradient(id: u64, shape: Shape, a: [u8; 4], b: Option<[u8; 4]>, start: [f32; 2], end: [f32; 2]) -> Gradient {
    let b = b.unwrap_or([a[0], a[1], a[2], 0]);
    Gradient {
        id,
        name: format!("{} {id}", shape.label()),
        visible: true,
        shape,
        start,
        end,
        stops: vec![Stop { pos: 0.0, color: a }, Stop { pos: 1.0, color: b }],
        opacity: 1.0,
        blend: Blend::Normal,
        easing: if shape == Shape::Radial { Easing::Smooth } else { Easing::Linear },
        interp: Interp::Oklab,
    }
}

/// A pleasant, saturated colour for the next gradient.
pub fn random_color() -> [u8; 4] {
    let c = color::oklch_to_srgb(0.62 + fastrand::f32() * 0.18, 0.13 + fastrand::f32() * 0.07, fastrand::f32() * 360.0);
    let c = color::f32_to_u8(c);
    [c[0], c[1], c[2], 255]
}
