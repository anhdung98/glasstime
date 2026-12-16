//! Turns the time into positioned glyphs and tracks the animation of each digit.

use chrono::{Locale, NaiveDateTime, Timelike};

use crate::config::{Config, DateFormat, Lang, Layout, Precision, Style, Transition};
use crate::font::{Atlas, COLON, DOT, LETTER_A, LETTER_M, LETTER_P};

/// The uniform buffer holds this many glyphs; "12:34:56.789 AM" needs 14.
pub const MAX_GLYPHS: usize = 16;

/// Outer radius of the dial styles in digit units. Mirrored by `DIAL_R` in scene.wgsl.
pub const DIAL_RADIUS: f32 = 1.7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub glyph: u8,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    /// Sub-second digits change too fast to animate.
    pub fast: bool,
}

/// Glyph positions in digit units relative to the centre of the text block, y down.
pub struct Placed {
    pub slots: Vec<Slot>,
    pub half: [f32; 2],
}

#[derive(Clone, Copy)]
enum Part {
    Hours,
    Minutes,
    Seconds,
}

pub fn place(cfg: &Config, atlas: &Atlas, now: NaiveDateTime) -> Placed {
    let c = &cfg.clock;
    let lines: &[&[Part]] = match (c.layout, c.precision.has_seconds()) {
        (Layout::Inline, true) => &[&[Part::Hours, Part::Minutes, Part::Seconds]],
        (Layout::Inline, false) => &[&[Part::Hours, Part::Minutes]],
        (Layout::Stacked, true) => &[&[Part::Hours], &[Part::Minutes], &[Part::Seconds]],
        (Layout::Stacked, false) => &[&[Part::Hours], &[Part::Minutes]],
    };
    // Width of a digit and of the separators, and half the height of a digit's "body".
    let (digit, colon, dot, body) = match c.style {
        Style::Flip => (1.04, 0.34, 0.26, 0.70),
        Style::Segment => (0.80, 0.30, 0.22, 0.5),
        _ => {
            let a = &atlas.advance;
            (a[0], a[COLON as usize], a[DOT as usize], 0.5)
        }
    };
    let line_gap = if c.style == Style::Flip { 0.12 } else { 0.24 };
    let spacing = c.spacing;

    let mut slots = Vec::with_capacity(MAX_GLYPHS);
    let mut half_w = 0.0f32;
    let mut top = 0.0f32;
    for (row, line) in lines.iter().enumerate() {
        let start = slots.len();
        let mut pen = 0.0f32;
        let stacked_seconds = c.layout == Layout::Stacked && row == 2;
        let line_scale = if stacked_seconds { c.seconds_scale * 0.5 } else { 1.0 };
        let bottom = top + 2.0 * body * line_scale;
        let mut push = |glyph: u8, width: f32, scale: f32, fast: bool, pen: &mut f32| {
            let advance = (width + spacing) * scale;
            let y = bottom - body * scale;
            slots.push(Slot { glyph, x: *pen + advance * 0.5, y, scale, fast });
            *pen += advance;
        };
        for (i, part) in line.iter().enumerate() {
            let scale = match part {
                Part::Seconds if stacked_seconds => line_scale,
                Part::Seconds => c.seconds_scale,
                _ => 1.0,
            };
            if i > 0 {
                push(COLON, colon, scale, false, &mut pen);
            }
            let value = match part {
                Part::Hours if c.hour24 => now.hour(),
                Part::Hours => now.hour12().1,
                Part::Minutes => now.minute(),
                Part::Seconds => now.second(),
            };
            if value >= 10 || c.leading_zero || !matches!(part, Part::Hours) {
                push((value / 10) as u8, digit, scale, false, &mut pen);
            }
            push((value % 10) as u8, digit, scale, false, &mut pen);
            if matches!(part, Part::Seconds) && c.precision.decimals() > 0 {
                let small = scale * c.decimals_scale;
                push(DOT, dot, small, false, &mut pen);
                // A leap second reads as 1_xxx_xxx_xxx ns; wrap it back into range.
                let mut ms = now.nanosecond() / 1_000_000 % 1000;
                for _ in 0..c.precision.decimals() {
                    push((ms / 100) as u8, digit, small, true, &mut pen);
                    ms = ms % 100 * 10;
                }
            }
        }
        if row == 0 && !c.hour24 && c.show_ampm {
            let letter = if now.hour12().0 { LETTER_P } else { LETTER_A };
            let s = 0.3;
            pen += 0.14;
            for glyph in [letter, LETTER_M] {
                let advance = atlas.advance[glyph as usize] * s;
                let y = top + body - 0.5 + s * 0.5;
                slots.push(Slot { glyph, x: pen + advance * 0.5, y, scale: s, fast: false });
                pen += advance;
            }
        }
        for slot in &mut slots[start..] {
            slot.x -= pen * 0.5;
        }
        half_w = half_w.max(pen * 0.5);
        top = bottom + line_gap;
    }
    let half_h = (top - line_gap) * 0.5;
    for slot in &mut slots {
        slot.y -= half_h;
    }
    Placed { slots, half: [half_w, half_h] }
}

