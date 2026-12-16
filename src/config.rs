//! User configuration: every knob the settings window exposes, stored as TOML.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Declares a fieldless enum with a stable kebab-case slug and English/Vietnamese labels.
macro_rules! choices {
    ($(#[$meta:meta])* $name:ident { $($var:ident = $slug:literal, $en:literal, $vi:literal;)+ }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $slug)] $var),+ }

        #[allow(dead_code)]
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$var),+];

            pub fn slug(self) -> &'static str {
                match self { $(Self::$var => $slug),+ }
            }

            pub fn label(self, lang: Lang) -> &'static str {
                match (self, lang) {
                    $((Self::$var, Lang::En) => $en, (Self::$var, Lang::Vi) => $vi,)+
                }
            }

            pub fn from_slug(slug: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.slug() == slug)
            }
        }
    };
}

choices!(Lang {
    En = "en", "English", "English";
    Vi = "vi", "Tiếng Việt", "Tiếng Việt";
});

choices!(Style {
    LiquidGlass = "liquid-glass", "Liquid Glass", "Liquid Glass";
    GlassPanel = "glass-panel", "Glass Panel", "Thẻ kính";
    Minimal = "minimal", "Minimal", "Tối giản";
    Flip = "flip", "Flip", "Lật số";
    Neon = "neon", "Neon", "Neon";
    Aurora = "aurora", "Aurora", "Cực quang";
    Water = "water", "Water", "Nước dâng";
    DotMatrix = "dot-matrix", "Dot Matrix", "Ma trận điểm";
    Segment = "segment", "Segment LED", "LED 7 đoạn";
    Echo = "echo", "Echo", "Sóng vọng";
    Analog = "analog", "Analog", "Kim";
    AnalogGlass = "analog-glass", "Glass Analog", "Kim kính";
    Rings = "rings", "Rings", "Vòng tròn";
});

choices!(Precision {
    Minutes = "minutes", "Hours & minutes", "Giờ và phút";
    Seconds = "seconds", "Seconds", "Đếm giây";
    Tenths = "tenths", "1 digit (0.1 s)", "1 chữ số (0,1 s)";
    Centis = "centis", "2 digits (0.01 s)", "2 chữ số (0,01 s)";
    Millis = "millis", "3 digits (1 ms)", "3 chữ số (1 ms)";
});

choices!(Layout {
    Inline = "inline", "Single line", "Một dòng";
    Stacked = "stacked", "Stacked", "Xếp chồng";
});

choices!(Transition {
    Morph = "morph", "Liquid morph", "Biến hình lỏng";
    Slide = "slide", "Slide", "Trượt";
    Pop = "pop", "Pop", "Nảy";
    None = "none", "None", "Không";
});

choices!(FontChoice {
    Inter = "inter", "Inter", "Inter";
    SpaceGrotesk = "space-grotesk", "Space Grotesk", "Space Grotesk";
    Comfortaa = "comfortaa", "Comfortaa", "Comfortaa";
    Bodoni = "bodoni-moda", "Bodoni Moda", "Bodoni Moda";
    JetBrainsMono = "jetbrains-mono", "JetBrains Mono", "JetBrains Mono";
    Orbitron = "orbitron", "Orbitron", "Orbitron";
    Custom = "custom", "Custom file…", "Tệp riêng…";
});

choices!(DateFormat {
    Long = "long", "Wednesday, December 16", "Thứ Tư, 16 Tháng 12";
    Short = "short", "Wed 16 Dec", "T4 16 Th12";
    Numeric = "numeric", "16/12/2026", "16/12/2026";
    Iso = "iso", "2026-12-16", "2026-12-16";
});

choices!(Source {
    System = "system", "Current desktop wallpaper", "Hình nền hiện tại của máy";
    Bing = "bing", "Bing image of the day", "Ảnh Bing mỗi ngày";
    Spotlight = "spotlight", "Windows Spotlight", "Windows Spotlight";
    File = "file", "My picture", "Ảnh của tôi";
    Folder = "folder", "Folder slideshow", "Trình chiếu thư mục";
    Animated = "animated", "Animated", "Nền động";
    Solid = "solid", "Solid colour", "Màu trơn";
});

choices!(Effect {
    Aurora = "aurora", "Aurora", "Cực quang";
    Mesh = "mesh", "Mesh gradient", "Gradient lưới";
    Lava = "lava", "Lava lamp", "Đèn lava";
    Silk = "silk", "Silk waves", "Sóng lụa";
});

