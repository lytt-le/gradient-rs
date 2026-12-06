//! CPU renderer. All maths is done in `f32`; the image is quantised exactly
//! once, at the very end, with triangular (TPDF) dither. That last step is
//! what keeps wide, subtle gradients from turning into visible bands of flat
//! colour: 8 bits only has 256 levels per channel, so a dark gradient spread
//! across 3840px would otherwise step every ~30px. Dither turns each step into
//! fine noise well below what the eye can see.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::color::{linear_to_srgb, oklab_to_srgb, srgb_to_linear, srgb_to_oklab, u8_to_f32};
use crate::model::{Blend, Document, Gradient, Interp, Shape};

/// Entries in each gradient's lookup table. Lookups interpolate between
/// entries, so this is far finer than any output precision.
const LUT_SIZE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// RGB, 8 bits per channel, dithered.
    Eight,
    /// RGB, 16 bits per channel (big-endian, as PNG wants it), dithered.
    Sixteen,
}

impl Depth {
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            Depth::Eight => 3,
            Depth::Sixteen => 6,
        }
    }
}

/// Sample a gradient's colour ramp at `n` evenly spaced points, returning
/// premultiplied sRGB-encoded RGBA with the layer opacity already applied.
pub fn build_lut(g: &Gradient, n: usize) -> Vec<[f32; 4]> {
    let stops = g.sorted_stops();
    let opacity = g.opacity.clamp(0.0, 1.0);
    if stops.is_empty() || n == 0 {
        return vec![[0.0; 4]; n];
    }
    // Stops converted into the interpolation space, premultiplied by alpha.
    let conv: Vec<(f32, [f32; 3], f32)> = stops
        .iter()
        .map(|s| {
            let c = u8_to_f32(s.color);
            let rgb = [c[0], c[1], c[2]];
            let v = match g.interp {
                Interp::Oklab => srgb_to_oklab(rgb),
                Interp::Srgb => rgb,
                Interp::LinearRgb => rgb.map(srgb_to_linear),
            };
            (s.pos.clamp(0.0, 1.0), v.map(|x| x * c[3]), c[3])
        })
        .collect();
    let to_srgb = |v: [f32; 3]| -> [f32; 3] {
        match g.interp {
            Interp::Oklab => oklab_to_srgb(v),
            Interp::Srgb => v.map(|x| x.clamp(0.0, 1.0)),
            Interp::LinearRgb => v.map(|x| linear_to_srgb(x).clamp(0.0, 1.0)),
        }
    };

    (0..n)
        .map(|i| {
            let t = if n > 1 { i as f32 / (n - 1) as f32 } else { 0.0 };
            let t = g.easing.apply(t);
            let (pv, a) = if t <= conv[0].0 {
                (conv[0].1, conv[0].2)
            } else if t >= conv[conv.len() - 1].0 {
                let l = conv[conv.len() - 1];
                (l.1, l.2)
            } else {
                let k = conv.windows(2).position(|w| t >= w[0].0 && t <= w[1].0).unwrap_or(0);
                let (p0, v0, a0) = conv[k];
                let (p1, v1, a1) = conv[k + 1];
                let f = if p1 > p0 { (t - p0) / (p1 - p0) } else { 0.0 };
                (std::array::from_fn(|j| v0[j] + (v1[j] - v0[j]) * f), a0 + (a1 - a0) * f)
            };
            if a <= 1e-6 {
                return [0.0; 4];
            }
            let rgb = to_srgb(pv.map(|x| x / a));
            let a = a * opacity;
            [rgb[0] * a, rgb[1] * a, rgb[2] * a, a]
        })
        .collect()
}

/// One gradient, pre-digested for the per-pixel loop.
struct Layer {
    lut: Vec<[f32; 4]>,
    shape: Shape,
    blend: Blend,
    s: [f32; 2],
    d: [f32; 2],
    inv_len: f32,
    inv_len2: f32,
    angle0: f32,
}

