//! The background worker: finds, downloads and decodes pictures without blocking the desktop.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::config::{Background, Source};
use crate::picture::Picture;

/// What the worker should show. Display `i` uses `system[i]` for the system wallpaper.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub background: Background,
    pub system: Vec<Option<PathBuf>>,
    /// Pixels the picture has to cover.
    pub size: [u32; 2],
}

enum Command {
    Show(Box<Request>),
    Next,
}

pub enum Event {
    /// One picture per display, or a single one for all of them.
    Pictures(Vec<Option<Arc<Picture>>>),
    /// Description of the picture of the day, or an error to show in the settings.
    Caption(Result<String, String>),
}

pub struct Feed {
    commands: Sender<Command>,
    last: Option<Request>,
}

impl Feed {
    pub fn spawn(cache: PathBuf, emit: impl Fn(Event) + Send + 'static) -> Self {
        let (commands, inbox) = channel();
        std::thread::Builder::new()
            .name("feed".into())
            .spawn(move || {
                Worker { cache, emit, index: 0, shown: Vec::new(), retry: false }.run(&inbox)
            })
            .expect("threads are available");
        Self { commands, last: None }
    }

    pub fn show(&mut self, request: Request) {
        if self.last.as_ref() != Some(&request) {
            self.last = Some(request.clone());
            let _ = self.commands.send(Command::Show(Box::new(request)));
        }
    }

    pub fn next(&self) {
        let _ = self.commands.send(Command::Next);
    }
}

/// File, modification time and the size it was decoded for.
type Stamp = (PathBuf, Option<SystemTime>, [u32; 2]);

struct Worker<F> {
    cache: PathBuf,
    emit: F,
    /// Position within the slideshow or within the recent pictures of the day.
    index: usize,
    /// Pictures on screen, with enough metadata to notice when a file was replaced in place.
    shown: Vec<Option<Stamp>>,
    /// The last refresh failed, probably because the network is down.
    retry: bool,
}