#[derive(Clone, Copy, Default)]
pub struct Anim {
    pub previous: u8,
    current: u8,
    since: f64,
    /// Eased progress of the running transition; 1 when settled.
    pub progress: f32,
}

/// Remembers what each slot showed before, so changes can be animated.
#[derive(Default)]
pub struct Face {
    anims: Vec<Anim>,
    pub animating: bool,
}

impl Face {
    /// `now` is a monotonic time in seconds.
    pub fn update(&mut self, cfg: &Config, slots: &[Slot], now: f64) -> &[Anim] {
        let style = cfg.clock.style;
        let duration = cfg.clock.transition_ms as f64 / 1000.0;
        // The flip and LED styles bring their own digit animation.
        let instant = cfg.clock.transition == Transition::None
            && !matches!(style, Style::Flip | Style::Segment);
        if self.anims.len() != slots.len() {
            self.anims = slots
                .iter()
                .map(|s| Anim { previous: s.glyph, current: s.glyph, since: -1e9, progress: 1.0 })
                .collect();
        }
        self.animating = false;
        for (anim, slot) in self.anims.iter_mut().zip(slots) {
            if anim.current != slot.glyph {
                anim.previous = anim.current;
                anim.current = slot.glyph;
                anim.since = if instant || slot.fast { -1e9 } else { now };
            }
            let t = ((now - anim.since) / duration).clamp(0.0, 1.0) as f32;
            self.animating |= t < 1.0;
            anim.progress = if t >= 1.0 { 1.0 } else { ease(style, cfg.clock.transition, t) };
        }
        &self.anims
    }
}

fn ease(style: Style, transition: Transition, t: f32) -> f32 {
    match (style, transition) {
        // A flap falls: it accelerates, hits the lower card and settles with a tiny rebound.
        (Style::Flip, _) => {
            if t < 0.8 {
                (t / 0.8).powf(2.2)
            } else {
                1.0 - 0.05 * ((t - 0.8) / 0.2 * std::f32::consts::PI).sin()
            }
        }
        (_, Transition::Slide) => 1.0 - (1.0 - t).powi(4),
        (_, Transition::Pop) => t,
        _ => t * t * (3.0 - 2.0 * t),
    }
}

/// Positions of the hour, minute and second hands in turns, plus 1.0 if seconds are shown.
pub fn hands(now: NaiveDateTime, precision: Precision) -> [f32; 4] {
    let frac = (now.nanosecond() % 1_000_000_000) as f64 / 1e9;
    let whole = now.second() as f64;
    let seconds = match precision {
        Precision::Minutes => 0.0,
        // Tick with a little overshoot, like a quartz movement.
        Precision::Seconds => whole - 1.0 + spring((frac / 0.35).min(1.0)),
        _ => whole + frac,
    };
    let minutes = now.minute() as f64 + (whole + frac) / 60.0;
    let hours = (now.hour() % 12) as f64 + minutes / 60.0;
    let shown = if precision.has_seconds() { 1.0 } else { 0.0 };
    [(hours / 12.0) as f32, (minutes / 60.0) as f32, (seconds / 60.0) as f32, shown]
}

fn spring(t: f64) -> f64 {
    if t >= 1.0 { 1.0 } else { 1.0 - (-6.0 * t).exp() * (t * 14.0).cos() }
}