impl Layer {
    fn new(g: &Gradient, w: u32, h: u32) -> Self {
        let (w, h) = (w as f32, h as f32);
        let s = [g.start[0] * w, g.start[1] * h];
        let e = [g.end[0] * w, g.end[1] * h];
        let d = [e[0] - s[0], e[1] - s[1]];
        let len2 = (d[0] * d[0] + d[1] * d[1]).max(1e-6);
        Self {
            lut: build_lut(g, LUT_SIZE),
            shape: g.shape,
            blend: g.blend,
            s,
            d,
            inv_len: 1.0 / len2.sqrt(),
            inv_len2: 1.0 / len2,
            angle0: d[1].atan2(d[0]),
        }
    }

    #[inline]
    fn t(&self, x: f32, y: f32) -> f32 {
        let px = x - self.s[0];
        let py = y - self.s[1];
        let t = match self.shape {
            Shape::Linear => (px * self.d[0] + py * self.d[1]) * self.inv_len2,
            Shape::Reflected => ((px * self.d[0] + py * self.d[1]) * self.inv_len2).abs(),
            Shape::Radial => (px * px + py * py).sqrt() * self.inv_len,
            Shape::Diamond => {
                let u = (px * self.d[0] + py * self.d[1]) * self.inv_len2;
                let v = (px * self.d[1] - py * self.d[0]) * self.inv_len2;
                u.abs() + v.abs()
            }
            Shape::Angle => {
                let a = py.atan2(px) - self.angle0;
                (a / std::f32::consts::TAU).rem_euclid(1.0)
            }
        };
        t.clamp(0.0, 1.0)
    }

    #[inline]
    fn sample(&self, t: f32) -> [f32; 4] {
        let f = t * (LUT_SIZE - 1) as f32;
        let i = (f as usize).min(LUT_SIZE - 2);
        let k = f - i as f32;
        let a = self.lut[i];
        let b = self.lut[i + 1];
        std::array::from_fn(|j| a[j] + (b[j] - a[j]) * k)
    }
}

#[inline]
fn blend_channel(mode: Blend, cb: f32, cs: f32) -> f32 {
    match mode {
        Blend::Normal => cs,
        Blend::Multiply => cb * cs,
        Blend::Screen => cb + cs - cb * cs,
        Blend::Overlay => {
            if cb <= 0.5 { 2.0 * cb * cs } else { 1.0 - 2.0 * (1.0 - cb) * (1.0 - cs) }
        }
        Blend::SoftLight => {
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                let d = if cb <= 0.25 { ((16.0 * cb - 12.0) * cb + 4.0) * cb } else { cb.sqrt() };
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
        }
        Blend::Add => cb + cs,
        Blend::Lighten => cb.max(cs),
        Blend::Darken => cb.min(cs),
    }
}

#[inline]
fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

#[inline]
fn rand01(x: u32, y: u32, salt: u32) -> f32 {
    let h = hash(x.wrapping_add(hash(y.wrapping_add(hash(salt)))));
    (h >> 8) as f32 * (1.0 / 16_777_216.0)
}

/// Triangular-PDF noise in -1..1 (one quantisation step either way).
#[inline]
fn tpdf(x: u32, y: u32, ch: u32) -> f32 {
    rand01(x, y, ch * 2 + 101) + rand01(x, y, ch * 2 + 102) - 1.0
}

/// Render one row as floating-point sRGB.
fn render_row(bg: [f32; 3], layers: &[Layer], grain: f32, y: u32, row: &mut [[f32; 3]]) {
    let fy = y as f32 + 0.5;
    for (x, px) in row.iter_mut().enumerate() {
        let fx = x as f32 + 0.5;
        let mut c = bg;
        for l in layers {
            let p = l.sample(l.t(fx, fy));
            let a = p[3];
            if a <= 0.0 {
                continue;
            }
            if l.blend == Blend::Normal {
                for j in 0..3 {
                    c[j] = c[j] * (1.0 - a) + p[j];
                }
            } else {
                for j in 0..3 {
                    let cs = p[j] / a;
                    let b = blend_channel(l.blend, c[j], cs);
                    c[j] = (c[j] + (b - c[j]) * a).clamp(0.0, 1.0);
                }
            }
        }
        if grain > 0.0 {
            let n = (rand01(x as u32, y, 7) + rand01(x as u32, y, 8) - 1.0) * grain * 0.18;
            for v in &mut c {
                *v += n;
            }
        }
        *px = c;
    }
}

