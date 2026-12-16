//! Decoding of still pictures, plus the colour statistics used for automatic contrast.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};

/// Every GPU we support accepts textures of this size.
const MAX_TEXTURE: u32 = 8192;

/// A decoded picture with a full mip chain, ready for upload.
pub struct Picture {
    pub mips: Vec<RgbaImage>,
    pub stats: Arc<Stats>,
}

/// What remains in memory once the pixels are on the GPU.
pub struct Stats {
    /// Tiny copy used to judge the brightness behind the clock.
    thumb: RgbaImage,
    /// The most characteristic colour, made vivid enough to use as light.
    pub accent: [f32; 3],
}

impl Picture {
    /// Decodes a file, keeping just enough detail to cover `cover` pixels.
    pub fn open(path: &Path, cover: [u32; 2]) -> Result<Self> {
        let path = crate::platform::readable_image(path)?;
        let mut decoder = ImageReader::open(&path)
            .with_context(|| format!("opening {}", path.display()))?
            // Windows stores the current wallpaper without a file extension.
            .with_guessed_format()?
            .into_decoder()?;
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)
            .with_context(|| format!("decoding {}", path.display()))?;
        image.apply_orientation(orientation);
        let mut image = image.into_rgba8();
        // Pixels the screen cannot show would only take up video memory, all day long.
        let (w, h) = (image.width() as f64, image.height() as f64);
        let needed = (cover[0] as f64 / w).max(cover[1] as f64 / h);
        let scale = needed.min(MAX_TEXTURE as f64 / w.max(h));
        if scale < 1.0 {
            let size = [w, h].map(|v| ((v * scale).round() as u32).max(1));
            image = shrink(&image, size);
        }
        Ok(Self::new(image))
    }

    pub fn solid(color: [f32; 3]) -> Self {
        let [r, g, b] = color.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        Self::new(RgbaImage::from_pixel(1, 1, image::Rgba([r, g, b, 255])))
    }

    pub fn new(image: RgbaImage) -> Self {
        let mut mips = vec![image];
        while let Some(last) = mips.last().filter(|m| m.width() > 1 || m.height() > 1) {
            mips.push(halve(last));
        }
        let thumb = mips
            .iter()
            .find(|m| m.width().max(m.height()) <= 64)
            .cloned()
            .unwrap_or_else(|| mips[mips.len() - 1].clone());
        let accent = accent_of(&thumb);
        Self { mips, stats: Arc::new(Stats { thumb, accent }) }
    }
}

impl Stats {
    /// Mean luminance inside a rectangle given in picture uv.
    pub fn luminance(&self, min: [f32; 2], max: [f32; 2]) -> f32 {
        let (w, h) = self.thumb.dimensions();
        let range = |lo: f32, hi: f32, n: u32| {
            let a = ((lo * n as f32).floor().max(0.0) as u32).min(n - 1);
            let b = ((hi * n as f32).ceil().max(0.0) as u32).clamp(a + 1, n);
            a..b
        };
        let (mut sum, mut count) = (0.0, 0.0);
        for y in range(min[1], max[1], h) {
            for x in range(min[0], max[0], w) {
                let p = self.thumb.get_pixel(x, y).0;
                sum += 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32;
                count += 255.0;
            }
        }
        sum / count
    }
}

/// Scales down by averaging the area under each new pixel, without any scratch copies.
fn shrink(src: &RgbaImage, [w, h]: [u32; 2]) -> RgbaImage {
    // For each new pixel: the first old one it touches and how much of each it covers.
    let spans = |from: u32, to: u32| -> Vec<(usize, Vec<f32>)> {
        let step = from as f64 / to as f64;
        (0..to)
            .map(|i| {
                let (lo, hi) = (i as f64 * step, ((i + 1) as f64 * step).min(from as f64));
                let range = lo as u32..(hi.ceil() as u32).min(from);
                let cover = |p: u32| (hi.min(p as f64 + 1.0) - lo.max(p as f64)).max(0.0) / step;
                (lo as usize, range.map(|p| cover(p) as f32).collect())
            })
            .collect()
    };
    let (columns, rows) = (spans(src.width(), w), spans(src.height(), h));
    let (data, stride) = (src.as_raw(), src.width() as usize * 4);
    let mut out = Vec::with_capacity(w as usize * h as usize * 4);
    for (y, tall) in &rows {
        for (x, wide) in &columns {
            let mut sum = [0.5f32; 4]; // rounds to nearest
            for (j, b) in tall.iter().enumerate() {
                let line = &data[(y + j) * stride + x * 4..][..wide.len() * 4];
                for (pixel, a) in line.as_chunks::<4>().0.iter().zip(wide) {
                    for c in 0..4 {
                        sum[c] += pixel[c] as f32 * a * b;
                    }
                }
            }
            out.extend(sum.map(|v| v as u8));
        }
    }
    RgbaImage::from_raw(w, h, out).expect("buffer matches its size")
}