impl<F: Fn(Event)> Worker<F> {
    fn run(mut self, inbox: &Receiver<Command>) {
        let mut request: Option<Request> = None;
        let mut deadline = Instant::now();
        loop {
            let wait = if request.is_some() {
                deadline.saturating_duration_since(Instant::now())
            } else {
                Duration::from_secs(3600)
            };
            match inbox.recv_timeout(wait) {
                Ok(Command::Show(mut new)) => {
                    // Slider drags queue up many requests; only the newest matters.
                    while let Ok(command) = inbox.try_recv() {
                        match command {
                            Command::Show(newer) => new = newer,
                            Command::Next => self.index += 1,
                        }
                    }
                    if request
                        .as_ref()
                        .is_none_or(|old| old.background.source != new.background.source)
                    {
                        self.index = 0;
                    }
                    request = Some(*new);
                }
                Ok(Command::Next) => self.index += 1,
                Err(RecvTimeoutError::Timeout) => {
                    let folder = |r: &Request| r.background.source == Source::Folder;
                    if !self.retry && request.as_ref().is_some_and(folder) {
                        self.index += 1;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if let Some(request) = &request {
                let result = self.refresh(request);
                self.retry = result.is_err();
                if let Err(err) = result {
                    log::warn!("background: {err:#}");
                    (self.emit)(Event::Caption(Err(format!("{err:#}"))));
                }
                deadline = Instant::now() + self.interval(&request.background);
            }
        }
    }

    fn interval(&self, bg: &Background) -> Duration {
        Duration::from_secs(match bg.source {
            _ if self.retry => 60,
            Source::Folder => bg.slideshow_minutes.max(1) as u64 * 60,
            Source::Bing | Source::Spotlight => 3600,
            _ => 24 * 3600,
        })
    }

    fn refresh(&mut self, request: &Request) -> Result<()> {
        let bg = &request.background;
        let mut caption = String::new();
        let paths: Vec<Option<PathBuf>> = match bg.source {
            Source::Animated | Source::Solid => {
                self.shown.clear();
                return Ok(());
            }
            Source::System => request.system.clone(),
            Source::File => vec![Some(bg.file.clone().context("no picture chosen yet")?)],
            Source::Folder => {
                let folder = bg.folder.as_deref().context("no folder chosen yet")?;
                vec![Some(pick_from_folder(folder, self.index, bg.shuffle)?)]
            }
            Source::Bing | Source::Spotlight => {
                let (path, text) = self.daily(bg)?;
                caption = text;
                vec![Some(path)]
            }
        };
        let stamps: Vec<_> = paths
            .into_iter()
            .map(|p| p.map(|p| (modified(&p), p)).map(|(m, p)| (p, m, request.size)))
            .collect();
        if stamps != self.shown {
            // Displays often share a picture; decode it once.
            let mut decoded: Vec<(&Path, Arc<Picture>)> = Vec::new();
            let mut pictures = Vec::new();
            for stamp in &stamps {
                let Some((path, ..)) = stamp else {
                    pictures.push(None);
                    continue;
                };
                let known = decoded.iter().find(|(p, _)| p == path).map(|(_, d)| d.clone());
                let picture = match known {
                    Some(picture) => picture,
                    None => {
                        let picture = Arc::new(Picture::open(path, request.size)?);
                        decoded.push((path, picture.clone()));
                        picture
                    }
                };
                pictures.push(Some(picture));
            }
            (self.emit)(Event::Pictures(pictures));
            self.shown = stamps;
        }
        (self.emit)(Event::Caption(Ok(caption)));
        Ok(())
    }

    /// Fetches the picture of the day, reusing the cache when possible or when offline.
    fn daily(&self, bg: &Background) -> Result<(PathBuf, String)> {
        let dir = self.cache.join(bg.source.slug());
        std::fs::create_dir_all(&dir)?;
        let market = if is_market(&bg.market) { &bg.market } else { "en-US" };
        let online = match bg.source {
            Source::Spotlight => spotlight(market),
            _ => bing(market),
        };
        let items = match online {
            Ok(items) => items,
            Err(err) => {
                // Offline: show the newest picture we already have.
                let newest = pictures_in(&dir)?.into_iter().max_by_key(|p| modified(p));
                return newest.map(|p| (p, String::new())).ok_or(err);
            }
        };
        let item = &items[self.index % items.len()];
        let path = dir.join(format!("{}.jpg", safe_name(&item.id)));
        if !path.exists() {
            let data = fetch(&item.url, 60 << 20)?;
            ensure!(image::guess_format(&data).is_ok(), "the server did not send a picture");
            let tmp = path.with_extension("part");
            std::fs::write(&tmp, data)?;
            std::fs::rename(&tmp, &path)?;
            prune(&dir, 16);
        }
        Ok((path, item.caption.clone()))
    }
}

struct Daily {
    id: String,
    url: String,
    caption: String,
}

fn bing(market: &str) -> Result<Vec<Daily>> {
    #[derive(Deserialize)]
    struct Archive {
        images: Vec<Image>,
    }
    #[derive(Deserialize)]
    struct Image {
        urlbase: String,
        #[serde(default)]
        title: String,
        #[serde(default)]
        copyright: String,
    }
    let url = format!("https://www.bing.com/HPImageArchive.aspx?format=js&idx=0&n=8&mkt={market}");
    parse_bing(
        serde_json::from_slice::<Archive>(&fetch(&url, 1 << 20)?)?
            .images
            .into_iter()
            .map(|i| (i.urlbase, i.title, i.copyright)),
    )
}

fn parse_bing(images: impl Iterator<Item = (String, String, String)>) -> Result<Vec<Daily>> {
    let items: Vec<_> = images
        .filter(|(base, ..)| base.starts_with("/th?id="))
        .map(|(base, title, copyright)| Daily {
            id: base["/th?id=".len()..].to_owned(),
            url: format!("https://www.bing.com{base}_UHD.jpg"),
            caption: join_caption(&title, &copyright),
        })
        .collect();
    ensure!(!items.is_empty(), "Bing returned no pictures");
    Ok(items)
}

fn spotlight(market: &str) -> Result<Vec<Daily>> {
    let country = market.split('-').nth(1).unwrap_or("US");
    let url = format!(
        "https://fd.api.iris.microsoft.com/v4/api/selection?placement=88000820&bcnt=4\
         &country={country}&locale={market}&fmt=json"
    );
    parse_spotlight(&fetch(&url, 4 << 20)?)
}

fn parse_spotlight(body: &[u8]) -> Result<Vec<Daily>> {
    let reply: serde_json::Value = serde_json::from_slice(body)?;
    // Every item is itself a string of JSON.
    let items: Vec<_> = reply["batchrsp"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| serde_json::from_str::<serde_json::Value>(i["item"].as_str()?).ok())
        .filter_map(|item| {
            let ad = &item["ad"];
            let url = ad["landscapeImage"]["asset"].as_str()?.to_owned();
            // Only follow links to Microsoft's own servers.
            let host = url.strip_prefix("https://")?.split('/').next()?;
            if !["microsoft", "microsoft.com", "msn.com"]
                .iter()
                .any(|d| host.strip_suffix(d).is_some_and(|rest| rest.ends_with('.')))
            {
                return None;
            }
            let text = |key: &str| ad[key].as_str().unwrap_or_default().to_owned();
            Some(Daily {
                id: url.rsplit('/').next()?.trim_end_matches(".jpg").to_owned(),
                caption: join_caption(&text("title"), &text("copyright")),
                url,
            })
        })
        .collect();
    ensure!(!items.is_empty(), "Spotlight returned no pictures");
    Ok(items)
}

fn join_caption(title: &str, copyright: &str) -> String {
    let parts = [title.trim(), copyright.trim()];
    parts.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" — ")
}

fn fetch(url: &str, limit: u64) -> Result<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .https_only(true)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let host = url.split('/').nth(2).unwrap_or(url);
    let mut reply = agent.get(url).call().with_context(|| format!("contacting {host}"))?;
    reply.body_mut().with_config().limit(limit).read_to_vec().context("downloading")
}

/// Accepts tags like `en-US`; anything else must not end up in a URL.
fn is_market(s: &str) -> bool {
    s.split_once('-').is_some_and(|(lang, country)| {
        lang.len() == 2
            && country.len() == 2
            && (lang.to_owned() + country).bytes().all(|b| b.is_ascii_alphabetic())
    })
}

fn safe_name(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || "-_".contains(c) { c } else { '_' })
        .take(120)
        .collect()
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn pictures_in(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut known = vec!["jpg", "jpeg", "png", "webp", "bmp"];
    if cfg!(target_os = "macos") {
        known.extend(["heic", "heif", "avif", "tif", "tiff"]);
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .with_context(|| format!("reading {}", folder.display()))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|p| {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
            known.iter().any(|k| ext.eq_ignore_ascii_case(k))
        })
        .collect();
    files.sort();
    Ok(files)
}

fn pick_from_folder(folder: &Path, index: usize, shuffle: bool) -> Result<PathBuf> {
    let files = pictures_in(folder)?;
    ensure!(!files.is_empty(), "no pictures in {}", folder.display());
    let n = files.len();
    if !shuffle || n < 3 {
        return Ok(files[index % n].clone());
    }
    // A stride coprime to `n` visits every picture once per round in a scattered order.
    let gcd = |mut a: usize, mut b: usize| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    let stride = (n * 5 / 8..).find(|&s| s > 1 && gcd(s, n) == 1).unwrap_or(1);
    let day = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_secs() / 86_400) as usize;
    Ok(files[(day + index % n * stride) % n].clone())
}

