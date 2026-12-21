<p align="center">
  <img src="assets/mozvox-256.png" alt="mozvox" width="128">
</p>

<h1 align="center">mozvox</h1>

<p align="center">A fast, light music player for your own music files.</p>

## Download

| Platform | |
| --- | --- |
| Linux (64-bit) | [AppImage](../../releases/latest/download/mozvox-linux-amd64.AppImage) · [tar.gz](../../releases/latest/download/mozvox-linux-amd64.tar.gz) |
| Windows (64-bit) | [Installer](../../releases/latest/download/mozvox-windows-amd64-setup.exe) · [Portable zip](../../releases/latest/download/mozvox-windows-amd64.zip) |

On Windows the installer adds mozvox to the Start menu (no administrator rights needed); the
portable zip just runs from any folder. On Linux, make the AppImage executable first
(`chmod +x mozvox-linux-amd64.AppImage`) or extract the tar.gz. All versions are on the
[releases](../../releases) page.

## What it does

- **Your library:** pick your music folders and mozvox keeps them up to date. Search finds songs
  even when you misspell them, and the columns sort however you like.
- **Playlists:** make your own, from folders or from files you drop on the window; smart
  playlists fill themselves by rules. Queue, favorites, drag and drop to reorder.
- **Home page:** playlists made from what you listen to (most played, recently played, on
  repeat…) and listening statistics.
- **Lyrics:** shown line by line or word by word as the song plays, from the song's tags or
  `.lrc`/`.srt` files.
- **Sound:** gapless playback, bass and treble, a 10-band equalizer with presets, volume up to
  200%, and even loudness between songs.
- **Covers** and track details.
- **Your look:** light, dark or your own theme, adjustable interface size, and text in any
  language, including right-to-left.
- **Handy:** media keys, notifications, a tray icon, and it reopens where you stopped.
  Opening a file while mozvox runs adds it to the same window.

## Formats

Plays MP3, AAC/M4A, ALAC, FLAC, Ogg Vorbis, WAV, AIFF, CAF and MKA/WebM, and reads M3U, PLS,
XSPF, WPL, ASX and CUE playlists.

> **Want more?** Put the [mozvox-core](https://github.com/mozvox/mozvox-core) file (`.so` on
> Linux, `.dll` on Windows) beside the mozvox program and it plays over 300 audio formats,
> including Opus, WavPack, APE, WMA, tracker modules and MIDI, and lets you convert songs to MP3.

## For developers

```sh
make              # build into bin/
make test
make fmt          # rustfmt and the Slint formatter
make appimage     # Linux AppImage (needs appimagetool)
```

The version is in `VERSION`. To release, change it and push a tag with the same number (for
example `v1.1.1`); GitHub Actions builds Linux and Windows and publishes the release.
Settings live in `~/.config/mozvox` and `~/.local/share/mozvox` (`%APPDATA%\mozvox` and
`%LOCALAPPDATA%\mozvox` on Windows).