/// Render the document at `w`×`h`, multithreaded. Returns packed RGB rows in
/// the requested bit depth. `progress` counts finished rows.
pub fn render(doc: &Document, w: u32, h: u32, depth: Depth, progress: Option<&AtomicU32>) -> Vec<u8> {
    let bg = u8_to_f32([doc.background[0], doc.background[1], doc.background[2], 255]);
    let bg = [bg[0], bg[1], bg[2]];
    let layers: Vec<Layer> = doc.gradients.iter().filter(|g| g.visible).map(|g| Layer::new(g, w, h)).collect();
    let grain = doc.grain.clamp(0.0, 1.0);

    let bpp = depth.bytes_per_pixel();
    let row_bytes = w as usize * bpp;
    let mut out = vec![0u8; row_bytes * h as usize];
    if w == 0 || h == 0 {
        return out;
    }

    const CHUNK_ROWS: usize = 8;
    let chunks: Vec<(usize, &mut [u8])> = out.chunks_mut(row_bytes * CHUNK_ROWS).enumerate().collect();
    let n_chunks = chunks.len();
    let queue = Mutex::new(chunks);
    let done = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(n_chunks);

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut row = vec![[0.0f32; 3]; w as usize];
                loop {
                    let Some((ci, buf)) = queue.lock().unwrap().pop() else { break };
                    for (ri, dst) in buf.chunks_mut(row_bytes).enumerate() {
                        let y = (ci * CHUNK_ROWS + ri) as u32;
                        render_row(bg, &layers, grain, y, &mut row);
                        quantise_row(&row, y, depth, dst);
                        if let Some(p) = progress {
                            p.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    debug_assert_eq!(done.load(Ordering::Relaxed), n_chunks);
    out
}

fn quantise_row(row: &[[f32; 3]], y: u32, depth: Depth, dst: &mut [u8]) {
    match depth {
        Depth::Eight => {
            for (x, (c, d)) in row.iter().zip(dst.chunks_exact_mut(3)).enumerate() {
                for j in 0..3 {
                    let v = c[j] * 255.0 + tpdf(x as u32, y, j as u32);
                    d[j] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        Depth::Sixteen => {
            for (x, (c, d)) in row.iter().zip(dst.chunks_exact_mut(6)).enumerate() {
                for j in 0..3 {
                    let v = c[j] * 65535.0 + tpdf(x as u32, y, j as u32);
                    let q = v.round().clamp(0.0, 65535.0) as u16;
                    d[j * 2..j * 2 + 2].copy_from_slice(&q.to_be_bytes());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::new_gradient;

    /// A long, dark, low-contrast gradient is the worst case for banding.
    /// Without dither every column in a run of ~30px would be identical;
    /// with it, the average of each column still tracks the true value.
    #[test]
    fn no_flat_bands() {
        let mut doc = Document { background: [0, 0, 0], width: 3840, height: 64, ..Default::default() };
        let g = new_gradient(1, Shape::Linear, [10, 10, 30, 255], Some([40, 30, 60, 255]), [0.0, 0.5], [1.0, 0.5]);
        doc.gradients.push(g);
        let (w, h) = (3840u32, 64u32);
        let px = render(&doc, w, h, Depth::Eight, None);
        // Column means of the blue channel should be strictly monotonic over
        // short windows rather than staircase-flat.
        let col_mean = |x: usize| -> f32 {
            (0..h as usize).map(|y| px[(y * w as usize + x) * 3 + 2] as f32).sum::<f32>() / h as f32
        };
        let means: Vec<f32> = (0..w as usize).step_by(16).map(col_mean).collect();
        let flat_runs = means.windows(2).filter(|p| (p[1] - p[0]).abs() < 1e-6).count();
        assert!(flat_runs < means.len() / 20, "{flat_runs} flat steps out of {}", means.len());
    }
}

