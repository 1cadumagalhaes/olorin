# Olorin Brand Guidelines

Olorin is a durable, repository-aware execution ledger for coding agents. It records facts—work items, task and stage DAGs, claims, attempts, reviews, and findings—validates state transitions, and reports state as JSON. It never runs agents.

The name comes from Quenya *Olórin*, Gandalf's name in Valinor: the Maia of wisdom and counsel who keeps watch and remembers rather than doing the work himself. The visual identity reflects that role: **quiet, archival, cool, and exact**.

---

## Mark Concept

The mark is built from three pure strokes on a `24 × 24` grid (`stroke-width="2.35"`, rounded caps and joins, zero fills):

- **Split architectural frame (`O`)**: two opposing rounded-corner brackets form an open ledger vessel and the initial *O* of Olorin. The diagonal openings signal an append-only, inspectable record rather than an opaque black box.
- **Discrete monotonic step**: a single orthogonal state-transition edge rises cleanly through the center of the frame, representing validated, deterministic state progression.

It avoids literal clichés (no owls, eyes, shields, or infinity loops) and stays legible down to `16 × 16 px`.

---

## Asset Inventory

All assets live under `docs/assets/brand/`, use pure self-contained SVG (no `<text>`, external fonts, rasters, scripts, filters, or gradients), carry `role="img"` and `aria-label`, and stay well under `12 KB`.

| File | Purpose | ViewBox | Size | Surface |
| :--- | :--- | :--- | ---: | :--- |
| [`olorin-mark.svg`](./olorin-mark.svg) | Primary two-tone glyph — the repo avatar and favicon | `0 0 24 24` | 541 B | Light (`#FFFFFF`, `#F6F8FA`) |
| [`olorin-mark-inverse.svg`](./olorin-mark-inverse.svg) | Inverse two-tone glyph | `0 0 24 24` | 541 B | Dark (`#0D1117`, `#0F172A`) |
| [`olorin-mark-accent.svg`](./olorin-mark-accent.svg) | Accent-led glyph (Starlight frame, Mist step) | `0 0 24 24` | 541 B | Dark surfaces |
| [`olorin-mark-mono.svg`](./olorin-mark-mono.svg) | Single-color glyph using `stroke="currentColor"` | `0 0 24 24` | 556 B | Any (inherits CSS `color`; black standalone) |
| [`olorin-tile.svg`](./olorin-tile.svg) | Rounded-square icon tile (`#1E5B88` fill, `#F1F5F9` mark) | `0 0 24 24` | 644 B | Favicons, repo/org avatars, app tiles |
| [`olorin-wordmark.svg`](./olorin-wordmark.svg) | **README hero**: `Olorin` in JetBrains Mono 500 + rule + Tengwar, no mark | `~150 × 51` | 5.4 KB | Light surfaces |
| [`olorin-wordmark-inverse.svg`](./olorin-wordmark-inverse.svg) | Same, inverse | `~150 × 51` | 5.4 KB | Dark surfaces |
| [`olorin-lockup-jbm.svg`](./olorin-lockup-jbm.svg) | Stacked lockup: the same wordmark with the mark above — social preview | `0 0 155.68 99` | 5.8 KB | Light surfaces |
| [`olorin-lockup-gsf-inverse.svg`](./olorin-lockup-gsf-inverse.svg) | Same, inverse | `0 0 156.41 99` | 6.0 KB | Dark surfaces |
| [`olorin-lockup-gsf.svg`](./olorin-lockup-gsf.svg) | Alternative wordmark in Google Sans Flex 600, same layout | `0 0 156.41 99` | 6.0 KB | Light surfaces |
| [`olorin-lockup-jbm-inverse.svg`](./olorin-lockup-jbm-inverse.svg) | Primary lockup, inverse | `0 0 155.68 99` | 5.8 KB | Dark surfaces |
| [`olorin-lockup.svg`](./olorin-lockup.svg) | Inline single-line lockup, same JetBrains Mono wordmark, for small or narrow placements | `0 0 186.24 51` | 5.8 KB | Light surfaces — use at small sizes |
| [`olorin-lockup-inverse.svg`](./olorin-lockup-inverse.svg) | Compact single-line lockup, inverse | `0 0 186.24 51` | 5.8 KB | Dark surfaces |

---

## GitHub settings

Two PNGs, because GitHub accepts neither SVG nor a URL for these fields:

| file | where it goes | size |
|---|---|---|
| [`github/olorin-avatar.png`](./github/olorin-avatar.png) | repository → Settings → avatar | 1024 × 1024 |
| [`github/olorin-social-preview.png`](./github/olorin-social-preview.png) | Settings → Social preview | 1280 × 640 |

Open the file on GitHub and use **Raw → save**, then upload it in the settings
page; there is no way to point GitHub at the file in the repository.

## README Usage

### Standard centered `<img>` snippet

Matches the centered `height="120"` README convention:

```html
<p align="center">
  <img src="docs/assets/brand/olorin-lockup-jbm.svg" alt="Olorin" height="120" />
</p>
```

### Theme-aware GitHub `<picture>` snippet (recommended)

Automatically swaps between light and dark lockups on GitHub:

```html
<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/olorin-lockup-jbm-inverse.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/brand/olorin-lockup-jbm.svg" />
    <img src="docs/assets/brand/olorin-lockup-jbm.svg" alt="Olorin" height="120" />
  </picture>
</p>
```

---

## Minimum Sizes and Clear Space

| Asset | Minimum digital size | Recommended default | Clear space |
| :--- | :--- | :--- | :--- |
| Mark (`olorin-mark*.svg`) | `16 × 16 px` (favicon) | `24 × 24 px` / `32 × 32 px` | `0.5 ×` mark width on all sides |
| Tile (`olorin-tile.svg`) | `16 × 16 px` | `32 × 32 px` / `64 × 64 px` | `0.25 ×` tile width on all sides |
| Stacked lockup (`*-jbm.svg`, `*-gsf.svg`) | `64 px` height | `120 px` (README) | `0.4 ×` lockup height on all sides |
| Inline lockup (`olorin-lockup.svg`) | `24 px` height (`88 px` wide) | `32 px` – `44 px` height | `0.5 ×` lockup height on all sides |

Both lockup layouts exist: **stacked** (mark on top, `Olorin | Olórin` below) is the README hero, and **inline** (one line) is for narrow or small placements.

Size rules, measured by rendering rather than guessed: below `48 px` the calligraphic Tengwar loses its *tehtar* and hairlines, so the stacked lockup is for `≥ 64 px` display (the README uses `120`). For `32–44 px` use the inline lockup, which spends its height on the text instead of on the mark. The mark itself stays legible at `16 px`. Do not distort aspect ratios, add drop shadows, apply gradients, or recolor individual Tengwar glyphs differently from the accent role.

---

## Color Palette

Cool, restrained, flat colors tuned for technical documentation, terminal-adjacent UIs, and GitHub light/dark themes. No gradients, no bevels.

### Structural Inks

| Name | Hex | Role | vs `#FFFFFF` | vs `#F6F8FA` | vs `#0D1117` | vs `#0F172A` |
| :--- | :--- | :--- | :---: | :---: | :---: | :---: |
| **Obsidian Slate** | `#0F172A` | Primary ink (light) | **17.85:1** (AAA) | **16.77:1** (AAA) | 1.06:1 | 1.00:1 |
| **Mist Silver** | `#F1F5F9` | Inverse ink (dark) | 1.10:1 | 1.03:1 | **17.27:1** (AAA) | **16.30:1** (AAA) |

### Brand Accents

| Name | Hex | Role | vs `#FFFFFF` | vs `#F6F8FA` | vs `#0D1117` | vs `#0F172A` |
| :--- | :--- | :--- | :---: | :---: | :---: | :---: |
| **Mithril Steel** | `#1E5B88` | Primary light accent, Tengwar (light), tile fill | **7.22:1** (AAA) | **6.79:1** (AA+) | 2.62:1 | 2.47:1 |
| **Starlight Blue** | `#6BB3E0` | Luminous dark accent, Tengwar (dark), accent mark | 2.30:1 | 2.16:1 | **8.25:1** (AAA) | **7.78:1** (AAA) |
| **Silver Slate** | `#4F759B` | Dual-surface secondary accent & lockup hairline divider | **4.83:1** (AA) | **4.53:1** (AA) | **3.92:1** (AA UI) | **3.70:1** (AA UI) |

On `olorin-tile.svg`, Mist Silver (`#F1F5F9`) over Mithril Steel (`#1E5B88`) achieves **6.59:1** (WCAG AA normal text / AAA graphical).

---

## Tengwar Transliteration (*Olórin*)

