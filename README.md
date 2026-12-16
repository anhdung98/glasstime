# Glasstime

A live clock for your desktop wallpaper. It sits behind your icons, on top of the picture you
already have, and bends that picture through real-time liquid glass.

[Tiếng Việt](README.vi.md)

![Liquid Glass digits morphing over an animated background](docs/liquid-glass.webp)

| Flip | Neon with milliseconds |
| --- | --- |
| ![Flip clock](docs/flip.webp) | ![Neon clock](docs/neon.webp) |

## What it does

- **13 clock styles**: Liquid Glass, Glass Panel, Minimal, Flip, Neon, Aurora, Water (fills up
  once a minute), Dot Matrix, Segment LED, Echo, Analog, Glass Analog and Rings.
- **Any precision**: hours and minutes, seconds, or 1, 2 or 3 digits of a second.
- **Any size and position**: drag the clock in the preview, scroll to resize it, or snap it to a
  corner. Seconds and milliseconds have their own size. One line or stacked, 12 or 24 hours.
- **Your wallpaper stays**: by default the clock sits on the current desktop picture and follows it
  when it changes, including Windows Spotlight and the Bing Wallpaper app.
- **Or bring another one**: Bing image of the day, Windows Spotlight (also on a Mac), your own
  picture, a folder slideshow, four animated effects, or a plain colour. Dim, blur, desaturate or
  let it drift slowly.
- **Colours that fit**: text turns dark on bright pictures, and the accent is taken from the photo.
- **Light on resources**: it draws only when something moves, and pauses when a full-screen window
  covers the desktop.

![All styles](docs/styles.webp)

![Settings window](docs/settings.webp)

## Get it

Builds for Windows 10/11 (x64) and macOS 11 or later are on the
[releases page](https://github.com/anhdung98/glasstime/releases) once a version is tagged. Every
commit is also built by [CI](https://github.com/anhdung98/glasstime/actions/workflows/ci.yml); open
a run and download the artifact (needs a GitHub account).

The apps are not signed with a paid certificate. Windows SmartScreen asks for confirmation the
first time, and macOS wants you to allow the app under System Settings → Privacy & Security.

Or build it with [Rust](https://rustup.rs) 1.92 or newer:

```
git clone https://github.com/anhdung98/glasstime
cd glasstime
cargo run --release
```

On a Mac, `scripts/bundle-macos.sh` then wraps the binary into `dist/Glasstime.app`.

## Use it

The settings open on the first start. Later, use the clock icon in the notification area or menu
bar, or simply start the app again. Closing the settings leaves the clock running.

Settings are stored in plain TOML, in `%APPDATA%\Glasstime\config\config.toml` on Windows and
`~/Library/Application Support/Glasstime/config.toml` on macOS.

`glasstime render` draws to PNG without touching the desktop:

```
glasstime render clock.png --style flip --time 10:09:36 --effect aurora --palette ocean
glasstime render --help
```

## Good to know

- **macOS hides some wallpapers from apps.** Aerials and other dynamic wallpapers cannot be read,
  so the clock is drawn transparently on top of them. That looks right for most styles, but glass
  has nothing to bend; choose another background source to get the full effect.
- **Windows wallpapers are drawn in "Fill" mode**, whatever fit you chose in Windows.
- **Network access** happens only if you pick Bing or Spotlight as the source. Glasstime then
  contacts `bing.com` or Microsoft's Spotlight service about once an hour. These feeds are not
  official public APIs and may change. The pictures belong to their owners and are only cached.
- **After an Explorer restart** the wallpaper comes back by itself within a few seconds.

## How it works

Digits are turned into signed distance fields at startup. That makes the effects simple arithmetic
in one shader ([scene.wgsl](src/shaders/scene.wgsl)): blending two fields morphs one digit into the
next, a smooth minimum lets neighbours flow together, and the gradient gives a surface normal for
refraction (Snell's law over a rounded bevel), colour fringes and highlights.

On Windows the window is reparented into Explorer's desktop, with separate paths for Windows 11
24H2 and for earlier versions. On macOS it is a borderless window at the desktop level.
CI starts the real app on Windows Server 2022 and 2025 desktops and checks that the clock shows up.

| Path | Contents |
| --- | --- |
| `src/app.rs` | event loop, wallpaper windows, frame pacing |
| `src/gpu.rs`, `src/shaders/` | rendering |
| `src/font.rs`, `src/clock.rs` | distance fields, layout, digit animation |
| `src/feed.rs`, `src/picture.rs` | picture sources and decoding |
| `src/platform/` | Windows and macOS desktop integration |
| `src/ui.rs`, `src/tray.rs` | settings window and tray menu |

## License

[MIT](LICENSE). The bundled fonts (Inter, Space Grotesk, Comfortaa, Bodoni Moda, JetBrains Mono,
Orbitron) are under the SIL Open Font License; see `assets/fonts`.

Glasstime is not affiliated with Apple or Microsoft.
