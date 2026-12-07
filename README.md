# Perch

A native, event-driven Dynamic Island for Windows 10/11, written in Rust with Direct2D and the Windows visual layer. It has no webview. Hover the notch to open it. Move away and it closes. Press **Ctrl + Alt + N** to pin it open.

The tab bar holds your favourite modules (Settings → Modules); every module is one click away under **More**. Running things (a transfer, a timer, music, a download, an install) stay in the closed notch as live activities: the main one in the notch, up to two more as bubbles that split off beside it. A volume or brightness change never interrupts them. The attached notch stays black like hardware; the floating style is frosted glass.

## Features

| | |
|---|---|
| **Media** | Any player: Spotify, Apple Music, browsers. Art-tinted scrubber, play/pause/skip, play ⇄ pause morph; switch between apps playing at once |
| **Synced lyrics** | Split view with Apple-Music-style blur-by-distance. The sung line also rolls through the *collapsed* notch (Settings → Music → *Preview lyrics* shows it without music). Click a line to seek (LRCLIB) |
| **Peeks** | Volume and brightness (can replace the Windows flyout), Caps Lock, keyboard language, charging (animated fill), low battery, Wi-Fi, output device, new track, camera/mic in use |
| **Calendar & Notifications** | A month with the picked day's agenda and Join buttons; notifications grouped by app (open, dismiss, clear) with a short pill when a message arrives |
| **Shelf** | Drop files on the notch, drag them back out. Every file stays reachable: the shelf scrolls sideways (wheel, two-finger swipe, ← →), one row then two |
| **Clipboard** | History in memory only (skips password managers): search, pin, links filter; click to copy or drag into a chat |
| **Focus** | Pomodoro rounds, a countdown timer and a stopwatch with laps, each a live activity in the pill |
| **Notes** | Quick local notes that save as you type |
| **Launcher** | Every app (desktop and Store) with ranked search, pins and frequent apps |
| **Monitor** | CPU, GPU, memory, disk, network and power with live sparklines, read only while you look; optional high-CPU alert |
| **Downloads & Screenshots** | Downloads in progress (speed) and finished, screenshots with copy / keep / delete, and a peek when either arrives |
| **Meetings** | The current or next call with Join and time left, the system microphone switch, and which app uses the camera or mic |
| **Developer** | Local dev servers with Open and Stop |
| **Workspaces** | Save the apps you have open and launch them together later |
| **Gaming** | Game mode (automatic in full screen) lets only what matters through, with live CPU/GPU numbers |
| **Packages** | WinGet updates, search and install, with confirmation |
| **Integrations** | The real status of every connection (media, notifications, calendar, phones, AI, WinGet) |
| **To-do** | Natural times ("Call Sam @ 18:30", "tea in 20m"); the notch taps you when a task is due |
| **Widgets** | Two at a time from: week, focus, world clock (searchable time zones), battery, moon phase, countdown (event picker) |
| **Resting companion** | When idle, a little face appears and morphs smoothly between 24 expressions (now with thinking, curious, smug, excited and a yawn before it dozes; it also glances toward your cursor) (glances, happy, laughing, surprised, wink, heart eyes, party stars, squint, confused, shy, sad, grumpy, dizzy, sleepy…). It reacts to your PC: copy text and it's surprised, plug in the charger and it gets heart eyes, mute and it winks "shh", tap Caps Lock twice and it giggles, low battery makes it sad, on the hour it goes "ding", Friday evenings and holidays bring party eyes, and late at night it gets sleepy. It dozes off, then waves hello when you come back |
| **Privacy dots** | Green or orange dot while an app uses the camera or microphone |
| **Phone sharing** (optional, no app) | Scan a QR code on the shelf and your phone's browser shows the shelf and clipboard live. Tap to copy or download; send text (lands on the PC clipboard) and files (saved to `Downloads\Perch`, added to the shelf) back. Local network only, paired by a private key in the QR; *Reset pairing* unpairs every phone. Add it to the home screen to open it like an app |
| **Quick Share** (optional, Android, no app) | Perch speaks Google's Quick Share protocol, so it shows up in any Android phone's own share sheet. On the phone: Share → Quick Share → "Perch (your PC)". The notch shows who, what and a 4-digit code; check it matches the phone, then *Accept*. Files land in `Downloads\Perch` and on the shelf, text and links land on the clipboard (links are never opened). On the PC: right-click a shelf file or clip → *Send with Quick Share…*, drag files onto the notch's *Send to phone* zone, or in Explorer right-click any file → Send to → *Quick Share (Perch)*; pick the phone and accept on it. Transfers run in the background as a slim live activity with speed and time left; open the notch on it to see every transfer and cancel one. Same Wi-Fi, Bluetooth on (it wakes nearby phones). Every transfer asks: there is no "always accept", because Quick Share senders can't be verified without Google's servers. On by default; Settings → Phone & sharing turns it off, hides this PC, or hides it on networks Windows calls Public |
| **iPhone folder** (optional, no app) | The iPhone's Files app connects to this PC: Files → Browse → ⋯ → Connect to Server → `smb://(your PC's address)`, name `IsletShare` and the password from Settings → Phone & sharing. Put files in *Inbox* and they land on the shelf; right-click a shelf file → *Put in iPhone folder* and it appears in *Outbox*. Setting it up asks for administrator once: it creates a hidden local account that can only reach this share (SMB encryption required) and opens File and Printer Sharing on Private networks. *Remove* undoes it |
| **iPhone Shortcuts** (optional, no app) | Four Shortcuts put Perch in the iPhone's share sheet and on Back Tap or the Action Button: send to PC, send the clipboard, get the PC clipboard, get the newest shelf file. See [iPhone Shortcuts](#iphone-shortcuts) |
| **Nearby sharing** (optional, with the free [LocalSend](https://localsend.org) app on Android or iPhone) | AirDrop-style, both ways. On the phone, share a photo, file or text to "Perch (your PC)": the notch asks *Accept / Always accept / Decline*, files land in `Downloads\Perch` and on the shelf, text lands on the clipboard. On the PC, right-click a shelf file or a clipboard item → *Send to (your phone)*. Phones find the PC by themselves on the same Wi-Fi; every connection is encrypted and identified by its certificate fingerprint. No account, no cloud. Turn on in Settings → Phone & sharing |
| **Perch Companion for Android** (`companion/android`) | Scan the QR in Settings → Phone & sharing → *Pair a phone*: it opens the app on Google Play, and after installing it pairs by itself (the code carries the PC's address, certificate fingerprint and a one-time key, so there's no prompt and no way for another device to step in). Clipboard both ways (PC → phone instantly and quietly; phone → PC automatically while the app is open, or always with the optional *Always-on clipboard*, which Perch grants over USB in one click), files and photos both ways with progress and photo previews, screenshots both ways (each side has a switch), phone notifications in the notch, a searchable history that survives restarts, drag & drop into the app. iOS-style design: large titles, grouped lists, an island that mirrors the notch |
| **Control center** (the sliders button in the header) | Wi-Fi, Bluetooth, microphone, keep-awake, brightness and volume sliders you drag, dark mode, screen snip, per-app sound mixer, and your hidden tray icons (click = the app's click, right-click = its own menu, via Windows' accessibility API) |
| **Perch's own menus** | Right-click menus drawn by Perch on Windows 11 acrylic: rounded, springy, keyboard-friendly (↑ ↓ Enter Esc) |
| **Android link** (optional, with the free [KDE Connect](https://kdeconnect.kde.org) app) | Universal-Clipboard style: copy on the PC and it's on your phone; text the phone sends lands on the PC clipboard. Phone notifications show in the notch, a ping from the phone makes the companion jump, photos and files shared to the PC land on the shelf, and right-click → *Send to* sends files or clips to the phone. Pair once from the KDE Connect app (accept in the notch); the phone is then pinned to its certificate. Turn on in Settings → Phone & sharing |
| **AI & Ask bar** (Ctrl+Alt+Space, More → AI, or right-click → Ask…) | Summarize, rewrite, explain or translate what you just copied (it names the AI before sending). Quick math with a live preview (`12*4=`), currency (`100usd to idr=`, ECB rates), and with your own key for **Gemini, ChatGPT or Claude**: answers that stream in, and Translate (Tab) side by side. Several keys? Click the AI chip to switch. Keys are encrypted for your Windows account |
| **Smart OCR** (Ctrl+Alt+T) | Drag over anything on screen; the text is copied. Offline (Windows' own OCR) |
| **Calendar** | Paste a calendar's private iCal link (Google, Outlook, iCloud): events show in Calendar and Meetings with reminders before each one, and a Join button for Meet / Zoom / Teams / Webex calls |
| **Convert** | Right-click a picture on the shelf: convert to PNG or JPEG, show in folder, remove |
| **Swipe** | Two-finger sideways swipe on the notch: change page when open, skip tracks when closed |
| **Make it yours** | Pin and order modules in the tab bar, motion (Snappy, Balanced, Expressive, Reduced), turn the clock off, floating style. Battery saver pauses decorative motion |
| **Settings app** | Native Mica window covering every option above (right-click the notch, or use the gear) |

## iPhone Shortcuts

Turn on *Share with your phone* in Settings → Phone & sharing, then press *Copy* next to *iPhone Shortcuts*. It copies the address (for example `http://192.168.1.12:47800`) and the key. Send both to the iPhone. In each Shortcut, *Get Contents of URL* gets a header named `X-Key` with the key. The phone must be on the same Wi-Fi. *Reset pairing* changes the key, which stops every Shortcut and browser until you update them.