### Mode and Sequence

**Olórin** in Classical Quenya mode. The sequence is authoritative, not
reconstructed — it is the string the owner supplied from Tecendil's output
(`od -An -tx1` of the copied text):

```
U+E02E U+E04A U+E022 U+E02C U+E04A U+E020 U+E044 U+E010
```

| Cluster | Glyphs (Artano names) | Codepoints |
| :--- | :--- | :--- |
| **o** (initial) | `telco` + `rightcurl_above` | `U+E02E` + `U+E04A` |
| **l** | `lambe` | `U+E022` |
| **ó** (long) | `aara` (long carrier) + `rightcurl_above` | `U+E02C` + `U+E04A` |
| **ri** | `roomen` + `amatixe` | `U+E020` + `U+E044` |
| **n** | `nuumen` | `U+E010` |

Three earlier attempts in this file were wrong, and are recorded so they are not
repeated: a hand-assembled sequence that put `ó` on the **aara** carrier without
the preceding `lambe`; a scrape of the Tecendil page that took the site's `<h1>`
(which spells *Tecendil*) instead of the transcription; and a variant that
attached the `o` curl to `lambe` with an `andaith` bar, dropping the long
carrier that Quenya full writing uses here.

### Rendering and Font Licensing

The Tengwar in `olorin-lockup*.svg` is **shaped by a real Tengwar font**, not drawn by hand: **Tengwar Artano** (<https://github.com/shankarsivarajan/TengwarArtano>), whose glyphs are *Tengwar Annatar Italic* mapped to Unicode.

Shaping matters more than the font file. Artano carries OpenType mark positioning (GPOS), so the *tehtar* actually sit on the consonants; the earlier **Tengwar Telcontar** attempt had no GPOS for this sequence, so every *tehta* consumed horizontal advance and the inscription rendered as a row of carriers. The outlines here are taken from **HarfBuzz-shaped output** — glyph id plus the exact `x_advance`/`x_offset`/`y_offset` HarfBuzz computed — then converted to path data, so the SVG reproduces what a correct renderer draws and still carries no `<text>` element and no font dependency.

- **Distribution:** the font itself is **not** vendored here — `docs/assets/brand/` contains only outlines.
- **Licence:** the author states the font is open, and its glyphs derive from Tengwar Annatar Italic. The font file itself is **not** vendored here; only outlines derived from it ship, with attribution to the upstream repository and to Annatar Italic. If the upstream repository later adds an explicit licence, mirror it here.
- **Upstream:** <https://github.com/shankarsivarajan/TengwarArtano> — keep this link with any copy of the lockup.

### Note on the two codepoint tables

This file shows two different sequences, and that is correct: the table above is
**Tengwar Artano's own Private Use mapping** (`telco` = `U+E02E`, and so on),
while the CSUR section below quotes the older Everson/Free-Tengwar mapping used
by Telcontar and Parmaite. The same inscription therefore has two spellings in
PUA space; only the Artano one is used in these assets.

### Unicode Status and Plain-Text Caveat

- **Official Unicode status (checked against Unicode 18.0.0 `Blocks-18.0.0.txt`, dated 2026-07-08, and the active Unicode SMP Roadmap):** **Tengwar is NOT officially encoded in Unicode.** A tentative Supplementary Multilingual Plane (SMP) roadmap block at `U+16080–U+160FF` existed in earlier roadmap drafts (following Michael Everson's 1997 proposal N1641), **but was later removed from the roadmap** and has not been added to any released Unicode version through Unicode 18.0.0.
- **De facto encoding (CSUR Private Use Area):** Community Tengwar fonts (such as *Tengwar Telcontar* and Free Tengwar Font Project fonts) use the unofficial ConScript Unicode Registry mapping in the BMP Private Use Area **`U+E000–U+E07F`**.

For text-mode users who have a CSUR-compatible Tengwar font installed, the PUA code-point sequence for *Olórin* is:

- **Code points:** `U+E025 U+E048 U+E01A U+E026 U+E048 U+E018 U+E044 U+E010`
- **Raw CSUR PUA string:** ``

> **Warning:** Without a CSUR-mapped Tengwar font installed, the raw string above will render as missing-glyph boxes (`□`) or unrelated Private Use Area glyphs. For this reason, every Olorin SVG lockup draws both the Latin wordmark and the Tengwar inscription as self-contained vector `<path>` outlines with zero font dependencies.
