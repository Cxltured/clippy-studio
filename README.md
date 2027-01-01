# Clippy Studio

**[Download the newest version](https://github.com/Cxltured/clippy-studio/releases/latest)** (the file ending in `setup.exe`), for Windows 10 and 11.

Clippy with sources: put capture cards, webcams, windows and images on top of your gameplay. The app never goes online.

It installs next to the normal Clippy, with its own settings and its own clips folder (`Videos\Clippy Studio`). Run one
of the two at a time: together they'd record every game twice and fight over the same shortcuts.

## Sources
Press **Sources** at the top of the window.

- **Main picture**: your game (found by itself, as in Clippy), or a capture card, camera, window or monitor.
- **On top**: up to 8 capture cards, cameras, windows, monitors or images. Drag to move, pull a corner to resize, pull a
  side to crop. Hold Alt to stop it snapping. Arrow keys move, Shift and arrow keys resize, Delete removes.
- **Transparency** makes any of them see-through. **Remove background** leaves one colour out: the white around a logo, a
  green screen, or a plain window background. It finds the colour by itself for images and cameras, or press **Pick
  colour** and click it. PNGs keep the see-through parts they already have.
- **Delay**: capture cards run a little late. Set **How late it is** in milliseconds, or press **Measure it**, and your
  game, its sound, your mic and the other sources wait so everything lines up. **Extra delay** holds just the main picture
  and your mic back. Measuring flashes the window black and white, and the card or camera has to see that: plug the card
  into this PC like a second monitor once. The answer is kept for that card, also when a console is plugged in again.
- Changes show up in the recording straight away, without losing the replay or stopping a recording.
- A source that's unplugged or closed is left out, and comes back by itself.
- Cards, windows and the main picture can have sound, each with its own volume.

Sources are only put into the clip. Nothing is drawn on the game's screen.

### Capture cards
- **Not tested with a real capture card or webcam yet**, only with a stand-in. If yours doesn't work, please
  [open an issue](https://github.com/Cxltured/clippy-studio/issues) with its name.
- Works with cards and webcams that Windows shows as a camera (plug and play, "UVC"). Cards that only work in their
  maker's own program won't show up.
- Some cards can only be used by one program at a time. Close OBS or the maker's program first.
- A console with HDCP on gives a black picture. On a PS5: Settings > System > HDMI > Enable HDCP. Streaming apps such as
  Netflix always keep it on.

## Everything else
Same as Clippy: **Alt+F10** saves the last 30 seconds, **Alt+F9** records, **Ctrl+Alt+F9** records the desktop, **Copy for
Discord** shrinks a clip. The shortcuts can be changed in settings.

It uses the same ways of capturing as Clippy. It never injects into, hooks or opens a game's process, reads its memory,
sends input, installs a driver or looks at a game's pixels to decide anything. Tests in `core/src/lib.rs` fail if code
that could do that is added. The only pixels it reads back are small live views of capture cards and cameras, while the
Sources screen is open.

## Building
Needs Rust, the Visual Studio C++ build tools and Node.

```powershell
cargo test --features fake-device -p clippy-core
npx @tauri-apps/cli@2.13.1 build
```

The installer lands in `target\release\bundle\nsis`. To test without a capture card, a video file can play the part of one:

```powershell
cargo build -p clippy-core --features fake-device --example fake_game --example sources_check
target\debug\examples\sources_check.exe <empty folder> <video.mp4>
```