fn halve(src: &RgbaImage) -> RgbaImage {
    let (sw, sh) = src.dimensions();
    let (w, h) = ((sw / 2).max(1), (sh / 2).max(1));
    let data = src.as_raw();
    let at = |x: u32, y: u32| (y.min(sh - 1) as usize * sw as usize + x.min(sw - 1) as usize) * 4;
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let taps = [
                at(x * 2, y * 2),
                at(x * 2 + 1, y * 2),
                at(x * 2, y * 2 + 1),
                at(x * 2 + 1, y * 2 + 1),
            ];
            for c in 0..4 {
                out.push((taps.iter().map(|t| data[t + c] as u32).sum::<u32>() / 4) as u8);
            }
        }
    }
    RgbaImage::from_raw(w, h, out).expect("buffer matches its size")
}

fn accent_of(thumb: &RgbaImage) -> [f32; 3] {
    // Vote in 24 hue bins, weighted towards vivid, bright pixels.
    const BINS: usize = 24;
    let mut votes = [0.0f32; BINS];
    for p in thumb.pixels() {
        let (h, s, v) = rgb_to_hsv([p.0[0], p.0[1], p.0[2]].map(|c| c as f32 / 255.0));
        votes[((h * BINS as f32) as usize).min(BINS - 1)] += s * s * v;
    }
    let smooth = |i: usize| votes[i] + 0.5 * (votes[(i + 1) % BINS] + votes[(i + BINS - 1) % BINS]);
    let best = (0..BINS).max_by(|&a, &b| smooth(a).total_cmp(&smooth(b))).unwrap_or(0);
    if smooth(best) < 0.004 * (thumb.width() * thumb.height()) as f32 {
        return [0.45, 0.78, 1.0]; // a grey picture has no colour of its own
    }
    hsv_to_rgb((best as f32 + 0.5) / BINS as f32, 0.62, 1.0)
}

pub fn rgb_to_hsv([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let delta = max - r.min(g).min(b);
    if delta <= 0.0 {
        return (0.0, 0.0, max);
    }
    let h = if max == r {
        ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    (h / 6.0, delta / max, max)
}

pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    [5.0, 3.0, 1.0].map(|n: f32| {
        let k = (n + h.rem_euclid(1.0) * 6.0) % 6.0;
        v - v * s * k.min(4.0 - k).clamp(0.0, 1.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_round_trip() {
        for c in [[1.0, 0.0, 0.0], [0.2, 0.7, 0.4], [0.1, 0.2, 0.9], [0.9, 0.1, 0.6]] {
            let (h, s, v) = rgb_to_hsv(c);
            for (a, b) in hsv_to_rgb(h, s, v).iter().zip(c) {
                assert!((a - b).abs() < 1e-4, "{c:?}");
            }
        }
    }

    #[test]
    fn pictures_are_no_larger_than_the_screen_needs() {
        let path = std::env::temp_dir().join(format!("glasstime-big-{}.png", std::process::id()));
        RgbaImage::from_pixel(1000, 600, image::Rgba([10, 100, 250, 255])).save(&path).unwrap();
        let top = |cover| Picture::open(&path, cover).unwrap().mips.remove(0);
        assert_eq!(top([240, 150]).dimensions(), (250, 150));
        assert_eq!(top([777, 100]).dimensions(), (777, 466));
        assert_eq!(top([2000, 900]).dimensions(), (1000, 600));
        assert!(top([777, 100]).pixels().all(|p| p.0 == [10, 100, 250, 255]));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn luminance_is_local() {
        let image = RgbaImage::from_fn(200, 100, |x, _| {
            image::Rgba(if x < 100 { [0, 0, 0, 255] } else { [255, 255, 255, 255] })
        });
        let p = Picture::new(image).stats;
        assert!(p.luminance([0.0, 0.0], [0.4, 1.0]) < 0.05);
        assert!(p.luminance([0.6, 0.0], [1.0, 1.0]) > 0.95);
        // Degenerate and out-of-range rectangles must not panic.
        p.luminance([1.0, 1.0], [1.0, 1.0]);
        p.luminance([-1.0, -1.0], [3.0, 3.0]);
    }

    #[test]
    fn accent_follows_the_dominant_hue() {
        let p = Picture::solid([0.1, 0.2, 0.8]).stats;
        assert!(p.accent[2] > p.accent[0] && p.accent[2] > p.accent[1]);
        assert_eq!(Picture::solid([0.5; 3]).stats.accent, [0.45, 0.78, 1.0]);
    }
}
