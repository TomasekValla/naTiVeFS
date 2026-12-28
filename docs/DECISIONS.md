# Design decisions

The short, public list of why naTiVeFS works the way it does. "Owner" = the project owner.

## General
- The native UI follows the TVFS web client 1:1 (measured from the web's computed styles); native extras are added only where
  a desktop app clearly benefits.
- Idle CPU / GPU close to zero is a hard rule: nothing redraws or polls while nothing changes or the window is hidden.
- Debug builds use their own IPC socket, autostart entry, browser registration and file-manager labels, so testing never touches an
  installed release.

## Uploads and sharing
- Chunking matches the web client (auto chunk size from measured speed, the same limits and retries); two files upload at once
  through one shared connection pool.
- Small robustness deviations from the web: 401 / 403 fail at once, retries only where the server cannot have taken the data,
  `/complete` falls back to `/api/user/sync`. Unfinished uploads resume from their stored path.
- File Check is a native page with the web's content; long names are shortened instead of the web's marquee (idle rule).

## Viewers
- Every viewer is its own window: video player (libmpv, loaded at runtime, OpenGL render API under Slint), reader (Markdown / text,
  with Find and Copy all), image viewer (animated GIF / WebP), download and batch windows, audio player.
- Video player: VLC-like keys, speed 0.1-8x with pitch correction, subtitles / audio track by the system language, optional
  statistics, hardware decoding on by default. Known issue: frame drops at 120 fps on high-refresh monitors (fix planned: mpv on its
  own render thread with shared GL textures).
- Audio player: follows the web player (effect rack, EQ, presets, particles, tour); loudness normalization at -14 LUFS plus a
  separate Bit-perfect mode that bypasses all processing. Output: WASAPI exclusive by default (released on pause) on Windows,
  ALSA `hw:` / `default` on Linux; macOS opens audio in the browser for now. Devices without hardware volume never start playing
  by themselves in exclusive mode.
- Local files can be opened in the viewers ("Use TVFS tools locally"); nothing is uploaded.
- Camera and voice note: Media Foundation on Windows, ffmpeg on Linux; voice notes as Opus, AAC or FLAC.

## OS integration (stage 5)
- Tray icon with a small control centre (player controls, open local file, upload, clipboard link, voice note, settings).
- Start with the computer and start in the background (tray only), per user, per OS.
- Link router (opt-in, offered once on the main page): naTiVeFS registers as a browser; TVFS links open in the app, all other links go
  to the user's real browser (the previous default or a picked / typed one). Windows lets only the user pick the default browser,
  so the app opens the right Settings page. A browser command that would start naTiVeFS is refused (no loops). Shared links stay
  normal `https://` links; `tvfs://` only lets the TVFS web hand a page to the app.
- File manager menus "Upload to TVFS" and "Open locally in naTiVeFS": Windows classic menu + Send To (per user), Dolphin, Nautilus,
  Nemo, Thunar. The app claims its single-instance socket first thing, so many files sent at once all reach one instance.
- Windows installer offers per-user and all-users installs.

## Performance and layout (2026-11)
- The main window's column geometry is computed in Rust (`layout.rs`) and handed to Slint as plain values. Measured on Windows
  (femtovg): with bindings on the window width every resize step re-wrapped the text of every card (~8 ms per step, also where no
  card changes width), because Slint marks all dependants dirty even when a value stays the same. The layout switch glides the
  cards' x / y and snaps their width (animating the width re-wrapped text on every frame).
- The Markdown / text reader groups its blocks into runs of 32 (`ReaderChunk`) and hides the runs more than a screen away from
  the view (their place in the layout stays). Measured on a ~3,900-line document: a scroll frame went from ~5.6 ms to ~2.4 ms
  of rendering; Slint's own clipping did not skip the off-screen blocks.
- Big documents (64 runs and more) are virtualized: Slint gets only the runs near the view (one screen above, two below); the
  rest of the page is two empty spaces above and below them (a search match outside moves the view there first). Runs keep an
  estimated height, replaced by the measured one once a run has
  been shown (the view is shifted when a run above it changes height, so nothing jumps). Display rows are built on all cores
  (rayon), off the UI thread for big documents; a loading bar shows while the file is read and the page is built. Measured on
  an 8 MB / 273,441-block file (debug build): content after ~3 s instead of > 60 s frozen, worst UI pause 184 ms; scrolling
  40 x 800 px: worst pause 72 ms, p90 36 ms (139 / 74 ms while every run was still in the model as an empty box).
- App-only preferences without a field in the shared config (compact layout, the recorder's input level / auto level) are kept
  in `app-prefs.json` beside the config.
- Pages that naTiVeFS or the link router hands to the browser carry `inbrowser=1`, so the web page does not send them straight
  back to the app. The foreground right (Windows) is passed only to the process that receives the hand-over.

## TVFS hosts and trusted URLs (1.2)
- TVFS serves pages and the API from `tvfs.tomasekvalla.cz` and uploaded files from `tvfs-usercontent.tomasekvalla.cz`; the
  old `files.tomasekvalla.cz` keeps working. The app treats all three as TVFS and takes the current API address from the
  server (`GET /api/hosts`, cached in `hosts.json`, used from the next start). Only a TVFS page host can become the API
  address, so the server cannot point the app elsewhere. The login cookie is kept for both page hosts, never for the
  user-content host.
- Every URL from outside (a link, a generated page, the sync list, a share) goes through one check (`hosts::TrustedUrl`):
  https on a TVFS host, default port, no user info; a file URL read from a page must be a TVFS file (`/files/`,
  `/api/protected/`). Links that leave the app are only http, https and mailto.
- Updates: the signed comment of a release file names the file and the version; the app installs only a file signed for
  that asset and a version newer than its own, keeps the download in a private folder and checks it again right before
  running it. Camera and voice captures, generated files and downloads use a private per-user folder, not the shared temp.
- The expiry picker follows the account's rules from `GET /api/config` exactly like the web: options a login can never use
  are not shown, options blocked only for now (file size, free space, the host's time to midnight) are greyed out; the
  server applies the same rules itself.
- Reader math: `$$` blocks and ```` ```math ```` fences are drawn with RaTeX (pure Rust, KaTeX-compatible, KaTeX fonts built
  in as outlines, so no system font and no download) and rasterized with resvg like the Mermaid diagrams; a formula RaTeX
  cannot read stays as its source. Inline `$formulas$` are written as text with Unicode symbols (`ceil(x)`, `x²`, `α ≤ β`)
  because a Slint text line cannot hold a picture; only symbols the common UI fonts draw are used, anything else shows the
  TeX source. The web reader uses KaTeX for both.
- Headless servers (1.4): the login falls back to a `session.json` next to the config, mode 0600, when the OS credential
  store does not work (no Secret Service without a desktop), the way `gh` and `ssh` keep tokens. A later save to the
  credential store removes the file. `NATIVEFS_LOGIN_STORE=file|keyring` overrides. The CLI gained `login` (hidden
  password prompt or `--password-stdin`), `logout`, `status`, and short agent commands `up` / `rm` / `get` for the long
  `--direct-no-cli-ui ...` forms, which stay accepted. The AI help now tells agents to ask the user before saving it.
- Headless release builds: static musl binaries of the CLI only (one file per architecture runs on every distribution,
  so no per-distribution packages), with and without the terminal interface, without the credential store, file dialog
  and clipboard (cargo features `tui`, `desktop`, `keyring`), built with a size-optimized profile.

## Self-hosted TVFS servers (1.4)
- The app and the CLI work with any TVFS, not only the original: the owner wants TVFS to be usable for self-hosting.
  One server is used at a time (`instances.json` next to the config, shared by the app and the CLI); the original
  TVFS is the default. A switch restarts the app, because the server address stays fixed for the life of a process,
  so a session is never split between two servers.
- Logins are kept per server (`session-<host>.json` / credential entry `session@<host>`); the original keeps its old
  names, so existing logins survive. Switching back needs no new login.
- A self-hosted server is trusted with its own address (scheme and port exactly as given) and the hosts it announces
  in `GET /api/hosts`; the original's hosts stay trusted for public links. Plain http is accepted only for addresses on
  the local network (tests at home); anything on the internet needs https. A server is saved only after it answers
  like TVFS (`/api/hosts`) or after a successful login.

## Other 1.4 changes
- Location in photos and videos: by default TVFS removes only the GPS position (camera, time and the rest stay); videos
  up to 1 GB, in a low-priority queue on the server. "Keep" is an upload option (app, TUI, `--keep-location`).
- Multi-file uploads show one progress block like the web: the whole batch, per-file bars, failed files with their
  reason. Time left is the bytes left at the smoothed speed (no damping of the estimate), shown as "ETA", elapsed as
  "TE", the size as "15 of 17 MB total".
- Cancelling a batch in the app deletes the files it already uploaded and gives no batch link (all or nothing, after a
  prompt). The CLI keeps them.
- CLI downloader (`naTiVeFS-cli downloader`, `get --list | --pick | --zip`): a single file, a whole batch or the batch
  as one ZIP from a link, no login needed for public links; full-screen and plain shell modes for scripts and agents.
- TUI upload options follow the web: labelled switches with a hint; voice note (audio) and "written with AI"
  (.txt / .md) are chosen per file. On a narrow terminal (a phone) the big logo slides instead of being cut.
- Termux (Android): the installer picks the headless build and `$PREFIX/bin`; the static build looks up DNS itself
  where `/etc/resolv.conf` is missing.

## Batches, covers and Users Only links (1.5)
- A batch can have a name (app, TUI, `--name`): it is on its page, in link previews and in "Recently uploaded".
- "Recently uploaded" shows a batch as one row like the web: copy, keep for the maximum length and delete act on the
  whole batch; opened, its files follow as set-in rows that can still be deleted one by one.
- Audio player: the cover inside the file is shown as a spinning record or, switched off, as a still square; title,
  artist, album and file name have their own lines. The record (grooves, rim, hole) is drawn into the picture once, so
  a frame only rotates a texture; it turns only while playing and visible. Files without a cover keep the old disc.
- TVFS Users Only links say nothing about the files: the copied styled link is `[TVFS Users Only](link)`, and the page
  behind a file link is an empty login page. The app asks the server for the viewer with its login instead.

## Broken letters in changing texts (1.5.1)
- Texts that change often (latency, speeds, progress) sometimes showed bent letters with a line through them. Cause:
  Slint 1.19.0 drew a centered or right-aligned line that starts at a half pixel without aligning it to the pixel grid,
  so parts of a letter were read one pixel off (slint-ui/slint#15000). Reproduced with changing speed texts at 100 %
  zoom on Windows; the same texts are drawn cleanly with Slint 1.19.1, so do not go back below it.

## Christmas theme (1.5.2)
- Same as the TVFS web client: from 24 December 00:00 to 26 December 23:59 (local device time) the main window switches
  to red and violet (painted with source-over so red and violet do not blend into magenta, pink-tinted in light mode)
  with orange errors so they stand out, and no off switch.
- Snow falls in three depths (behind the cards, landing on the big cards, and in front landing on the elements inside
  them) and settles as a cached texture per element edge. It runs on the animated background's tick, so its frame rate
  setting applies, "Background motion: Off" keeps the snow still on the cards, and a hidden window costs nothing.
- 1.5.3 brings the same time-limited red-and-violet palette (with orange errors and 256-colour fallback) and subtle
  background snowfall to the `naTiVeFS-cli` terminal UI, drawing flakes only on empty background cells so text and
  borders stay untouched. 1.5.4 keeps flakes away from single spaces inside labels, the status line and the footer, and
  1.5.5 keeps snow outside bordered panels entirely. 1.5.6: the terminal UI looks at the date once a minute also before
  the login (without a redraw), and switching "Background motion" to Off never leaves flakes hanging in the air.
  The theme now stays until 1 January 23:59, and on 1 January the TVFS wordmark (app header, the small label in the
  terminal UI) is the new year; the web does the same.

## Installers without the GitHub API, one styled link per video (1.5.7)
- The install scripts find the newest release where github.com's own `releases/latest` link leads, then in
  `install/latest.json`, and ask the GitHub API last: without a login it allows 60 requests an hour per address, which
  shared addresses (sandboxes, CI) use up, and the install ended with a 403.
- A video is copied like audio: "Copy Player Link" and "Copy Player Styled", one Markdown link naming the video's
  details. The two-line "Discord block" is gone (the owner found it unnecessary). With Auto copy on Styled the app
  waits for that link; before, it copied the plain player link because the details were not ready yet.
- naTiVeFS-cli gives every styled link the app gives: also of a TVFS Users Only share (`share_styled_link` in JSON) and
  of a video's player inside a batch (kind `video_player_styled`, before `video_block`).
