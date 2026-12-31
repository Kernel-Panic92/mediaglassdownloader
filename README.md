<div align="center">

<img src="src-tauri/icons/128x128@2x.png" alt="MediaGlass logo" width="120" height="120" />

# MediaGlass

**Ultralight Windows downloader with a Liquid Glass Pro interface, resilient downloads and cryptographically signed updates.**

🌐 **English** | [Español](README.es.md)

[![Latest Release v1.2.0](https://img.shields.io/github/v/release/Kernel-Panic92/mediaglassdownloader?style=for-the-badge&label=Latest%20Release&labelColor=1C1C1E&color=007AFF)](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-007AFF?style=for-the-badge&labelColor=1C1C1E)](LICENSE)
[![Platform: Windows 10/11](https://img.shields.io/badge/Platform-Windows%2010%2F11-007AFF?style=for-the-badge&labelColor=1C1C1E)](#installation)
[![Built with Rust + Tauri v2](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Tauri%20v2-007AFF?style=for-the-badge&labelColor=1C1C1E)](#development-build-from-source)
[![Downloads](https://img.shields.io/github/downloads/Kernel-Panic92/mediaglassdownloader/total?style=for-the-badge&label=Downloads&labelColor=1C1C1E&color=007AFF)](https://github.com/Kernel-Panic92/mediaglassdownloader/releases)
[![Voluntary Support: Ko-fi](https://img.shields.io/badge/Voluntary%20Support-Ko--fi-FF5E5B?style=for-the-badge&logo=kofi&logoColor=white&labelColor=1C1C1E)](https://ko-fi.com/MediaGlassDownloaderMGD)

</div>

## 🖼️ Interface

<div align="center">

<img src="docs/screenshots/v1.2-downloads-player.png" alt="MediaGlass Downloads view in dark mode with the Quick-Play mini-player" width="100%" />

</div>

| Dashboard · Light | Omnibar Search · Dark | Link Grabber Multi-select · Dark |
| :---: | :---: | :---: |
| ![Dashboard with live speed chart and active metrics](docs/screenshots/v1.2-dashboard-compact.png) | ![Integrated Omnibar search results with thumbnails and durations](docs/screenshots/v1.2-omnibar-search.png) | ![Link Grabber with multi-selection and Audio Mode packages](docs/screenshots/v1.2-grabber-audio.png) |

---

## ✨ Features

| Feature | What it delivers |
| --- | --- |
| **Liquid Glass Pro UI** | Native-feeling Windows 10/11 design with a neutral graphite/alabaster palette, a single system-blue accent, system typography with tabular numerals, Mica on Windows 11 with Acrylic fallback, automatic light/dark mode, a 220 px sidebar with a centered 68 px icon-only compact mode, a header Omnibar, flat queue rows, visible-row pagination, ghost actions, 3 px progress bars and discreet toasts. |
| **Resilient download engine** | Streaming to `.part` files with `HTTP Range` resume (206/200/416), exponential-backoff retries (2 s, 4 s, 8 s), atomic rename on completion, pause/resume between chunks, configurable concurrency (1–4) and an optional bandwidth limit. |
| **Multi-platform downloads** | First-class providers for Pixiv, X / Twitter, yt-dlp sites, direct file hosters and plain HTTP/HTTPS files, with per-platform folders, safe file names, OAuth popup support and resilient Pixiv profiles (courtesy pauses, `HTTP 429` backoff and partial-result preservation). |
| **Audio Mode (DRM-free)** | Open-platform audio-only downloads with **MP3, M4A, Opus or FLAC**, selectable bitrate quality, embedded metadata and cover art. No DRM circumvention and no external music-library bloat. |
| **Quick-Play Mini-Player** | Persistent Liquid Glass audio bar with play/pause, interactive seek, current/total time, volume, previous/next through visible completed audio tracks and `Space`/`Esc` shortcuts. A lightweight Quick-Look modal previews downloaded video, images and GIFs with native WebView2 elements, an “open in default player” action and full resource cleanup on close. |
| **Omnibar Search** | Integrated YouTube and SoundCloud search from the header Omnibar with thumbnails, uploader, duration and one-click **Audio**, **Video** or **Grabber** actions. Search state is fully decoupled from the local Downloads filter. |
| **Local Thumbnail Cache** | SSRF-safe, disk-backed local thumbnail cache with previews in Downloads, Link Grabber and Search, lazy loading for visible rows only and automatic memory cleanup when rows unmount. |
| **Massive-Queue RAM Optimization** | Incremental `task-delta` IPC events carry only changed tasks (coalesced with a ~250 ms throttle) and update the frontend `Map` in place; full `queue-updated` snapshots are reserved for bulk changes and debounced. Pagination and DOM row caps keep 30,000+ task queues responsive. |
| **Smart URL Routing** | Routes links through dedicated providers first, then safe `HTTP HEAD` probing for direct files and finally yt-dlp as fallback, with strict HTTPS validation, SSRF protection and friendly unsupported-URL errors. |
| **Link Grabber** | Optional clipboard monitor that captures supported links into persistent packages instead of downloading immediately. Multi-select packages with checkboxes, `Shift+click` ranges and **Select all** to start or remove them in batch; edit title, destination, quality and Audio Mode format/bitrate, expand files, or clear the list. Large packages stay collapsed by default and are capped at 80 DOM rows per page. |
| **Stable/Beta update channels** | Signed live updates with Minisign verification and a selector in **About** to choose **Stable** (`latest.json`) or **Beta** (`beta.json` from the fixed `beta` pre-release). Beta builds are published as pre-releases without touching `latest.json`; CI validates every manifest and signature before publishing. |
| **Bilingual ES/EN interface** | Complete Spanish and English UI with system language auto-detection (`auto` → `es-*` or fallback `en`), instant live switching from **Settings → Appearance & Language**, persisted preference and a translated Windows system-tray menu. Dictionaries live in local JSON files with 100% key parity, zero external dependencies and strict CSP compatibility. |
| **Credentials in Windows Credential Manager** | Pixiv tokens and X cookies (`pixiv_refresh_token`, `x_auth_token`, `x_ct0`) are stored only in Windows Credential Manager under `com.mediaglass.downloader`. They are never written to `config.json`, logs or the frontend; legacy plaintext credentials are migrated and erased automatically. |
| **Smart queue & dashboard** | Live KPIs, speed history chart, recent activity, per-platform breakdown, persistent filters, local search, multi-select with batch pause/resume/cancel/delete, a live link-resolution banner with cancellation, and safe confirmation with an optional “delete downloaded files from disk” step. |

### Supported platforms

- **Pixiv** — single artworks, multi-page albums (`/artworks/ID`), complete profiles (`/users/ID`) and **Ugoira** animations converted natively to GIF. Sign in with OAuth 2.0 + PKCE in your browser, the integrated window or a manual `refresh_token`.
- **X / Twitter** — individual posts (`/status/ID`), full profiles and searches (`/search?q=...`, including Latest/Media tabs) with a signed-in session (manual `auth_token` / `ct0` cookies or Netscape-format `cookies.txt` import). Safe pagination stops on repeated cursors or pages with no new media.
- **yt-dlp multi-site** — YouTube (videos, Shorts and playlists), TikTok, Instagram, Reddit, Twitch, Facebook, Vimeo, SoundCloud, Bandcamp, Bilibili, Kick, Pinterest and generic fallback for any other supported site. Choose browser cookies, quality (best MP4, 1080p, 720p, audio only) and get friendly error messages.
- **File hosters** — MediaFire, Pixeldrain (files and albums), Gofile (folders with guest token), Google Drive and Dropbox, plus **direct HTTP/HTTPS** files.

---

## 📦 Installation

> **For regular users:** you do **not** need Rust, Node.js, Tauri CLI or `yt-dlp`. Download a ready-to-run build from [GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest).

| Build | Best for | Notes |
| --- | --- | --- |
| **Installer `.exe` (recommended)** — `MediaGlass_1.2.0_x64-setup.exe` | Most users | Installs MediaGlass and Start Menu shortcuts, registers WebView2 if needed and enables **signed live auto-updates**. |
| **Portable `.exe`** — `MediaGlass-portable.exe` | No-install usage / USB drives | Runs directly with no installation. The portable build does **not** self-install updates; it offers the official GitHub Releases link when a new version is available. |

**Requirements:** Windows 10 or Windows 11 (64-bit) with Microsoft Edge WebView2. No additional runtime is required; `yt-dlp` is downloaded on demand and verified with its official SHA-256 checksums.

### Verify your download

Every release publishes `SHA256SUMS.txt` alongside the installer, the portable executable and `latest.json`. After downloading, calculate the hash in PowerShell and compare it with the matching line:

```powershell
Get-FileHash .\MediaGlass_1.2.0_x64-setup.exe -Algorithm SHA256
# or
certutil -hashfile .\MediaGlass_1.2.0_x64-setup.exe SHA256
```

If the hash does not match, do not run the file and download it again from the official [Releases page](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest).

> [!IMPORTANT]
> **Updating from v1.0.0 or v1.1.0:** those builds embedded an outdated updater public key, so install **v1.1.1** manually once. From v1.1.1 onward, signed live updates work normally.

---

## 🔒 Privacy (Zero Telemetry)

MediaGlass **does not collect telemetry, analytics, identifiers or personal data**, and it never sends usage information to third parties. There are no accounts, ads or tracking SDKs.

| Data | Where it stays |
| --- | --- |
| Settings, destination folder, YouTube cookie browser choice and interface language | Local `config.json` in your Windows user profile |
| Download queue and progress | Local `queue.json` |
| Link Grabber packages | Local `linkgrabber.json` |
| Pixiv tokens and X cookies | **Windows Credential Manager** (service `com.mediaglass.downloader`) — never in plaintext config |
| Clipboard monitoring | Optional and fully local; disable it at any time in Settings |
| Update check | Only reads public GitHub Releases metadata; sends no credentials or personal identifiers and can be disabled in Settings |

Downloads connect directly to the platforms you choose. Nothing passes through a MediaGlass server.

---

## ✍️ Code Signing Policy (SignPath Foundation)

Free code signing provided by SignPath.io, certificate by SignPath Foundation.

Windows SmartScreen may temporarily show *“Windows protected your PC”* for the installer or portable executable while reputation builds. Before continuing, confirm that the file came from the official [GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest) page and verify its SHA-256 checksum against `SHA256SUMS.txt`. Only bypass the warning after verifying the file's integrity.

---

## 🛡️ Security (`SECURITY.md`)

For the full security policy, supported versions, coordinated disclosure process and response targets, see **[SECURITY.md](SECURITY.md)**.

- **Report vulnerabilities privately** through [GitHub Security Advisories](https://github.com/Kernel-Panic92/mediaglassdownloader/security/advisories/new). Do **not** open public issues for security problems.
- **Strict CSP and safe DOM:** local UI only, no inline scripts or event handlers, no `innerHTML`, no external fonts or assets.
- **Supply-chain hardening:** GitHub Actions are pinned to full commit SHAs, workflow permissions follow least privilege, release checksums are verified in CI, and updater signatures are verified against the configured Ed25519 public key by [scripts/verify-updater-signature.mjs](scripts/verify-updater-signature.mjs).
- **Hardened inputs and binaries:** strict HTTPS host allowlists, Gofile folder-depth limits, 32 MiB Ugoira frame limit, executable blocking in `open_file`, `https://` validation for external links, and SHA-256 verification of `yt-dlp.exe` before installation.

---

## 🤝 Contributing (Including New Translations)

Contributions, bug reports, UI ideas and documentation improvements are welcome.

1. Open an issue to discuss larger changes, or fork the repository and create a focused branch.
2. Keep changes consistent with the existing structure and style (Rust 2021 + Tauri v2 backend, vanilla HTML/CSS/JS frontend, strict CSP, no external runtime dependencies).
3. Run the checks before opening a pull request:

```powershell
cd src-tauri
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

```powershell
node --check ui/i18n.js
node --check ui/app.js
```

### Adding or improving translations

- All interface dictionaries live in **`ui/locales/*.json`** (`es.json`, `en.json`). Keep **100% key parity** between every locale file; missing or extra keys break the UI contract.
- Use `ui/locales/en.json` as the reference structure and preserve placeholders such as `{count}`, `{version}`, `{error}` and attribute keys for `data-i18n`, `data-i18n-placeholder`, `data-i18n-title` and `data-i18n-aria`.
- To add a new language, create `ui/locales/<code>.json`, register the code in `SUPPORTED_LANGUAGES` / locale resolution in `src-tauri/src/main.rs`, expose it in `ui/i18n.js` and the language selector, and keep Spanish/English fallbacks working.
- i18n must remain dependency-free and use `textContent` / `setAttribute` only — never `innerHTML` — so the strict CSP stays intact.

Please report security vulnerabilities privately through [SECURITY.md](SECURITY.md), not in public issues.

---

## ☕ Voluntary Support (Ko-fi)

MediaGlass is **100% free, open source and ad-free**. There is no nagware, paywall or feature locked behind a donation.

If you enjoy the app and want to support its development, you can buy me a coffee on Ko-fi — completely voluntary:

[![Support on Ko-fi](https://img.shields.io/badge/Ko--fi-Support%20the%20project-FF5E5B?style=flat-square&logo=kofi&logoColor=white)](https://ko-fi.com/MediaGlassDownloaderMGD)

The discreet support link appears **only inside About**, never as a popup, banner or interruption. Thank you for using MediaGlass!

---

## 📄 License

MediaGlass is free software under the **GNU General Public License v3.0 or later (GPL-3.0-or-later)**. You are free to use, study, share and modify it; if you distribute it, you must keep the same license and make the source code available.

See [LICENSE](LICENSE) or <https://www.gnu.org/licenses/gpl-3.0.html> for the full text.

---

## 🧱 Project Structure

```text
ui/                                  Frontend: index.html, styles.css, app.js, i18n.js
ui/locales/                          es.json, en.json — 100% key parity
docs/screenshots/                    Liquid Glass Pro documentation screenshots
src-tauri/src/main.rs                App state, Tauri commands, tray, single instance, updater
src-tauri/src/models.rs              Tasks, statuses, configuration and events
src-tauri/src/core/                  Queue persistence, downloader, link grabber, clipboard, secrets
src-tauri/src/providers/             Platform providers: pixiv, x, ytdlp, hosters, direct
scripts/verify-updater-signature.mjs Ed25519/manifest/SHA verification used by CI
src-tauri/tauri.conf.json            Window, CSP, bundle and updater configuration
.github/workflows/build-windows.yml  CI: fmt, clippy, tests, portable + NSIS build, signed release
SECURITY.md / LICENSE                Security policy and GPL-3.0 license
README.md / README.es.md             English and Spanish documentation
```

---

## 🛠️ Development (Build from Source)

This section is for developers. For normal use, download the installer or portable build from [GitHub Releases](https://github.com/Kernel-Panic92/mediaglassdownloader/releases/latest).

**Prerequisites:** Windows 10/11 with WebView2, stable Rust (MSVC) and Tauri CLI v2 for bundling.

```powershell
cd src-tauri
cargo tauri dev
```

### Release build

```powershell
cd src-tauri

# Portable executable (web assets embedded via custom-protocol)
cargo build --release --locked --features tauri/custom-protocol
# Output: target/release/media-glass.exe

# NSIS installer + signed updater artifacts
cargo tauri build --bundles nsis
# Output: target/release/bundle/nsis/MediaGlass_<version>_x64-setup.exe
```

The **Build Windows** GitHub Actions workflow runs formatting, Clippy and tests, builds the portable executable and NSIS installer, stages `latest.json` and `SHA256SUMS.txt`, verifies the updater signature against `plugins.updater.pubkey` and the artifact checksums, and publishes a GitHub Release for tags matching `v*`.
