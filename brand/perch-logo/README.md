# Perch logo

Two living pills, the island and menu bar on top and the dock below, flowing into one S-curve.

## Where each file is used

| File | Used by |
|---|---|
| `03-windows-icons/perch-app-gradient.ico` | `perch.exe`, its windows, shortcuts and Settings → Apps (`build.rs`, resource 1) |
| `03-windows-icons/perch-tray-light-taskbar.ico` / `perch-tray-dark-taskbar.ico` | The notification-area icon, picked to match the taskbar's theme (resources 2 and 3) |
| `02-app-icon/png/perch-app-icon-gradient-512.png` | The setup window's mark |
| `04-web-favicon/*` | The phone sharing page: favicon, home-screen icons, web manifest |
| `01-logo/svg/perch-small-black.svg`, `03-windows-icons/perch-tray-white.svg` | The phone sharing page's header, light and dark |
| `01-logo/svg/perch-gradient.svg`, `02-app-icon/svg/perch-app-icon-gradient.svg` | README and release artwork |
| Android `ic_launcher_*`, `ic_stat_perch` | Vector copies of the same paths in `companion/android` |

## Folders

| Folder | Use it for |
|---|---|
| `01-logo/svg` | Master artwork. `gradient` is the primary version, `blue` flat Island Blue, `black` and `white` one-colour, `square` the mark padded on a square canvas for avatars |
| `01-logo/svg/*-small-*` | A heavier cut with a wider gap. Use it whenever the mark is 16–48 px |
| `01-logo/png` | Transparent PNGs, 256–2048 px |
| `02-app-icon` | App tiles (squircle) on Ink or on the brand gradient; `small` versions for 16–48 px |
| `03-windows-icons` | EXE and shortcut icons (16–256 px, each size drawn separately) and tray icons: the black mark for a light taskbar, the white one for a dark taskbar |
| `04-web-favicon` | `favicon.ico` (16/32/48), `favicon.svg`, Apple touch icon, PWA icons, `site.webmanifest` |

## Colour

| Name | HEX | RGB |
|---|---|---|
| Violet | `#7C3AED` | 124 58 237 |
| Island Blue (primary flat) | `#4F6BFF` | 79 107 255 |
| Cyan | `#22D3EE` | 34 211 238 |
| Ink | `#0B0B14` | 11 11 20 |
| Mist | `#F5F5F2` | 245 245 242 |

Brand gradient: Violet → Island Blue → Cyan at 45°, bottom-left to top-right.

## Rules

- **Minimum size:** the full mark from 24 px on screen (8 mm in print). From 16 to 48 px use the small cut.
- **Gradient:** from 64 px up. Below that use Island Blue, black or white.
- **On white:** the gradient's cyan end is light (1.8:1 against white). For small UI on white use Ink or Island Blue.
- **Reversed:** use the white mark on Ink or on photos; the gradient also works on Ink.
- **Clear space:** one bubble diameter on every side.
- **Don't** stretch, rotate, recolour or add shadows or effects, and don't put the gradient on busy or similar colours.

## Construction

Built on a 256 grid from true arcs: capsules, circles and tangent concave necks. It is symmetric under 180° rotation, and the inner neck's arc meets the pill's flat edge exactly, so there is no kink at the joint. The masters contain no text, rasters, filters or masks.
