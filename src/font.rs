//! Turns font outlines into signed distance fields.
//!
//! All lengths are in "digit units": the height of a digit is 1.0. Distances are positive
//! outside the glyph. Distance fields are what make the liquid effects possible, since digits
//! can be blended, melted, bevelled and outlined with plain arithmetic in the shader.

use std::path::Path;

use ab_glyph::{
    Font, FontArc, FontRef, FontVec, GlyphId, OutlineCurve, PxScale, ScaleFont, VariableFont, point,
};
use ab_glyph_rasterizer::{Rasterizer, point as raster_point};
use anyhow::{Context, Result};

use crate::config::FontChoice;

/// Glyphs in atlas layer order.
pub const GLYPHS: [char; 15] =
    ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', ':', '.', 'A', 'P', 'M'];
pub const COLON: u8 = 10;
pub const DOT: u8 = 11;
pub const LETTER_A: u8 = 12;
pub const LETTER_P: u8 = 13;
pub const LETTER_M: u8 = 14;

/// Size of one atlas cell in digit units. Mirrored by `CELL` in scene.wgsl.
pub const CELL: [f32; 2] = [1.7, 1.5];
const TEXELS_PER_UNIT: f32 = 224.0;
const SUPERSAMPLE: usize = 2;
pub const LAYER: [usize; 2] =
    [(CELL[0] * TEXELS_PER_UNIT) as usize, (CELL[1] * TEXELS_PER_UNIT) as usize];

pub struct Atlas {
    /// `GLYPHS.len()` layers of `LAYER` texels.
    pub texels: Vec<f32>,
    /// Horizontal advance of each glyph; all digits share the widest one.
    pub advance: [f32; GLYPHS.len()],
    /// Half the ink width of each glyph, a bound used to cull work in the shader.
    pub half_width: [f32; GLYPHS.len()],
}

/// One line of text as a distance field.
pub struct TextField {
    pub texels: Vec<f32>,
    pub size: [usize; 2],
    /// Width and height in units of the capital height.
    pub extent: [f32; 2],
    pub ink_width: f32,
}

impl Atlas {
    /// Stands in while the real one is being built.
    pub fn empty() -> Self {
        Self { texels: Vec::new(), advance: [0.7; GLYPHS.len()], half_width: [0.3; GLYPHS.len()] }
    }
}

fn bundled(choice: FontChoice) -> &'static [u8] {
    match choice {
        FontChoice::Inter | FontChoice::Custom => include_bytes!("../assets/fonts/Inter.ttf"),
        FontChoice::SpaceGrotesk => include_bytes!("../assets/fonts/SpaceGrotesk.ttf"),
        FontChoice::Comfortaa => include_bytes!("../assets/fonts/Comfortaa.ttf"),
        FontChoice::Bodoni => include_bytes!("../assets/fonts/BodoniModa.ttf"),
        FontChoice::JetBrainsMono => include_bytes!("../assets/fonts/JetBrainsMono.ttf"),
        FontChoice::Orbitron => include_bytes!("../assets/fonts/Orbitron.ttf"),
    }
}

pub fn inter_bytes() -> &'static [u8] {
    bundled(FontChoice::Inter)
}

pub fn load(choice: FontChoice, custom: Option<&Path>, weight: f32) -> Result<FontArc> {
    if let (FontChoice::Custom, Some(path)) = (choice, custom) {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let mut font = FontVec::try_from_vec(data).context("not a TrueType/OpenType font")?;
        set_axes(&mut font, weight);
        let font = FontArc::new(font);
        anyhow::ensure!(
            GLYPHS[..10].iter().all(|&c| font.glyph_id(c) != GlyphId(0)),
            "font has no digits"
        );
        return Ok(font);
    }
    let mut font = FontRef::try_from_slice(bundled(choice)).context("bundled font")?;
    set_axes(&mut font, weight);
    Ok(FontArc::new(font))
}

fn set_axes(font: &mut impl VariableFont, weight: f32) {
    for axis in font.variations() {
        match &axis.tag {
            b"wght" => font.set_variation(b"wght", weight.clamp(axis.min_value, axis.max_value)),
            // Clock digits are large, so ask for the display cut.
            b"opsz" => font.set_variation(b"opsz", axis.max_value),
            _ => continue,
        };
    }
}

/// Ink bounds `(min_x, min_y, max_x, max_y)` at scale 1000, y down from the baseline.
fn ink(font: &FontArc, c: char) -> Option<[f32; 4]> {
    let glyph = font.glyph_id(c).with_scale_and_position(1000.0, point(0.0, 0.0));
    let b = font.outline_glyph(glyph)?.px_bounds();
    Some([b.min.x, b.min.y, b.max.x, b.max.y])
}

