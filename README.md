<p align="center">
  <img src="images/full_logo.png" width="400" style="border-radius: 24px;" alt="Backlog Tracker Logo" referrerPolicy="no-referrer" />
</p>

#### **Instad** is a fast, glassy yt-dlp GUI written in Rust. It fetches videos, playlists, clips, posts, reels and audio from every site `yt-dlp` supports.

## Legal Copyright Disclaimer

> [!CAUTION]
> Please be aware that videos on platforms like YouTube may be protected by copyright (DMCA). The creator of Instad does not support, and cannot be held accountable for, any use of this application that infringes upon these legal protections.

---

## Features

- Native Rust backend (Tauri 2). Opens in a blink, small memory use, no Python runtime
- Queue many links, run several at once, cancel any time (kills ffmpeg too)
- Playlists, quality presets (2160p down to 144p, MP3, original audio), speed limit, skip existing files
- Paste a link anywhere in the window to start a download
- Cookies for age-restricted, private videos: Netscape `cookies.txt` or a raw `Cookie:` header
- A simple ui

---

## Requirements

- Windows 10/11 (WebView2 runtime), Linux (WebKitGTK 4.1)

If a tool is already on your PATH, Instad uses that and skips the download. Settings > Built-in tools lets you re-download any of them.

## Screenshots

<p align="center">
  <img src="images/1.png" width="49%" alt="Screenshot 1" />
  <img src="images/2.png" width="49%" alt="Screenshot 2" />
</p>
<p align="center">
  <img src="images/3.png" width="49%" alt="Screenshot 3" />
  <img src="images/4.png" width="49%" alt="Screenshot 4" />
</p>
<p align="center">
  <img src="images/5.png" width="49%" alt="Screenshot 5" />
</p>
---

## Cookies

### Getting a Netscape `cookies.txt` file

Use a browser extension to export cookies in Netscape format, then paste the contents into Settings -> Cookies.

**Chromium-based browsers (Chrome, Brave, Edge, etc.)**

1. Install [Get cookies.txt LOCALLY](https://chromewebstore.google.com/detail/get-cookiestxt-locally/cclelndahbckbenkjhflpdbgdldlbecc) from the Chrome Web Store.
2. Sign in to the site you want to download from (e.g. YouTube).
3. Click the extension icon, select the current site, and export/copy the `cookies.txt` content.
4. Paste it into Settings -> Cookies in Instad.

**Firefox**

1. Install [cookies.txt](https://addons.mozilla.org/en-US/firefox/addon/cookies-txt/) from Firefox Add-ons.
2. Sign in to the site you want to download from.
3. Click the extension icon to export the current tab's cookies as `cookies.txt`.
4. Open the exported file and paste its contents into Settings -> Cookies in Instad.

> [!TIP]
> Export cookies again if a download starts failing with an authentication or age-restriction error — cookies expire or get invalidated after logout.

> [!WARNING]
> Cookies grant access to your signed-in session. Don't share your `cookies.txt` or paste it into untrusted apps.

---

## Pre-built Binaries

Download the latest release from the [Releases](../../releases) page: `Instad-Setup-x64.exe` (installer), `instad.exe` (portable) or `instad-linux-x86_64`.

---

## Building from Source

You need [Rust](https://rustup.rs) (stable). On Linux also install:

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev pkg-config build-essential
```

```bash
cd src-tauri
cargo run              # dev build
cargo test             # unit tests
cargo build --release  # output: src-tauri/target/release/instad(.exe)
```

The UI is plain HTML/CSS/JS in `ui/`.

Project layout:

| Path                       | What                               |
| -------------------------- | ---------------------------------- |
| `src-tauri/src/main.rs`    | window, commands, job queue        |
| `src-tauri/src/ytdlp.rs`   | yt-dlp args, output parser, runner |
| `src-tauri/src/updater.rs` | download, verify                   |
| `src-tauri/src/config.rs`  | settings and paths                 |
| `ui/`                      | front end                          |

---

## Releases (CI/CD)

```bash
git tag $TAG
git push origin $TAG
```

---
