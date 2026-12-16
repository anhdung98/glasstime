//! Operating system glue: putting a window behind the desktop icons, finding the current
//! wallpaper, and noticing when nobody can see it.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "macos")]
pub use macos::*;
#[cfg(windows)]
pub use windows::*;

#[cfg(not(any(windows, target_os = "macos")))]
compile_error!("Glasstime supports Windows and macOS");