pub fn build_atlas(font: &FontArc) -> Atlas {
    // Normalise so that "1", which has no overshoot, is exactly one unit tall.
    let one = ink(font, '1').unwrap_or([0.0, -700.0, 400.0, 0.0]);
    let unit = (one[3] - one[1]).max(1.0);
    let middle = (one[1] + one[3]) * 0.5;

    let scaled = font.as_scaled(PxScale::from(1000.0));
    let mut advance = GLYPHS.map(|c| scaled.h_advance(font.glyph_id(c)) / unit);
    let widest = advance[..10].iter().copied().fold(0.0, f32::max);
    advance[..10].fill(widest);

    let mut half_width = [0.0f32; GLYPHS.len()];
    let layer = LAYER[0] * LAYER[1];
    let mut texels = vec![0.0f32; layer * GLYPHS.len()];
    let draw = |i: usize, out: &mut [f32], half: &mut f32| {
        let Some(b) = ink(font, GLYPHS[i]) else {
            out.fill(1.0);
            return;
        };
        // Centre every glyph on its ink; the colon is centred vertically as well so it lines up
        // with the digits, while the dot stays on the baseline.
        let cx = (b[0] + b[2]) * 0.5;
        let cy = if i as u8 == COLON { (b[1] + b[3]) * 0.5 } else { middle };
        *half = (b[2] - b[0]) * 0.5 / unit;
        let px = TEXELS_PER_UNIT * SUPERSAMPLE as f32;
        let mut canvas = Canvas::new(LAYER[0] * SUPERSAMPLE, LAYER[1] * SUPERSAMPLE);
        canvas.glyph(
            font,
            font.glyph_id(GLYPHS[i]),
            1000.0 * px / unit,
            (CELL[0] * 0.5 - cx / unit) * px,
            (CELL[1] * 0.5 - cy / unit) * px,
        );
        canvas.distance(out, 1.0 / px);
    };
    // Two threads are quick enough, keep the scratch memory small and leave cores to others.
    const SHARE: usize = GLYPHS.len().div_ceil(2);
    std::thread::scope(|scope| {
        let shares = texels.chunks_mut(layer * SHARE).zip(half_width.chunks_mut(SHARE));
        for (n, (texels, halves)) in shares.enumerate() {
            let draw = &draw;
            scope.spawn(move || {
                for (i, (out, half)) in texels.chunks_mut(layer).zip(halves).enumerate() {
                    draw(n * SHARE + i, out, half);
                }
            });
        }
    });
    Atlas { texels, advance, half_width }
}

pub fn build_text(font: &FontArc, text: &str) -> TextField {
    const PAD: f32 = 0.7; // capital heights
    let cap = ink(font, 'H').map_or(700.0, |b| b[3] - b[1]).max(1.0);
    let scaled = font.as_scaled(PxScale::from(1000.0));
    let mut pen = 0.0;
    let mut last = None;
    let mut glyphs = Vec::new();
    for c in text.chars() {
        let id = font.glyph_id(c);
        if let Some(prev) = last {
            pen += scaled.kern(prev, id);
        }
        glyphs.push((id, pen));
        pen += scaled.h_advance(id);
        last = Some(id);
    }
    let ink_width = pen / cap;
    let extent = [ink_width + 2.0 * PAD, 1.0 + 2.0 * PAD];
    // 72 texels per capital is sharp at any sensible size; long lines use fewer so the
    // texture stays within what every GPU accepts.
    let density = 72.0f32.min(4000.0 / extent[0]);
    let size = extent.map(|e| ((e * density) as usize).max(1));
    let px = density * SUPERSAMPLE as f32;
    let mut canvas = Canvas::new(size[0] * SUPERSAMPLE, size[1] * SUPERSAMPLE);
    for (id, x) in glyphs {
        canvas.glyph(font, id, 1000.0 * px / cap, (PAD + x / cap) * px, (PAD + 1.0) * px);
    }
    let mut texels = vec![0.0; size[0] * size[1]];
    canvas.distance(&mut texels, 1.0 / px);
    TextField { texels, size, extent, ink_width }
}

/// An antialiased bitmap that outlines are drawn into before conversion to a distance field.
///
/// This drives the rasteriser directly instead of using `OutlinedGlyph::draw`: that one sizes its
/// buffer to the ink, and an edge on the right border then leaks into the next row.
struct Canvas {
    w: usize,
    h: usize,
    raster: Rasterizer,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        Self { w, h, raster: Rasterizer::new(w, h) }
    }

    fn glyph(&mut self, font: &FontArc, id: GlyphId, scale: f32, x: f32, baseline: f32) {
        let Some(outline) = font.outline(id) else { return };
        let k = scale / font.height_unscaled();
        let at = |p: ab_glyph::Point| raster_point(x + p.x * k, baseline - p.y * k);
        for curve in &outline.curves {
            match *curve {
                OutlineCurve::Line(a, b) => self.raster.draw_line(at(a), at(b)),
                OutlineCurve::Quad(a, b, c) => self.raster.draw_quad(at(a), at(b), at(c)),
                OutlineCurve::Cubic(a, b, c, d) => {
                    self.raster.draw_cubic(at(a), at(b), at(c), at(d));
                }
            }
        }
    }

    /// Writes the box-filtered signed distance, scaled by `unit`, at `1/SUPERSAMPLE` resolution.
    fn distance(self, out: &mut [f32], unit: f32) {
        const FAR: f32 = 1e12;
        // The rasteriser accumulates rounding errors, so tiny coverage still means "empty".
        let seed = |c: f32| if c < 0.02 { FAR } else { (0.5 - c).max(0.0).powi(2) };
        let mut coverage = vec![0.0f32; self.w * self.h];
        self.raster.for_each_pixel(|i, c| coverage[i] = c.min(1.0));
        let mut outside: Vec<f32> = coverage.iter().map(|&c| seed(c)).collect();
        let mut inside: Vec<f32> = coverage.iter().map(|&c| seed(1.0 - c)).collect();
        squared_distance(&mut outside, self.w, self.h);
        squared_distance(&mut inside, self.w, self.h);
        let w = self.w / SUPERSAMPLE;
        let norm = unit / (SUPERSAMPLE * SUPERSAMPLE) as f32;
        for (i, texel) in out.iter_mut().enumerate() {
            let (x, y) = (i % w * SUPERSAMPLE, i / w * SUPERSAMPLE);
            let mut sum = 0.0;
            for dy in 0..SUPERSAMPLE {
                for dx in 0..SUPERSAMPLE {
                    let j = (y + dy) * self.w + x + dx;
                    sum += outside[j].min(FAR).sqrt() - inside[j].min(FAR).sqrt();
                }
            }
            *texel = (sum * norm).clamp(-4.0, 4.0);
        }
    }
}