| Shortcut | Actions |
| --- | --- |
| **Send to PC** (turn on *Show in Share Sheet*: images, files, URLs, text) | For each item in *Shortcut Input*: *Get Contents of URL* `ADDRESS/api/file?name=` + the item's *Name* (its full name with extension), method POST, request body *File* = the item. For text or a link: `ADDRESS/api/text`, method POST, body *File* = the text. |
| **Send Clipboard** | *Get Clipboard* → *Get Contents of URL* `ADDRESS/api/text`, POST, body *File* = Clipboard. It lands on the PC clipboard. |
| **Get PC Clipboard** | *Get Contents of URL* `ADDRESS/api/clipboard` (GET) → *Copy to Clipboard*. Needs *Clipboard history* on in Perch. Passwords copied from password managers are never offered. |
| **Get Files from PC** | *Get Contents of URL* `ADDRESS/api/latest` (GET) → *Save File*. The newest shelf file, under its own name. |

Shortcuts can run from widgets, Siri, Back Tap (Settings → Accessibility → Touch → Back Tap) or the Action Button. The connection stays on your network. It isn't encrypted, so use it on networks you trust, as with the browser sharing it builds on.

## Build and run

### Windows

Install Rust with the MSVC toolchain and Visual Studio Build Tools with the Desktop development with C++ workload and a Windows SDK. From the repository root, run:

