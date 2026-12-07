# Uptimer brand

The mascot is a chunky rounded arrow with a navy outline. **Up** and **recovered** are mint and point up. **Down** is coral, points down, and has coral arms. The wordmark is the lowercase **uptimer** traced from `source/logo-primary.jpg`: lighter monoline rounded strokes, with a mint dot on the i. It is not set in a font file.

SVGs are self-contained outlines (nothing to install, nothing loaded from the network). PNGs are rasterised from those SVGs.

The closest real faces, compared by setting “uptimer” and looking at **t**, **m**, **e**, **r**, and the stroke, are **Quicksand Bold** and **Varela Round**. Quicksand Bold matches the monoline construction best: even stroke, a t with a curved tail, twin arches on the m, and a simple r. Its e is a little more closed than the trace, and the stroke is a touch lighter. Varela Round is the same kind of single-weight rounded sans, also monoline, with a shorter t and a slightly lighter stroke. Neither is a substitute for the traced mark. Nunito Bold can overlap the silhouette because the weight is similar, but the stroke swells at the joins, so it is not this wordmark.

## Palette

| Name | Hex | Where it shows up |
| --- | --- | --- |
| Navy | `#0B2150` | Outlines, pupils, wordmark on light, navy app icon |
| Mint | `#5FE3B0` | Accent. The dot on the i |
| Mint fill | `#8EE6C9` | Mascot body, mint app icon field |
| Coral | `#FF6B5E` | Down state, the heartbeat on the hero |
| White | `#FFFFFF` | Eyes, teeth, highlights, wordmark on navy, sticker edge |

## Which file to use

Paths are under `svg/` and `png/`. The same name exists in both. PNGs of the mascots and logos are exported at 1× (`name.png`) and 2× (`name@2x.png`). App icons are a single 1024×1024 PNG.

### App icon

- `app-icon-navy` — default. Mint face on navy, 1024×1024.
- `app-icon-mint` — alternate. Navy face on mint, 1024×1024.

Corners are transparent so the rounded square reads on any backdrop. The face is centered for a square or a platform mask.

### Wordmark

- `wordmark` — navy letters, mint dot, transparent. Light backgrounds and the light header.
- `wordmark-white` — white letters, same mint dot, transparent. Dark backgrounds.

Both ship as SVG and as PNG at 1× and 2×.

### Header and lockups

- `logo-horizontal-light` — mascot, coral pulse, navy wordmark. Transparent. Use in a light header or on white.
- `logo-horizontal-dark` — the same lockup with the white wordmark on a navy field. Use when the mark needs to stand on its own on a dark slide or social image.
- `logo-primary` — mascot stacked over the wordmark. Transparent. Use for a centered lockup, an about page, or a splash.

### Status states

- `mascot-up` — happy, fist up. Operational, empty incident list.
- `mascot-down` — worried, pointing down, coral arms. An open outage.
- `mascot-recovered` — relieved, wiping a brow. Back up after an incident.
- `mascot-hero` — the fist-pump pose plus the coral pulse. Marketing hero and the primary logo.

### Dark backgrounds

Use the `-sticker` cut of a mascot (`mascot-up-sticker`, `mascot-down-sticker`, `mascot-recovered-sticker`, `mascot-hero-sticker`). Each one has a white edge so the navy outline does not disappear into a dark page. The status mockups use these on the dark theme.

## Gallery

### Mascots

<img alt="Up" src="png/mascot-up.png" width="180"> <img alt="Down" src="png/mascot-down.png" width="160"> <img alt="Recovered" src="png/mascot-recovered.png" width="180"> <img alt="Hero" src="png/mascot-hero.png" width="240">

### Stickers

White edge, for dark UI.

<img alt="Up sticker" src="png/mascot-up-sticker.png" width="180"> <img alt="Down sticker" src="png/mascot-down-sticker.png" width="160"> <img alt="Recovered sticker" src="png/mascot-recovered-sticker.png" width="180"> <img alt="Hero sticker" src="png/mascot-hero-sticker.png" width="240">

### Wordmark

<img alt="Wordmark" src="png/wordmark.png" width="420">

<img alt="Wordmark, white" src="png/wordmark-white.png" width="420">

The white wordmark is transparent, so it disappears on a white page. It is the wordmark inside `logo-horizontal-dark`.

### Lockups

<img alt="Primary logo" src="png/logo-primary.png" width="360">

<img alt="Horizontal logo, light" src="png/logo-horizontal-light.png" width="520">

<img alt="Horizontal logo, dark" src="png/logo-horizontal-dark.png" width="520">

### App icons

<img alt="Navy app icon" src="png/app-icon-navy.png" width="180"> <img alt="Mint app icon" src="png/app-icon-mint.png" width="180">

## Source and mockups

`source/` holds the generated JPGs these vectors were traced from (`logo-primary.jpg`, `mascot-states.jpg`, `mascot-down-v2.jpg`, `brand-sheet.jpg`). The down mascot is the downward pose in `mascot-down-v2.jpg`.

Status-page mockups, desktop and mobile, light and dark, are in [`docs/mockups/`](../docs/mockups/). `docs/mockups/src/build.py` writes the HTML and `render.py` screenshots it with Chrome (`CHROME_PATH`, or `google-chrome` / `chromium` on `PATH`).
