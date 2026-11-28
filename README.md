# Islet

A native, event-driven Dynamic Island for Windows 10/11, written in Rust with Direct2D and the Windows visual layer. It has no webview. Hover the notch to open it. Move away and it closes. Press **Ctrl + Alt + N** to pin it open.

## Features

| | |
|---|---|
| **Music** | Any player: Spotify, Apple Music, browsers. Art-tinted scrubber, play/pause/skip, play ⇄ pause morph |
| **Synced lyrics** | Split view with Apple-Music-style blur-by-distance. The sung line also rolls through the *collapsed* notch (Settings → Music → *Preview lyrics* shows it without music). Click a line to seek (LRCLIB) |
| **Peeks** | Volume and brightness (can replace the Windows flyout), Caps Lock, keyboard language, charging (animated fill), low battery, Wi-Fi, output device, new track, camera/mic in use |
| **Today** | Your week plus recent Windows notifications, and a notification pill when a message arrives |
| **Shelf + Clipboard** | Drop files on the notch, drag them back out. Clipboard history (in memory only, skips password managers); click to copy or drag into a chat |
| **Focus** | Pomodoro rounds, with a breathing Live Activity in the pill |
| **Water** | Goal, glass and bottle sizes, reminders during your hours, a week chart |
| **To-do** | Natural times ("Call Sam @ 18:30", "tea in 20m"); the notch taps you when a task is due |
| **Prayer times** (optional) | Offline astronomy, 8 methods and Hanafi Asr. Sun arc, reminders, pauses music at prayer time |
| **Widgets** | Two at a time from: week, next prayer, water, focus, world clock (searchable time zones), battery, moon phase, countdown (event picker) |
| **Resting companion** | When idle, a little face appears and morphs smoothly between 19 expressions (glances, happy, laughing, surprised, wink, heart eyes, party stars, squint, confused, shy, sad, grumpy, dizzy, sleepy…). It reacts to your PC: copy text and it's surprised, plug in the charger and it gets heart eyes, mute and it winks "shh", tap Caps Lock twice and it giggles, low battery makes it sad, on the hour it goes "ding", Friday evenings and holidays bring party eyes, and late at night it gets sleepy. It dozes off, then waves hello when you come back |
| **Privacy dots** | Green or orange dot while an app uses the camera or microphone |
| **Phone sharing** (optional, no app) | Scan a QR code on the shelf and your phone's browser shows the shelf and clipboard live. Tap to copy or download; send text (lands on the PC clipboard) and files (saved to `Downloads\Islet`, added to the shelf) back. Local network only, paired by a private key in the QR; *Reset pairing* unpairs every phone. Add it to the home screen to open it like an app |
| **Nearby sharing** (optional, with the free [LocalSend](https://localsend.org) app on Android or iPhone) | AirDrop-style, both ways. On the phone, share a photo, file or text to "Islet (your PC)": the notch asks *Accept / Always accept / Decline*, files land in `Downloads\Islet` and on the shelf, text lands on the clipboard. On the PC, right-click a shelf file or a clipboard item → *Send to (your phone)*. Phones find the PC by themselves on the same Wi-Fi; every connection is encrypted and identified by its certificate fingerprint. No account, no cloud. Turn on in Settings → Phone |
| **Islet Companion for Android** (`companion/android`) | Scan the QR in Settings → Phone → *Pair an Android phone*: it opens the app on Google Play, and after installing it pairs by itself (the code carries the PC's address, certificate fingerprint and a one-time key, so there's no prompt and no way for another device to step in). Clipboard both ways (PC → phone instantly and quietly; phone → PC automatically while the app is open, or always with the optional *Always-on phone clipboard*, which Islet grants over USB in one click), files and photos both ways with progress and photo previews, screenshots both ways (each side has a switch), phone notifications in the notch, a searchable history that survives restarts, drag & drop into the app. iOS-style design: large titles, grouped lists, an island that mirrors the notch |
| **Quick panel** (the switches button in the header) | iOS Control Center for Windows: Wi-Fi, Bluetooth, microphone, keep-awake, brightness and volume sliders you drag, dark mode, screen snip, Ask, camera mirror, battery, and your hidden tray icons (click = the app's click, right-click = its own menu, via Windows' accessibility API) |
| **Islet's own menus** | Right-click menus drawn by Islet on Windows 11 acrylic: rounded, springy, keyboard-friendly (↑ ↓ Enter Esc) |
| **Android link** (optional, with the free [KDE Connect](https://kdeconnect.kde.org) app) | Universal-Clipboard style: copy on the PC and it's on your phone; text the phone sends lands on the PC clipboard. Phone notifications show in the notch, a ping from the phone makes the companion jump, photos and files shared to the PC land on the shelf, and right-click → *Send to* sends files or clips to the phone. Pair once from the KDE Connect app (accept in the notch); the phone is then pinned to its certificate. Turn on in Settings → Phone |
| **Ask bar** (Ctrl+Alt+Space, the sparkle button, or right-click → Ask…) | Quick math with a live preview (`12*4=`), currency (`100usd to idr=`, ECB rates), and with your own key for **Gemini, ChatGPT or Claude**: answers that stream in, and Translate (Tab) side by side. Several keys? Click the AI chip to switch. Keys are encrypted for your Windows account |
| **Smart OCR** (Ctrl+Alt+T) | Drag over anything on screen; the text is copied. Offline (Windows' own OCR) |
| **Weather** | A widget with the date, temperature, high/low and a glow in the colour of the sky (MET Norway) |
| **Calendar** | Paste a calendar's private iCal link (Google, Outlook, iCloud): events show in To-do with reminders before each one, and a Join button for Meet / Zoom / Teams / Webex calls |
| **Camera mirror** | Camera button in the notch header: a quick mirrored look at yourself. The camera runs only while the mirror is open (shared with any video call) |
| **Convert** | Right-click a picture on the shelf: convert to PNG or JPEG, show in folder, remove |
| **Swipe** | Two-finger sideways swipe on the notch: change page when open, skip tracks when closed |
| **Make it yours** | Reorder or hide pages, turn the clock off, floating style |
| **Settings app** | Native Mica window covering every option above (right-click the notch, or use the gear) |

## Build and run

### Windows

Install Rust with the MSVC toolchain and Visual Studio Build Tools with the Desktop development with C++ workload and a Windows SDK. From the repository root, run:

```powershell
cargo build --release --locked
.\target\release\islet.exe
```

### Android companion

Install JDK 17 and Android SDK Platform 37. Set `ANDROID_HOME` to your SDK directory or open `companion/android` in Android Studio so it creates `local.properties`. From the repository root, run:

```powershell
cd companion\android
.\gradlew.bat :app:assembleRelease
```

The APK is written to `app/build/outputs/apk/release/app-release.apk`. The default build uses a debug key for local installation. To use your upload key, set `ISLET_KEYSTORE`, `ISLET_KEYSTORE_PASSWORD`, `ISLET_KEY_ALIAS`, and `ISLET_KEY_PASSWORD` in your build environment.