choices!(Palette {
    Dusk = "dusk", "Dusk", "Chạng vạng";
    Ocean = "ocean", "Ocean", "Đại dương";
    Forest = "forest", "Forest", "Rừng";
    Candy = "candy", "Candy", "Kẹo ngọt";
    Ember = "ember", "Ember", "Than hồng";
    Graphite = "graphite", "Graphite", "Than chì";
});

choices!(Monitors {
    All = "all", "All displays", "Mọi màn hình";
    Primary = "primary", "Main display only", "Chỉ màn hình chính";
});

impl Style {
    /// Styles drawn with hands or rings have a fixed shape instead of following the text layout.
    pub fn is_dial(self) -> bool {
        matches!(self, Style::Analog | Style::AnalogGlass | Style::Rings)
    }

    /// Bends the picture behind it, so it needs that picture as a texture.
    pub fn is_glass(self) -> bool {
        matches!(self, Style::LiquidGlass | Style::GlassPanel | Style::AnalogGlass | Style::Water)
    }

    /// Needs new frames even while the digits stand still.
    pub fn is_animated(self) -> bool {
        matches!(self, Style::Neon | Style::Aurora | Style::Water | Style::DotMatrix | Style::Echo)
    }

    /// Typography that suits the style; applied when the user picks it in the gallery.
    pub fn apply_preset(self, clock: &mut Clock) {
        let (font, weight, transition) = match self {
            Style::LiquidGlass => (FontChoice::Inter, 780.0, Transition::Morph),
            Style::GlassPanel => (FontChoice::Inter, 600.0, Transition::Slide),
            Style::Minimal => (FontChoice::Inter, 300.0, Transition::Slide),
            Style::Flip => (FontChoice::Inter, 700.0, Transition::None),
            Style::Neon => (FontChoice::Comfortaa, 300.0, Transition::Morph),
            Style::Aurora => (FontChoice::SpaceGrotesk, 700.0, Transition::Morph),
            Style::Water => (FontChoice::Inter, 800.0, Transition::Morph),
            Style::DotMatrix => (FontChoice::JetBrainsMono, 800.0, Transition::Morph),
            Style::Segment => (FontChoice::Orbitron, 600.0, Transition::None),
            Style::Echo => (FontChoice::Comfortaa, 700.0, Transition::Morph),
            Style::Analog | Style::AnalogGlass => (FontChoice::Inter, 600.0, Transition::None),
            Style::Rings => (FontChoice::SpaceGrotesk, 500.0, Transition::Slide),
        };
        // Keep a font the user loaded from disk.
        if clock.font != FontChoice::Custom {
            clock.font = font;
        }
        clock.weight = weight;
        clock.transition = transition;
        clock.style = self;
    }
}

impl Precision {
    /// Digits after the decimal point.
    pub fn decimals(self) -> usize {
        match self {
            Precision::Minutes | Precision::Seconds => 0,
            Precision::Tenths => 1,
            Precision::Centis => 2,
            Precision::Millis => 3,
        }
    }

    pub fn has_seconds(self) -> bool {
        self != Precision::Minutes
    }
}

