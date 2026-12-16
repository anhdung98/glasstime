//! macOS: an ordinary borderless window at the desktop window level, below the icons.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSColor, NSScreen, NSView, NSWindow, NSWindowCollectionBehavior, NSWorkspace};
use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
use objc2_foundation::{NSLocale, NSNumber, ns_string};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::monitor::MonitorHandle;
use winit::platform::macos::MonitorHandleExtMacOS;
use winit::window::Window;

/// The real wallpaper can show through a transparent window here.
pub const CAN_SHOW_THROUGH: bool = true;

pub fn init() {}

pub fn locale() -> Option<String> {
    Some(NSLocale::preferredLanguages().firstObject()?.to_string())
}

fn ns_window(window: &Window) -> Result<Retained<NSWindow>> {
    let RawWindowHandle::AppKit(handle) = window.window_handle()?.as_raw() else {
        bail!("not an AppKit window");
    };
    // SAFETY: winit hands out a valid NSView that lives as long as the window, and the event
    // loop, our only caller, runs on the main thread.
    let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
    view.window().context("view has no window")
}

pub fn attach(window: &Window, _monitor: &MonitorHandle) -> Result<()> {
    let ns = ns_window(window)?;
    ns.setLevel(CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey) as isize);
    ns.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenNone,
    );
    ns.setIgnoresMouseEvents(true);
    ns.setHasShadow(false);
    ns.setCanHide(false);
    Ok(())
}

/// Lets the system wallpaper show through, or not.
pub fn set_transparent(window: &Window, transparent: bool) {
    if let Ok(ns) = ns_window(window) {
        ns.setOpaque(!transparent);
        let color = if transparent { NSColor::clearColor() } else { NSColor::blackColor() };
        ns.setBackgroundColor(Some(&color));
    }
}

pub fn is_attached(_window: &Window) -> bool {
    true
}

/// macOS reports occlusion through window events instead.
pub fn is_covered(_monitor: &MonitorHandle) -> bool {
    false
}

pub fn restore_desktop() {}

/// The scheduler already favours the main thread of an app.
pub fn yield_to_others() {}

/// Decoding a 4K picture leaves hundreds of megabytes in the allocator's free lists; hand
/// them back to the system.
pub fn release_free_memory() {
    unsafe extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: a null zone means "all zones" and a zero goal "as much as possible".
    unsafe {
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

/// The picture file behind the desktop, if it is a still one that can be read.
pub fn system_wallpaper(monitor: &MonitorHandle) -> Option<PathBuf> {
    let mtm = MainThreadMarker::new()?;
    let id = monitor.native_id();
    let screen = NSScreen::screens(mtm).into_iter().find(|s| {
        s.deviceDescription()
            .objectForKey(ns_string!("NSScreenNumber"))
            .and_then(|n| n.downcast::<NSNumber>().ok())
            .is_some_and(|n| n.unsignedIntValue() == id)
    })?;
    let url = NSWorkspace::sharedWorkspace().desktopImageURLForScreen(&screen)?;
    let path = PathBuf::from(url.path()?.to_string());
    // Aerials, colours and other live wallpapers are all reported as this stand-in.
    if path.starts_with("/System/Library/CoreServices") {
        return None;
    }
    path.is_file().then_some(path)
}

/// Converts formats only the system can decode, such as HEIC, into a cached JPEG.
pub fn readable_image(path: &Path) -> Result<PathBuf> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "heic" | "heif" | "avif" | "tif" | "tiff" | "jxl") {
        return Ok(path.to_path_buf());
    }
    use std::hash::{DefaultHasher, Hash, Hasher};
    let meta = std::fs::metadata(path)?;
    let mut hasher = DefaultHasher::new();
    (path, meta.len(), meta.modified().ok()).hash(&mut hasher);
    let out = std::env::temp_dir().join(format!("glasstime-{:016x}.jpg", hasher.finish()));
    if !out.exists() {
        let result = Command::new("/usr/bin/sips")
            .args(["-s", "format", "jpeg", "-s", "formatOptions", "92"])
            .arg(path)
            .arg("--out")
            .arg(&out)
            .output()?;
        if !result.status.success() || !out.exists() {
            bail!("cannot convert {}", path.display());
        }
    }
    Ok(out)
}