fn prune(dir: &Path, keep: usize) {
    if let Ok(mut files) = pictures_in(dir) {
        files.sort_by_key(|p| std::cmp::Reverse(modified(p)));
        for old in files.iter().skip(keep) {
            let _ = std::fs::remove_file(old);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markets_are_validated() {
        assert!(is_market("en-US") && is_market("vi-VN"));
        for bad in ["", "en", "en-US&x=1", "e1-US", "../../x"] {
            assert!(!is_market(bad), "{bad}");
        }
    }

    #[test]
    fn spotlight_only_trusts_microsoft_hosts() {
        let item = |url: &str| {
            let inner = serde_json::json!({"ad": {"landscapeImage": {"asset": url}, "title": "T",
                "copyright": "C"}});
            serde_json::json!({"item": inner.to_string()})
        };
        let body = serde_json::json!({"batchrsp": {"items": [
            item("https://evil.example/a.jpg"),
            item("https://evilmicrosoft.com/a.jpg"),
            item("http://res.public.onecdn.static.microsoft/a.jpg"),
            item("https://res.public.onecdn.static.microsoft/x/pic_3840x2160.jpg"),
        ]}});
        let items = parse_spotlight(body.to_string().as_bytes()).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].id.as_str(), items[0].caption.as_str()), ("pic_3840x2160", "T — C"));
    }

    #[test]
    fn shuffle_visits_everything_once() {
        let dir = std::env::temp_dir().join(format!("glasstime-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..12 {
            std::fs::write(dir.join(format!("{i}.jpg")), b"").unwrap();
        }
        std::fs::write(dir.join("notes.txt"), b"").unwrap();
        let seen: std::collections::HashSet<_> =
            (0..12).map(|i| pick_from_folder(&dir, i, true).unwrap()).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(seen.len(), 12);
    }

    #[test]
    fn names_are_safe_for_the_file_system() {
        assert_eq!(safe_name("OHR.A/..\\b?c_EN-US1"), "OHR_A____b_c_EN-US1");
    }
}
