# Clippy Studio: sources

Clippy Studio. Same recorder, plus sources like the ones in OBS. Approved 2027-01-01 ("Layers, like OBS").

## Why
The owner wants to clip things that aren't a PC game (a console on a capture card) and to put things on top of a clip, such as
a webcam. Public Clippy stays simple.

## Rules
- Lives in its own folder and its own repository. No update check, and nothing in it goes online.
- Its own name, app id, settings, clips folder (`Videos\Clippy Studio`) and installer, so both versions can be installed.
- Everything public Clippy promises still holds: no injection, no hooks, no input, nothing drawn over a game, black and white.
- With no sources added it does exactly the work public Clippy does. A source that isn't used costs nothing.
- A game's picture never leaves the graphics card. Only cameras and cards are ever read back, for the Sources screen.

## Approaches
- **Layers, like OBS (chosen):** one main picture, with other sources on top that can be moved and resized.
- One source at a time: lighter to build, but no webcam over a game.

## What it does
- **Main picture:** the game, as before, or a capture card, webcam, window or monitor. A chosen source is kept ready to clip
  while it's connected, without a game being open. "Start with games" off pauses it too.
- **On top:** up to 8 capture cards, webcams, windows, monitors or images. Each has a place, a size, a show switch and, where
  it has sound, a sound choice and volume. Changes apply at once, also during a recording, and never empty the replay.
- Every layer can be made see-through, and can leave out one background colour (1.1.0). The colour is guessed from the
  picture's edge, or picked with the browser's own eyedropper. Finding a person without a plain background behind them would
  need an AI model running during games, so it isn't done.
- Sources that run late (1.2.0): each card, camera or window has a delay in ms, 0 to 1000, and everything else is held back to
  match, sound included. It's measured by flashing Clippy's own window for the card to see. A card's delay can't be read from
  the card itself: the time it loses inside isn't reported anywhere.
- Layers also show on desktop recordings.
- **Sources screen:** the frame with boxes to drag and resize, and the list beside it. Cards, cameras and images show live.
  Games, windows and monitors show as named plates.
- Something unplugged or closed is left out, said in plain words, and comes back by itself.

## How
- `capture/device.rs`: cards and cameras through Media Foundation, on the graphics card. One reader per device, shared by the
  recorder and the Sources screen. Picks the format nearest the clip's size and frame rate.
- `capture/compose.rs`: each layer is scaled into its own small picture only when it changes, then copied onto the frame.
  Images, and layers with transparency or a colour left out, are blended by a tiny shader instead. `ui/cutout.js` does the
  same sums for the Sources screen.
- `capture/hold.rs` keeps pictures back on the graphics card, at the clip's size. `capture/delay.rs` works out a delay from
  flashes; `device::Watch` films them. `Settings::holds` decides what waits for how long.
- `settings.rs`: `main`, `layers`, `late` and `main_delay`.

## Limits
- Cards must be plug and play (UVC) or have a Media Foundation driver. Old cards that only work in DirectShow aren't listed.
- Protected video (HDCP) is black on every recorder. On a PS5, turn HDCP off in its settings.
