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
        let mut picture = Self::new(image.into_rgba8());
        // Drop the levels that are larger than the screen needs. This avoids a separate resize,
        // which would briefly take over a hundred megabytes for a 4K picture.
        let spare = picture.mips.windows(2).take_while(|pair| {
            let (w, h) = pair[1].dimensions();
            let too_large = pair[0].width().max(pair[0].height()) > MAX_TEXTURE;
            too_large || (w >= cover[0] && h >= cover[1])
        });
        let spare = spare.count();
        picture.mips.drain(..spare);
        Ok(picture)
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
    fn oversized_pictures_lose_their_top_levels() {
        let path = std::env::temp_dir().join(format!("glasstime-big-{}.png", std::process::id()));
        RgbaImage::new(1000, 600).save(&path).unwrap();
        let widths = |cover| Picture::open(&path, cover).unwrap().mips[0].width();
        assert_eq!((widths([240, 140]), widths([251, 100]), widths([2000, 900])), (250, 500, 1000));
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