impl Palette {
    pub fn colors(self) -> [[f32; 3]; 4] {
        let hex = match self {
            Palette::Dusk => [0x0f1035, 0x5b2a86, 0xe4577d, 0xffb36b],
            Palette::Ocean => [0x03122e, 0x0b4f8a, 0x19a7ce, 0x9be8d8],
            Palette::Forest => [0x06170f, 0x14532d, 0x3fa66b, 0xd9f99d],
            Palette::Candy => [0x3b1c6b, 0xb14aed, 0xff7ac6, 0x8be9fd],
            Palette::Ember => [0x140404, 0x6b1212, 0xe2531f, 0xffc857],
            Palette::Graphite => [0x0a0b0e, 0x23262e, 0x4a5160, 0xa4adbd],
        };
        hex.map(|h: u32| [16, 8, 0].map(|s| ((h >> s) & 0xff) as f32 / 255.0))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clock {
    pub style: Style,
    pub precision: Precision,
    pub layout: Layout,
    pub hour24: bool,
    pub leading_zero: bool,
    pub show_ampm: bool,
    pub blink_colon: bool,
    /// Digit height as a fraction of the screen height.
    pub size: f32,
    /// Centre of the clock, as a fraction of the screen.
    pub x: f32,
    pub y: f32,
    pub font: FontChoice,
    pub custom_font: Option<PathBuf>,
    pub weight: f32,
    pub spacing: f32,
    /// Size of the seconds and of the sub-second digits relative to the hours.
    pub seconds_scale: f32,
    pub decimals_scale: f32,
    pub transition: Transition,
    pub transition_ms: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Date {
    pub show: bool,
    pub format: DateFormat,
    pub language: Lang,
    pub size: f32,
    pub above: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// Pick white or black text, and the accent, from the picture behind the clock.
    pub auto_color: bool,
    pub color: [f32; 3],
    pub auto_accent: bool,
    pub accent: [f32; 3],
    pub opacity: f32,
    pub shadow: f32,
    pub glow: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Glass {
    pub refraction: f32,
    pub bevel: f32,
    pub dispersion: f32,
    pub frost: f32,
    pub tint: f32,
    pub shine: f32,
    /// How readily neighbouring digits flow into each other.
    pub gooey: f32,
    /// Speed of the drifting light; zero lets the app sleep between ticks.
    pub shimmer: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Background {
    pub source: Source,
    pub file: Option<PathBuf>,
    pub folder: Option<PathBuf>,
    pub slideshow_minutes: u32,
    pub shuffle: bool,
    /// Region for the Bing and Spotlight feeds, e.g. `en-US` or `vi-VN`.
    pub market: String,
    pub effect: Effect,
    pub palette: Palette,
    pub speed: f32,
    pub solid: [f32; 3],
    pub dim: f32,
    pub blur: f32,
    pub saturation: f32,
    /// Slow pan and zoom over still pictures.
    pub drift: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct System {
    pub language: Lang,
    pub fps: u32,
    pub monitors: Monitors,
    pub pause_when_covered: bool,
    pub autostart: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub clock: Clock,
    pub date: Date,
    pub look: Look,
    pub glass: Glass,
    pub background: Background,
    pub system: System,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            style: Style::LiquidGlass,
            precision: Precision::Seconds,
            layout: Layout::Inline,
            hour24: true,
            leading_zero: true,
            show_ampm: true,
            blink_colon: false,
            size: 0.2,
            x: 0.5,
            y: 0.42,
            font: FontChoice::Inter,
            custom_font: None,
            weight: 780.0,
            spacing: 0.0,
            seconds_scale: 1.0,
            decimals_scale: 0.5,
            transition: Transition::Morph,
            transition_ms: 450.0,
        }
    }
}

impl Default for Date {
    fn default() -> Self {
        Self {
            show: true,
            format: DateFormat::Long,
            language: system_language(),
            size: 0.16,
            above: true,
        }
    }
}

impl Default for Look {
    fn default() -> Self {
        Self {
            auto_color: true,
            color: [1.0; 3],
            auto_accent: true,
            accent: [0.36, 0.72, 1.0],
            opacity: 1.0,
            shadow: 0.35,
            glow: 0.6,
        }
    }
}

impl Default for Glass {
    fn default() -> Self {
        Self {
            refraction: 1.0,
            bevel: 0.12,
            dispersion: 0.4,
            frost: 0.1,
            tint: 0.2,
            shine: 1.0,
            gooey: 0.05,
            shimmer: 0.5,
        }
    }
}

impl Default for Background {
    fn default() -> Self {
        Self {
            source: Source::System,
            file: None,
            folder: None,
            slideshow_minutes: 30,
            shuffle: true,
            market: "en-US".into(),
            effect: Effect::Aurora,
            palette: Palette::Dusk,
            speed: 1.0,
            solid: [0.07, 0.08, 0.12],
            dim: 0.0,
            blur: 0.0,
            saturation: 1.0,
            drift: false,
        }
    }
}

impl Default for System {
    fn default() -> Self {
        Self {
            language: system_language(),
            fps: 60,
            monitors: Monitors::All,
            pause_when_covered: true,
            autostart: false,
        }
    }
}

fn system_language() -> Lang {
    match crate::platform::locale() {
        Some(l) if l.to_ascii_lowercase().starts_with("vi") => Lang::Vi,
        _ => Lang::En,
    }
}

impl Config {
    /// Clamps hand-edited values to what the renderer can draw.
    pub fn sanitize(&mut self) {
        fn fix(v: &mut f32, lo: f32, hi: f32, default: f32) {
            *v = if v.is_finite() { v.clamp(lo, hi) } else { default };
        }
        let c = &mut self.clock;
        fix(&mut c.size, 0.02, 0.9, 0.2);
        fix(&mut c.x, 0.0, 1.0, 0.5);
        fix(&mut c.y, 0.0, 1.0, 0.42);
        fix(&mut c.weight, 100.0, 900.0, 700.0);
        fix(&mut c.spacing, -0.15, 0.5, 0.0);
        fix(&mut c.seconds_scale, 0.25, 1.0, 1.0);
        fix(&mut c.decimals_scale, 0.25, 1.0, 0.5);
        fix(&mut c.transition_ms, 100.0, 900.0, 450.0);
        fix(&mut self.date.size, 0.06, 0.5, 0.16);
        let l = &mut self.look;
        fix(&mut l.opacity, 0.05, 1.0, 1.0);
        fix(&mut l.shadow, 0.0, 1.0, 0.35);
        fix(&mut l.glow, 0.0, 1.5, 0.6);
        let g = &mut self.glass;
        fix(&mut g.refraction, 0.0, 2.5, 1.0);
        fix(&mut g.bevel, 0.02, 0.25, 0.12);
        fix(&mut g.dispersion, 0.0, 1.0, 0.4);
        fix(&mut g.frost, 0.0, 1.0, 0.1);
        fix(&mut g.tint, 0.0, 0.8, 0.2);
        fix(&mut g.shine, 0.0, 2.0, 1.0);
        fix(&mut g.gooey, 0.0, 0.2, 0.05);
        fix(&mut g.shimmer, 0.0, 2.0, 0.5);
        let b = &mut self.background;
        fix(&mut b.speed, 0.0, 3.0, 1.0);
        fix(&mut b.dim, 0.0, 0.9, 0.0);
        fix(&mut b.blur, 0.0, 1.0, 0.0);
        fix(&mut b.saturation, 0.0, 2.0, 1.0);
        b.slideshow_minutes = b.slideshow_minutes.clamp(1, 24 * 60);
        self.system.fps = self.system.fps.clamp(10, 240);
    }

    /// Loads the file; the flag is true on a first run, when no file exists yet.
    pub fn load(path: &Path) -> (Self, bool) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return (Self::default(), true);
        };
        match toml::from_str::<Self>(&text) {
            Ok(mut cfg) => {
                cfg.sanitize();
                (cfg, false)
            }
            Err(err) => {
                // Keep the broken file so a typo does not cost the user their settings.
                let backup = path.with_extension("toml.bad");
                log::error!("{} is invalid ({err}); moved to {}", path.display(), backup.display());
                let _ = std::fs::rename(path, backup);
                (Self::default(), false)
            }
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

pub struct Paths {
    pub config: PathBuf,
    pub cache: PathBuf,
    pub data: PathBuf,
}

impl Paths {
    pub fn new(config_override: Option<PathBuf>) -> anyhow::Result<Self> {
        let dirs = directories::ProjectDirs::from("", "", "Glasstime")
            .ok_or_else(|| anyhow::anyhow!("no home directory"))?;
        let data = dirs.data_local_dir().to_path_buf();
        let cache = dirs.cache_dir().to_path_buf();
        std::fs::create_dir_all(&data)?;
        std::fs::create_dir_all(&cache)?;
        let config = config_override.unwrap_or_else(|| dirs.config_dir().join("config.toml"));
        Ok(Self { config, cache, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_toml() {
        let mut cfg = Config::default();
        cfg.clock.precision = Precision::Millis;
        cfg.background.file = Some("/tmp/a b.jpg".into());
        let text = toml::to_string_pretty(&cfg).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), cfg);
    }

    #[test]
    fn partial_files_fall_back_to_defaults() {
        let cfg: Config = toml::from_str("[clock]\nsize = 0.5\n").unwrap();
        assert_eq!(cfg.clock.size, 0.5);
        assert_eq!(cfg.clock.style, Style::LiquidGlass);
    }

    #[test]
    fn sanitize_rejects_nonsense() {
        let mut cfg = Config::default();
        cfg.clock.size = f32::NAN;
        cfg.clock.x = 9.0;
        cfg.system.fps = 0;
        cfg.sanitize();
        assert_eq!((cfg.clock.size, cfg.clock.x, cfg.system.fps), (0.2, 1.0, 10));
    }
}