pub fn date_text(cfg: &Config, now: NaiveDateTime) -> Option<String> {
    if !cfg.date.show {
        return None;
    }
    let (locale, format) = match (cfg.date.language, cfg.date.format) {
        (_, DateFormat::Numeric) => (Locale::POSIX, "%d/%m/%Y"),
        (_, DateFormat::Iso) => (Locale::POSIX, "%Y-%m-%d"),
        (Lang::En, DateFormat::Long) => (Locale::en_US, "%A, %B %-d"),
        (Lang::En, DateFormat::Short) => (Locale::en_US, "%a %-d %b"),
        (Lang::Vi, DateFormat::Long) => (Locale::vi_VN, "%A, %-d tháng %-m"),
        (Lang::Vi, DateFormat::Short) => (Locale::vi_VN, "%a, %-d/%-m"),
    };
    let date = now.and_utc().format_localized(format, locale).to_string();
    // glibc spells weekdays "Thứ hai"; Vietnamese calendars capitalise both words.
    Some(if cfg.date.language == Lang::Vi { capitalize_weekday(&date) } else { date })
}

fn capitalize_weekday(text: &str) -> String {
    let (day, rest) = text.split_once(',').unwrap_or((text, ""));
    let day: Vec<String> = day
        .split(' ')
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
        })
        .collect();
    if rest.is_empty() { day.join(" ") } else { format!("{},{rest}", day.join(" ")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FontChoice;
    use crate::font;
    use chrono::NaiveDate;

    fn at(h: u32, m: u32, s: u32, ms: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 16).unwrap().and_hms_milli_opt(h, m, s, ms).unwrap()
    }

    fn atlas() -> Atlas {
        font::build_atlas(&font::load(FontChoice::Inter, None, 700.0).unwrap())
    }

    fn read(cfg: &Config, atlas: &Atlas, t: NaiveDateTime) -> String {
        place(cfg, atlas, t).slots.iter().map(|s| font::GLYPHS[s.glyph as usize]).collect()
    }

    #[test]
    fn shows_every_precision() {
        let (mut cfg, atlas, t) = (Config::default(), atlas(), at(9, 5, 7, 42));
        for (p, want) in [
            (Precision::Minutes, "09:05"),
            (Precision::Seconds, "09:05:07"),
            (Precision::Tenths, "09:05:07.0"),
            (Precision::Centis, "09:05:07.04"),
            (Precision::Millis, "09:05:07.042"),
        ] {
            cfg.clock.precision = p;
            assert_eq!(read(&cfg, &atlas, t), want);
        }
    }

    #[test]
    fn twelve_hour_clock() {
        let (mut cfg, atlas) = (Config::default(), atlas());
        cfg.clock.hour24 = false;
        cfg.clock.leading_zero = false;
        cfg.clock.precision = Precision::Millis;
        assert_eq!(read(&cfg, &atlas, at(0, 0, 0, 0)), "12:00:00.000AM");
        assert_eq!(read(&cfg, &atlas, at(13, 0, 0, 5)), "1:00:00.005PM");
        assert!(place(&cfg, &atlas, at(22, 0, 0, 0)).slots.len() <= MAX_GLYPHS);
    }

    #[test]
    fn layout_is_centred_and_does_not_jitter() {
        let (cfg, atlas) = (Config::default(), atlas());
        let a = place(&cfg, &atlas, at(11, 11, 11, 0));
        let b = place(&cfg, &atlas, at(20, 48, 56, 0));
        assert_eq!(a.half, b.half);
        assert!(a.slots.iter().zip(&b.slots).all(|(a, b)| a.x == b.x && a.y == b.y));
        assert!((a.slots[0].x + a.slots.last().unwrap().x).abs() < 1e-4);
    }

    #[test]
    fn digits_animate_once_then_settle() {
        let (cfg, atlas) = (Config::default(), atlas());
        let mut face = Face::default();
        face.update(&cfg, &place(&cfg, &atlas, at(1, 2, 3, 0)).slots, 0.0);
        assert!(!face.animating);
        let next = place(&cfg, &atlas, at(1, 2, 4, 0)).slots;
        face.update(&cfg, &next, 1.0);
        assert!(face.animating);
        assert_eq!(face.update(&cfg, &next, 1.0)[7].previous, 3);
        face.update(&cfg, &next, 2.0);
        assert!(!face.animating);
    }

    #[test]
    fn dates_in_both_languages() {
        let mut cfg = Config::default();
        cfg.date.language = Lang::En;
        assert_eq!(date_text(&cfg, at(1, 1, 1, 0)).unwrap(), "Wednesday, December 16");
        cfg.date.language = Lang::Vi;
        assert_eq!(date_text(&cfg, at(1, 1, 1, 0)).unwrap(), "Thứ Tư, 16 tháng 12");
        cfg.date.show = false;
        assert_eq!(date_text(&cfg, at(1, 1, 1, 0)), None);
    }
}
