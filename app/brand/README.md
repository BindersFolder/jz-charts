# JZ Charts — brand and application assets

Use these files as-is. Do not redraw, recolour, stretch or re-export the logo; every size an application needs is already here. All logo text is outlined, so no font has to be installed to display it.

JZ Charts is part of the JZ family (JZ Terminal, AskJ). The JZ monogram plus the word "Charts" reads as "JZ Charts". The app icon is the JZ monogram followed by three rising candlesticks.

## Which file to use

| Need | File |
|---|---|
| macOS app bundle icon | `app-icon/macos/JZCharts.icns` (source PNGs in `AppIcon.iconset/`; to rebuild on a Mac: `iconutil -c icns AppIcon.iconset`) |
| Windows executable / installer icon | `app-icon/windows/JZCharts.ico` (16, 24, 32, 48, 64, 128, 256) |
| Linux desktop icon | `app-icon/linux/hicolor/<size>/apps/jz-charts.png`, plus `scalable/apps/jz-charts.svg` |
| Tauri project | copy `app-icon/tauri/icons/` over `src-tauri/icons/` |
| Any other toolkit (egui, iced, winit, GTK, Qt) | `app-icon/png/icon-<size>.png`; window icon: `icon-256.png` |
| Browser favicon | `web/favicon.ico`, `web/favicon.svg`, `web/favicon-16x16.png`, `web/favicon-32x32.png` |
| iOS home screen | `web/apple-touch-icon.png` (180, opaque) |
| PWA / Android | `web/site.webmanifest` with `icon-192.png`, `icon-512.png` and the two `icon-maskable-*` files |
| Link preview / README banner | `web/og-image.png` (1200 × 630) |
| macOS menu bar | `tray/macos/trayTemplate.png` and `@2x` (template image: black + alpha, the system tints it) |
| Windows / Linux tray | `tray/png/tray-white-<size>.png` on dark trays, `tray-black-<size>.png` on light, `tray-color-<size>.png` for a full-colour tray |
| Logo inside the app (title bar, about box, splash) | `logos/svg/JZ_Charts_Logo_Horizontal_OnDark.svg` or `_OnLight.svg` |
| Compact logo where the wordmark does not fit | `logos/svg/JZ_Charts_Mark_OnDark.svg` or `_OnLight.svg` |
| One-colour contexts (print, watermark, disabled state) | `logos/svg/JZ_Charts_Mark_White.svg`, `JZ_Charts_Mark_Black.svg` |
| Hero / marketing on dark only | the `_Glow` versions |

Every SVG in `logos/svg/` has a matching transparent PNG in `logos/png/`.

## Rules

- `_OnDark` files have white parts and belong on dark backgrounds. `_OnLight` files swap white for navy and use a deeper teal. `_Glow` files are for dark backgrounds only.
- At 32 px and below the icon switches to a simplified drawing (JZ plus one candle). The `.icns`, `.ico`, favicon and PNG ramp already do this; do not downscale the large icon yourself.
- The macOS icon has a padded tile with a soft shadow (824 px tile on a 1024 px canvas). The Windows, Linux and web icons are full-bleed rounded tiles with transparent corners. The maskable and apple-touch icons are full-bleed squares.
- Keep clear space around a logo equal to the height of the bottom bar of the Z.
- `JZ_Charts_App_Icon_Navy*` is an alternate tile colour. Black is the default for JZ Charts; navy is the JZ Terminal default.
- `*_Labeled` icons carry the caption "JZ CHARTS" and are for large uses only (store listing, README). Never use them below 128 px.

## Colours and type

See `brand-tokens.json`. Orange `#F5821F`, teal `#2FC6D9` (teal `#0E9FB5` on light), ink white or navy `#0E1B2E`, ground navy `#0B1626` or black `#05070B`. Brand typeface is Outfit; UI monospace is JetBrains Mono. Both are open source (SIL OFL 1.1).

## Placeholder to confirm

The tagline in the horizontal logo, "Rust-native charting", is a placeholder chosen by the designer. Replace or remove it by asking for a re-export; do not edit the outlined SVG text by hand.