/// Exact Euclidean distance transform (Felzenszwalb & Huttenlocher), squared, in place.
fn squared_distance(grid: &mut [f32], w: usize, h: usize) {
    let n = w.max(h);
    let (mut f, mut v, mut z) = (vec![0.0f32; n], vec![0usize; n], vec![0.0f32; n + 1]);
    for x in 0..w {
        for y in 0..h {
            f[y] = grid[y * w + x];
        }
        envelope(&f[..h], &mut v, &mut z, |y, d| grid[y * w + x] = d);
    }
    for row in grid.chunks_mut(w) {
        f[..w].copy_from_slice(row);
        envelope(&f[..w], &mut v, &mut z, |x, d| row[x] = d);
    }
}

fn envelope(f: &[f32], v: &mut [usize], z: &mut [f32], mut put: impl FnMut(usize, f32)) {
    let sq = |x: usize| (x * x) as f32;
    let mut k = 0;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..f.len() {
        loop {
            let r = v[k];
            let s = (f[q] - f[r] + sq(q) - sq(r)) / (2 * (q - r)) as f32;
            if s <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f32::INFINITY;
            break;
        }
    }
    k = 0;
    for q in 0..f.len() {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let r = v[k];
        put(q, sq(q.abs_diff(r)) + f[r]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_transform_matches_brute_force() {
        let (w, h) = (13, 9);
        let seeds = [(2usize, 3usize), (11, 7), (6, 0)];
        let mut grid = vec![1e12f32; w * h];
        for (x, y) in seeds {
            grid[y * w + x] = 0.0;
        }
        squared_distance(&mut grid, w, h);
        for y in 0..h {
            for x in 0..w {
                let want = seeds
                    .iter()
                    .map(|&(a, b)| (a.abs_diff(x).pow(2) + b.abs_diff(y).pow(2)) as f32)
                    .fold(f32::MAX, f32::min);
                assert_eq!(grid[y * w + x], want, "at {x},{y}");
            }
        }
    }

    #[test]
    fn every_bundled_font_yields_digits_inside_their_cell() {
        for &choice in FontChoice::ALL.iter().filter(|&&c| c != FontChoice::Custom) {
            for weight in [100.0, 900.0] {
                let atlas = build_atlas(&load(choice, None, weight).unwrap());
                let layer = LAYER[0] * LAYER[1];
                for (i, &c) in GLYPHS.iter().enumerate() {
                    let field = &atlas.texels[i * layer..][..layer];
                    assert!(field.iter().any(|&d| d < 0.0), "{choice:?} {c}: empty");
                    let border = (0..LAYER[0])
                        .flat_map(|x| [x, layer - 1 - x])
                        .chain((0..LAYER[1]).flat_map(|y| [y * LAYER[0], (y + 1) * LAYER[0] - 1]));
                    for j in border {
                        assert!(field[j] > 0.0, "{choice:?} {c}: touches the cell border");
                    }
                }
            }
        }
    }

    #[test]
    fn no_stray_ink_beside_a_digit() {
        // Left of a "1", at mid height, there is nothing but empty space.
        let atlas = build_atlas(&load(FontChoice::Inter, None, 600.0).unwrap());
        let field = &atlas.texels[LAYER[0] * LAYER[1]..][..LAYER[0] * LAYER[1]];
        let row = &field[(LAYER[1] * 6 / 10) * LAYER[0]..][..LAYER[0] / 2 - 20];
        assert!(row.iter().all(|&d| d > 0.02), "{row:?}");
    }

    #[test]
    fn vietnamese_dates_have_glyphs() {
        let font = load(FontChoice::Inter, None, 500.0).unwrap();
        for c in "Thứ Hai Ba Tư Năm Sáu Bảy Chủ Nhật Tháng".chars() {
            assert_ne!(font.glyph_id(c), GlyphId(0), "{c}");
        }
    }
}
