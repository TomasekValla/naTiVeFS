# naTiVeFS

The native desktop client for [TVFS](https://github.com/TomasekValla/TVFS). Upload, share and open your files with real players instead of a browser tab. No Electron, no webview: Rust and [Slint](https://slint.dev), one small app.

**[Install it](INSTALLATION.md)** · [Releases](https://github.com/TomasekValla/naTiVeFS/releases) · `tvfs.tomasekvalla.cz`

[![Vibecoded with Claude](https://img.shields.io/badge/vibecoded%20with-Claude-D97757?style=flat-square)](https://claude.ai)

```bash
# Linux: Arch, Debian, Ubuntu, Fedora, openSUSE and friends
curl -fsSL https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/linux.sh | sh
```

```bash
# macOS (Apple Silicon)
curl -fsSL https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/macos.sh | sh
```

```powershell
# Windows
irm https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/windows.ps1 | iex
```

**Headless:** only the command line client, for servers, containers and AI agents. No app, no root or administrator rights, the signature is checked. `--headless` comes with the full-screen terminal interface, `--headless-mini` is the CLI alone (smallest).

```bash
# Linux (any distribution, one static file)
curl -fsSL https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/linux.sh | sh -s -- --headless
curl -fsSL https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/linux.sh | sh -s -- --headless-mini
# macOS (Apple Silicon)
curl -fsSL https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/macos.sh | sh -s -- --headless
curl -fsSL https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/macos.sh | sh -s -- --headless-mini
```

**Android (Termux):** the same headless client on the phone, for uploads from the terminal or an AI agent running in Termux. Installs to `$PREFIX/bin`, no root. Run `termux-setup-storage` once so it can upload from and download to the phone's own folders (downloads go to its Download folder; another folder can be chosen in the settings or with `f` in the downloader).

```bash
pkg install curl
curl -fsSL https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/linux.sh | sh -s -- --headless
curl -fsSL https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/linux.sh | sh -s -- --headless-mini
```

```powershell
# Windows
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/windows.ps1))) -Headless
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install/windows.ps1))) -HeadlessMini
```
**Updating the headless client:** `nativefs-cli update` (or the install command again). A short notice says when a new version is out and how much it matters; `nativefs-cli update off` or the Settings screen turns it off.

## The idea

TVFS keeps your files exactly as you uploaded them. naTiVeFS does the same on your side: it plays, reads and shows them with native tools, sends audio to your device untouched if you ask for it, and sits quietly in the tray when you don't need it. When nothing changes on screen, it draws nothing.

## What it does

- **Uploads the way the web does, plus more** — parallel chunks, resume after a dropped connection, two files at once, folders, named batches, right-click **Upload to TVFS** in your file manager
- **Audio player with a bit-perfect mode** — the full TVFS effect rack and EQ, loudness normalization, exclusive output on Windows and Linux, or every effect off and the file's exact samples on your DAC; the cover spins like a record
- **Video player** — libmpv with hardware decoding, VLC-style keys, subtitles and audio tracks, speed from 0.1× to 8×, statistics overlay
- **Readers and viewers** — Markdown and text in 20 fonts with Find and Copy all, images with animated GIF and WebP, each in its own window
- **Works on local files too** — open anything from your disk in the same tools, nothing is uploaded
- **Camera and voice notes** — take a photo, record a video or a voice note in Opus, AAC or FLAC, straight into the upload queue
- **TVFS links open in the app** — optional link router: TVFS links go to naTiVeFS, every other link goes on to your real browser
- **Lives in the tray** — player controls, open a file, upload, the link on your clipboard; start with the computer if you want
- **Updates itself, safely** — signed updates, downloaded in the background, never restarting in your face

## What it costs your computer

Same window size, same file, a clean browser with one tab, every process counted. Median of three 30-second runs, CPU as a share of one core.

| Powerful 8-core gaming desktop, Windows | naTiVeFS | Chrome | Zen |
|---|---|---|---|
| TVFS main page: CPU / memory | **7 %** / **281 MB** | 19 % / 406 MB | 150 % / 1263 MB |
| 1080p60 video: CPU / memory | 9.3 % / **491 MB** | **8.9 %** / 677 MB | 116 % / 1005 MB |
| 4K image: CPU / memory | **0 %** / 371 MB | 0.3 % / **298 MB** | 1.7 % / 750 MB |

| Power-saving 4-core laptop, Linux | naTiVeFS | Chrome | Zen |
|---|---|---|---|
| TVFS main page: CPU / memory | **11 %** / **118 MB** | 27 % / 581 MB | 79 % / 663 MB |
| 1080p60 video: CPU / memory | **11 %** / **310 MB** | 12 % / 536 MB | 29 % / 664 MB |
| 4K image: CPU / memory | **0 %** / **153 MB** | 0.8 % / 528 MB | 16 % / 592 MB |

Not a clean sweep: on that Linux laptop the app's video still uses a little more GPU than the browsers (23 % against 14 and 20 %, all GPU engines added up, without the desktop compositor). Memory is private memory on Windows and PSS on Linux, so compare within one table. A build tuned for your own PC measured about the same as the normal one.

naTiVeFS is still young, and more optimisation is coming in later versions.

## Command line (naTiVeFS-cli)

`naTiVeFS-cli` (Linux/macOS: `nativefs-cli`; short aliases `nativefscli` and `nativecli`) is a terminal client that shares the app's login and settings.

- Run it without arguments for a full-screen interface: log in, pick files, upload, copy links, recent uploads, settings. `--theme dark|light|auto` picks the colours.
- Downloader: `nativecli downloader [<link>]` opens a full-screen downloader (also in the menu, and Ctrl+D on the login screen): a single file, a whole batch or the batch as one ZIP, with a live progress bar, speed in MB/s and Mbps, average, elapsed time and time left. Public links need no login. In scripts: `nativecli get <link> [--list | --pick <n> | --zip] [--out <folder>] [--json]`.
- Without the interface: `nativecli login` (also over SSH; the password is not shown), `nativecli status`, `nativecli logout`. Servers without a desktop have no credential store, so the login goes to a file only your user can read.
- Your own TVFS: naTiVeFS works with a self-hosted TVFS too. Add it in Settings > Server, or `nativecli login --instance files.example.com`; `nativecli instance` lists the servers, `nativecli instance use <server>` switches. The logins of the other servers stay saved.
- AI agents use a non-interactive, two-step mode that needs an existing login and never asks for credentials: `nativecli up <file>... [--expire 7d] [--json]` prints a summary, a public-upload notice and a one-time code; running it again with `--confirm <CODE>` uploads. `nativecli get <link>` downloads, `nativecli rm <id>` deletes (two steps too). `nativecli --ai-help` prints instructions to give to an agent.

## Platforms

| | Windows | Linux | macOS |
|---|---|---|---|
| x64 | Tested | Tested | |
| ARM64 | Built, not tried on hardware | Built, not tried on hardware | Built, not tried on hardware; no audio player yet |

## Build it yourself

Rust 1.98 or newer. Linux build packages are listed in [`.github/workflows/ci.yml`](.github/workflows/ci.yml).

```bash
cargo build --release --workspace --locked
```

[`docs/DECISIONS.md`](docs/DECISIONS.md) explains why things work the way they do, [`docs/TVFS_API_NOTES.md`](docs/TVFS_API_NOTES.md) covers the server API, and `vendor/` holds patched crates (see `vendor/README.md`).

## License

GPL-3.0-or-later. Third-party parts are listed in [`packaging/THIRD-PARTY.txt`](packaging/THIRD-PARTY.txt) and on the app's settings page.
