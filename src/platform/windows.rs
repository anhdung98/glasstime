//! Windows: reparent the window into the desktop so Explorer draws its icons on top.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, POINT, RECT, TRUE, WPARAM};
use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapCompact};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, SetProcessWorkingSetSize, SetThreadPriority,
    THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Shell::{DesktopWallpaper, IDesktopWallpaper};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PWSTR, w};
use winit::monitor::MonitorHandle;
use winit::window::Window;

/// Explorer's wallpaper cannot be blended with, so the picture is always drawn by us.
pub const CAN_SHOW_THROUGH: bool = false;

/// Release builds have no console of their own; borrow the one we were started from.
pub fn init() {
    // SAFETY: plain call without arguments that could dangle; failing is fine.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

pub fn locale() -> Option<String> {
    let mut buffer = [0u16; 85];
    // SAFETY: the buffer outlives the call and carries its own length.
    let len = unsafe { GetUserDefaultLocaleName(&mut buffer) };
    (len > 1).then(|| String::from_utf16_lossy(&buffer[..len as usize - 1]))
}

fn hwnd(window: &Window) -> Result<HWND> {
    match window.window_handle()?.as_raw() {
        RawWindowHandle::Win32(handle) => Ok(HWND(handle.hwnd.get() as *mut _)),
        _ => bail!("not a Win32 window"),
    }
}

/// Where wallpaper windows have to live.
enum Desktop {
    /// Windows 11 24H2 and later: icons, wallpaper and our window are siblings inside Progman.
    Raised { progman: HWND, icons: HWND, worker: Option<HWND> },
    /// Earlier versions: a separate WorkerW sits behind the window that holds the icons.
    Classic { worker: HWND },
}

fn find_desktop() -> Result<Desktop> {
    // SAFETY: only window handles are exchanged, and stale ones are rejected by the system.
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).context("Explorer is not running")?;
        // Undocumented but stable since Windows 8: ask Progman to split icons and wallpaper.
        for lparam in [0, 1] {
            SendMessageTimeoutW(
                progman,
                0x052C,
                WPARAM(0xD),
                LPARAM(lparam),
                SMTO_NORMAL,
                1000,
                None,
            );
        }
        let ex_style = GetWindowLongPtrW(progman, GWL_EXSTYLE) as u32;
        if ex_style & WS_EX_NOREDIRECTIONBITMAP.0 != 0
            && let Ok(icons) = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None)
        {
            let worker = FindWindowExW(Some(progman), None, w!("WorkerW"), None).ok();
            return Ok(Desktop::Raised { progman, icons, worker });
        }
        let mut worker = HWND::default();
        let _ = EnumWindows(Some(find_worker), LPARAM(&raw mut worker as isize));
        Ok(Desktop::Classic { worker: if worker.is_invalid() { progman } else { worker } })
    }
}

unsafe extern "system" fn find_worker(window: HWND, out: LPARAM) -> BOOL {
    // SAFETY: `out` is the `&mut HWND` passed to EnumWindows above, alive during the call.
    unsafe {
        if FindWindowExW(Some(window), None, w!("SHELLDLL_DefView"), None).is_ok()
            && let Ok(worker) = FindWindowExW(None, Some(window), w!("WorkerW"), None)
        {
            *(out.0 as *mut HWND) = worker;
        }
    }
    TRUE
}

pub fn attach(window: &Window, monitor: &MonitorHandle) -> Result<()> {
    let hwnd = hwnd(window)?;
    let desktop = find_desktop()?;
    let (pos, size) = (monitor.position(), monitor.size());
    // SAFETY: `hwnd` belongs to us and outlives the calls; other handles may fail cleanly.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let style = (style & !(WS_POPUP | WS_OVERLAPPEDWINDOW).0) | WS_CHILD.0;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let mut ex = (ex & !WS_EX_APPWINDOW.0) | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
        let parent = match desktop {
            Desktop::Raised { progman, .. } => {
                // Progman is composed without a redirection surface; children must be layered.
                ex |= WS_EX_LAYERED.0;
                progman
            }
            Desktop::Classic { worker } => worker,
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize);
        if let Desktop::Raised { .. } = desktop {
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
        }
        SetParent(hwnd, Some(parent)).context("SetParent")?;

        let mut at = [POINT { x: pos.x, y: pos.y }];
        MapWindowPoints(None, Some(parent), &mut at);
        let after = match desktop {
            Desktop::Raised { icons, .. } => Some(icons),
            Desktop::Classic { .. } => None,
        };
        SetWindowPos(
            hwnd,
            after,
            at[0].x,
            at[0].y,
            size.width as i32,
            size.height as i32,
            SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        )?;
        if let Desktop::Raised { worker: Some(worker), .. } = desktop {
            // Explorer's own wallpaper goes below ours.
            let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            let _ = SetWindowPos(worker, Some(hwnd), 0, 0, 0, 0, keep);
        }
    }
    Ok(())
}

