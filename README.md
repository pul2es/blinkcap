<p align="center"><img src="crates/app/assets/logo-256.png" width="112" alt=""></p>
<h1 align="center">Blinkcap</h1>
<p align="center">Screenshots and screen recording for Windows 11. Press Print Screen and the screen stands still.</p>

**[Download the installer](https://github.com/pul2es/blinkcap/releases/latest/download/Blinkcap-Setup.exe)** for Windows 11, 64-bit. It needs no administrator rights. It is not signed with a Windows certificate, so Windows may warn before it opens. [What was tried and what was not](docs/acceptance.md).

## Screenshots
- Drag for an area, click for a window, Enter for the whole screen. It is in the clipboard at once.
- Arrow, box, pen, text and blur, right where the picture is. What is blurred cannot be brought back.
- The finished picture waits in the corner. Drag it into any program, or leave it: it is saved already.

## Recording
- Shift + Print Screen records an area, a window or the whole screen, at up to 60 frames per second.
- The sound of the computer and the microphone, each with its own switch, also while it records.
- Pause and go on in the same film. A film survives a crash of the app.

## Small and private
- One program of about 2 MB. It uses no processor time while it waits beside the clock.
- Pictures and recordings stay on your computer. The app only goes online to look for its own updates, and that can be turned off.
- Print Screen is taken from Snipping Tool only after you say yes, and goes back when you turn it off or uninstall.

## Keys
| | |
| --- | --- |
| Print Screen | Screenshot; stops a recording |
| Shift + Print Screen | Record |
| Enter | Whole screen, then done |
| Tab | Photo or video |
| Arrow keys | Move the pointer by one pixel, with Shift by ten |
| A B P T U | Arrow, box, pen, text, blur |
| Ctrl + Z | Take back the last mark |
| Esc | Close |

## Build
Rust 1.95 or newer with the MSVC tools:

```
cargo build --release
```

`blinkcap --scenes folder` paints every state of the app into PNG files, without touching the screen.

## Licence
MIT or Apache 2.0, as you like. Icons by [Phosphor](https://phosphoricons.com).
