# Clippy: design

Status: approved in chat on 2027-01-01 ("Build it, game and mic").

## Intent
Hit a key, get the clip, drop it in Discord, without the weight of Medal or Overwolf.

## Goals
- Spot when a game opens and keep the last 30 seconds ready. Alt+F10 saves them.
- Alt+F9 starts and stops a full recording.
- 1080p60 H.264 by default, adjustable, using the GPU's video encoder.
- Sound: game plus microphone. Friends' voices (other apps' audio) off unless switched on.
- Discord button: trim, shrink to fit 20 / 50 / 500 MB, copy the file to the clipboard. Longer clips drop to 720p.
- Clip library: hover previews, smooth transitions, trim slider, "Clip saved" popup on the desktop.
- Tray app. The interface shuts down completely when closed; only the recorder stays.

- Both hotkeys can be changed to any key or combination in settings, live (added by the user 2027-01-01).
- The user sets how much storage Clippy may use (added by the user 2027-01-01). Builder's calls: default 50 GB; when
  full, the oldest unstarred clips go to the Recycle Bin, or, if chosen, Clippy stops saving and warns. Starred clips
  and files Clippy did not create are never removed.

- Look: strictly black and white, with dark and light modes (follows Windows by default) and smooth animations; very low
  memory and GPU use (added by the user 2027-01-01). Animations run only in response to something; none while playing.
- As safe as possible around anti-cheat (stressed by the user 2027-01-01): the game's process is never opened, and nothing
  is drawn on the game's screen unless the user turns that on.
- Overlay off by default, with one switch to turn it on (added by the user 2027-01-01: no "Clip saved" mid-game). A soft
  sound is the only sign, and can be turned off too.

## Rules (never break these)
- Capture only through Windows Graphics Capture. No injection, no hooks into games, no reading game
  memory, no input automation, no drivers, no overlay inside a game.
- Hotkeys through RegisterHotKey only (no keyboard hook).
- Detection uses only process names/paths, window geometry and installed-game lists.
- If a game blocks capture, say so. Do not work around it.
- No account, no uploads, no telemetry. It never goes online.

## Non-goals
Streaming, cloud, social features, in-game overlay, kill/event detection, macOS/Linux.

## Detection
Steam library manifests, Epic manifests, other known install folders, plus fullscreen apps that are not
on a built-in ignore list (browsers, video players, etc.). Users can add or ignore any app.

## Approaches considered
1. **Rust recorder + Tauri interface (picked).** Interface is only in memory while open; easy to animate.
2. Pure Rust interface. A bit less memory while open, much harder to make look and move well.
3. Electron. Heavier than wanted.

## Left to the builder
Module layout, replay buffer format, encoder API, visual details, file naming, settings storage.

## Windows 10 capture (added 2027-01-01)
- Windows builds 10240 to 21999 use Desktop Duplication, because Windows 10 can't hide the capture outline. Everything else uses Windows Graphics Capture.
- Whole picture only, never read by the program, and only while the game is what's showing. If it can't start, fall back to Windows Graphics Capture with the outline.

## Added 2027-01-01, version 0.4.0
- Record desktop: one button and a shortcut (Ctrl+Alt+F9, can be changed) start and stop it. Never automatic. Replaces the game capture while it runs, so the cost stays the same. Sound comes from the default speakers plus Windows' calls device when that is a different one.
- Backgrounds may be GIFs or videos, turned into a silent H.264 loop (1080p, 30 fps, 60 seconds at most) that only plays while the window has focus. Fill or show all, zoom, and drag to place.
- Deleted view: lists clips Clippy put in the Recycle Bin, with Restore, Undo and Clear. Clear asks first and only touches Clippy's own clips.

