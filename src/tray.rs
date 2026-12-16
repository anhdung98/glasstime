//! The notification area (Windows) or menu bar (macOS) icon.

use anyhow::Result;
use tray_icon::menu::{CheckMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::config::{Config, Lang, Precision, Style};

pub enum Action {
    Settings,
    NextPicture,
    TogglePause,
    Style(Style),
    Precision(Precision),
    Quit,
}

pub struct Tray {
    icon: TrayIcon,
    styles: Vec<CheckMenuItem>,
    precisions: Vec<CheckMenuItem>,
    pause: CheckMenuItem,
    language: Lang,
}

impl Tray {
    pub fn new(cfg: &Config) -> Result<Self> {
        let icon = TrayIconBuilder::new()
            .with_tooltip("Glasstime")
            .with_icon(clock_icon(44)?)
            .with_icon_as_template(true)
            .build()?;
        let mut tray = Self {
            icon,
            styles: Vec::new(),
            precisions: Vec::new(),
            pause: CheckMenuItem::new("", true, false, None),
            language: cfg.system.language,
        };
        tray.build_menu(cfg, false)?;
        Ok(tray)
    }

    fn build_menu(&mut self, cfg: &Config, paused: bool) -> Result<()> {
        let lang = cfg.system.language;
        let t = |en, vi| if lang == Lang::Vi { vi } else { en };
        self.language = lang;
        self.styles = Style::ALL
            .iter()
            .map(|s| {
                CheckMenuItem::with_id(
                    format!("style:{}", s.slug()),
                    s.label(lang),
                    true,
                    false,
                    None,
                )
            })
            .collect();
        self.precisions = Precision::ALL
            .iter()
            .map(|p| {
                let id = format!("precision:{}", p.slug());
                CheckMenuItem::with_id(id, p.label(lang), true, false, None)
            })
            .collect();
        self.pause = CheckMenuItem::with_id("pause", t("Pause", "Tạm dừng"), true, paused, None);
        let styles = Submenu::new(t("Style", "Kiểu đồng hồ"), true);
        for item in &self.styles {
            styles.append(item)?;
        }
        let precisions = Submenu::new(t("Precision", "Độ chi tiết"), true);
        for item in &self.precisions {
            precisions.append(item)?;
        }
        let next = t("Next picture", "Ảnh tiếp theo");
        let menu = Menu::new();
        menu.append_items(&[
            &MenuItem::with_id("settings", t("Settings…", "Cài đặt…"), true, None),
            &PredefinedMenuItem::separator(),
            &styles,
            &precisions,
            &MenuItem::with_id("next", next, true, None),
            &self.pause,
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id("quit", t("Quit Glasstime", "Thoát Glasstime"), true, None),
        ])?;
        self.icon.set_menu(Some(Box::new(menu)));
        self.sync(cfg, paused);
        Ok(())
    }

    /// Brings check marks and language in line with the configuration.
    pub fn sync(&mut self, cfg: &Config, paused: bool) {
        if self.language != cfg.system.language {
            if let Err(err) = self.build_menu(cfg, paused) {
                log::warn!("tray menu: {err}");
            }
            return;
        }
        for (item, style) in self.styles.iter().zip(Style::ALL) {
            item.set_checked(*style == cfg.clock.style);
        }
        for (item, precision) in self.precisions.iter().zip(Precision::ALL) {
            item.set_checked(*precision == cfg.clock.precision);
        }
        self.pause.set_checked(paused);
    }
}

pub fn action(id: &MenuId) -> Option<Action> {
    Some(match id.as_ref() {
        "settings" => Action::Settings,
        "next" => Action::NextPicture,
        "pause" => Action::TogglePause,
        "quit" => Action::Quit,
        other => match other.split_once(':')? {
            ("style", slug) => Action::Style(Style::from_slug(slug)?),
            ("precision", slug) => Action::Precision(Precision::from_slug(slug)?),
            _ => return None,
        },
    })
}

/// A small clock face. macOS recolours it for the menu bar; on the dark Windows taskbar, and on
/// the light one thanks to its outline, it is readable as it is.
fn clock_icon(n: u32) -> Result<Icon> {
    let half = n as f32 / 2.0;
    let segment = |p: [f32; 2], b: [f32; 2]| {
        let t = ((p[0] * b[0] + p[1] * b[1]) / (b[0] * b[0] + b[1] * b[1])).clamp(0.0, 1.0);
        (p[0] - b[0] * t).hypot(p[1] - b[1] * t)
    };
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let p = [x as f32 + 0.5 - half, y as f32 + 0.5 - half];
            let ring = (p[0].hypot(p[1]) - half * 0.80).abs() - half * 0.10;
            let hour = segment(p, [0.0, -half * 0.50]) - half * 0.085;
            let minute = segment(p, [half * 0.34, half * 0.20]) - half * 0.085;
            let d = ring.min(hour).min(minute);
            let ink = (0.5 - d).clamp(0.0, 1.0);
            if cfg!(windows) {
                let outline = (0.5 - (d - half * 0.08)).clamp(0.0, 1.0) * 0.55;
                let alpha = ink + outline * (1.0 - ink);
                let white = if alpha > 0.0 { ink / alpha } else { 0.0 };
                let v = (white * 255.0) as u8;
                rgba.extend([v, v, v, (alpha * 255.0) as u8]);
            } else {
                rgba.extend([0, 0, 0, (ink * 255.0) as u8]);
            }
        }
    }
    Ok(Icon::from_rgba(rgba, n, n)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_map_to_actions() {
        assert!(matches!(action(&MenuId::new("style:neon")), Some(Action::Style(Style::Neon))));
        assert!(matches!(
            action(&MenuId::new("precision:millis")),
            Some(Action::Precision(Precision::Millis))
        ));
        assert!(action(&MenuId::new("style:bogus")).is_none());
        assert!(clock_icon(44).is_ok());
    }
}