pub fn set_transparent(_window: &Window, _transparent: bool) {}

/// False once Explorer has restarted and taken our window down with it.
pub fn is_attached(window: &Window) -> bool {
    // SAFETY: both calls accept any handle value.
    hwnd(window).is_ok_and(|h| unsafe {
        IsWindow(Some(h)).as_bool() && GetAncestor(h, GA_PARENT) != GetDesktopWindow()
    })
}

/// True if a maximised or full-screen window hides the whole monitor.
pub fn is_covered(monitor: &MonitorHandle) -> bool {
    // SAFETY: the out parameters live on our stack; a vanished window just yields an error.
    unsafe {
        let window = GetForegroundWindow();
        if window.is_invalid() || !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
            return false;
        }
        let mut name = [0u16; 64];
        let len = GetClassNameW(window, &mut name) as usize;
        if matches!(String::from_utf16_lossy(&name[..len]).as_str(), "Progman" | "WorkerW") {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(window, &mut rect).is_err() {
            return false;
        }
        let (pos, size) = (monitor.position(), monitor.size());
        let maximised = IsZoomed(window).as_bool();
        // Maximised windows stop at the taskbar, which hides the rest of the wallpaper.
        let slack = if maximised { (size.height / 8) as i32 } else { 0 };
        rect.left <= pos.x + slack
            && rect.top <= pos.y + slack
            && rect.right >= pos.x + size.width as i32 - slack
            && rect.bottom >= pos.y + size.height as i32 - slack
    }
}

/// Called once things have settled. Starting up runs a shader compiler and decodes pictures; what
/// they leave behind is never touched again, so let Windows take those pages back.
pub fn release_free_memory() {
    // SAFETY: the handles are valid for the whole process; all ones is the documented way to ask
    // for a trim without changing any limits.
    unsafe {
        if let Ok(heap) = GetProcessHeap() {
            HeapCompact(heap, HEAP_FLAGS(0));
        }
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Lowers the priority of the calling thread so that the desktop stays responsive.
pub fn yield_to_others() {
    // SAFETY: the pseudo handle always refers to the calling thread.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

/// Asks Explorer to repaint the real wallpaper after our window is gone.
pub fn restore_desktop() {
    // SAFETY: with a null pointer the current wallpaper is simply reloaded.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            None,
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
}

/// The picture Explorer shows on this monitor. Spotlight and the Bing Wallpaper app both
/// register their pictures here, so they are picked up without special handling.
pub fn system_wallpaper(monitor: &MonitorHandle) -> Option<PathBuf> {
    per_monitor_wallpaper(monitor).ok().flatten().or_else(|| {
        // Slide shows and themes: Explorer keeps a JPEG of whatever is on screen.
        let path = PathBuf::from(std::env::var_os("APPDATA")?)
            .join(r"Microsoft\Windows\Themes\TranscodedWallpaper");
        path.is_file().then_some(path)
    })
}

fn per_monitor_wallpaper(monitor: &MonitorHandle) -> windows::core::Result<Option<PathBuf>> {
    /// Takes ownership of a string allocated by COM.
    unsafe fn take(s: PWSTR) -> String {
        // SAFETY: the caller passes a valid, NUL-terminated string it owns.
        unsafe {
            let text = s.to_string().unwrap_or_default();
            CoTaskMemFree(Some(s.0 as *const _));
            text
        }
    }
    // SAFETY: standard COM calls; every returned string is freed exactly once by `take`.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let api: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
        for i in 0..api.GetMonitorDevicePathCount()? {
            let id = api.GetMonitorDevicePathAt(i)?;
            let found = api
                .GetMonitorRECT(id)
                .is_ok_and(|r| (r.left, r.top) == (monitor.position().x, monitor.position().y));
            let path = if found { api.GetWallpaper(id).ok() } else { None };
            CoTaskMemFree(Some(id.0 as *const _));
            if let Some(path) = path {
                let path = PathBuf::from(take(path));
                // Formats we cannot decode fall through to Explorer's transcoded copy.
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                let exotic = ["heic", "heif", "avif", "tif", "tiff", "gif", "jxl"];
                let readable = !exotic.iter().any(|e| ext.eq_ignore_ascii_case(e));
                return Ok((readable && path.is_file()).then_some(path));
            }
        }
        Ok(None)
    }
}

pub fn readable_image(path: &Path) -> Result<PathBuf> {
    Ok(path.to_path_buf())
}
