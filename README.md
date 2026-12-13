<div align="center">

<a href="https://github.com/raphael0002/Piko/releases/latest"><img src=".github/assets/banner.png" alt="Piko: the notch, dock and menu bar Windows never had. Native Rust, 3.8 MB, no telemetry, Windows 10 and 11." width="100%"></a>

<br>

[Download](https://github.com/raphael0002/Piko/releases/latest/download/piko.exe) &nbsp;|&nbsp; [Android companion](https://github.com/raphael0002/Piko/releases/latest/download/piko-companion.apk) &nbsp;|&nbsp; [Features](#features) &nbsp;|&nbsp; [Install](#install) &nbsp;|&nbsp; [Privacy](#privacy--security) &nbsp;|&nbsp; [Build from source](#build-from-source)

<br>

**A Dynamic Island, a dock and a menu bar for Windows, in one 3.8 MB exe.**<br>
Native Rust drawn with Direct2D on the Windows visual layer. No webview, no Electron, no account, no telemetry.

[![Latest release](https://img.shields.io/github/v/release/raphael0002/Piko?style=flat-square&color=4F6BFF&label=release)](https://github.com/raphael0002/Piko/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/raphael0002/Piko/total?style=flat-square&color=4F6BFF)](https://github.com/raphael0002/Piko/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/raphael0002/Piko/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/raphael0002/Piko/actions/workflows/ci.yml)
[![Windows 10 · 11](https://img.shields.io/badge/Windows-10%20%C2%B7%2011-0078D4?style=flat-square&logo=windows11&logoColor=white)](#install)
[![Rust](https://img.shields.io/badge/Rust-native-B7410E?style=flat-square&logo=rust&logoColor=white)](#build-from-source)
[![License: MIT](https://img.shields.io/badge/license-MIT-555?style=flat-square)](LICENSE)

<br>

<img src=".github/assets/demo.webp" alt="A screen recording of Piko: the menu bar across the top and the dock at the bottom while the notch opens on the song playing, every module, the calendar and tasks; then the clock calendar and Control Center open from the menu bar, and the light theme" width="100%">

<sub>The notch, the menu bar and the dock, exactly as Piko runs.</sub>

</div>

## What is Piko?

**Piko** puts three quiet surfaces on your desktop and keeps them out of the way until they matter:

- **The notch** sits at the top of the screen like a Dynamic Island. It shows what is happening now (the song, the next call, a timer, a file arriving from your phone) and opens into 22 modules when you hover it.
- **The dock** replaces the taskbar with a magnifying shelf of apps, live window previews and a downloads stack, and hands the taskbar back when you turn it off.
- **The menu bar** runs across the top with the app in front, your tray apps, Control Center and a clock that opens today's calendar.

One theme styles all three, and everything stays on your PC: sharing runs over your own network, keys are encrypted for your Windows account and updates are signed.

## Try Piko

Download **[piko.exe](https://github.com/raphael0002/Piko/releases/latest/download/piko.exe)**, run it and choose **Install**. No administrator prompt. Or from PowerShell:

```powershell
irm https://github.com/raphael0002/Piko/releases/latest/download/piko.exe -OutFile "$env:TEMP\piko.exe"; & "$env:TEMP\piko.exe"
```

<p>
<a href="https://github.com/raphael0002/Piko/releases/latest/download/piko.exe"><img src="https://img.shields.io/badge/Download_for_Windows-piko.exe-4F6BFF?style=for-the-badge&logo=windows11&logoColor=white" alt="Download for Windows" height="40"></a>
&nbsp;
<a href="https://github.com/raphael0002/Piko/releases/latest/download/piko-companion.apk"><img src="https://img.shields.io/badge/Android_companion-.apk-3DDC84?style=for-the-badge&logo=android&logoColor=white" alt="Download the Android companion" height="40"></a>
</p>

## How it fits together

Piko listens to what Windows, your apps and your phone already report, and draws it in the notch, the dock and the menu bar. There is nothing to sign in to and no service in between.

<img src=".github/assets/diagram.png" alt="Sources on the top row (media players, calendars, your phone, AI providers and Windows itself) flow into Piko in the middle, which draws the notch, the dock, the menu bar, the shelf and themes on the bottom row" width="100%">

## The modules

<table>
<tr>
<td width="50%" valign="top"><img src="site/assets/media/m-music.webp" alt="The notch open on the song playing, with art-tinted controls" width="100%"><br><b>Music and lyrics</b><br><sub>Any player in one place, an art-tinted scrubber and synced lyrics that roll through the closed notch.</sub></td>
<td width="50%" valign="top"><img src="site/assets/media/m-calendar.webp" alt="The calendar module: a month view beside today's events with Join buttons" width="100%"><br><b>Calendar and meetings</b><br><sub>A month with the day's agenda and Join buttons for Meet, Zoom, Teams and Webex.</sub></td>
</tr>
<tr>
<td width="50%" valign="top"><img src="site/assets/media/m-share.webp" alt="The share module with Quick Share, LocalSend, Android link and the phone browser" width="100%"><br><b>Your phone</b><br><sub>Quick Share from any Android, the Piko Companion app, LocalSend and iPhone Shortcuts.</sub></td>
<td width="50%" valign="top"><img src="site/assets/media/m-tasks.webp" alt="The tasks module with three reminders and one done" width="100%"><br><b>Tasks</b><br><sub>Type "Call Sam @ 18:30" or "tea in 20m" and the notch reminds you.</sub></td>
</tr>
<tr>
<td width="50%" valign="top"><img src="site/assets/media/m-monitor.webp" alt="The system module: CPU, GPU, memory, network, disk and power" width="100%"><br><b>System</b><br><sub>CPU, GPU, memory, network, disk and power, read only while you look.</sub></td>
<td width="50%" valign="top"><img src="site/assets/media/m-control.webp" alt="The control module: Wi-Fi, Bluetooth, microphone, display and sound" width="100%"><br><b>Control</b><br><sub>Wi-Fi, Bluetooth, the microphone and brightness without opening Settings.</sub></td>
</tr>
</table>

<p align="center"><img src="site/assets/media/modules.webp" alt="All 22 modules in the notch: media, calendar, shelf, focus, clipboard, tasks, launcher, control, notifications, share, monitor, downloads, screenshots, meetings, notes, developer, workspaces, AI, gaming, packages, widgets and settings" width="100%"></p>

## Why Piko

<table>
<tr>
<td width="33%" valign="top">

### Light as air
Piko sleeps in the Windows message queue until something actually changes. No polling loops, no browser engine, no runtime to download.

</td>
<td width="33%" valign="top">

### Feels native
Springs, not keyframes. Mica and acrylic where Windows offers them, crisp per-monitor DPI, light and dark themes and keyboard control in every menu.

</td>
<td width="33%" valign="top">

### Private by design
Everything stays on this PC. Sharing runs on your own network with pinned certificates. API keys are encrypted for your Windows account. Updates are signed.

</td>
</tr>
</table>

## Performance

Measured on the release build (`piko.exe` 1.0.0) on Windows 11, after start-up settled, with the dock and the menu bar on.

| | |
|---|---|
| **CPU at idle** | **≈ 0.05 % of one core**: 16 ms of CPU time in 30 seconds, all threads combined |
| **Memory at idle** | **≈ 22 MB** working set, plus a 12 MB watchdog process that uses no CPU |
| **Download** | **3.8 MB**, one self-contained exe. Android companion: 2.8 MB |
| **Frames** | Drawn only while something moves or changes |
| **Install** | Per user, no administrator prompt, uninstall from Settings → Apps |

How it stays this small:

- **Event-driven.** Running apps come from the shell hook; volume, network, battery and the keyboard layout from Windows' own change notifications. The menu bar's clock ticks once a minute.
- **GPU composition.** Every surface is a Direct2D drawing on a Windows.UI.Composition visual, so moving and fading is the compositor's work, not the CPU's.
- **Lazy.** Panels and lists load when they open. System stats are read only while you look at them.
- **Safe by default.** A watchdog process puts the Windows taskbar back if Piko ever stops, so the dock never leaves you stranded.

<details>
<summary>Measure it yourself</summary>

```powershell
# CPU time and memory of every Piko process over 60 seconds
$a = Get-Process piko | % { [pscustomobject]@{ Id = $_.Id; Cpu = $_.TotalProcessorTime.TotalMilliseconds } }
Start-Sleep 60
Get-Process piko | % { $p = $_; $b = $a | ? Id -eq $p.Id
  "{0}: {1:N0} ms CPU in 60 s, {2:N1} MB working set" -f $p.Id, ($p.TotalProcessorTime.TotalMilliseconds - $b.Cpu), ($p.WorkingSet64 / 1MB) }
```

To see what wakes the UI thread, start Piko with `PIKO_TRACE=1`. It writes a 10-second message histogram to `%TEMP%\piko-msgs.txt`.

</details>

## A look inside

<table>
<tr>
<td width="50%" align="center" valign="top">
<img src=".github/assets/setup-install.png" alt="The setup window: Install Piko, with a switch to start Piko at sign-in" width="100%"><br>
<sub><b>Setup</b>: installs per user in one click, in Piko's own look</sub>
</td>
<td width="50%" align="center" valign="top">
<img src=".github/assets/menu.png" alt="Piko's dock menu for Visual Studio Code: open windows, a recent folder, new window, keep in dock, end task" width="78%"><br>
<sub><b>Menus</b>: windows, recents and actions, keyboard friendly</sub>
</td>
</tr>
<tr>
<td width="50%" align="center" valign="top">
<img src=".github/assets/panel.png" alt="The Control Center panel: Wi-Fi, Bluetooth, dark mode, keep awake, microphone, snip, display and sound sliders" width="78%"><br>
<sub><b>Control Center</b>: Wi-Fi, Bluetooth, toggles and sliders from the menu bar</sub>
</td>
<td width="50%" align="center" valign="top">
<img src=".github/assets/setup-uninstall.png" alt="The uninstall question with a red Uninstall button and an option to delete settings" width="100%"><br>
<sub><b>Clean exit</b>: uninstall puts everything back, your data too if you ask</sub>
</td>
</tr>
</table>


## Features

<p align="center"><img src="site/assets/media/desk-dark.webp" alt="A Windows desktop with Piko: the menu bar across the top, the notch in its middle showing the next meeting, and the dock at the bottom" width="100%"></p>

### The notch

Hover it to open, move away and it closes; **Ctrl + Alt + N** pins it open. Running things (a transfer, a timer, music, a download) stay in the closed notch as **live activities**: the main one in the notch, up to two more as bubbles beside it. The attached notch stays black like hardware; the floating style is frosted glass.

| | |
|---|---|
| **Media** | Any player: Spotify, Apple Music, browsers. Art-tinted scrubber, play/pause/skip, switch between apps playing at once |
| **Synced lyrics** | Split view with blur-by-distance; the sung line also rolls through the *closed* notch. Click a line to seek (LRCLIB) |
| **Peeks** | Volume and brightness (can replace the Windows flyout), Caps Lock, keyboard language, charging, low battery, Wi-Fi, output device, camera and mic in use |
| **Shelf** | Drop files on the notch, drag them back out. Scrolls sideways with the wheel, a two-finger swipe or ← → |
| **Clipboard** | History in memory only (skips password managers): search, pin, links filter; click to copy or drag into a chat |
| **Calendar & meetings** | A month with the day's agenda, reminders and Join buttons for Meet, Zoom, Teams and Webex (paste a private iCal link) |
| **Notifications** | Grouped by app, with a short pill when a message arrives |
| **Focus** | Pomodoro, countdown timer and a stopwatch with laps, each a live activity |
| **AI & Ask bar** | **Ctrl + Alt + Space**: summarize, rewrite, explain or translate what you copied with your own **Gemini, ChatGPT or Claude** key. Quick math (`12*4=`) and currency (`100usd to eur=`, ECB rates) |
| **Smart OCR** | **Ctrl + Alt + T**: drag over anything on screen and the text is copied. Offline, with Windows' own OCR |
| **More modules** | Notes, to-do with natural times ("tea in 20m"), launcher, system monitor, downloads, screenshots, dev servers, workspaces, game mode, WinGet packages, widgets |
| **Resting companion** | When nothing's going on, a little face morphs between two dozen expressions and reacts to your PC: surprised when you copy, heart eyes on the charger, sleepy late at night |

### The dock

A glass shelf of app icons at the bottom, left or right edge, magnifying under the pointer.

- Running apps, window previews on hover, attention bounce, a downloads stack and recent apps
- Minimize with **genie** or **scale** into tiles that carry a live thumbnail
- Auto-hide: never, when maximized, when covered, or always. Rest the pointer anywhere along the edge and it comes out, over full-screen apps too
- One dock per display or one that follows you; icon size per display
- Hot corners with an on-screen hint
- Replaces the Windows taskbar, and gives it back when you turn the dock off

### The menu bar

A slim bar across the top, the height of the closed notch so the two read as one piece.

- Start and the name of the app in front, with its menu
- Clock, Control Center, battery, volume, network, Bluetooth, keyboard language, search and Task View
- Now playing, microphone and camera dots, CPU and memory, notifications, and the tray icons behind one button
- Steps aside behind maximized windows (Smart) and for full-screen apps and video; rest the pointer at the top edge and it comes back

### One theme for everything

Settings → Appearance styles the dock, the menu bar and every menu and panel at once: 11 built-in themes (Glass is the default), light, dark or automatic, and *Reduce transparency*. Custom themes are JSON files in `%APPDATA%\Piko\themes\`.

### Your phone

All optional, all on your own network, no account and no cloud.

| | |
|---|---|
| **Quick Share** (Android, no app) | Piko shows up in any Android phone's own share sheet. The notch shows who, what and a 4-digit code; check it matches, then *Accept*. Send back from the shelf, by dragging onto the notch, or from Explorer → Send to → *Quick Share (Piko)* |
| **Piko Companion** (Android app) | Pair by QR in one step (the code carries the PC's certificate fingerprint and a one-time key). Clipboard both ways, files and photos with progress, screenshots, phone notifications in the notch, searchable history |
| **Nearby sharing** (with [LocalSend](https://localsend.org)) | AirDrop-style both ways with Android and iPhone; every connection is encrypted and identified by its certificate |
| **Android link** (with [KDE Connect](https://kdeconnect.kde.org)) | Universal-Clipboard style copy and paste, notifications and files; the phone is pinned to its certificate after pairing |
| **Phone in the browser** (no app, iPhone or Android) | Scan a QR on the shelf and the phone gets an app-like page: live clipboard and shelf, send text, files, photos or the camera, ping the PC, searchable history kept on the phone. Add it to the home screen to open it full screen |
| **iPhone folder** (no app) | Files → Connect to Server → `smb://(your PC's address)`, name `PikoShare`. A hidden local account reaches only this share, with SMB encryption required. Setting it up asks for administrator once; *Remove* undoes it |
| **iPhone Shortcuts** (no app) | Put Piko in the iPhone's share sheet, on Back Tap or the Action Button. See [iPhone Shortcuts](#iphone-shortcuts) |

Files land in `Downloads\Piko` and on the shelf, text lands on the clipboard. Links are never opened for you.

## Install

### Windows

1. Download **[piko.exe](https://github.com/raphael0002/Piko/releases/latest/download/piko.exe)**.
2. Run it and choose **Install**. It goes to `%LOCALAPPDATA%\Programs\Piko` with a Start menu shortcut and an entry in Settings → Apps. No administrator prompt.
3. Prefer portable? Choose **Run without installing**; Settings → About can install it later.

Piko checks for updates once a day (Settings → About). It installs one only when you press *Install*, and only if the download matches both the published SHA-256 and the release's **Ed25519 signature**.

> [!NOTE]
> The exe isn't code-signed with a commercial certificate yet, so SmartScreen may say *Windows protected your PC* the first time. Choose **More info → Run anyway**, or verify the download first (below).

### Android companion

Download **[piko-companion.apk](https://github.com/raphael0002/Piko/releases/latest/download/piko-companion.apk)** on the phone and open it (allow installs from your browser when asked). Then in Piko: Settings → Phone & sharing → *Pair a phone*, and scan the code.

### Verify a download

Every release lists `SHA256SUMS.txt` and carries a GitHub build attestation proving the files were built by this repository's release workflow from the tagged commit:

```powershell
# Compare with the line in SHA256SUMS.txt
Get-FileHash .\piko.exe -Algorithm SHA256

# Or check the build provenance with the GitHub CLI
gh attestation verify .\piko.exe --repo raphael0002/Piko
```

## Privacy & security

- **No telemetry, no accounts.** Piko goes online only for what you turn on: the update check, lyrics (LRCLIB), currency rates (ECB), your calendar link, and the AI provider you add a key for (it names the provider before sending).
- **Local sharing is pinned.** Companion, LocalSend and KDE Connect peers are identified by certificate fingerprint; Quick Share asks every time and shows a code to compare.
- **Secrets stay encrypted** with Windows DPAPI for your account. Clipboard history lives in memory and skips password managers.
- **Signed updates.** The updater refuses any file whose Ed25519 signature doesn't match the key built into Piko.
- **Supply chain.** CI pins every GitHub Action to a commit and runs `cargo audit`; releases carry build provenance.

## iPhone Shortcuts

Turn on *Share with your phone* in Settings → Phone & sharing, then press *Copy* next to *iPhone Shortcuts*. It copies the address (for example `http://192.168.1.12:47800`) and the key. Send both to the iPhone. In each Shortcut, *Get Contents of URL* gets a header named `X-Key` with the key. The phone must be on the same Wi-Fi. *Reset pairing* changes the key, which stops every Shortcut and browser until you update them.

| Shortcut | Actions |
| --- | --- |
| **Send to PC** (turn on *Show in Share Sheet*: images, files, URLs, text) | For each item in *Shortcut Input*: *Get Contents of URL* `ADDRESS/api/file?name=` + the item's *Name* (its full name with extension), method POST, request body *File* = the item. For text or a link: `ADDRESS/api/text`, method POST, body *File* = the text. |
| **Send Clipboard** | *Get Clipboard* → *Get Contents of URL* `ADDRESS/api/text`, POST, body *File* = Clipboard. It lands on the PC clipboard. |
| **Get PC Clipboard** | *Get Contents of URL* `ADDRESS/api/clipboard` (GET) → *Copy to Clipboard*. Needs *Clipboard history* on in Piko. Passwords copied from password managers are never offered. |
| **Get Files from PC** | *Get Contents of URL* `ADDRESS/api/latest` (GET) → *Save File*. The newest shelf file, under its own name. |

Shortcuts can run from widgets, Siri, Back Tap (Settings → Accessibility → Touch → Back Tap) or the Action Button. The connection stays on your network. It isn't encrypted, so use it on networks you trust, as with the browser sharing it builds on.

## Build from source

### Windows app

Install Rust (MSVC toolchain) and Visual Studio Build Tools with the *Desktop development with C++* workload and a Windows SDK. Then:

```powershell
cargo build --release --locked
.\target\release\piko.exe
cargo test --locked
```

A build started from the source tree runs as it is; a copy started anywhere else offers to install itself.

### Android companion

Install JDK 17 and Android SDK Platform 37, and set `ANDROID_HOME` (or open `companion/android` in Android Studio once). Then:

```powershell
cd companion\android
.\gradlew.bat :app:assembleRelease
```

The APK is written to `app/build/outputs/apk/release/app-release.apk`. Without signing variables it uses the debug key, for local installs. To sign with your own key, set `PIKO_KEYSTORE`, `PIKO_KEYSTORE_PASSWORD`, `PIKO_KEY_ALIAS` and `PIKO_KEY_PASSWORD`.

## Releasing

Releases are built, signed and published by [`.github/workflows/release.yml`](.github/workflows/release.yml) when a version tag is pushed:

```powershell
# Set the new version in Cargo.toml first: the workflow refuses a tag that doesn't match it
git tag v1.0.1
git push origin v1.0.1
```

The workflow tests and builds both apps, signs the APK and the update, writes `SHA256SUMS.txt`, attests build provenance and publishes the release with generated notes. A tag with a suffix (`v1.1.0-beta.1`) becomes a pre-release.

It needs these repository secrets (Settings → Secrets and variables → Actions):

| Secret | What it holds |
|---|---|
| `PIKO_UPDATE_KEY` | The Ed25519 private key (PEM) whose public half is built into Piko. Signs each release's exe for the in-app updater |
| `ANDROID_KEYSTORE_BASE64` | The release keystore, base64-encoded |
| `ANDROID_KEYSTORE_PASSWORD` | Its store password |
| `ANDROID_KEY_ALIAS` | The key's alias |
| `ANDROID_KEY_PASSWORD` | The key's password |

> [!IMPORTANT]
> Keep offline backups of the update key and the keystore. Without the update key, installed copies can't be updated; without the keystore, Android can't update the companion in place.

## Contributing

Bug reports and pull requests are welcome. Before a pull request, run `cargo test --locked` and describe how you checked the change on a real desktop. Please report security problems privately through the repository's Security tab rather than in a public issue.

## License

Piko is released under the [MIT License](LICENSE), Copyright (c) 2026 raphael0002. LICENSE also carries the notice for the dock code adapted from [Muelle](https://github.com/crafter-station/Muelle) (MIT). The Rust crates' notices are built into release builds and show under Settings ▸ About ▸ Open-source licences.

Quick Share follows the protocol definitions Google publishes in Chromium and [google/nearby](https://github.com/google/nearby), with notes from [NearDrop](https://github.com/grishka/NearDrop); the implementation is Piko's own.
