//! `glasstime render`: draws the scene into PNG files, for previews, docs and CI.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use chrono::{Local, NaiveTime, TimeDelta};

use crate::config::{Config, Effect, Lang, Layout, Palette, Precision, Source, Style};
use crate::gpu::{Frame, Gpu, Stage};
use crate::picture::Picture;
use crate::ui::GALLERY_COLUMNS;

pub const HELP: &str = "\
glasstime render <out.png> [options]
  --style <slug|all>     clock style; `all` writes out-<style>.png for each one
  --size <WxH>           default 1920x1080
  --time <HH:MM:SS.mmm>  default now
  --picture <file>       background picture
  --effect <slug>        animated background: aurora, mesh, lava, silk
  --palette <slug>       dusk, ocean, forest, candy, ember, graphite
  --set <section.key=v>  override any setting, e.g. clock.precision=\"millis\"
  --frames <n>           write a numbered sequence, out-0001.png and so on
  --fps <n>              frame rate of the sequence, default 30
  --transparent          leave the background out
  --gallery              one sheet with every style, for assets/gallery.webp";

pub fn run(args: &[String]) -> Result<()> {
    let mut cfg = Config::default();
    cfg.date.language = Lang::En;
    cfg.background.source = Source::Animated;
    let mut out = None;
    let mut styles = vec![];
    let mut size = [1920, 1080];
    let mut time = Local::now().naive_local();
    let mut picture = None;
    let mut overrides = Vec::new();
    let (mut frames, mut fps, mut transparent) = (1u32, 30u32, false);
    let mut gallery = false;

    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--style" => {
                let v = value()?;
                styles = if v == "all" {
                    Style::ALL.to_vec()
                } else {
                    vec![Style::from_slug(v).with_context(|| format!("unknown style {v}"))?]
                };
            }
            "--size" => {
                let (w, h) = value()?.split_once('x').context("size looks like 1920x1080")?;
                size = [w.parse()?, h.parse()?];
                if size.iter().any(|v| !(16..=8192).contains(v)) {
                    bail!("size must be between 16 and 8192");
                }
            }
            "--time" => {
                time = time.date().and_time(NaiveTime::parse_from_str(value()?, "%H:%M:%S%.f")?)
            }
            "--picture" => picture = Some(PathBuf::from(value()?)),
            "--effect" => {
                cfg.background.effect = Effect::from_slug(value()?).context("unknown effect")?
            }
            "--palette" => {
                cfg.background.palette = Palette::from_slug(value()?).context("unknown palette")?
            }
            "--set" => overrides.push(value()?.clone()),
            "--frames" => frames = value()?.parse()?,
            "--fps" => fps = value()?.parse::<u32>()?.max(1),
            "--transparent" => transparent = true,
            "--gallery" => gallery = true,
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            _ if out.is_none() && !arg.starts_with('-') => out = Some(PathBuf::from(arg)),
            _ => bail!("unknown option {arg}\n\n{HELP}"),
        }
    }
    let out = out.with_context(|| HELP.to_owned())?;
    if styles.is_empty() {
        styles.push(cfg.clock.style);
    }

    let mut gpu = Gpu::new()?;
    let backdrop = match &picture {
        Some(path) => {
            cfg.background.source = Source::File;
            gpu.upload(&Picture::open(path, size)?)
        }
        None => gpu.effect_backdrop(&cfg.background),
    };
    if gallery {
        let columns = GALLERY_COLUMNS as u32;
        let rows = (Style::ALL.len() as u32).div_ceil(columns);
        let mut sheet = image::RgbaImage::new(size[0] * columns, size[1] * rows);
        for (i, &style) in (0u32..).zip(Style::ALL) {
            let cfg = with_overrides(&thumbnail(&cfg, style), &overrides)?;
            let mut stage = Stage::new(backdrop.clone());
            let mut frame = Frame {
                cfg: &cfg,
                stage: &mut stage,
                size,
                wall_clock: time,
                now: 10.0,
                transparent,
            };
            let image = gpu.snapshot(&mut gpu.output(), &mut frame)?;
            let (x, y) = (i % columns * size[0], i / columns * size[1]);
            image::imageops::replace(&mut sheet, &image, x as i64, y as i64);
        }
        return sheet.save(&out).with_context(|| format!("writing {}", out.display()));
    }
    let many = styles.len() > 1;
    for style in styles {
        style.apply_preset(&mut cfg.clock);
        let cfg = with_overrides(&cfg, &overrides)?;
        let (mut output, mut stage) = (gpu.output(), Stage::new(backdrop.clone()));
        for i in 0..frames {
            // Frames before the first one let transitions start from a settled state.
            let seconds = i as f64 / fps as f64;
            let mut frame = Frame {
                cfg: &cfg,
                stage: &mut stage,
                size,
                wall_clock: time + TimeDelta::microseconds((seconds * 1e6) as i64),
                now: 10.0 + seconds,
                transparent,
            };
            let image = gpu.snapshot(&mut output, &mut frame)?;
            let mut name = out.file_stem().context("bad file name")?.to_string_lossy().into_owned();
            if many {
                name = format!("{name}-{}", style.slug());
            }
            if frames > 1 {
                name = format!("{name}-{:04}", i + 1);
            }
            let path = out.with_file_name(name + ".png");
            image.save(&path).with_context(|| format!("writing {}", path.display()))?;
        }
        println!("{}", style.slug());
    }
    Ok(())
}

/// A style at its best in a very small picture.
fn thumbnail(cfg: &Config, style: Style) -> Config {
    let mut cfg = cfg.clone();
    style.apply_preset(&mut cfg.clock);
    let c = &mut cfg.clock;
    (c.x, c.y, c.layout) = (0.5, 0.5, Layout::Inline);
    c.precision = if style.is_dial() { Precision::Seconds } else { Precision::Minutes };
    c.size = match style {
        s if s.is_dial() => 0.25,
        Style::Flip | Style::GlassPanel | Style::Segment => 0.34,
        _ => 0.40,
    };
    c.show_ampm = false;
    cfg.date.show = false;
    cfg
}

/// Applies `section.key=value` pairs on top of a configuration.
fn with_overrides(cfg: &Config, overrides: &[String]) -> Result<Config> {
    let mut table = toml::Table::try_from(cfg)?;
    for item in overrides {
        let (key, value) = item.split_once('=').context("--set takes section.key=value")?;
        let (section, key) = key.split_once('.').context("--set takes section.key=value")?;
        // Bare words are strings, everything else is TOML.
        let value = toml::from_str::<toml::Table>(&format!("v = {value}"))
            .ok()
            .and_then(|mut t| t.remove("v"))
            .unwrap_or_else(|| toml::Value::String(value.to_owned()));
        table
            .get_mut(section)
            .and_then(|s| s.as_table_mut())
            .with_context(|| format!("no section {section}"))?
            .insert(key.to_owned(), value);
    }
    let mut cfg: Config = table.try_into()?;
    cfg.sanitize();
    Ok(cfg)
}