```powershell
cargo build --release --locked
.\target\release\perch.exe
```

A build from the source tree runs as it is. A copy of `perch.exe` started anywhere else (a download) offers to install itself for the current user: it goes to `%LOCALAPPDATA%\Programs\Perch`, gets a Start menu shortcut and an entry in Settings → Apps to remove it, with no administrator prompt. *Run without installing* keeps it portable; Settings → About can install it later.

### Releases and updates

`scripts\release.ps1 -Notes "What changed"` builds `dist\perch.exe` and `dist\latest.json` (version, download URL, SHA-256). Attach both to a GitHub release tagged `v<version>`. Perch checks `releases/latest/download/latest.json` once a day (Settings → About → *Check for updates automatically*) and from Settings → About → *Check now*. It installs only when the user presses *Install*, and only a download whose SHA-256 matches the feed. The feed must be publicly readable: publish releases from a public repository before relying on updates.

### Android companion

Install JDK 17 and Android SDK Platform 37. Set `ANDROID_HOME` to your SDK directory or open `companion/android` in Android Studio so it creates `local.properties`. From the repository root, run:

```powershell
cd companion\android
.\gradlew.bat :app:assembleRelease
```

The APK is written to `app/build/outputs/apk/release/app-release.apk`. The default build uses a debug key for local installation. To use your upload key, set `ISLET_KEYSTORE`, `ISLET_KEYSTORE_PASSWORD`, `ISLET_KEY_ALIAS`, and `ISLET_KEY_PASSWORD` in your build environment.

## Third-party notices

Quick Share message layouts follow the protocol buffer definitions Google publishes in Chromium and [google/nearby](https://github.com/google/nearby) (Apache License 2.0). The protocol notes come from [NearDrop](https://github.com/grishka/NearDrop) (Unlicense). Perch's implementation is its own; no code from those projects is included.
